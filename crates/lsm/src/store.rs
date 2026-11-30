//! The store and its write batch.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

use crate::block::{Op, OpRef};
use crate::cache::ReadContext;
use crate::format::{checksum, corrupt};
use crate::manifest::{self, blob_name, BlobRef, Found, Manifest, RunRef};
use crate::run::{run_name, Cursor, Run, RunWriter, BUFFERED, STREAMED};
use crate::{AppendFile, Dir, Error, Result};

/// The longest key a table accepts, in bytes.
pub const MAX_KEY_BYTES: usize = 4096;

/// The longest table or blob name, in bytes.
pub const MAX_NAME_BYTES: usize = 255;

/// Tuning for a [`Store`].  The defaults suit a store of a few gigabytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// Target size of a data block.  A larger value is a block of its own.
    pub block_bytes: usize,
    /// Upper bound on decoded blocks kept in memory.
    pub cache_bytes: usize,
    /// Filter bits per entry; 10 gives about 1% false positives.
    pub filter_bits_per_entry: u32,
    /// Runs of similar size that are merged into one once this many exist.
    pub merge_fan_in: usize,
    /// A commit merges inline, whatever `inline_merge` says, rather than
    /// leave more runs than this.
    pub max_runs: usize,
    /// Whether a commit carries out the merges the policy calls for.  When
    /// `false` they wait for [`Store::maintain`].
    pub inline_merge: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            block_bytes: 16 << 10,
            cache_bytes: 32 << 20,
            filter_bits_per_entry: 10,
            merge_fan_in: 4,
            max_runs: 12,
            inline_merge: true,
        }
    }
}

/// What a [`Store`] holds and has done since it was opened.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    /// Live run files.
    pub runs: usize,
    /// Their combined size.
    pub run_bytes: u64,
    /// Entries they hold, counting removal markers and superseded values.
    pub run_entries: u64,
    /// Live blobs.
    pub blobs: usize,
    /// Their combined size.
    pub blob_bytes: u64,
    /// Memory held for as long as the store is open: indexes and filters.
    pub resident_bytes: u64,
    /// Memory currently held by the block cache.
    pub cached_bytes: u64,
    /// Data blocks read from files.
    pub block_reads: u64,
    /// Lookups answered from the block cache.
    pub cache_hits: u64,
    /// Blocks a filter ruled out without a read.
    pub filter_skips: u64,
    /// Merges completed.
    pub merges: u64,
}

/// What one [`Store::maintain`] call did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Maintenance {
    /// Bytes of merged output written by this call.
    pub bytes_written: u64,
    /// Whether merge work remains.
    pub more: bool,
}

/// One state of the store with its run files open.
struct Version {
    manifest: Manifest,
    /// Newest first, matching `manifest.runs`.
    runs: Vec<Arc<Run>>,
}

/// A merge under way: several adjacent runs being rewritten as one.
struct Merge {
    /// The runs being merged, newest first.
    inputs: Vec<Arc<Run>>,
    writer: RunWriter,
    /// Ids of the tables to carry over, ascending.
    tables: Vec<u32>,
    /// How many of `tables` are done.
    table: usize,
    /// The last key written of the table in progress.
    resume: Option<Vec<u8>>,
    /// Whether removal markers can be left out: true when the oldest run
    /// of the store is among the inputs.
    drop_removed: bool,
    /// The index and footer, once every entry is written, and how much of
    /// them is appended.
    tail: Option<(Vec<u8>, usize)>,
}

/// State only the writer touches: commits and merges.
struct Writing {
    /// The manifest slot holding the current state.
    slot: usize,
    /// Which manifest slots exist with a durable name.
    slots: [bool; 2],
    merge: Option<Merge>,
    /// Set by [`Store::compact`]: the next merge takes every run.
    compact: bool,
}

/// An open store: keyed tables and named blobs in one [`Dir`].
///
/// Reads see the state as of the last commit.  One [`Batch`] may be open at
/// a time.
pub struct Store {
    options: Options,
    context: ReadContext,
    version: RwLock<Arc<Version>>,
    writing: Mutex<Writing>,
    next_file: AtomicU64,
    batch_open: AtomicBool,
    merges: AtomicU64,
    /// Declared last, so the files the store holds open are closed while
    /// the directory that closes them is still there.
    dir: Arc<dyn Dir>,
}

fn check_name(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > MAX_NAME_BYTES {
        return Err(Error::Usage("a table or blob name must be 1 to 255 bytes"));
    }
    Ok(())
}

