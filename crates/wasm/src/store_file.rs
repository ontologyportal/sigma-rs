//! The JS file behind [`Session::openStore`](crate::Session::open_store).
//!
//! The store needs a file it may read from any thread-safe context, and a JS
//! object is neither `Send` nor `Sync`.  Handles are therefore parked in a
//! thread-local table and the store holds only a slot number; every call
//! looks its handle up on the thread that registered it.

use std::cell::RefCell;
use std::io;

use sigmakee_rs_core::StoreFile;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(typescript_custom_section)]
const STORE_FILE_HANDLE: &str = r#"
/** A synchronous random-access file: an OPFS `FileSystemSyncAccessHandle`, or
 *  any object with the same five methods. */
export interface StoreFileHandle {
    getSize(): number;
    read(buffer: Uint8Array, options: { at: number }): number;
    write(buffer: Uint8Array, options: { at: number }): number;
    truncate(size: number): void;
    flush(): void;
}
"#;

#[wasm_bindgen]
extern "C" {
    /// A synchronous random-access JS file (see `StoreFileHandle`).
    #[wasm_bindgen(typescript_type = "StoreFileHandle")]
    pub type StoreFileHandle;

    #[wasm_bindgen(method, catch, js_name = getSize)]
    fn get_size(this: &StoreFileHandle) -> Result<f64, JsValue>;
    #[wasm_bindgen(method, catch)]
    fn read(this: &StoreFileHandle, buffer: &mut [u8], options: &JsValue) -> Result<f64, JsValue>;
    #[wasm_bindgen(method, catch)]
    fn write(this: &StoreFileHandle, buffer: &[u8], options: &JsValue) -> Result<f64, JsValue>;
    #[wasm_bindgen(method, catch)]
    fn truncate(this: &StoreFileHandle, size: f64) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    fn flush(this: &StoreFileHandle) -> Result<(), JsValue>;
}

/// A registered handle and the `{ at }` options object reused for its calls.
struct Slot {
    handle: StoreFileHandle,
    options: js_sys::Object,
}

thread_local! {
    static SLOTS: RefCell<Vec<Option<Slot>>> = const { RefCell::new(Vec::new()) };
}

fn js_error(e: JsValue) -> io::Error {
    io::Error::other(e.as_string().unwrap_or_else(|| format!("{e:?}")))
}

/// A [`StoreFile`] over a JS handle registered on this thread.
#[derive(Debug)]
pub(crate) struct JsStoreFile(usize);

impl JsStoreFile {
    /// Park `handle` and return the file that reaches it.  The slot is freed
    /// when the file is dropped; the handle itself is never closed here.
    pub(crate) fn register(handle: StoreFileHandle) -> Self {
        let slot = Slot {
            handle,
            options: js_sys::Object::new(),
        };
        SLOTS.with_borrow_mut(|slots| {
            let free = slots.iter().position(Option::is_none);
            let index = free.unwrap_or(slots.len());
            match free {
                Some(i) => slots[i] = Some(slot),
                None => slots.push(Some(slot)),
            }
            Self(index)
        })
    }

    fn with<T>(&self, call: impl FnOnce(&Slot) -> Result<T, JsValue>) -> io::Result<T> {
        SLOTS.with_borrow(|slots| match slots.get(self.0).and_then(Option::as_ref) {
            Some(slot) => call(slot).map_err(js_error),
            None => Err(io::Error::other(
                "the store file is only reachable from the thread that opened it",
            )),
        })
    }

    /// Run a positioned transfer and require it to move `len` bytes.
    fn at(
        &self,
        offset: u64,
        len: usize,
        transfer: impl FnOnce(&StoreFileHandle, &JsValue) -> Result<f64, JsValue>,
    ) -> io::Result<()> {
        let moved = self.with(|slot| {
            js_sys::Reflect::set(&slot.options, &"at".into(), &(offset as f64).into())?;
            transfer(&slot.handle, &slot.options)
        })?;
        if moved as usize == len {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("store file moved {moved} of {len} bytes at {offset}"),
            ))
        }
    }
}

impl Drop for JsStoreFile {
    fn drop(&mut self) {
        SLOTS.with_borrow_mut(|slots| {
            if let Some(slot) = slots.get_mut(self.0) {
                *slot = None;
            }
        });
    }
}

impl StoreFile for JsStoreFile {
    fn size(&self) -> io::Result<u64> {
        self.with(|slot| slot.handle.get_size()).map(|n| n as u64)
    }
    fn read(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
        let len = out.len();
        self.at(offset, len, |handle, options| handle.read(out, options))
    }
    fn write(&self, offset: u64, data: &[u8]) -> io::Result<()> {
        self.at(offset, data.len(), |handle, options| {
            handle.write(data, options)
        })
    }
    fn set_size(&self, len: u64) -> io::Result<()> {
        self.with(|slot| slot.handle.truncate(len as f64))
    }
    fn sync(&self) -> io::Result<()> {
        self.with(|slot| slot.handle.flush())
    }
}
