//! Where a store keeps its files.
//!
//! A store never modifies a file in place: it creates one, appends to it
//! from start to end, syncs it, and from then on only reads it or removes
//! it.  [`Dir`] is that much of a file system and no more, so it can be
//! backed by `std::fs`, by a browser's origin-private file system, or by
//! memory.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::{Error, Result};

/// A flat directory of files named by short ASCII strings.
pub trait Dir: Send + Sync + 'static {
    /// Start a new, empty file called `name`, replacing any file of that
    /// name.
    fn create(&self, name: &str) -> Result<Box<dyn AppendFile>>;
    /// Open the file called `name` for reading.  An absent file is an
    /// [`Error::Io`](crate::Error::Io) of kind `NotFound`.
    fn open(&self, name: &str) -> Result<Arc<dyn ReadFile>>;
    /// Remove the file called `name`.  Removing an absent file succeeds.
    fn remove(&self, name: &str) -> Result<()>;
    /// The names of every file present.
    fn list(&self) -> Result<Vec<String>>;
    /// Make the names of the files created so far durable, so a crash
    /// cannot lose a file whose bytes were synced.  Nothing to do where a
    /// name is durable as soon as the file is created.
    fn sync_dir(&self) -> Result<()> {
        Ok(())
    }
}

/// A file being written from start to end.
pub trait AppendFile: Send {
    /// Add `bytes` to the end of the file.
    fn append(&mut self, bytes: &[u8]) -> Result<()>;
    /// Make everything appended so far durable.  Bytes not yet synced may be
    /// lost, whole or in part, if the process stops.
    fn sync(&mut self) -> Result<()>;
}

/// A finished file open for reading.
pub trait ReadFile: Send + Sync {
    /// The file's length in bytes.
    fn len(&self) -> Result<u64>;
    /// Whether the file is empty.
    fn is_empty(&self) -> Result<bool> {
        Ok(self.len()? == 0)
    }
    /// Fill `buf` from the bytes starting at `offset`.  Reading past the
    /// end is an error.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()>;
}

/// What a simulated crash does to bytes that were appended but not synced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unsynced {
    /// They are all lost, and so is every file created since the
    /// directory was last synced.
    Lost,
    /// They all survive.
    Kept,
    /// The first half of each file's unsynced bytes survives.
    Torn,
}

/// Operations a [`MemDir`] has carried out since it was created.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IoCounts {
    /// Files created.
    pub creates: u64,
    /// Files removed.
    pub removes: u64,
    /// `append` calls.
    pub appends: u64,
    /// Bytes appended.
    pub bytes_appended: u64,
    /// `sync` calls.
    pub syncs: u64,
    /// `sync_dir` calls.
    pub dir_syncs: u64,
    /// `read_at` calls.
    pub reads: u64,
    /// Bytes read.
    pub bytes_read: u64,
}

impl IoCounts {
    /// Operations that change the directory: creates, removes, appends and
    /// both kinds of sync.  These are the points at which a write can be
    /// interrupted.
    pub fn mutations(&self) -> u64 {
        self.creates + self.removes + self.appends + self.syncs + self.dir_syncs
    }
}

/// An in-memory [`Dir`] for tests: it counts its I/O, can be told to start
/// failing, and can show what a crash would have left behind.
///
/// Clones share the same files.
#[derive(Clone, Default)]
pub struct MemDir {
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    files: BTreeMap<String, Arc<Mutex<FileData>>>,
    /// Names that survive a crash: present at the last `sync_dir`.
    /// Replacing a file keeps its name.
    durable: BTreeSet<String>,
    io: IoCounts,
    /// Mutating operations still allowed before failures begin.
    allowed: Option<u64>,
    /// Whether only the one operation after `allowed` fails.
    once: bool,
    failed: bool,
}

#[derive(Default, Clone)]
struct FileData {
    bytes: Vec<u8>,
    /// Length as of the last sync.
    synced: usize,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn injected() -> Error {
    Error::Io(std::io::Error::other("injected failure"))
}

impl MemDir {
    /// An empty directory.
    pub fn new() -> Self {
        Self::default()
    }

    /// The operations carried out so far.
    pub fn io(&self) -> IoCounts {
        locked(&self.state).io
    }

    /// Let `mutations` more mutating operations succeed.  The one after
    /// that fails with an I/O error, and so does every operation from then
    /// on, reads included.
    pub fn fail_after(&self, mutations: u64) {
        let mut state = locked(&self.state);
        state.allowed = Some(mutations);
        state.once = false;
    }