fn check_key(key: &[u8]) -> Result<()> {
    if key.len() > MAX_KEY_BYTES {
        return Err(Error::Usage("a key must be at most 4096 bytes"));
    }
    Ok(())
}

/// Take the smallest key among `cursors` and what the first cursor at that
/// key holds for it, moving every cursor at that key on.  Cursors are in
/// order of precedence.
fn next_merged(cursors: &mut [Cursor<'_>]) -> Result<Option<(Vec<u8>, Op)>> {
    let mut winner: Option<usize> = None;
    for (i, cursor) in cursors.iter().enumerate() {
        let Some((key, _)) = cursor.peek() else {
            continue;
        };
        if winner.is_none_or(|w| cursors[w].peek().is_some_and(|(least, _)| key < least)) {
            winner = Some(i);
        }
    }
    let Some(winner) = winner else {
        return Ok(None);
    };
    let Some((key, op)) = cursors[winner]
        .peek()
        .map(|(key, op)| (key.to_vec(), op.clone()))
    else {
        return Ok(None);
    };
    for cursor in cursors.iter_mut() {
        if cursor.peek().is_some_and(|(k, _)| k == key.as_slice()) {
            cursor.advance()?;
        }
    }
    Ok(Some((key, op)))
}

/// Cursors over `table` in every one of `runs`, in order of precedence,
/// starting at `from` (or just after it).
fn cursors_over<'a>(
    runs: &'a [Arc<Run>],
    context: &'a ReadContext,
    table: u32,
    from: &[u8],
    after: bool,
) -> Result<Vec<Cursor<'a>>> {
    let mut cursors = Vec::with_capacity(runs.len() * 2);
    for run in runs {
        for section in [BUFFERED, STREAMED] {
            cursors.push(Cursor::seek(run, context, section, table, from, after)?);
        }
    }
    Ok(cursors)
}

impl Store {
    /// Remove every file of the store kept in `dir`, leaving other files
    /// alone.  This is how a store of another format revision, which
    /// [`open`](Self::open) refuses, makes way for a new one.
    pub fn erase(dir: &dyn Dir) -> Result<()> {
        for name in dir.list()? {
            let ours = name.starts_with("run-")
                || name.starts_with("blob-")
                || manifest::SLOTS.contains(&name.as_str());
            if ours {
                dir.remove(&name)?;
            }
        }
        Ok(())
    }

    /// Open the store kept in `dir`, creating an empty one in an empty
    /// directory.  Files left behind by an interrupted commit are removed.
    pub fn open(dir: Arc<dyn Dir>, options: Options) -> Result<Self> {
        let mut names = dir.list()?;
        names.sort();
        let ours = |name: &str| name.starts_with("run-") || name.starts_with("blob-");
        let (manifest, slot) = match manifest::read(&*dir)? {
            Found::Current(manifest, slot) => (manifest, slot),
            Found::Nothing { format: Some(e) } => return Err(e),
            Found::Nothing { format: None } => {
                if let Some(orphan) = names.iter().find(|name| ours(name)) {
                    return Err(corrupt(
                        manifest::SLOTS[0],
                        format!("no readable manifest, yet `{orphan}` exists"),
                    ));
                }
                let manifest = Manifest::default();
                manifest.write(&*dir, 0)?;
                (manifest, 0)
            }
        };
        // Names a crashed process created may not be durable yet.
        dir.sync_dir()?;
        let present = dir.list()?;
        let slots = manifest::SLOTS.map(|slot| present.iter().any(|name| name == slot));

        let runs = manifest
            .runs
            .iter()
            .map(|run| {
                let opened = Run::open(&*dir, run.number)?;
                if opened.bytes != run.bytes {
                    return Err(corrupt(&opened.name, "not the length the manifest records"));
                }
                Ok(Arc::new(opened))
            })
            .collect::<Result<Vec<_>>>()?;

        let live: BTreeSet<String> = manifest
            .runs
            .iter()
            .map(|run| run_name(run.number))
            .chain(manifest.blobs.values().map(|blob| blob_name(blob.number)))
            .collect();
        for name in names
            .iter()
            .filter(|name| ours(name) && !live.contains(*name))
        {
            dir.remove(name)?;
        }

        Ok(Self {
            context: ReadContext::new(options.cache_bytes, options.block_bytes),
            next_file: AtomicU64::new(manifest.next_file),
            version: RwLock::new(Arc::new(Version { manifest, runs })),
            writing: Mutex::new(Writing {
                slot,
                slots,
                merge: None,
                compact: false,
            }),
            batch_open: AtomicBool::new(false),
            merges: AtomicU64::new(0),
            dir,
            options,
        })
    }

