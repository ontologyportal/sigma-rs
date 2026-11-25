# sigmakee-rs-lsm: design and implementation plan

Status: phases 0 to 8 are done and phase 10 is partly done. The engine is
built and tested, the core runs on it behind the `lsm-store` feature, and
the wasm package, the Node helper and the web app use it. Phase 9 (whether
native moves to it by default) is measured but not decided. See section 9
for results and section 10 for what is left.

## 1. Why this exists

The knowledge base keys its records by content hash. In a B-tree store
(LMDB natively, redb on wasm) that makes every new record a separate tree
operation on a different page. Two attempts to fix that inside the B-tree
(arrival-numbered rows, then a key index written in generations) removed the
scattered file calls but moved the cost into per-record tree work, and made
bulk loads about 35% slower.

A log-structured store turns one save into a sort and one sequential write,
a merge into a streaming read and one sequential write, and the removal of a
merged run into deleting a file. No off-the-shelf engine of that kind runs
in our wasm build (single-threaded, synchronous, caller-supplied storage).

## 2. Scope

In scope:

- Keyed tables: get, put, delete, clear a table, scan a table, scan a key
  prefix.
- Named blobs: whole values of any size, written and read as a stream.
- Atomic commits: a reader sees all of a commit or none of it, including
  after a crash.
- One writer at a time. Readers see the last committed state.
- Native (std files) and `wasm32-unknown-unknown` (caller-supplied files).
- No dependency on any other workspace crate.

Out of scope:

- Concurrent writers, snapshots older than the last commit, transactions
  spanning commits.
- A write-ahead log or a memtable. The caller already holds its changes in
  memory until it saves, and a save is one commit.
- Background threads.

## 3. What the caller needs (the integration target)

The engine must be able to sit behind `sigmakee-rs-core`'s two store traits
without the core's cache layer changing shape:

| Core operation | Engine operation |
|---|---|
| `get_record(table, key)` | point lookup |
| `scan_records(table)` | table scan |
| `scan_prefix(table, prefix)` | prefix scan |
| `put_record` / `delete_record` | batch put / delete |
| `clear_records(table)` | clear table |
| `put_with(key, len, writer)` / `get` / `remove` on the blob table | named blobs |
| `commit` | commit |

Facts about how the core writes, which the design relies on:

- Within one save, a table's puts arrive in ascending key order (the cache
  layer sorts them). Removals arrive unordered and are small.
- A key is never both put and removed in the same save.
- Whole-cache blobs arrive one at a time in no particular order, and some
  are tens of megabytes.
- A large file ingest can write well over a gigabyte in one save, so puts
  must go to disk as they arrive, not be buffered until commit.

## 4. Design

### 4.1 Storage abstraction

```rust
pub trait Dir: Send + Sync {
    fn create(&self, name: &str) -> Result<Box<dyn AppendFile>>;
    fn open(&self, name: &str) -> Result<Box<dyn ReadFile>>;
    fn remove(&self, name: &str) -> Result<()>;
    fn list(&self) -> Result<Vec<String>>;
}
pub trait AppendFile { fn append(&mut self, bytes: &[u8]) -> Result<()>; fn sync(&mut self) -> Result<()>; }
pub trait ReadFile: Send + Sync { fn len(&self) -> Result<u64>; fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()>; }
```

Implementations:

- `MemDir`: in memory, for tests, with fault injection (fail or truncate at
  the Nth write or sync).
- `FsDir`: `std::fs`, native only.
- OPFS: implemented by the wasm crate over a directory handle and
  synchronous access handles. Not part of this crate.

Files are written once from start to end and never modified. No rename is
required of the directory, because OPFS does not offer an atomic one on
every browser.

### 4.2 Files in a store

| File | Contents | Lifetime |
|---|---|---|
| `MANIFEST-A`, `MANIFEST-B` | The current state, in two alternating slots | Overwritten in turn |
| `run-<n>` | One sorted run of table entries | Until merged away |
| `blob-<n>` | One named blob | Until replaced or removed |