    /// Let `mutations` more mutating operations succeed and fail the one
    /// after that, as a disk reporting one I/O error would.  Every operation
    /// after it succeeds.
    pub fn fail_once(&self, mutations: u64) {
        let mut state = locked(&self.state);
        state.allowed = Some(mutations);
        state.once = true;
    }

    /// A separate directory holding what would be on disk had the process
    /// stopped now: every synced byte, and unsynced bytes as `unsynced`
    /// says.  The copy counts from zero and does not fail.
    pub fn crashed(&self, unsynced: Unsynced) -> MemDir {
        let state = locked(&self.state);
        let files: BTreeMap<String, Arc<Mutex<FileData>>> = state
            .files
            .iter()
            .filter(|(name, _)| unsynced != Unsynced::Lost || state.durable.contains(*name))
            .map(|(name, data)| {
                let data = locked(data);
                let keep = match unsynced {
                    Unsynced::Lost => data.synced,
                    Unsynced::Kept => data.bytes.len(),
                    Unsynced::Torn => data.synced + (data.bytes.len() - data.synced) / 2,
                };
                let left = FileData {
                    bytes: data.bytes[..keep].to_vec(),
                    synced: keep,
                };
                (name.clone(), Arc::new(Mutex::new(left)))
            })
            .collect();
        MemDir {
            state: Arc::new(Mutex::new(State {
                durable: files.keys().cloned().collect(),
                files,
                ..State::default()
            })),
        }
    }

    /// The length of the file called `name`, if present.
    pub fn file_len(&self, name: &str) -> Option<u64> {
        let state = locked(&self.state);
        state
            .files
            .get(name)
            .map(|data| locked(data).bytes.len() as u64)
    }

    /// The combined length of every file.
    pub fn total_bytes(&self) -> u64 {
        let state = locked(&self.state);
        state
            .files
            .values()
            .map(|data| locked(data).bytes.len() as u64)
            .sum()
    }

    /// Flip every bit of the byte at `offset` in the file called `name`.
    /// Returns `false` if there is no such byte.
    pub fn corrupt(&self, name: &str, offset: u64) -> bool {
        let state = locked(&self.state);
        let Some(data) = state.files.get(name) else {
            return false;
        };
        let mut data = locked(data);
        let Some(byte) = data.bytes.get_mut(offset as usize) else {
            return false;
        };
        *byte = !*byte;
        true
    }

    /// Cut the file called `name` down to `len` bytes.  Returns `false` if
    /// the file is absent or already shorter.
    pub fn truncate(&self, name: &str, len: u64) -> bool {
        let state = locked(&self.state);
        let Some(data) = state.files.get(name) else {
            return false;
        };
        let mut data = locked(data);
        if (data.bytes.len() as u64) < len {
            return false;
        }
        data.bytes.truncate(len as usize);
        data.synced = data.synced.min(len as usize);
        true
    }

    /// Account for one mutating operation, or refuse it.
    fn mutate(&self) -> Result<MutexGuard<'_, State>> {
        let mut state = locked(&self.state);
        if state.failed {
            return Err(injected());
        }
        match state.allowed {
            Some(0) => {
                state.allowed = None;
                state.failed = !state.once;
                return Err(injected());
            }
            Some(left) => state.allowed = Some(left - 1),
            None => {}
        }
        Ok(state)
    }

    fn read(&self) -> Result<MutexGuard<'_, State>> {
        let state = locked(&self.state);
        if state.failed {
            return Err(injected());
        }
        Ok(state)
    }
}

impl Dir for MemDir {
    fn create(&self, name: &str) -> Result<Box<dyn AppendFile>> {
        let mut state = self.mutate()?;
        state.io.creates += 1;
        let data = Arc::new(Mutex::new(FileData::default()));
        state.files.insert(name.to_owned(), data.clone());
        Ok(Box::new(MemAppend {
            dir: self.clone(),
            data,
        }))
    }