    fn version(&self) -> Arc<Version> {
        self.version
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn writing(&self) -> MutexGuard<'_, Writing> {
        self.writing.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn take_file_number(&self) -> u64 {
        self.next_file.fetch_add(1, Ordering::AcqRel)
    }

    /// Make `manifest` with `runs` the store's durable, visible state.
    fn install(
        &self,
        writing: &mut Writing,
        mut manifest: Manifest,
        runs: Vec<Arc<Run>>,
    ) -> Result<()> {
        manifest.sequence += 1;
        manifest.next_file = self.next_file.load(Ordering::Acquire);
        manifest.runs = runs
            .iter()
            .map(|run| RunRef {
                number: run.number,
                bytes: run.bytes,
            })
            .collect();
        let slot = 1 - writing.slot;
        // The files the manifest names must outlast a crash before it does.
        self.dir.sync_dir()?;
        manifest.write(&*self.dir, slot)?;
        if !writing.slots[slot] {
            self.dir.sync_dir()?;
            writing.slots[slot] = true;
        }
        writing.slot = slot;
        *self.version.write().unwrap_or_else(|e| e.into_inner()) =
            Arc::new(Version { manifest, runs });
        Ok(())
    }

    /// The value stored under `key` in `table`.
    pub fn get(&self, table: &str, key: &[u8]) -> Result<Option<Vec<u8>>> {
        let version = self.version();
        let Some(&table) = version.manifest.tables.get(table) else {
            return Ok(None);
        };
        for run in &version.runs {
            match run.get(&self.context, table, key)? {
                Some(Op::Put(value)) => return Ok(Some(value)),
                Some(Op::Delete) => return Ok(None),
                None => {}
            }
        }
        Ok(None)
    }

    /// Visit every key and value in `table`, in ascending key order, until
    /// `visit` returns `false`.
    pub fn scan(&self, table: &str, visit: &mut dyn FnMut(&[u8], &[u8]) -> bool) -> Result<()> {
        self.scan_prefix(table, &[], visit)
    }

    /// Visit, in ascending key order, every key in `table` that starts with
    /// `prefix`, and its value, until `visit` returns `false`.
    pub fn scan_prefix(
        &self,
        table: &str,
        prefix: &[u8],
        visit: &mut dyn FnMut(&[u8], &[u8]) -> bool,
    ) -> Result<()> {
        let version = self.version();
        let Some(&table) = version.manifest.tables.get(table) else {
            return Ok(());
        };
        let mut cursors = cursors_over(&version.runs, &self.context, table, prefix, false)?;
        while let Some((key, op)) = next_merged(&mut cursors)? {
            if !key.starts_with(prefix) {
                break;
            }
            if let Op::Put(value) = op {
                if !visit(&key, &value) {
                    break;
                }
            }
        }
        Ok(())
    }

    fn read_blob(&self, blob: BlobRef) -> Result<Vec<u8>> {
        let name = blob_name(blob.number);
        let file = self.dir.open(&name)?;
        if blob
            .offset
            .checked_add(blob.len)
            .is_none_or(|end| end > file.len().unwrap_or(0))
        {
            return Err(corrupt(&name, "shorter than the manifest records"));
        }
        let len =
            usize::try_from(blob.len).map_err(|_| corrupt(&name, "too large to read whole"))?;
        let mut bytes = vec![0u8; len];
        file.read_at(blob.offset, &mut bytes)?;
        if checksum(&bytes) != blob.checksum {
            return Err(corrupt(&name, "fails its checksum"));
        }
        Ok(bytes)
    }

    /// The blob called `name`.
    pub fn blob(&self, name: &str) -> Result<Option<Vec<u8>>> {
        match self.version().manifest.blobs.get(name) {
            Some(blob) => self.read_blob(*blob).map(Some),
            None => Ok(None),
        }
    }

    /// The length of the blob called `name`.
    pub fn blob_len(&self, name: &str) -> Result<Option<u64>> {
        Ok(self.version().manifest.blobs.get(name).map(|blob| blob.len))
    }

    /// The names of the tables that have been written to, ascending.  A
    /// cleared table stays listed.
    pub fn tables(&self) -> Vec<String> {
        self.version().manifest.tables.keys().cloned().collect()
    }

    /// The names of the blobs held, ascending.
    pub fn blobs(&self) -> Vec<String> {
        self.version().manifest.blobs.keys().cloned().collect()
    }

    /// Start a batch of changes.  An [`Error::Usage`](crate::Error::Usage)
    /// if one is already open.
    pub fn begin(&self) -> Result<Batch<'_>> {
        if self.batch_open.swap(true, Ordering::AcqRel) {
            return Err(Error::Usage("a batch is already open"));
        }
        let version = self.version();
        Ok(Batch {
            store: self,
            writer: None,
            buffered: BTreeMap::new(),
            tables: version.manifest.tables.clone(),
            next_table: version.manifest.next_table,
            sorted: BTreeSet::new(),
            streamed: BTreeMap::new(),
            cleared: false,
            blobs: BTreeMap::new(),
            pack: None,
            pack_name: None,
            installed: false,
        })
    }