### 4.3 Manifest and commit

The manifest lists the live run files (newest first, with size and entry
count), the live blob files by name, the table name to table id map, the
next file number and a sequence number. It ends in a checksum.

Commit protocol:

1. Write every new run and blob file in full, then sync each.
2. Write the new manifest into the slot holding the older sequence number,
   then sync it.
3. Only then delete the files the new manifest no longer lists.

On open, the valid slot with the higher sequence number wins, and any file
in the directory that it does not list is deleted. A crash at any point
leaves either the old state or the new one.

### 4.4 Tables

All tables share one key space: an entry's full key is its table id
followed by the caller's key. A run file therefore holds every table's
changes from one commit, and the number of files is the number of runs,
not runs times tables.

Clearing a table gives its name a fresh table id in the manifest. Entries
under the old id become unreachable at once and are dropped the next time
their run is merged.

### 4.5 Run file format

```
[data blocks ...][index][filters][footer]
```

- **Data block:** entries of one table in ascending key order. Each entry
  is the length of the key prefix shared with the previous entry, the rest
  of the key, a put-or-removed flag and the value. Target size 16 KiB. A
  value larger than a block is a block of its own. Every block ends in a
  checksum.
- **Index:** one row per data block: table id, first and last key, offset,
  length, and whether the block belongs to the streamed part or the
  buffered part (see 4.6). Held in memory while the run is open.
- **Filters:** one Bloom filter per data block, about 10 bits per entry,
  sized when the block closes, so no list of all keys is ever held. Held
  in memory.
- **Footer:** fixed size. Locations of the index and filters, entry count,
  format version, magic number, checksum.

Compression is left out of the first version and measured later.

### 4.6 Write path

```rust
let mut batch = store.begin()?;
let mut table = batch.sorted("sentences")?;   // ascending keys, streamed
table.put(key, value)?;
batch.put("sessions", key, value)?;           // any order, buffered
batch.delete("sentences", key)?;              // any order, buffered
batch.clear("occurrences")?;
batch.put_blob("residue", len, |sink| ...)?;  // streamed to its own file
batch.commit()?;                              // dropping a batch aborts it
```

- **Streamed puts** go straight into data blocks as they arrive. An
  out-of-order key is an error.
- **Buffered operations** are held in a sorted map and written as extra
  data blocks at commit. They are meant for small unordered writes:
  removals and minor tables.
- If one commit both streams and buffers the same key, the buffered
  operation wins. The core never does this; the rule exists so the result
  is defined.
- **Blobs** are written directly to their own file. The manifest swaps the
  name to the new file at commit and the old file is deleted afterwards.
  They never pass through runs, so a 60 MB blob rewritten on every save is
  not copied again by merges.

Memory during a commit is the buffered operations, one index row and one
filter per block written, and one block being filled.

### 4.7 Read path

- **Point lookup:** for each run, newest first: find the candidate block in
  the index (buffered part first), check its filter, read the block through
  the block cache, search it. The first run that holds the key answers,
  whether with a value or a removal.
- **Scans:** a merge over all runs in key order. For equal keys the newest
  run wins, and removed keys are skipped.
- **Block cache:** bounded by bytes, least recently used first out. Values
  with a block of their own bypass it.
- **Blobs:** read from their file, whole or in a range.

Readers hold the list of open runs behind an `Arc`; a commit swaps it.

### 4.8 Merging

Runs are merged when several of similar size have accumulated (four by
default), and always if the run count exceeds a cap. A merge streams the
chosen runs through the scan merge into one new run, then commits a
manifest that lists the new file in their place.

- Removal markers are dropped only when the merge includes the oldest run.
- Entries under a cleared table's old id are always dropped.
- Large values are copied block to block without decoding.

There are two ways to run it:

- `commit` merges inline when the policy says so.
- `Store::maintain(budget)` does a bounded amount of merge work and
  returns, so a host can call it when idle and keep saves short.

### 4.9 Integrity and errors