    fn open(&self, name: &str) -> Result<Arc<dyn ReadFile>> {
        let state = self.read()?;
        let data = state.files.get(name).ok_or_else(|| {
            Error::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("no file `{name}`"),
            ))
        })?;
        Ok(Arc::new(MemRead {
            dir: self.clone(),
            data: data.clone(),
        }))
    }

    fn remove(&self, name: &str) -> Result<()> {
        let mut state = self.mutate()?;
        state.io.removes += 1;
        state.files.remove(name);
        state.durable.remove(name);
        Ok(())
    }

    fn list(&self) -> Result<Vec<String>> {
        Ok(self.read()?.files.keys().cloned().collect())
    }

    fn sync_dir(&self) -> Result<()> {
        let mut state = self.mutate()?;
        state.io.dir_syncs += 1;
        state.durable = state.files.keys().cloned().collect();
        Ok(())
    }
}

struct MemAppend {
    dir: MemDir,
    data: Arc<Mutex<FileData>>,
}

impl AppendFile for MemAppend {
    fn append(&mut self, bytes: &[u8]) -> Result<()> {
        let mut state = self.dir.mutate()?;
        state.io.appends += 1;
        state.io.bytes_appended += bytes.len() as u64;
        locked(&self.data).bytes.extend_from_slice(bytes);
        Ok(())
    }

    fn sync(&mut self) -> Result<()> {
        let mut state = self.dir.mutate()?;
        state.io.syncs += 1;
        let mut data = locked(&self.data);
        data.synced = data.bytes.len();
        Ok(())
    }
}

struct MemRead {
    dir: MemDir,
    data: Arc<Mutex<FileData>>,
}

impl ReadFile for MemRead {
    fn len(&self) -> Result<u64> {
        drop(self.dir.read()?);
        Ok(locked(&self.data).bytes.len() as u64)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        let mut state = self.dir.read()?;
        state.io.reads += 1;
        state.io.bytes_read += buf.len() as u64;
        let data = locked(&self.data);
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        match start
            .checked_add(buf.len())
            .and_then(|end| data.bytes.get(start..end))
        {
            Some(bytes) => {
                buf.copy_from_slice(bytes);
                Ok(())
            }
            None => Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "read past the end of the file",
            ))),
        }
    }
}

/// A [`Dir`] over a directory of the native file system.
#[cfg(not(target_arch = "wasm32"))]
pub struct FsDir {
    path: std::path::PathBuf,
}

