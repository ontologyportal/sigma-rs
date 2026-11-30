//! Wall-clock comparison of this engine against LMDB on a workload
//! shaped like a knowledge-base load: one bulk save, eight incremental
//! saves, then lookups after a reopen.
//!
//!   cargo bench -p sigmakee-rs-lsm --bench workload
//!
//! `LSM_BENCH_FORMULAS` sets the size of the bulk save (default 100000);
//! each incremental save is an eighth of it.  The process exits non-zero if
//! this engine misses a target set against LMDB.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sigmakee_rs_lsm::{FsDir, Options, Store};

const INCREMENTS: u64 = 8;
const LOOKUPS: u64 = 20_000;

/// The tables one formula writes to: name, rows per formula, value bytes.
const TABLES: [(&str, u64, usize); 4] = [
    ("sentences", 2, 120),
    ("source", 1, 110),
    ("side", 3, 16),
    ("symbols", 1, 200),
];
const BLOB: &str = "residue";
const BLOB_BYTES_PER_FORMULA: u64 = 100;

fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn key(table: usize, row: u64) -> [u8; 8] {
    mix((table as u64) << 56 ^ row.wrapping_add(1)).to_be_bytes()
}

fn value(table: usize, row: u64, len: usize) -> Vec<u8> {
    let mut state = mix(row ^ (table as u64) << 48);
    (0..len)
        .map(|_| {
            state = mix(state);
            state as u8
        })
        .collect()
}

type Rows = Vec<([u8; 8], Vec<u8>)>;

/// One save: each table's new rows in ascending key order, and the blob
/// rewritten whole.
struct Save {
    tables: Vec<(&'static str, Rows)>,
    blob: Vec<u8>,
}

/// The save covering formulas `first..first + count`, with the blob sized
/// for every formula so far.
fn save(first: u64, count: u64) -> Save {
    let tables = TABLES
        .iter()
        .enumerate()
        .map(|(t, &(name, per_formula, len))| {
            let mut rows: Rows = (first * per_formula..(first + count) * per_formula)
                .map(|row| (key(t, row), value(t, row, len)))
                .collect();
            rows.sort_unstable_by_key(|row| row.0);
            (name, rows)
        })
        .collect();
    let blob = vec![0x5A; ((first + count) * BLOB_BYTES_PER_FORMULA) as usize];
    Save { tables, blob }
}

/// A store under test.
trait Engine {
    fn open(path: &Path) -> Self
    where
        Self: Sized;
    fn save(&mut self, save: &Save);
    fn get(&self, table: &str, key: &[u8]) -> Option<Vec<u8>>;
}

struct Lsm(Store);

impl Engine for Lsm {
    fn open(path: &Path) -> Self {
        let dir = FsDir::new(path).expect("open directory");
        Self(Store::open(Arc::new(dir), Options::default()).expect("open store"))
    }

    fn save(&mut self, save: &Save) {
        let mut batch = self.0.begin().expect("begin");
        for (table, rows) in &save.tables {
            let mut writer = batch.sorted(table).expect("sorted writer");
            for (key, value) in rows {
                writer.put(key, value).expect("put");
            }
        }
        batch
            .put_blob(BLOB, save.blob.len() as u64, &mut |sink| {
                sink.write_all(&save.blob)
            })
            .expect("blob");
        batch.commit().expect("commit");
    }

    fn get(&self, table: &str, key: &[u8]) -> Option<Vec<u8>> {
        self.0.get(table, key).expect("get")
    }
}

type LmdbTable = heed::Database<heed::types::Bytes, heed::types::Bytes>;

struct Lmdb(Option<heed::Env>);

impl Lmdb {
    fn env(&self) -> &heed::Env {
        self.0.as_ref().expect("environment is open")
    }
}

impl Engine for Lmdb {
    fn open(path: &Path) -> Self {
        std::fs::create_dir_all(path).expect("create directory");
        let mut options = heed::EnvOpenOptions::new();
        options.max_dbs(16).map_size(64 << 30);
        // SAFETY: this process opens the environment at `path` once at a
        // time (`Drop` waits for it to close), and only writes through heed.
        let env = unsafe {
            options.flags(heed::EnvFlags::WRITE_MAP);
            options.open(path)
        }
        .expect("open lmdb");
        Self(Some(env))
    }

    fn save(&mut self, save: &Save) {
        let env = self.env();
        let mut txn = env.write_txn().expect("begin");
        for (name, rows) in &save.tables {
            let table: LmdbTable = env.create_database(&mut txn, Some(name)).expect("table");
            for (key, value) in rows {
                table.put(&mut txn, key, value).expect("put");
            }
        }
        let blobs: LmdbTable = env.create_database(&mut txn, Some("blobs")).expect("table");
        blobs
            .put(&mut txn, BLOB.as_bytes(), &save.blob)
            .expect("blob");
        txn.commit().expect("commit");
    }

