//! Run files: one immutable, sorted file of table entries.
//!
//! ```text
//! [data block, checksum] ... [index, checksum] [footer]
//! ```
//!
//! A data block holds entries of one table.  Blocks are in two sections:
//! the *streamed* section, written as a sorted writer supplied entries, and
//! the *buffered* section, written at commit from the batch's unordered
//! operations.  Within a section the blocks of one table cover disjoint,
//! ascending key ranges.  Where both sections hold a key, the buffered one
//! is the run's answer.
//!
//! The index has one row per block, carrying the block's table, key range,
//! location and filter.  The footer is fixed-size and locates the index.

use std::collections::BTreeSet;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::block::{BlockBuilder, BlockIter, Op, OpRef};
use crate::cache::ReadContext;
use crate::format::{checksum, corrupt, put_bytes, put_varint, Reader, FORMAT, MAGIC};
use crate::{filter, AppendFile, Dir, Error, ReadFile, Result};

/// Blocks written as a sorted writer supplied them.
pub(crate) const STREAMED: usize = 0;
/// Blocks written at commit from unordered operations.
pub(crate) const BUFFERED: usize = 1;

/// Bytes of checksum after every block and after the index.
const CHECKSUM_BYTES: usize = 8;
/// Index offset, index length, entry count, format, reserved, magic, checksum.
const FOOTER_BYTES: usize = 48;

/// The name of the run file numbered `number`.
pub(crate) fn run_name(number: u64) -> String {
    format!("run-{number}")
}

/// One block as the index describes it.
#[derive(Debug, Clone)]
struct BlockMeta {
    table: u32,
    first: Vec<u8>,
    last: Vec<u8>,
    offset: u64,
    /// Payload length, without the checksum.
    len: usize,
    filter: Vec<u8>,
}

impl BlockMeta {
    fn resident_bytes(&self) -> u64 {
        (std::mem::size_of::<Self>() + self.first.len() + self.last.len() + self.filter.len())
            as u64
    }
}

/// Writes a run file from start to end.
pub(crate) struct RunWriter {
    number: u64,
    name: String,
    file: Box<dyn AppendFile>,
    offset: u64,
    block: BlockBuilder,
    /// Section and table of the block being built.
    open: (usize, u32),
    sections: [Vec<BlockMeta>; 2],
    entries: u64,
    block_bytes: usize,
    filter_bits: u32,
}