    /// Ask for every run to be merged into one, which gives back the space
    /// of removed, overwritten and cleared entries.  The work is done by
    /// the [`maintain`](Self::maintain) calls that follow.
    pub fn compact(&self) {
        self.writing().compact = true;
    }

    /// Carry out pending merge work, writing about `budget_bytes` of merged
    /// output at most, and say whether more remains.  A merge spread over
    /// several calls takes effect when its last part is written.
    pub fn maintain(&self, budget_bytes: u64) -> Result<Maintenance> {
        let mut writing = self.writing();
        if writing.merge.is_none() {
            let version = self.version();
            let all = std::mem::take(&mut writing.compact) && !version.runs.is_empty();
            let chosen = if all {
                Some((0, version.runs.len()))
            } else {
                self.merge_due(&version)
            };
            match chosen {
                Some((first, count)) => self.start_merge(&mut writing, &version, first, count)?,
                None => return Ok(Maintenance::default()),
            }
        }
        let bytes_written = self.advance_merge(&mut writing, budget_bytes)?;
        let more =
            writing.merge.is_some() || writing.compact || self.merge_due(&self.version()).is_some();
        Ok(Maintenance {
            bytes_written,
            more,
        })
    }

    /// The size class of a run: runs in one class are similar enough to be
    /// merged with each other.
    fn size_class(&self, bytes: u64) -> u32 {
        let fan_in = self.options.merge_fan_in.max(2) as u64;
        (bytes / self.options.block_bytes.max(1) as u64)
            .max(1)
            .ilog(fan_in)
    }

    /// The newest stretch of adjacent runs the policy would merge, as the
    /// position of its newest run and its length.
    fn merge_due(&self, version: &Version) -> Option<(usize, usize)> {
        let fan_in = self.options.merge_fan_in.max(2);
        let runs = &version.runs;
        let mut first = 0;
        while first < runs.len() {
            let class = self.size_class(runs[first].bytes);
            let count = runs[first..]
                .iter()
                .take_while(|run| self.size_class(run.bytes) == class)
                .count();
            if count >= fan_in {
                return Some((first, count));
            }
            first += count;
        }
        None
    }

    fn start_merge(
        &self,
        writing: &mut Writing,
        version: &Version,
        first: usize,
        count: usize,
    ) -> Result<()> {
        let inputs: Vec<Arc<Run>> = version.runs[first..first + count].to_vec();
        let live: BTreeSet<u32> = version.manifest.tables.values().copied().collect();
        let tables = inputs
            .iter()
            .flat_map(|run| run.tables())
            .collect::<BTreeSet<u32>>()
            .intersection(&live)
            .copied()
            .collect();
        let writer = RunWriter::create(
            &*self.dir,
            self.take_file_number(),
            self.options.block_bytes,
            self.options.filter_bits_per_entry,
        )?;
        writing.merge = Some(Merge {
            inputs,
            writer,
            tables,
            table: 0,
            resume: None,
            drop_removed: first + count == version.runs.len(),
            tail: None,
        });
        Ok(())
    }

    /// Write up to about `budget` bytes of the merge under way, completing
    /// it if that is all it needs.  Returns the bytes written.  A failed
    /// merge is abandoned.
    fn advance_merge(&self, writing: &mut Writing, budget: u64) -> Result<u64> {
        let Some(merge) = writing.merge.as_mut() else {
            return Ok(0);
        };
        let start = merge.writer.written();
        match self.write_merge(merge, budget) {
            Ok(false) => Ok(merge.writer.written() - start),
            Ok(true) => {
                let written = merge.writer.written() - start;
                let Some(merge) = writing.merge.take() else {
                    return Ok(written);
                };
                self.finish_merge(writing, merge)?;
                Ok(written)
            }
            Err(e) => {
                if let Some(merge) = writing.merge.take() {
                    let _ = self.dir.remove(merge.writer.name());
                }
                Err(e)
            }
        }
    }

