//! Experiment: how the key layout of the sentence store affects write and
//! read locality in LMDB.
//!
//! Every list in a KIF file (a root formula or a nested one) becomes one
//! sentence row, as in the sentence store.  The same rows are stored under
//! several layouts:
//!
//! - `Hash`: one table keyed by the 64-bit content hash (the store today);
//! - `Path`: one table keyed by the sentence's tokens in order,
//!   `(instance Rex Dog)` -> `instance, Rex, Dog`;
//! - `SeqPointer`: sentences keyed by arrival number, a `hash -> number`
//!   directory, and an index row per `(symbol, number)`;
//! - `SeqCopy`: as `SeqPointer`, with the sentence itself stored in the index
//!   row of every symbol but its head.
//!
//! The `Seq` layouts come in two forms: the index names a symbol by its
//! hash, or (`dense`) by a number handed out on first appearance, which
//! needs a `hash -> number` symbol dictionary.
//!
//! Run with
//! `KEY_LAYOUT_KIF=<file> cargo test -p sigmakee-rs-core --release --features persist --lib key_layout -- --ignored --nocapture`.
//! `KEY_LAYOUT_SYMBOLS` (comma separated) names the symbols whose
//! neighbourhoods are read back; `KEY_LAYOUT_BATCH` the formulas per commit.

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::time::Instant;

use super::LmdbEnv;
use crate::parse::ast::AstNode;

/// Longest token prefix kept in a `Path` key; LMDB keys are capped at 511
/// bytes.
const PATH_LIMIT: usize = 480;