impl RunWriter {
    /// Start the run file numbered `number` in `dir`.
    pub(crate) fn create(
        dir: &dyn Dir,
        number: u64,
        block_bytes: usize,
        filter_bits: u32,
    ) -> Result<Self> {
        let name = run_name(number);
        Ok(Self {
            number,
            file: dir.create(&name)?,
            name,
            offset: 0,
            block: BlockBuilder::default(),
            open: (STREAMED, 0),
            sections: [Vec::new(), Vec::new()],
            entries: 0,
            block_bytes: block_bytes.max(1),
            filter_bits,
        })
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn entries(&self) -> u64 {
        self.entries
    }

    /// Bytes appended to the file so far.
    pub(crate) fn written(&self) -> u64 {
        self.offset
    }

    /// Add an entry.  Within one section and table, keys must ascend; the
    /// entries of other tables and sections may come in between.
    pub(crate) fn add(
        &mut self,
        section: usize,
        table: u32,
        key: &[u8],
        op: OpRef<'_>,
    ) -> Result<()> {
        let size = key.len()
            + match op {
                OpRef::Put(value) => value.len(),
                OpRef::Delete => 0,
            };
        if !self.block.is_empty() && (self.open != (section, table) || size >= self.block_bytes) {
            self.end_block()?;
        }
        self.open = (section, table);
        self.block.add(key, op);
        self.entries += 1;
        if self.block.len() >= self.block_bytes {
            self.end_block()?;
        }
        Ok(())
    }

    /// Write out the block being built, if it holds anything.
    pub(crate) fn end_block(&mut self) -> Result<()> {
        if self.block.is_empty() {
            return Ok(());
        }
        let built = self.block.take();
        let mut bytes = built.payload;
        let len = bytes.len();
        let sum = checksum(&bytes);
        bytes.extend_from_slice(&sum.to_le_bytes());
        self.file.append(&bytes)?;
        self.sections[self.open.0].push(BlockMeta {
            table: self.open.1,
            first: built.first,
            last: built.last,
            offset: self.offset,
            len,
            filter: filter::build(&built.hashes, self.filter_bits),
        });
        self.offset += bytes.len() as u64;
        Ok(())
    }

    /// End the last block and return the bytes that complete the file: the
    /// index and the footer.  They are to be passed to
    /// [`append_tail`](Self::append_tail), in one piece or several.
    pub(crate) fn tail(&mut self) -> Result<Vec<u8>> {
        self.end_block()?;
        let mut out = Vec::new();
        for (section, blocks) in self.sections.iter().enumerate() {
            for block in blocks {
                out.push(section as u8);
                put_varint(&mut out, u64::from(block.table));
                put_bytes(&mut out, &block.first);
                put_bytes(&mut out, &block.last);
                put_varint(&mut out, block.offset);
                put_varint(&mut out, block.len as u64);
                put_bytes(&mut out, &block.filter);
            }
        }
        let index_len = out.len() as u64;
        let sum = checksum(&out);
        out.extend_from_slice(&sum.to_le_bytes());

        let footer_start = out.len();
        out.extend_from_slice(&self.offset.to_le_bytes());
        out.extend_from_slice(&index_len.to_le_bytes());
        out.extend_from_slice(&self.entries.to_le_bytes());
        out.extend_from_slice(&FORMAT.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&MAGIC.to_le_bytes());
        let sum = checksum(&out[footer_start..]);
        out.extend_from_slice(&sum.to_le_bytes());
        Ok(out)
    }

    /// Append part of the bytes [`tail`](Self::tail) returned.
    pub(crate) fn append_tail(&mut self, bytes: &[u8]) -> Result<()> {
        self.file.append(bytes)?;
        self.offset += bytes.len() as u64;
        Ok(())
    }

    /// Make the finished file durable and open it for reading.
    pub(crate) fn seal(mut self, dir: &dyn Dir) -> Result<Run> {
        self.file.sync()?;
        let mut sections = self.sections;
        for blocks in &mut sections {
            blocks.sort_by(|a, b| (a.table, &a.first).cmp(&(b.table, &b.first)));
        }
        Ok(Run::assemble(
            self.number,
            dir.open(&self.name)?,
            self.offset,
            self.entries,
            sections,
        ))
    }

    /// Complete the file in one go: [`tail`](Self::tail),
    /// [`append_tail`](Self::append_tail) and [`seal`](Self::seal).
    pub(crate) fn finish(mut self, dir: &dyn Dir) -> Result<Run> {
        let tail = self.tail()?;
        self.append_tail(&tail)?;
        self.seal(dir)
    }
}

/// A run file open for reading.
pub(crate) struct Run {
    pub(crate) number: u64,
    pub(crate) name: String,
    pub(crate) bytes: u64,
    pub(crate) entries: u64,
    /// Memory this run holds while open.
    pub(crate) resident: u64,
    file: Arc<dyn ReadFile>,
    /// Each section's blocks, ordered by table and then first key.
    sections: [Vec<BlockMeta>; 2],
}

impl Run {
    fn assemble(
        number: u64,
        file: Arc<dyn ReadFile>,
        bytes: u64,
        entries: u64,
        sections: [Vec<BlockMeta>; 2],
    ) -> Self {
        let resident = sections
            .iter()
            .flatten()
            .map(BlockMeta::resident_bytes)
            .sum();
        Self {
            number,
            name: run_name(number),
            bytes,
            entries,
            resident,
            file,
            sections,
        }
    }