- Every block, the footer and the manifest carry an xxHash64 checksum.
  A mismatch is an error naming the file, never a panic.
- The manifest records a format version; a mismatch is a distinct error so
  the caller can rebuild.
- One `Error` enum: I/O, corruption, wrong usage. No `unwrap` outside
  tests. `#![forbid(unsafe_code)]`.

### 4.10 Resident memory

While a store is open it holds the index and filters of every run. A rough
estimate for the airports KB (about 8 million entries, 2.5 GB of data): one
index row per 16 KiB block is about 150,000 rows, a few megabytes, and
filters at 10 bits per entry are about 10 MB. This is an estimate; phase 7
measures it, and a two-level index or lazily loaded filters are the
fallbacks if it is too high.

## 5. Crate layout

| Module | Contents |
|---|---|
| `error` | `Error`, `Result` |
| `dir` | `Dir`, `AppendFile`, `ReadFile`, `MemDir`, `FsDir` |
| `format` | varints, checksums, footer, file naming |
| `block` | data block builder and reader |
| `filter` | Bloom filter |
| `run` | run file writer, reader and iterator |
| `manifest` | manifest encoding, the two slots, recovery |
| `batch` | `Batch`, `SortedWriter`, blob writer |
| `merge` | merge over several runs |
| `compact` | merge policy and execution, `maintain` |
| `cache` | block cache |
| `store` | `Store`, `Options`, `Stats` |

One dependency: `xxhash-rust`.

## 6. Build order

Each phase ends with its tests passing, clippy clean, and a check that the
crate still builds for `wasm32-unknown-unknown`.

| Phase | Work | Tests that close it |
|---|---|---|
| 0 | Branch, crate skeleton, workspace member (done) | Builds natively and for wasm |
| 0b | Public API as stubs; tests in `tests/` (behaviour, model, crash, corruption, merge, I/O cost); `benches/workload.rs` with redb and LMDB baselines (done) | Tests compile and fail as unimplemented; baselines run |
| 1 | `error`, `dir` with `MemDir` and `FsDir`, `format`, `block`, `filter` | Round trips, including empty and oversized values; filter false-positive rate |
| 2 | `run`: streamed blocks, buffered blocks, index, filters, footer, lookup, iteration | Write then read back random tables; corrupt each byte region and expect an error |
| 3 | `manifest`, `Store::open`, `Batch` with commit and abort, blobs, table ids, cleanup of unlisted files | Crash test: fail at every write and sync boundary, reopen, expect exactly the old or the new state |
| 4 | Reads across runs: lookup, table scan, prefix scan, removals, clear | Random operations checked against an in-memory map, across reopens |
| 5 | Merging: policy, inline merge, `maintain`, dropping removals and cleared tables | The same random checks with merges forced; crash tests during a merge |
| 6 | Block cache, `Options`, `Stats` (bytes written, files, blocks read, resident bytes) | Cache bound respected; statistics match a known workload |
| 7 | Benchmark in this crate against redb and LMDB on an airports-shaped workload: one bulk load, eight incremental saves, random lookups, reopen | Decision gate, see section 7 |
| 8 | Core integration behind a feature: an adapter for the two store traits, the cache layer back on content-hash keys for this store, OPFS `Dir` in the wasm crate, node helper, web backup and restore | Core test suite on the new store; the three-platform profile script |
| 9 | Decide whether native moves to this engine as well | Profile numbers for native against LMDB |
| 10 | Hardening: fuzz the run and manifest decoders, written format description, compression experiment | Fuzz runs clean; compression kept only if it pays |

Phases 1 to 7 touch only this crate. Phase 8 is the first change to any
other crate.

## 7. Decision gate after phase 7

The engine goes forward to integration only if, on the benchmark:

- a bulk load is faster than redb's and no slower than LMDB's;
- the eighth incremental save takes about as long as the first, including
  merges averaged over the eight;
- random lookups after reopen are within a small factor of redb's;
- resident memory after reopen is below what the B-tree stores need for
  their page caches on the same data.