    /// Returns whether the merged file is complete.
    fn write_merge(&self, merge: &mut Merge, budget: u64) -> Result<bool> {
        let start = merge.writer.written();
        let spent = |merge: &Merge| merge.writer.written() - start;
        while merge.table < merge.tables.len() {
            let table = merge.tables[merge.table];
            let from = merge.resume.clone().unwrap_or_default();
            let mut cursors = cursors_over(
                &merge.inputs,
                &self.context,
                table,
                &from,
                merge.resume.is_some(),
            )?;
            while let Some((key, op)) = next_merged(&mut cursors)? {
                if !(merge.drop_removed && op == Op::Delete) {
                    merge.writer.add(STREAMED, table, &key, op.as_ref())?;
                }
                if spent(merge) >= budget {
                    merge.resume = Some(key);
                    return Ok(false);
                }
            }
            merge.writer.end_block()?;
            merge.table += 1;
            merge.resume = None;
            if spent(merge) >= budget {
                return Ok(false);
            }
        }
        if merge.tail.is_none() {
            merge.tail = Some((merge.writer.tail()?, 0));
        }
        if let Some((tail, done)) = &mut merge.tail {
            let left = budget.saturating_sub(merge.writer.written() - start).max(1);
            let end = tail
                .len()
                .min(done.saturating_add(usize::try_from(left).unwrap_or(usize::MAX)));
            merge.writer.append_tail(&tail[*done..end])?;
            *done = end;
            return Ok(end == tail.len());
        }
        Ok(false)
    }

    /// Put the merged run in place of the runs it was made from.
    fn finish_merge(&self, writing: &mut Writing, merge: Merge) -> Result<()> {
        let Merge { inputs, writer, .. } = merge;
        let output = if writer.entries() == 0 {
            self.dir.remove(writer.name())?;
            None
        } else {
            let name = writer.name().to_owned();
            match writer.seal(&*self.dir) {
                Ok(run) => Some(Arc::new(run)),
                Err(e) => {
                    let _ = self.dir.remove(&name);
                    return Err(e);
                }
            }
        };
        let version = self.version();
        let is_input = |run: &Arc<Run>| inputs.iter().any(|input| input.number == run.number);
        let mut runs = Vec::with_capacity(version.runs.len());
        let mut placed = false;
        for run in &version.runs {
            if !is_input(run) {
                runs.push(run.clone());
            } else if !placed {
                runs.extend(output.clone());
                placed = true;
            }
        }
        self.install(writing, version.manifest.clone(), runs)?;
        self.merges.fetch_add(1, Ordering::Relaxed);

        let mut gone: Vec<(u64, String)> = inputs
            .iter()
            .map(|run| (run.number, run.name.clone()))
            .collect();
        gone.sort();
        // A file is removed only once nothing holds it open.
        drop((inputs, version));
        for (number, name) in gone {
            self.context.forget(number);
            // The merge is in place; a file left behind goes at open.
            let _ = self.dir.remove(&name);
        }
        Ok(())
    }

    /// Run the merges a commit owes: those the policy calls for, when
    /// merging inline, and whatever it takes to stay within `max_runs`.
    fn merge_after_commit(&self, writing: &mut Writing) -> Result<()> {
        loop {
            let version = self.version();
            let over = version.runs.len() > self.options.max_runs.max(1);
            if !self.options.inline_merge && !over {
                return Ok(());
            }
            if writing.merge.is_none() {
                let chosen = self.merge_due(&version).or_else(|| {
                    over.then(|| (0, version.runs.len() - self.options.max_runs.max(1) + 1))
                });
                match chosen {
                    Some((first, count)) => self.start_merge(writing, &version, first, count)?,
                    None => return Ok(()),
                }
            }
            drop(version);
            self.advance_merge(writing, u64::MAX)?;
        }
    }