    /// Open the run file numbered `number`, reading its footer and index.
    pub(crate) fn open(dir: &dyn Dir, number: u64) -> Result<Self> {
        let name = run_name(number);
        let bad = |detail: &str| corrupt(&name, detail);
        let file = dir.open(&name)?;
        let bytes = file.len()?;
        let footer_at = bytes
            .checked_sub(FOOTER_BYTES as u64)
            .ok_or_else(|| bad("too short"))?;
        let mut footer = [0u8; FOOTER_BYTES];
        file.read_at(footer_at, &mut footer)?;
        let (fields, sum) = footer.split_at(FOOTER_BYTES - CHECKSUM_BYTES);
        if checksum(fields).to_le_bytes() != sum {
            return Err(bad("footer checksum mismatch"));
        }
        let mut reader = Reader::new(fields);
        let (Some(index_at), Some(index_len), Some(entries), Some(format), Some(_), Some(magic)) = (
            reader.u64(),
            reader.u64(),
            reader.u64(),
            reader.u32(),
            reader.u32(),
            reader.u64(),
        ) else {
            return Err(bad("footer does not decode"));
        };
        if magic != MAGIC {
            return Err(bad("not a run file"));
        }
        if format != FORMAT {
            return Err(Error::Format {
                found: format,
                expected: FORMAT,
            });
        }
        if index_at
            .checked_add(index_len)
            .and_then(|end| end.checked_add(CHECKSUM_BYTES as u64))
            != Some(footer_at)
        {
            return Err(bad("index is not where the footer says"));
        }
        let index_len = usize::try_from(index_len).map_err(|_| bad("index too large"))?;
        let mut index = vec![0u8; index_len + CHECKSUM_BYTES];
        file.read_at(index_at, &mut index)?;
        let (index, sum) = index.split_at(index_len);
        if checksum(index).to_le_bytes() != sum {
            return Err(bad("index checksum mismatch"));
        }

        let mut sections: [Vec<BlockMeta>; 2] = [Vec::new(), Vec::new()];
        let mut reader = Reader::new(index);
        while !reader.is_empty() {
            let row = (|| {
                let section = usize::from(reader.u8()?);
                let table = u32::try_from(reader.varint()?).ok()?;
                let first = reader.bytes()?.to_vec();
                let last = reader.bytes()?.to_vec();
                let offset = reader.varint()?;
                let len = reader.len()?;
                let filter = reader.bytes()?.to_vec();
                let end = offset
                    .checked_add(len as u64)?
                    .checked_add(CHECKSUM_BYTES as u64)?;
                (section < 2 && end <= index_at).then_some((
                    section,
                    BlockMeta {
                        table,
                        first,
                        last,
                        offset,
                        len,
                        filter,
                    },
                ))
            })();
            let (section, block) = row.ok_or_else(|| bad("index does not decode"))?;
            sections[section].push(block);
        }
        for blocks in &mut sections {
            blocks.sort_by(|a, b| (a.table, &a.first).cmp(&(b.table, &b.first)));
        }
        Ok(Self::assemble(number, file, bytes, entries, sections))
    }

    /// The ids of the tables this run has entries for.
    pub(crate) fn tables(&self) -> BTreeSet<u32> {
        self.sections.iter().flatten().map(|b| b.table).collect()
    }

    /// The payload of `block`, from the cache or the file.
    fn load(&self, context: &ReadContext, block: &BlockMeta) -> Result<Arc<Vec<u8>>> {
        if let Some(cached) = context.cached(self.number, block.offset) {
            return Ok(cached);
        }
        let mut bytes = vec![0u8; block.len + CHECKSUM_BYTES];
        self.file.read_at(block.offset, &mut bytes)?;
        context.block_reads.fetch_add(1, Ordering::Relaxed);
        let sum = bytes.split_off(block.len);
        if checksum(&bytes).to_le_bytes() != sum[..] {
            return Err(corrupt(
                &self.name,
                format!("block at {} fails its checksum", block.offset),
            ));
        }
        let payload = Arc::new(bytes);
        context.keep(self.number, block.offset, &payload);
        Ok(payload)
    }

    fn undecodable(&self, block: &BlockMeta) -> Error {
        corrupt(
            &self.name,
            format!("block at {} does not decode", block.offset),
        )
    }

    /// The position in `section` of the first block of `table` whose last
    /// key is not below `key`.
    fn first_block_from(&self, section: usize, table: u32, key: &[u8]) -> usize {
        self.sections[section].partition_point(|b| (b.table, b.last.as_slice()) < (table, key))
    }

    /// What this run records for `key` in `table`, if anything.
    pub(crate) fn get(&self, context: &ReadContext, table: u32, key: &[u8]) -> Result<Option<Op>> {
        let hash = filter::hash(key);
        for section in [BUFFERED, STREAMED] {
            let position = self.first_block_from(section, table, key);
            let Some(block) = self.sections[section].get(position) else {
                continue;
            };
            if block.table != table || block.first.as_slice() > key {
                continue;
            }
            if !filter::may_hold(&block.filter, hash) {
                context.filter_skips.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            let mut entries = BlockIter::new(self.load(context, block)?);
            entries.seek(key).ok_or_else(|| self.undecodable(block))?;
            while entries.advance().ok_or_else(|| self.undecodable(block))? {
                match entries.key().cmp(key) {
                    std::cmp::Ordering::Less => {}
                    std::cmp::Ordering::Equal => return Ok(Some(entries.op().to_owned())),
                    std::cmp::Ordering::Greater => break,
                }
            }
        }
        Ok(None)
    }
}

/// Walks one table's entries in one section of a run, in key order.
pub(crate) struct Cursor<'a> {
    run: &'a Run,
    context: &'a ReadContext,
    section: usize,
    table: u32,
    /// The next block to open.
    next_block: usize,
    entries: Option<(BlockIter, usize)>,
    current: Option<(Vec<u8>, Op)>,
    /// The key the first block opened is to be entered at.
    enter_at: Option<Vec<u8>>,
}

impl<'a> Cursor<'a> {
    /// A cursor at the first entry of `table` whose key is at least `from`,
    /// or greater than it when `after` is set.
    pub(crate) fn seek(
        run: &'a Run,
        context: &'a ReadContext,
        section: usize,
        table: u32,
        from: &[u8],
        after: bool,
    ) -> Result<Self> {
        let mut cursor = Self {
            run,
            context,
            section,
            table,
            next_block: run.first_block_from(section, table, from),
            entries: None,
            current: None,
            enter_at: Some(from.to_vec()),
        };
        cursor.advance()?;
        while cursor
            .current
            .as_ref()
            .is_some_and(|(key, _)| key.as_slice() < from || (after && key.as_slice() == from))
        {
            cursor.advance()?;
        }
        Ok(cursor)
    }

