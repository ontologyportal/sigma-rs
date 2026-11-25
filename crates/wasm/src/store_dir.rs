//! The JS directory behind [`Session::openStoreDir`](crate::Session::open_store_dir).
//!
//! The store needs a directory it may use from any thread-safe context, and
//! a JS object is neither `Send` nor `Sync`.  Directories are therefore
//! parked in a thread-local table and the store holds only a slot number;
//! every call looks its directory up on the thread that registered it.  The
//! directory hands out its files as numbers, so a file is just a slot and
//! an id.

use std::cell::RefCell;
use std::io;
use std::sync::Arc;

use sigmakee_rs_core::lsm::{AppendFile, Dir, Error, ReadFile, Result};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(typescript_custom_section)]
const STORE_DIR_HANDLE: &str = r#"
/** A synchronous flat directory of append-only files.  Files are named by
 *  short ASCII strings and referred to, once created or opened, by the
 *  number the directory returns.  Every method is synchronous and throws
 *  on failure. */
export interface StoreDirHandle {
    /** The names of every file present. */
    list(): string[];
    /** Start a new, empty file, replacing any file of that name. */
    create(name: string): number;
    /** Open an existing file for reading; throws if there is none. */
    open(name: string): number;
    /** Remove a file; removing an absent file succeeds. */
    remove(name: string): void;
    /** Add `bytes` to the end of a created file. */
    append(file: number, bytes: Uint8Array): void;
    /** Make everything appended to a file durable. */
    sync(file: number): void;
    /** A file's length in bytes. */
    size(file: number): number;
    /** Fill `buffer` from the bytes of a file starting at `at`. */
    read(file: number, buffer: Uint8Array, at: number): void;
    /** Release a number returned by `create` or `open`. */
    close(file: number): void;
    /** Make the names of the files created so far durable, so a crash
     *  cannot lose a file whose bytes were synced.  Optional: leave it out
     *  where a name is durable as soon as the file is created. */
    syncDir?(): void;
}
"#;

#[wasm_bindgen]
extern "C" {
    /// A synchronous JS directory (see `StoreDirHandle`).
    #[wasm_bindgen(typescript_type = "StoreDirHandle")]
    pub type StoreDirHandle;

    #[wasm_bindgen(method, catch)]
    fn list(this: &StoreDirHandle) -> std::result::Result<Vec<String>, JsValue>;
    #[wasm_bindgen(method, catch)]
    fn create(this: &StoreDirHandle, name: &str) -> std::result::Result<f64, JsValue>;
    #[wasm_bindgen(method, catch)]
    fn open(this: &StoreDirHandle, name: &str) -> std::result::Result<f64, JsValue>;
    #[wasm_bindgen(method, catch)]
    fn remove(this: &StoreDirHandle, name: &str) -> std::result::Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    fn append(this: &StoreDirHandle, file: f64, bytes: &[u8]) -> std::result::Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    fn sync(this: &StoreDirHandle, file: f64) -> std::result::Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    fn size(this: &StoreDirHandle, file: f64) -> std::result::Result<f64, JsValue>;
    #[wasm_bindgen(method, catch)]
    fn read(
        this: &StoreDirHandle,
        file: f64,
        buffer: &mut [u8],
        at: f64,
    ) -> std::result::Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    fn close(this: &StoreDirHandle, file: f64) -> std::result::Result<(), JsValue>;
    #[wasm_bindgen(method, catch, js_name = syncDir)]
    fn sync_dir(this: &StoreDirHandle) -> std::result::Result<(), JsValue>;
}

thread_local! {
    static DIRS: RefCell<Vec<Option<StoreDirHandle>>> = const { RefCell::new(Vec::new()) };
}

fn js_error(e: JsValue) -> Error {
    let message = e
        .as_string()
        .or_else(|| {
            e.dyn_ref::<js_sys::Error>()
                .map(|e| String::from(e.message()))
        })
        .unwrap_or_else(|| format!("{e:?}"));
    let kind = if message.contains("NotFound") {
        io::ErrorKind::NotFound
    } else {
        io::ErrorKind::Other
    };
    Error::Io(io::Error::new(kind, message))
}

/// Run `call` against the directory in `slot`.
fn with<T>(
    slot: usize,
    call: impl FnOnce(&StoreDirHandle) -> std::result::Result<T, JsValue>,
) -> Result<T> {
    DIRS.with_borrow(|dirs| match dirs.get(slot).and_then(Option::as_ref) {
        Some(dir) => call(dir).map_err(js_error),
        None => Err(Error::Io(io::Error::other(
            "the store directory is only reachable from the thread that opened it",
        ))),
    })
}

/// A [`Dir`] over a JS directory registered on this thread.
pub(crate) struct JsStoreDir(usize);

impl JsStoreDir {
    /// Park `handle` and return the directory that reaches it.  The slot is
    /// freed when the directory is dropped; the handle is never closed here.
    pub(crate) fn register(handle: StoreDirHandle) -> Self {
        DIRS.with_borrow_mut(|dirs| {
            let free = dirs.iter().position(Option::is_none);
            let index = free.unwrap_or(dirs.len());
            match free {
                Some(i) => dirs[i] = Some(handle),
                None => dirs.push(Some(handle)),
            }
            Self(index)
        })
    }
}

impl Drop for JsStoreDir {
    fn drop(&mut self) {
        DIRS.with_borrow_mut(|dirs| {
            if let Some(dir) = dirs.get_mut(self.0) {
                *dir = None;
            }
        });
    }
}

impl Dir for JsStoreDir {
    fn create(&self, name: &str) -> Result<Box<dyn AppendFile>> {
        let file = with(self.0, |dir| dir.create(name))?;
        Ok(Box::new(JsFile { dir: self.0, file }))
    }

    fn open(&self, name: &str) -> Result<Arc<dyn ReadFile>> {
        let file = with(self.0, |dir| dir.open(name))?;
        Ok(Arc::new(JsFile { dir: self.0, file }))
    }

    fn remove(&self, name: &str) -> Result<()> {
        with(self.0, |dir| dir.remove(name))
    }

    fn list(&self) -> Result<Vec<String>> {
        with(self.0, StoreDirHandle::list)
    }

    fn sync_dir(&self) -> Result<()> {
        with(self.0, |dir| {
            let syncs = js_sys::Reflect::get(dir, &JsValue::from_str("syncDir"))
                .is_ok_and(|method| method.is_function());
            if syncs {
                dir.sync_dir()
            } else {
                Ok(())
            }
        })
    }
}

/// One file of a registered directory.
struct JsFile {
    dir: usize,
    file: f64,
}

impl Drop for JsFile {
    fn drop(&mut self) {
        let _ = with(self.dir, |dir| dir.close(self.file));
    }
}

impl AppendFile for JsFile {
    fn append(&mut self, bytes: &[u8]) -> Result<()> {
        with(self.dir, |dir| dir.append(self.file, bytes))
    }

    fn sync(&mut self) -> Result<()> {
        with(self.dir, |dir| dir.sync(self.file))
    }
}

impl ReadFile for JsFile {
    fn len(&self) -> Result<u64> {
        with(self.dir, |dir| dir.size(self.file)).map(|n| n as u64)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        with(self.dir, |dir| dir.read(self.file, buf, offset as f64))
    }
}