    /// What the store holds and has done since it was opened.
    pub fn stats(&self) -> Stats {
        let version = self.version();
        Stats {
            runs: version.runs.len(),
            run_bytes: version.runs.iter().map(|run| run.bytes).sum(),
            run_entries: version.runs.iter().map(|run| run.entries).sum(),
            blobs: version.manifest.blobs.len(),
            blob_bytes: version.manifest.blobs.values().map(|blob| blob.len).sum(),
            resident_bytes: version.runs.iter().map(|run| run.resident).sum(),
            cached_bytes: self.context.cached_bytes(),
            block_reads: self.context.block_reads.load(Ordering::Relaxed),
            cache_hits: self.context.cache_hits.load(Ordering::Relaxed),
            filter_skips: self.context.filter_skips.load(Ordering::Relaxed),
            merges: self.merges.load(Ordering::Relaxed),
        }
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        let writing = self.writing.get_mut().unwrap_or_else(|e| e.into_inner());
        if let Some(merge) = writing.merge.take() {
            let _ = self.dir.remove(merge.writer.name());
        }
    }
}

/// The blob file a batch is writing: every blob the batch stores, one
/// after another.
struct Pack {
    number: u64,
    file: Box<dyn AppendFile>,
    /// Bytes appended so far.
    len: u64,
}

/// Receives a blob's bytes, passing them on to the pack in large pieces.
struct BlobSink<'p> {
    pack: &'p mut Pack,
    pending: Vec<u8>,
    written: u64,
    hasher: xxhash_rust::xxh64::Xxh64,
}

impl BlobSink<'_> {
    const PIECE: usize = 256 << 10;

    fn pass_on(&mut self) -> std::io::Result<()> {
        if !self.pending.is_empty() {
            self.pack
                .file
                .append(&self.pending)
                .map_err(std::io::Error::other)?;
            self.pack.len += self.pending.len() as u64;
            self.pending.clear();
        }
        Ok(())
    }
}

impl std::io::Write for BlobSink<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.hasher.update(bytes);
        self.written += bytes.len() as u64;
        self.pending.extend_from_slice(bytes);
        if self.pending.len() >= Self::PIECE {
            self.pass_on()?;
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A set of changes that take effect together at [`commit`](Self::commit).
/// Dropping a batch discards it.
///
/// Within one batch the last write to a key wins, with one exception: a
/// key written through a [`sorted`](Self::sorted) writer and also through
/// [`put`](Self::put) or [`delete`](Self::delete) takes the latter,
/// whichever came first.  A table has at most one sorted writer between
/// one [`clear`](Self::clear) and the next.
pub struct Batch<'s> {
    store: &'s Store,
    /// The run file this batch is writing, once it has anything to write.
    writer: Option<RunWriter>,
    /// Unordered operations, by table id and key; `None` removes.
    buffered: BTreeMap<(u32, Vec<u8>), Option<Vec<u8>>>,
    tables: BTreeMap<String, u32>,
    next_table: u32,
    /// Ids of the tables given a sorted writer in this batch.
    sorted: BTreeSet<u32>,
    /// The greatest key written through to the run file for each table id.
    streamed: BTreeMap<u32, Vec<u8>>,
    cleared: bool,
    /// Blobs stored (`Some`) or removed (`None`) by this batch.
    blobs: BTreeMap<String, Option<BlobRef>>,
    /// The file holding the blobs this batch has stored.
    pack: Option<Pack>,
    /// That file's name once it is complete, until the batch is installed.
    pack_name: Option<String>,
    /// Set once the batch's files are part of the store's state.
    installed: bool,
}

impl<'s> Batch<'s> {
    /// The id `table`'s entries are stored under, giving it one if it is new.
    fn table_id(&mut self, table: &str) -> u32 {
        if let Some(&id) = self.tables.get(table) {
            return id;
        }
        let id = self.next_table;
        self.next_table += 1;
        self.tables.insert(table.to_owned(), id);
        id
    }

    fn writer(&mut self) -> Result<&mut RunWriter> {
        if self.writer.is_none() {
            let store = self.store;
            self.writer = Some(RunWriter::create(
                &*store.dir,
                store.take_file_number(),
                store.options.block_bytes,
                store.options.filter_bits_per_entry,
            )?);
        }
        self.writer
            .as_mut()
            .ok_or(Error::Usage("the batch has no run file"))
    }

    fn buffer(&mut self, table: &str, key: &[u8], value: Option<&[u8]>) -> Result<()> {
        check_name(table)?;
        check_key(key)?;
        let id = self.table_id(table);
        self.buffered
            .insert((id, key.to_vec()), value.map(<[u8]>::to_vec));
        Ok(())
    }