If it fails the first two, the work stops here and the current stores stay.

## 8. Open questions

1. **A store becomes a directory, not one file.** The web app's backup and
   restore and the node helper assume one file. Export can still be one
   stream (the listed files concatenated with a small table of contents),
   but the interfaces change.
2. **OPFS handle behaviour.** Each open file holds an exclusive lock, so a
   second tab cannot open the same store, which is already true today. The
   number of handles open at once (one per run, plus blobs read on demand)
   needs checking against browser limits.
3. **Inline merges or idle-time merges in the web app.** `maintain` makes
   the second possible; which the app uses is a product choice.
4. **The uncommitted B-tree layout work** (numbered rows and the generation
   index) is superseded if this engine is adopted. Until the gate in
   section 7 it stays as it is, uncommitted.
5. **Native.** Whether to replace LMDB is deferred to phase 9 and decided
   on measurements.

## 9. Results

Engine benchmark (`cargo bench -p sigmakee-rs-lsm --bench workload`, native,
600,000 formulas, one run):

| Engine | Bulk save | Eight increments | Slowest increment | Lookup, present | Lookup, absent | On disk |
|---|---|---|---|---|---|---|
| this engine | 0.42 s | 1.29 s | 0.38 s | 3.3 us | 0.5 us | 892 MB |
| redb | 2.15 s | 20.71 s | 3.78 s | 1.5 us | 1.2 us | 2,304 MB |
| LMDB | 0.91 s | 2.75 s | 0.42 s | 1.2 us | 0.9 us | 3,365 MB |

Every target in section 7 passes.

Whole knowledge base, Chromium, the eighth of eight 7.9 MB pieces added to a
SUMO store (`scripts/profile-store.mjs`, single-file store -> this engine):

| | Before | After |
|---|---|---|
| Total time | 10.3 s | 3.5 s |
| Save | 6.5 s | 1.0 s |
| Peak wasm memory | 1,155 MB | 784 MB |
| Store size | 3,623 MB | 917 MB |
| File calls | 1,661,000 | 30,000 |

A 63 MB file into an empty store went from 27.2 s to 18.4 s. Native on this
engine is level with or faster than LMDB in time, uses 5 to 8% more peak
memory, and keeps a store about a quarter the size after the eight pieces.

## 10. Departures from the plan, and what is left

Departures:

- Blobs stored by one commit share one file instead of having one each, so
  a browser needs a handful of open files, not one per cache.
- `Batch::append` was added: a put that streams when keys ascend and is
  buffered otherwise. The core's caches use it, since they write each table
  in sorted order but in more than one pass.
- A `clear` may follow writes to its table in the same batch; it discards
  them.
- `Store::compact` asks for a full merge. Policy merges alone never rewrite
  a lone large run, so they do not reclaim the space of removed entries.
- In the browser the engine's files live in a pool of pre-opened OPFS files
  (`packages/sigmakee/src/opfs.mjs`), because OPFS can only create a file or
  open a synchronous handle asynchronously.

Left to do:

- Phase 9 is decided: LMDB stays the native default, because it reads
  faster (`man` on SUMO plus airports: 0.8 s against 1.05 s, and 5.4 s
  against 7.4 s for a symbol with 1.6 million references). This engine is
  the store for wasm. A CLI built with `--features lsm-store` uses it when
  `SIGMAKEE_STORE=lsm` is set, for comparison.
- Phase 10: the compression experiment is not done. Fuzzing is covered by
  byte-flip, truncation and random-damage tests, not by a coverage-guided
  fuzzer.
- The web app merges inline during a save; it does not yet call
  `Store::maintain` when idle, and the core does not expose it.
- Lookups of present keys are still about twice as slow as LMDB's (2.5 us
  against 1.2 us at 600,000 formulas). Blocks have restart points since
  format revision 2, which took a lookup from 3.3 us to 2.5 us; what is left
  is the cost of reading a block: the file read, the checksum and the copy
  into the cache. Memory-mapped reads on native would address that.