    fn get(&self, table: &str, key: &[u8]) -> Option<Vec<u8>> {
        let env = self.env();
        let txn = env.read_txn().expect("read");
        let table: LmdbTable = env.open_database(&txn, Some(table)).expect("table")?;
        table.get(&txn, key).expect("get").map(<[u8]>::to_vec)
    }
}

impl Drop for Lmdb {
    fn drop(&mut self) {
        if let Some(env) = self.0.take() {
            env.prepare_for_closing().wait();
        }
    }
}

/// Bytes the files under `path` occupy on disk.
fn disk_bytes(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .filter_map(|e| e.metadata().ok())
        .map(|m| {
            #[cfg(unix)]
            {
                std::os::unix::fs::MetadataExt::blocks(&m) * 512
            }
            #[cfg(not(unix))]
            {
                m.len()
            }
        })
        .sum()
}

#[derive(Debug, Clone, Default)]
struct Measured {
    bulk: Duration,
    increments: Vec<Duration>,
    reopen: Duration,
    hits: Duration,
    misses: Duration,
    disk: u64,
}

impl Measured {
    fn increments_total(&self) -> Duration {
        self.increments.iter().sum()
    }
    fn slowest_increment(&self) -> Duration {
        self.increments.iter().copied().max().unwrap_or_default()
    }
}

fn timed<R>(f: impl FnOnce() -> R) -> (R, Duration) {
    let start = Instant::now();
    let result = f();
    (result, start.elapsed())
}

fn run<E: Engine>(path: &Path, formulas: u64) -> Measured {
    let mut measured = Measured::default();
    let step = formulas / INCREMENTS;
    let mut engine = E::open(path);

    let bulk = save(0, formulas);
    measured.bulk = timed(|| engine.save(&bulk)).1;
    drop(bulk);
    for i in 0..INCREMENTS {
        let piece = save(formulas + i * step, step);
        measured.increments.push(timed(|| engine.save(&piece)).1);
    }
    let rows = (formulas + INCREMENTS * step) * TABLES[0].1;

    drop(engine);
    let (engine, reopen) = timed(|| E::open(path));
    measured.reopen = reopen;
    let stride = (rows / LOOKUPS).max(1);
    measured.hits = timed(|| {
        for i in 0..LOOKUPS {
            let found = engine.get(TABLES[0].0, &key(0, (i * stride) % rows));
            assert!(
                found.is_some_and(|v| v.len() == TABLES[0].2),
                "a stored row is found"
            );
        }
    })
    .1;
    measured.misses = timed(|| {
        for i in 0..LOOKUPS {
            assert!(
                engine.get(TABLES[0].0, &key(0, rows + 1 + i)).is_none(),
                "an absent row is absent"
            );
        }
    })
    .1;
    drop(engine);
    measured.disk = disk_bytes(path);
    measured
}

fn seconds(d: Duration) -> String {
    format!("{:.2} s", d.as_secs_f64())
}

fn micros_each(d: Duration) -> String {
    format!("{:.1} us", d.as_secs_f64() * 1e6 / LOOKUPS as f64)
}

fn row(name: &str, m: &Measured) {
    println!(
        "| {name} | {} | {} | {} | {} | {} | {} | {} | {} | {} MB |",
        seconds(m.bulk),
        seconds(m.increments[0]),
        seconds(m.increments[INCREMENTS as usize - 1]),
        seconds(m.slowest_increment()),
        seconds(m.increments_total()),
        seconds(m.reopen),
        micros_each(m.hits),
        micros_each(m.misses),
        m.disk >> 20,
    );
}

/// Run `E` in its own directory under `root`, or report why it could not.
fn attempt<E: Engine>(root: &Path, name: &str, formulas: u64) -> Option<Measured> {
    let path = root.join(name);
    let outcome = std::panic::catch_unwind(|| run::<E>(&path, formulas));
    match outcome {
        Ok(measured) => {
            row(name, &measured);
            let each: Vec<String> = measured
                .increments
                .iter()
                .map(|d| format!("{:.2}", d.as_secs_f64()))
                .collect();
            eprintln!("{name} increments (s): {}", each.join(" "));
            Some(measured)
        }
        Err(_) => {
            println!("| {name} | did not complete | | | | | | | | |");
            None
        }
    }
}

fn main() {
    let formulas: u64 = std::env::var("LSM_BENCH_FORMULAS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(100_000);
    let root: PathBuf =
        std::env::temp_dir().join(format!("sigmakee-lsm-bench-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("create benchmark directory");

    println!(
        "{formulas} formulas in the bulk save, then {INCREMENTS} saves of {} each\n",
        formulas / INCREMENTS
    );
    println!("| Engine | Bulk save | First increment | Last increment | Slowest increment | All increments | Reopen | Lookup, present | Lookup, absent | On disk |");
    println!("|---|---|---|---|---|---|---|---|---|---|");
    let lsm = attempt::<Lsm>(&root, "lsm", formulas);
    let lmdb = attempt::<Lmdb>(&root, "lmdb", formulas);
    let _ = std::fs::remove_dir_all(&root);

    let (Some(lsm), Some(lmdb)) = (lsm, lmdb) else {
        println!("\ntargets not evaluated: an engine did not complete");
        std::process::exit(1);
    };
    let half = INCREMENTS as usize / 2;
    let targets = [
        ("bulk save no slower than LMDB", lsm.bulk <= lmdb.bulk),
        (
            "all increments no slower than LMDB",
            lsm.increments_total() <= lmdb.increments_total(),
        ),
        (
            "second half of the increments within 1.5x of the first half",
            lsm.increments[half..].iter().sum::<Duration>()
                <= lsm.increments[..half].iter().sum::<Duration>().mul_f64(1.5),
        ),
        (
            "present lookups within 3x of LMDB",
            lsm.hits <= lmdb.hits.mul_f64(3.0),
        ),
        (
            "absent lookups no slower than LMDB",
            lsm.misses <= lmdb.misses,
        ),
        ("on disk no larger than LMDB", lsm.disk <= lmdb.disk),
    ];
    println!();
    for (what, met) in targets {
        println!("{} {what}", if met { "PASS" } else { "FAIL" });
    }
    if targets.iter().any(|(_, met)| !met) {
        std::process::exit(1);
    }
}