    /// Store `value` under `key` in `table`.  Held in memory until commit;
    /// meant for small or unordered writes.
    pub fn put(&mut self, table: &str, key: &[u8], value: &[u8]) -> Result<()> {
        self.buffer(table, key, Some(value))
    }

    /// Store `value` under `key` in `table`, as [`put`](Self::put) does,
    /// but without holding it in memory when `key` is greater than every
    /// key appended to `table` so far in this batch: such an entry goes to
    /// the store's files at once.  A table's entries supplied in ascending
    /// order therefore cost no memory, and any other order is still correct.
    pub fn append(&mut self, table: &str, key: &[u8], value: &[u8]) -> Result<()> {
        check_name(table)?;
        check_key(key)?;
        let id = self.table_id(table);
        let ascending = self
            .streamed
            .get(&id)
            .is_none_or(|last| key > last.as_slice());
        if !ascending
            || self.sorted.contains(&id)
            || self.buffered.contains_key(&(id, key.to_vec()))
        {
            self.buffered
                .insert((id, key.to_vec()), Some(value.to_vec()));
            return Ok(());
        }
        self.writer()?.add(STREAMED, id, key, OpRef::Put(value))?;
        self.streamed.insert(id, key.to_vec());
        Ok(())
    }

    /// Remove `key` from `table`.  Removing an absent key succeeds.
    pub fn delete(&mut self, table: &str, key: &[u8]) -> Result<()> {
        self.buffer(table, key, None)
    }

    /// Remove every entry of `table`, including those written earlier in
    /// this batch.
    pub fn clear(&mut self, table: &str) -> Result<()> {
        check_name(table)?;
        let Some(&old) = self.tables.get(table) else {
            return Ok(());
        };
        // Entries already written to the run file stay under the old id,
        // which nothing reads any more.
        self.buffered.retain(|(id, _), _| *id != old);
        self.tables.insert(table.to_owned(), self.next_table);
        self.next_table += 1;
        self.cleared = true;
        Ok(())
    }

    /// A writer for entries of `table` supplied in strictly ascending key
    /// order, which go to the store's files as they arrive.
    pub fn sorted(&mut self, table: &str) -> Result<SortedWriter<'_, 's>> {
        check_name(table)?;
        let table = self.table_id(table);
        if self.streamed.contains_key(&table) || !self.sorted.insert(table) {
            return Err(Error::Usage("a table has one sorted writer per batch"));
        }
        Ok(SortedWriter {
            batch: self,
            table,
            last: None,
        })
    }

    /// Store a blob of exactly `len` bytes called `name`, produced by
    /// `write`.
    pub fn put_blob(
        &mut self,
        name: &str,
        len: u64,
        write: &mut dyn FnMut(&mut dyn std::io::Write) -> std::io::Result<()>,
    ) -> Result<()> {
        check_name(name)?;
        if self.pack.is_none() {
            let number = self.store.take_file_number();
            self.pack = Some(Pack {
                number,
                file: self.store.dir.create(&blob_name(number))?,
                len: 0,
            });
        }
        let Some(pack) = self.pack.as_mut() else {
            return Err(Error::Usage("the batch has no blob file"));
        };
        let (number, offset) = (pack.number, pack.len);
        let mut sink = BlobSink {
            pack,
            pending: Vec::new(),
            written: 0,
            hasher: xxhash_rust::xxh64::Xxh64::new(0),
        };
        write(&mut sink)
            .and_then(|()| sink.pass_on())
            .map_err(Error::Io)?;
        if sink.written != len {
            return Err(Error::Usage("a blob must be exactly the length declared"));
        }
        let checksum = sink.hasher.digest();
        self.blobs.insert(
            name.to_owned(),
            Some(BlobRef {
                number,
                offset,
                len,
                checksum,
            }),
        );
        Ok(())
    }

    /// Remove the blob called `name`.  Removing an absent blob succeeds.
    pub fn remove_blob(&mut self, name: &str) -> Result<()> {
        check_name(name)?;
        self.blobs.insert(name.to_owned(), None);
        Ok(())
    }

    /// The blob called `name` as this batch would leave it.
    pub fn blob(&self, name: &str) -> Result<Option<Vec<u8>>> {
        match self.blobs.get(name) {
            Some(Some(blob)) => self.store.read_blob(*blob).map(Some),
            Some(None) => Ok(None),
            None => self.store.blob(name),
        }
    }