fn hash_of(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// One sentence.
struct Row {
    hash: u64,
    /// The whole subtree's tokens in pre-order, each followed by a NUL.
    path: Vec<u8>,
    value: Vec<u8>,
    /// The commit this row first arrives in.
    batch: u32,
    /// The distinct symbols this row names directly, and whether each is
    /// its head.
    symbols: Vec<(u64, bool)>,
}

impl Row {
    fn names(&self, symbol: u64) -> Option<bool> {
        self.symbols
            .iter()
            .find(|(s, _)| *s == symbol)
            .map(|(_, head)| *head)
    }
}

fn token(node: &AstNode) -> Option<String> {
    match node {
        AstNode::Symbol { name, .. }
        | AstNode::Variable { name, .. }
        | AstNode::RowVariable { name, .. } => Some(name.clone()),
        AstNode::Str { value, .. } | AstNode::Number { value, .. } => Some(value.clone()),
        AstNode::Operator { op, .. } => Some(op.name().to_owned()),
        AstNode::List { .. } | AstNode::Annotated { .. } => None,
    }
}

#[derive(Default)]
struct Collector {
    rows: Vec<Row>,
    seen: HashSet<u64>,
    batch: u32,
}

impl Collector {
    /// Add `node` and every list nested in it, returning `node`'s pre-order
    /// token path.
    fn add(&mut self, node: &AstNode) -> Vec<u8> {
        let AstNode::List { elements, .. } = node.formula() else {
            let mut path = token(node).unwrap_or_default().into_bytes();
            path.push(0);
            return path;
        };
        let mut path = Vec::new();
        let mut value = Vec::new();
        let mut symbols: Vec<(u64, bool)> = Vec::new();
        for (i, element) in elements.iter().enumerate() {
            path.extend_from_slice(&self.add(element));
            match token(element) {
                Some(name) => {
                    value.extend_from_slice(name.as_bytes());
                    value.push(b' ');
                    let id = hash_of(name.as_bytes());
                    if matches!(element, AstNode::Symbol { .. })
                        && symbols.iter().all(|(s, _)| *s != id)
                    {
                        symbols.push((id, i == 0));
                    }
                }
                None => value.extend_from_slice(&[0u8; 8]),
            }
        }
        let hash = hash_of(&path);
        if self.seen.insert(hash) {
            self.rows.push(Row {
                hash,
                path: path.clone(),
                value,
                batch: self.batch,
                symbols,
            });
        }
        path
    }
}

struct Entry {
    key: Vec<u8>,
    value: Vec<u8>,
    batch: u32,
}

struct Table {
    name: &'static str,
    entries: Vec<Entry>,
}

#[derive(Clone, Copy, Debug)]
enum Layout {
    Hash,
    Path,
    SeqPointer { dense: bool },
    SeqCopy { dense: bool },
}

/// The symbol numbering a `dense` layout uses: each symbol's number and the
/// commit it first appears in, in order of first appearance.
struct Dictionary {
    number: HashMap<u64, (u64, u32)>,
}

impl Dictionary {
    fn new(rows: &[Row]) -> Self {
        let mut number = HashMap::new();
        for row in rows {
            for (symbol, _) in &row.symbols {
                let next = number.len() as u64;
                number.entry(*symbol).or_insert((next, row.batch));
            }
        }
        Self { number }
    }
}

const PRIMARY: usize = 0;
const INDEX: usize = 1;

impl Layout {
    fn path_key(row: &Row) -> Vec<u8> {
        let mut key = row.path.clone();
        key.truncate(PATH_LIMIT);
        key.extend_from_slice(&row.hash.to_be_bytes());
        key
    }

    fn dense(self) -> bool {
        matches!(
            self,
            Layout::SeqPointer { dense: true } | Layout::SeqCopy { dense: true }
        )
    }

    fn index_key(self, dictionary: &Dictionary, symbol: u64, seq: usize) -> Vec<u8> {
        let symbol = if self.dense() {
            dictionary.number[&symbol].0
        } else {
            symbol
        };
        let mut key = symbol.to_be_bytes().to_vec();
        key.extend_from_slice(&(seq as u64).to_be_bytes());
        key
    }

    fn tables(self, rows: &[Row], dictionary: &Dictionary) -> Vec<Table> {
        let single = |name, key: fn(&Row) -> Vec<u8>| {
            vec![Table {
                name,
                entries: rows
                    .iter()
                    .map(|r| Entry {
                        key: key(r),
                        value: r.value.clone(),
                        batch: r.batch,
                    })
                    .collect(),
            }]
        };
        let copies = match self {
            Layout::Hash => return single("sentences", |r| r.hash.to_be_bytes().to_vec()),
            Layout::Path => return single("sentences", Self::path_key),
            Layout::SeqPointer { .. } => false,
            Layout::SeqCopy { .. } => true,
        };
        let mut primary = Vec::with_capacity(rows.len());
        let mut directory = Vec::with_capacity(rows.len());
        let mut index = Vec::new();
        for (seq, row) in rows.iter().enumerate() {
            let seq_key = (seq as u64).to_be_bytes().to_vec();
            primary.push(Entry {
                key: seq_key.clone(),
                value: row.value.clone(),
                batch: row.batch,
            });
            directory.push(Entry {
                key: row.hash.to_be_bytes().to_vec(),
                value: seq_key,
                batch: row.batch,
            });
            for (symbol, head) in &row.symbols {
                index.push(Entry {
                    key: self.index_key(dictionary, *symbol, seq),
                    value: if copies && !head {
                        row.value.clone()
                    } else {
                        Vec::new()
                    },
                    batch: row.batch,
                });
            }
        }
        let mut tables = vec![
            Table {
                name: "sentences",
                entries: primary,
            },
            Table {
                name: "symbol index",
                entries: index,
            },
            Table {
                name: "hash directory",
                entries: directory,
            },
        ];
        if self.dense() {
            tables.push(Table {
                name: "symbol dictionary",
                entries: dictionary
                    .number
                    .iter()
                    .map(|(symbol, (number, batch))| Entry {
                        key: symbol.to_be_bytes().to_vec(),
                        value: number.to_be_bytes().to_vec(),
                        batch: *batch,
                    })
                    .collect(),
            });
        }
        tables
    }

    /// The `(table, key)` rows read to fetch every sentence naming `symbol`,
    /// given where those sentences are already known to be.
    fn read(self, rows: &[Row], dictionary: &Dictionary, symbol: u64) -> Vec<(usize, Vec<u8>)> {
        let mut keys = Vec::new();
        for (seq, row) in rows.iter().enumerate() {
            let Some(head) = row.names(symbol) else {
                continue;
            };
            match self {
                Layout::Hash => keys.push((PRIMARY, row.hash.to_be_bytes().to_vec())),
                Layout::Path => keys.push((PRIMARY, Self::path_key(row))),
                Layout::SeqPointer { .. } | Layout::SeqCopy { .. } => {
                    keys.push((INDEX, self.index_key(dictionary, symbol, seq)));
                    if head || matches!(self, Layout::SeqPointer { .. }) {
                        keys.push((PRIMARY, (seq as u64).to_be_bytes().to_vec()));
                    }
                }
            }
        }
        keys
    }
}

struct BuiltTable {
    name: &'static str,
    leaf_pages: usize,
    /// Mean distinct leaves a commit writes.
    written: usize,
    /// Key -> the leaf page it sits on (modelled from key order).
    leaf_of: HashMap<Vec<u8>, u32>,
}

struct Built {
    seconds: f64,
    file_mb: f64,
    tables: Vec<BuiltTable>,
}

fn build(run: usize, tables: &[Table], batches: u32) -> Built {
    let dir = std::env::temp_dir().join(format!("sigma-key-layout-{}-{run}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let env = LmdbEnv::open(&dir).expect("open");
    let dbs: Vec<_> = tables
        .iter()
        .map(|t| env.table(t.name).expect("table"))
        .collect();

    let mut by_batch: Vec<Vec<Vec<&Entry>>> = tables
        .iter()
        .map(|t| {
            let mut split = vec![Vec::new(); batches as usize];
            for entry in &t.entries {
                split[entry.batch as usize].push(entry);
            }
            for part in &mut split {
                part.sort_unstable_by(|a, b| a.key.cmp(&b.key));
            }
            split
        })
        .collect();

    let start = Instant::now();
    for batch in 0..batches as usize {
        let mut wtxn = env.write_txn().expect("wtxn");
        for (db, split) in dbs.iter().zip(&by_batch) {
            for entry in &split[batch] {
                if db.get(&wtxn, &entry.key).expect("probe").is_none() {
                    db.put(&mut wtxn, &entry.key, &entry.value).expect("put");
                }
            }
        }
        wtxn.commit().expect("commit");
    }
    let seconds = start.elapsed().as_secs_f64();

    let rtxn = env.read_txn().expect("rtxn");
    let mut built = Vec::new();
    for ((table, db), split) in tables.iter().zip(&dbs).zip(by_batch.drain(..)) {
        let stat = db.stat(&rtxn).expect("stat");
        let mut upto = Vec::with_capacity(table.entries.len());
        let mut total = 0u64;
        for entry in db.iter(&rtxn).expect("iter") {
            let (key, value) = entry.expect("row");
            total += (key.len() + value.len() + 8) as u64;
            upto.push((key.to_vec(), total));
        }
        let leaf_of: HashMap<Vec<u8>, u32> = upto
            .into_iter()
            .map(|(key, upto)| (key, ((upto - 1) * stat.leaf_pages as u64 / total) as u32))
            .collect();
        let written: usize = split
            .iter()
            .map(|part| {
                part.iter()
                    .map(|e| leaf_of[&e.key])
                    .collect::<HashSet<_>>()
                    .len()
            })
            .sum();
        built.push(BuiltTable {
            name: table.name,
            leaf_pages: stat.leaf_pages,
            written: written / batches as usize,
            leaf_of,
        });
    }
    let file_mb = std::fs::metadata(dir.join("data.mdb"))
        .map(|m| m.len() as f64 / 1e6)
        .unwrap_or(0.0);
    drop(rtxn);
    drop(env);
    let _ = std::fs::remove_dir_all(&dir);
    Built {
        seconds,
        file_mb,
        tables: built,
    }
}

/// Distinct leaves holding `keys`, and how many separate runs of adjacent
/// leaves they form (one run is one seek followed by a sequential read).
fn spread(built: &Built, keys: &[(usize, Vec<u8>)]) -> (usize, usize) {
    let leaves: BTreeSet<(usize, u32)> = keys
        .iter()
        .map(|(table, key)| (*table, built.tables[*table].leaf_of[key]))
        .collect();
    let mut runs = 0;
    let mut previous = None;
    for leaf in &leaves {
        if previous.is_none_or(|(t, p)| (t, p + 1) != *leaf) {
            runs += 1;
        }
        previous = Some(*leaf);
    }
    (leaves.len(), runs)
}

#[test]
#[ignore = "experiment: needs KEY_LAYOUT_KIF"]
fn key_layout_locality() {
    let Ok(file) = std::env::var("KEY_LAYOUT_KIF") else {
        return;
    };
    let symbols: Vec<String> = std::env::var("KEY_LAYOUT_SYMBOLS")
        .unwrap_or_else(|_| "A18A,Heliport,Netherlands,located".to_owned())
        .split(',')
        .map(str::to_owned)
        .collect();
    let per_batch: usize = std::env::var("KEY_LAYOUT_BATCH")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(50_000);

    let text = std::fs::read_to_string(&file).expect("read KIF");
    let doc = crate::parse::parse_document(
        file.as_str(),
        text.as_str(),
        crate::Parser::Kif { options: None },
    );
    let mut collector = Collector::default();
    let mut roots = 0usize;
    for item in &doc.ast {
        if let Some(stmt) = item.as_stmt() {
            collector.batch = (roots / per_batch) as u32;
            collector.add(stmt);
            roots += 1;
        }
    }
    let batches = collector.batch + 1;
    let rows = collector.rows;
    let dictionary = Dictionary::new(&rows);
    println!(
        "{roots} root formulas, {} rows, {} symbols, {batches} commits of {per_batch} formulas",
        rows.len(),
        dictionary.number.len()
    );

    for (run, layout) in [
        Layout::Hash,
        Layout::Path,
        Layout::SeqPointer { dense: false },
        Layout::SeqPointer { dense: true },
        Layout::SeqCopy { dense: false },
        Layout::SeqCopy { dense: true },
    ]
    .into_iter()
    .enumerate()
    {
        let tables = layout.tables(&rows, &dictionary);
        let built = build(run, &tables, batches);
        println!(
            "\n{layout:?}: load {:.1} s, file {:.0} MB",
            built.seconds, built.file_mb
        );
        let (mut pages, mut written) = (0, 0);
        for table in &built.tables {
            println!(
                "  {:<18} {:>6} leaves, {:>6} written per commit",
                table.name, table.leaf_pages, table.written
            );
            pages += table.leaf_pages;
            written += table.written;
        }
        println!(
            "  {:<18} {pages:>6} leaves, {written:>6} written per commit",
            "total"
        );
        for symbol in &symbols {
            let keys = layout.read(&rows, &dictionary, hash_of(symbol.as_bytes()));
            let (leaves, runs) = spread(&built, &keys);
            println!("  read {symbol}: {leaves} leaves in {runs} runs");
        }
    }
}