#[cfg(not(target_arch = "wasm32"))]
impl FsDir {
    /// Use the directory at `path`, creating it if absent.
    pub fn new(path: impl AsRef<std::path::Path>) -> Result<Self> {
        std::fs::create_dir_all(path.as_ref())?;
        Ok(Self {
            path: path.as_ref().to_owned(),
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Dir for FsDir {
    fn create(&self, name: &str) -> Result<Box<dyn AppendFile>> {
        Ok(Box::new(FsAppend(std::fs::File::create(
            self.path.join(name),
        )?)))
    }

    fn open(&self, name: &str) -> Result<Arc<dyn ReadFile>> {
        Ok(Arc::new(FsRead(Mutex::new(std::fs::File::open(
            self.path.join(name),
        )?))))
    }

    fn remove(&self, name: &str) -> Result<()> {
        match std::fs::remove_file(self.path.join(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    fn list(&self) -> Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(&self.path)? {
            if let Ok(name) = entry?.file_name().into_string() {
                names.push(name);
            }
        }
        Ok(names)
    }

    #[cfg(unix)]
    fn sync_dir(&self) -> Result<()> {
        Ok(std::fs::File::open(&self.path)?.sync_all()?)
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct FsAppend(std::fs::File);

#[cfg(not(target_arch = "wasm32"))]
impl AppendFile for FsAppend {
    fn append(&mut self, bytes: &[u8]) -> Result<()> {
        Ok(std::io::Write::write_all(&mut self.0, bytes)?)
    }

    fn sync(&mut self) -> Result<()> {
        Ok(self.0.sync_all()?)
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct FsRead(Mutex<std::fs::File>);

#[cfg(not(target_arch = "wasm32"))]
impl ReadFile for FsRead {
    fn len(&self) -> Result<u64> {
        Ok(locked(&self.0).metadata()?.len())
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        #[cfg(unix)]
        {
            Ok(std::os::unix::fs::FileExt::read_exact_at(
                &*locked(&self.0),
                buf,
                offset,
            )?)
        }
        #[cfg(not(unix))]
        {
            use std::io::{Read, Seek, SeekFrom};
            let mut file = locked(&self.0);
            file.seek(SeekFrom::Start(offset))?;
            Ok(file.read_exact(buf)?)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crash_keeps_synced_bytes_and_treats_the_rest_as_told() {
        let dir = MemDir::new();
        let mut file = dir.create("f").unwrap();
        file.append(b"synced").unwrap();
        file.sync().unwrap();
        dir.sync_dir().unwrap();
        file.append(b"1234").unwrap();
        assert_eq!(dir.crashed(Unsynced::Lost).file_len("f"), Some(6));
        assert_eq!(dir.crashed(Unsynced::Torn).file_len("f"), Some(8));
        assert_eq!(dir.crashed(Unsynced::Kept).file_len("f"), Some(10));
        assert_eq!(dir.io().mutations(), 5);
        assert_eq!(dir.crashed(Unsynced::Kept).io(), IoCounts::default());
    }

    #[test]
    fn a_crash_loses_a_file_created_since_the_directory_was_synced() {
        let dir = MemDir::new();
        let mut kept = dir.create("kept").unwrap();
        kept.sync().unwrap();
        dir.sync_dir().unwrap();
        let mut new = dir.create("new").unwrap();
        new.append(b"x").unwrap();
        new.sync().unwrap();
        dir.create("kept").unwrap();
        let lost = dir.crashed(Unsynced::Lost);
        assert_eq!(
            lost.list().unwrap(),
            ["kept"],
            "a replaced file keeps its name"
        );
        assert_eq!(dir.crashed(Unsynced::Kept).list().unwrap(), ["kept", "new"]);
        assert_eq!(lost.crashed(Unsynced::Lost).list().unwrap(), ["kept"]);
        dir.sync_dir().unwrap();
        assert_eq!(dir.crashed(Unsynced::Lost).file_len("new"), Some(1));
    }

    #[test]
    fn a_single_failure_leaves_later_operations_working() {
        let dir = MemDir::new();
        let mut file = dir.create("f").unwrap();
        dir.fail_once(1);
        file.append(b"a").unwrap();
        assert!(file.sync().is_err());
        file.sync().unwrap();
        assert_eq!(dir.list().unwrap(), ["f"]);
        dir.remove("f").unwrap();
    }

    #[test]
    fn failures_begin_after_the_allowed_mutations_and_then_cover_reads() {
        let dir = MemDir::new();
        let mut file = dir.create("f").unwrap();
        file.append(b"abc").unwrap();
        dir.fail_after(1);
        file.append(b"d").unwrap();
        let reader = dir.open("f").unwrap();
        let mut buf = [0; 4];
        reader.read_at(0, &mut buf).unwrap();
        assert_eq!(&buf, b"abcd");
        assert!(file.sync().is_err());
        assert!(reader.read_at(0, &mut buf).is_err());
        assert!(dir.list().is_err());
        assert_eq!(dir.crashed(Unsynced::Kept).file_len("f"), Some(4));
    }

    #[test]
    fn reads_are_counted_and_bounded_and_absent_files_are_not_found() {
        let dir = MemDir::new();
        let mut file = dir.create("f").unwrap();
        file.append(b"abcdef").unwrap();
        let reader = dir.open("f").unwrap();
        let mut buf = [0; 2];
        reader.read_at(4, &mut buf).unwrap();
        assert_eq!(&buf, b"ef");
        assert!(reader.read_at(5, &mut buf).is_err());
        assert_eq!((dir.io().reads, dir.io().bytes_read), (2, 4));
        assert!(matches!(
            dir.open("missing"),
            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound
        ));
        dir.remove("missing").unwrap();
    }

    #[test]
    fn the_native_directory_round_trips_a_file() {
        let path = std::env::temp_dir().join(format!("sigmakee-lsm-dir-{}", std::process::id()));
        let dir = FsDir::new(&path).unwrap();
        let mut file = dir.create("f").unwrap();
        file.append(b"hello ").unwrap();
        file.append(b"world").unwrap();
        file.sync().unwrap();
        dir.sync_dir().unwrap();
        let reader = dir.open("f").unwrap();
        assert_eq!(reader.len().unwrap(), 11);
        let mut buf = [0; 5];
        reader.read_at(6, &mut buf).unwrap();
        assert_eq!(&buf, b"world");
        assert_eq!(dir.list().unwrap(), ["f"]);
        dir.remove("f").unwrap();
        dir.remove("f").unwrap();
        assert!(dir.list().unwrap().is_empty());
        std::fs::remove_dir(&path).unwrap();
    }
}
