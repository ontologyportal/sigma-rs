# sigmakee-rs-lsm

An embedded, synchronous, single-writer log-structured key-value store.

It keeps keyed tables and named blobs in a directory of immutable files that
the caller supplies through the `Dir` trait, so the same engine runs over the
native file system and over a browser's origin-private file system. There are
no background threads: merging runs inline, or in bounded steps the host asks
for.

The crate does not depend on any other crate in this workspace.

The file layout is described in [FORMAT.md](FORMAT.md); the design, the
measurements and what is left are in [PLAN.md](PLAN.md).

```rust
use std::sync::Arc;
use sigmakee_rs_lsm::{FsDir, Options, Store};

let store = Store::open(Arc::new(FsDir::new("kb-store")?), Options::default())?;
let mut batch = store.begin()?;
batch.append("sentences", b"key", b"value")?;
batch.put_blob("symbols", 5, &mut |sink| sink.write_all(b"table"))?;
batch.commit()?;
assert_eq!(store.get("sentences", b"key")?.as_deref(), Some(&b"value"[..]));
# Ok::<(), sigmakee_rs_lsm::Error>(())
```