    /// Make every change in the batch durable and visible.  A batch with no
    /// changes writes nothing.
    ///
    /// On an error the open store still shows the state before the batch,
    /// but the batch may have reached the disk: a crash can leave either
    /// state behind.
    pub fn commit(mut self) -> Result<()> {
        let store = self.store;
        let mut writing = store.writing();

        let buffered = std::mem::take(&mut self.buffered);
        for ((table, key), value) in &buffered {
            let op = match value {
                Some(value) => OpRef::Put(value),
                None => OpRef::Delete,
            };
            self.writer()?.add(BUFFERED, *table, key, op)?;
        }
        drop(buffered);
        let run = match self.writer.take() {
            Some(writer) if writer.entries() > 0 => {
                let name = writer.name().to_owned();
                match writer.finish(&*store.dir) {
                    Ok(run) => Some(Arc::new(run)),
                    Err(e) => {
                        let _ = store.dir.remove(&name);
                        return Err(e);
                    }
                }
            }
            Some(writer) => {
                store.dir.remove(writer.name())?;
                None
            }
            None => None,
        };
        let stores_blob = self.blobs.values().any(Option::is_some);
        if let Some(mut pack) = self.pack.take() {
            let name = blob_name(pack.number);
            let synced = if stores_blob {
                pack.file.sync()
            } else {
                Ok(())
            };
            drop(pack.file);
            if let Err(e) = synced {
                let _ = store.dir.remove(&name);
                return Err(e);
            }
            if stores_blob {
                self.pack_name = Some(name);
            } else {
                store.dir.remove(&name)?;
            }
        }
        if run.is_none() && !self.cleared && self.blobs.is_empty() {
            return Ok(());
        }

        let version = store.version();
        let mut manifest = version.manifest.clone();
        manifest.tables = std::mem::take(&mut self.tables);
        manifest.next_table = self.next_table;
        let files_of = |manifest: &Manifest| -> BTreeSet<u64> {
            manifest.blobs.values().map(|b| b.number).collect()
        };
        let held_before = files_of(&manifest);
        for (name, change) in &self.blobs {
            match change {
                Some(blob) => manifest.blobs.insert(name.clone(), *blob),
                None => manifest.blobs.remove(name),
            };
        }
        // A blob file goes once no live blob is in it.
        let emptied: Vec<u64> = held_before
            .difference(&files_of(&manifest))
            .copied()
            .collect();
        let mut runs = Vec::with_capacity(version.runs.len() + 1);
        runs.extend(run.clone());
        runs.extend(version.runs.iter().cloned());
        drop(version);
        if let Err(e) = store.install(&mut writing, manifest, runs) {
            // The manifest may have reached the disk all the same, so the
            // files it names stay; whichever are left unnamed go at open.
            self.pack_name = None;
            return Err(e);
        }
        self.installed = true;

        // The commit is durable and visible: what follows only tidies up.
        // A failed merge is abandoned and owed again by the next commit, and
        // a file left behind is removed when the store next opens.
        for number in emptied {
            let _ = store.dir.remove(&blob_name(number));
        }
        let _ = store.merge_after_commit(&mut writing);
        Ok(())
    }
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        self.store.batch_open.store(false, Ordering::Release);
        if self.installed {
            return;
        }
        if let Some(writer) = self.writer.take() {
            let name = writer.name().to_owned();
            drop(writer);
            let _ = self.store.dir.remove(&name);
        }
        let pack = self.pack.take().map(|pack| blob_name(pack.number));
        if let Some(name) = pack.or_else(|| self.pack_name.take()) {
            let _ = self.store.dir.remove(&name);
        }
    }
}

/// Writes one table's entries in ascending key order; see [`Batch::sorted`].
pub struct SortedWriter<'b, 's> {
    batch: &'b mut Batch<'s>,
    table: u32,
    last: Option<Vec<u8>>,
}

impl SortedWriter<'_, '_> {
    /// Store `value` under `key`.  A key not greater than the previous one
    /// is an [`Error::Usage`](crate::Error::Usage).
    pub fn put(&mut self, key: &[u8], value: &[u8]) -> Result<()> {
        check_key(key)?;
        if self.last.as_deref().is_some_and(|last| key <= last) {
            return Err(Error::Usage(
                "keys must be given to a sorted writer in ascending order",
            ));
        }
        self.batch
            .writer()?
            .add(STREAMED, self.table, key, OpRef::Put(value))?;
        self.last = Some(key.to_vec());
        Ok(())
    }
}