    /// The entry the cursor is at.
    pub(crate) fn peek(&self) -> Option<(&[u8], &Op)> {
        self.current.as_ref().map(|(key, op)| (key.as_slice(), op))
    }

    /// Move to the next entry.
    pub(crate) fn advance(&mut self) -> Result<()> {
        loop {
            if let Some((entries, block)) = &mut self.entries {
                let block = &self.run.sections[self.section][*block];
                if entries
                    .advance()
                    .ok_or_else(|| self.run.undecodable(block))?
                {
                    self.current = Some((entries.key().to_vec(), entries.op().to_owned()));
                    return Ok(());
                }
                self.entries = None;
            }
            match self.run.sections[self.section].get(self.next_block) {
                Some(block) if block.table == self.table => {
                    let mut entries = BlockIter::new(self.run.load(self.context, block)?);
                    if let Some(from) = self.enter_at.take() {
                        entries
                            .seek(&from)
                            .ok_or_else(|| self.run.undecodable(block))?;
                    }
                    self.entries = Some((entries, self.next_block));
                    self.next_block += 1;
                }
                _ => {
                    self.current = None;
                    return Ok(());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemDir;

    fn key(n: u32) -> Vec<u8> {
        format!("key-{n:06}").into_bytes()
    }

    fn context() -> ReadContext {
        ReadContext::new(1 << 20, 256)
    }

    /// A run with tables 3 and 7 streamed, and a few buffered overrides.
    fn sample(dir: &MemDir) -> Run {
        let mut writer = RunWriter::create(dir, 1, 256, 10).unwrap();
        for n in 0..500 {
            writer
                .add(STREAMED, 3, &key(n), OpRef::Put(&n.to_le_bytes()))
                .unwrap();
        }
        for n in 0..100 {
            writer
                .add(STREAMED, 7, &key(n), OpRef::Put(b"seven"))
                .unwrap();
        }
        writer
            .add(BUFFERED, 3, &key(10), OpRef::Put(b"override"))
            .unwrap();
        writer.add(BUFFERED, 3, &key(20), OpRef::Delete).unwrap();
        writer
            .add(BUFFERED, 9, &key(1), OpRef::Put(&vec![1; 5000]))
            .unwrap();
        assert_eq!(writer.entries(), 603);
        writer.finish(dir).unwrap()
    }

    fn all(run: &Run, context: &ReadContext, section: usize, table: u32) -> Vec<(Vec<u8>, Op)> {
        let mut cursor = Cursor::seek(run, context, section, table, b"", false).unwrap();
        let mut out = Vec::new();
        while let Some((k, op)) = cursor.peek() {
            out.push((k.to_vec(), op.clone()));
            cursor.advance().unwrap();
        }
        out
    }

    #[test]
    fn a_run_answers_lookups_from_the_file_it_wrote_and_from_a_reopen() {
        let dir = MemDir::new();
        let written = sample(&dir);
        let reopened = Run::open(&dir, 1).unwrap();
        assert_eq!(reopened.bytes, dir.file_len("run-1").unwrap());
        assert_eq!((reopened.entries, written.entries), (603, 603));
        assert_eq!(reopened.tables(), BTreeSet::from([3, 7, 9]));
        let context = context();
        for run in [&written, &reopened] {
            assert_eq!(
                run.get(&context, 3, &key(5)).unwrap(),
                Some(Op::Put(5u32.to_le_bytes().to_vec()))
            );
            assert_eq!(
                run.get(&context, 3, &key(10)).unwrap(),
                Some(Op::Put(b"override".to_vec()))
            );
            assert_eq!(run.get(&context, 3, &key(20)).unwrap(), Some(Op::Delete));
            assert_eq!(
                run.get(&context, 7, &key(99)).unwrap(),
                Some(Op::Put(b"seven".to_vec()))
            );
            assert_eq!(run.get(&context, 7, &key(100)).unwrap(), None);
            assert_eq!(
                run.get(&context, 9, &key(1)).unwrap(),
                Some(Op::Put(vec![1; 5000]))
            );
            assert_eq!(run.get(&context, 4, &key(5)).unwrap(), None);
            assert_eq!(run.get(&context, 3, b"key-0000055").unwrap(), None);
        }
    }

    #[test]
    fn a_cursor_walks_one_table_of_one_section_in_order() {
        let dir = MemDir::new();
        let run = sample(&dir);
        let context = context();
        let streamed = all(&run, &context, STREAMED, 3);
        assert_eq!(streamed.len(), 500);
        assert!(streamed.windows(2).all(|w| w[0].0 < w[1].0));
        assert_eq!(all(&run, &context, STREAMED, 7).len(), 100);
        assert_eq!(all(&run, &context, BUFFERED, 3).len(), 2);
        assert!(all(&run, &context, STREAMED, 5).is_empty());

        let from = Cursor::seek(&run, &context, STREAMED, 3, &key(250), false).unwrap();
        assert_eq!(from.peek().map(|(k, _)| k.to_vec()), Some(key(250)));
        let after = Cursor::seek(&run, &context, STREAMED, 3, &key(250), true).unwrap();
        assert_eq!(after.peek().map(|(k, _)| k.to_vec()), Some(key(251)));
        let between = Cursor::seek(&run, &context, STREAMED, 3, b"key-0002505", false).unwrap();
        assert_eq!(between.peek().map(|(k, _)| k.to_vec()), Some(key(251)));
        let past = Cursor::seek(&run, &context, STREAMED, 3, b"zzz", false).unwrap();
        assert!(past.peek().is_none());
    }

    #[test]
    fn an_empty_run_is_a_valid_file() {
        let dir = MemDir::new();
        RunWriter::create(&dir, 4, 256, 10)
            .unwrap()
            .finish(&dir)
            .unwrap();
        let run = Run::open(&dir, 4).unwrap();
        assert_eq!(run.entries, 0);
        assert_eq!(run.get(&context(), 1, b"k").unwrap(), None);
    }

    #[test]
    fn a_tail_written_in_pieces_gives_the_same_file() {
        let whole = MemDir::new();
        sample(&whole);
        let pieces = MemDir::new();
        let mut writer = RunWriter::create(&pieces, 1, 256, 10).unwrap();
        for n in 0..500 {
            writer
                .add(STREAMED, 3, &key(n), OpRef::Put(&n.to_le_bytes()))
                .unwrap();
        }
        for n in 0..100 {
            writer
                .add(STREAMED, 7, &key(n), OpRef::Put(b"seven"))
                .unwrap();
        }
        writer
            .add(BUFFERED, 3, &key(10), OpRef::Put(b"override"))
            .unwrap();
        writer.add(BUFFERED, 3, &key(20), OpRef::Delete).unwrap();
        writer
            .add(BUFFERED, 9, &key(1), OpRef::Put(&vec![1; 5000]))
            .unwrap();
        let tail = writer.tail().unwrap();
        for piece in tail.chunks(7) {
            writer.append_tail(piece).unwrap();
        }
        writer.seal(&pieces).unwrap();
        assert_eq!(pieces.file_len("run-1"), whole.file_len("run-1"));
        assert_eq!(Run::open(&pieces, 1).unwrap().entries, 603);
    }

    #[test]
    fn opening_reads_only_the_footer_and_index() {
        let dir = MemDir::new();
        let mut writer = RunWriter::create(&dir, 1, 4096, 10).unwrap();
        for n in 0..20_000 {
            writer
                .add(STREAMED, 1, &key(n), OpRef::Put(&[0; 100]))
                .unwrap();
        }
        writer.finish(&dir).unwrap();
        let before = dir.io();
        let run = Run::open(&dir, 1).unwrap();
        let io = dir.io();
        assert_eq!(io.reads - before.reads, 2);
        assert!((io.bytes_read - before.bytes_read) * 20 < run.bytes);
        assert!(run.resident * 20 < run.bytes);
    }
}
