//! Data blocks: entries of one table in ascending key order.
//!
//! An entry is the length of the key prefix it shares with the entry before
//! it, the length of the rest of the key, a flag saying whether the key is
//! stored or removed, the value's length (stored keys only), the rest of the
//! key and the value.
//!
//! Every [`RESTART_INTERVAL`]th entry is a restart point: it shares nothing
//! with the entry before it, so reading can begin there.  The block ends
//! with the offset of each restart point and their count, which lets a
//! lookup search the restart keys and decode only the entries after one.

use std::sync::Arc;

use crate::format::{put_varint, Reader};

const STORED: u8 = 0;
const REMOVED: u8 = 1;

/// Entries from one restart point to the next.
pub(crate) const RESTART_INTERVAL: usize = 16;

/// Bytes of one restart offset, and of the restart count.
const U32_BYTES: usize = 4;

/// What a run records for a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Op {
    Put(Vec<u8>),
    Delete,
}

/// A borrowed [`Op`].
#[derive(Debug, Clone, Copy)]
pub(crate) enum OpRef<'a> {
    Put(&'a [u8]),
    Delete,
}

impl OpRef<'_> {
    pub(crate) fn to_owned(self) -> Op {
        match self {
            Self::Put(value) => Op::Put(value.to_vec()),
            Self::Delete => Op::Delete,
        }
    }
}

impl Op {
    pub(crate) fn as_ref(&self) -> OpRef<'_> {
        match self {
            Self::Put(value) => OpRef::Put(value),
            Self::Delete => OpRef::Delete,
        }
    }
}

/// A finished block and what the index records about it.
pub(crate) struct Built {
    pub(crate) payload: Vec<u8>,
    pub(crate) first: Vec<u8>,
    pub(crate) last: Vec<u8>,
    pub(crate) hashes: Vec<u64>,
}

/// Accumulates entries into one block.
#[derive(Default)]
pub(crate) struct BlockBuilder {
    payload: Vec<u8>,
    first: Vec<u8>,
    last: Vec<u8>,
    hashes: Vec<u64>,
    restarts: Vec<u32>,
}

impl BlockBuilder {
    pub(crate) fn is_empty(&self) -> bool {
        self.hashes.is_empty()
    }

    /// The size the block would have if it were taken now.
    pub(crate) fn len(&self) -> usize {
        self.payload.len() + (self.restarts.len() + 1) * U32_BYTES
    }

    /// Add an entry whose key is greater than every key added so far.
    pub(crate) fn add(&mut self, key: &[u8], op: OpRef<'_>) {
        if self.is_empty() {
            self.first = key.to_vec();
        }
        let shared = if self.hashes.len().is_multiple_of(RESTART_INTERVAL) {
            self.restarts.push(self.payload.len() as u32);
            0
        } else {
            self.last
                .iter()
                .zip(key)
                .take_while(|(a, b)| a == b)
                .count()
        };
        put_varint(&mut self.payload, shared as u64);
        put_varint(&mut self.payload, (key.len() - shared) as u64);
        match op {
            OpRef::Put(value) => {
                self.payload.push(STORED);
                put_varint(&mut self.payload, value.len() as u64);
                self.payload.extend_from_slice(&key[shared..]);
                self.payload.extend_from_slice(value);
            }
            OpRef::Delete => {
                self.payload.push(REMOVED);
                self.payload.extend_from_slice(&key[shared..]);
            }
        }
        self.last.clear();
        self.last.extend_from_slice(key);
        self.hashes.push(crate::filter::hash(key));
    }

    /// The block built so far, leaving the builder empty.
    pub(crate) fn take(&mut self) -> Built {
        let built = std::mem::take(self);
        let mut payload = built.payload;
        for offset in &built.restarts {
            payload.extend_from_slice(&offset.to_le_bytes());
        }
        payload.extend_from_slice(&(built.restarts.len() as u32).to_le_bytes());
        Built {
            payload,
            first: built.first,
            last: built.last,
            hashes: built.hashes,
        }
    }
}

/// Walks the entries of a block in key order.
pub(crate) struct BlockIter {
    payload: Arc<Vec<u8>>,
    /// Where the entries end and the restart offsets begin; `None` if the
    /// block is too short to say.
    entries_end: Option<usize>,
    restarts: usize,
    position: usize,
    key: Vec<u8>,
    /// The current entry's value, as a range of `payload`; `None` if removed.
    value: Option<(usize, usize)>,
}

/// The fields of an entry that precede its key suffix.
struct Header {
    shared: usize,
    unshared: usize,
    value_len: Option<usize>,
    /// Bytes the header itself takes.
    len: usize,
}

impl BlockIter {
    pub(crate) fn new(payload: Arc<Vec<u8>>) -> Self {
        let trailer = (|| {
            let count_at = payload.len().checked_sub(U32_BYTES)?;
            let restarts = read_u32(&payload, count_at)?;
            let entries_end = count_at.checked_sub(restarts.checked_mul(U32_BYTES)?)?;
            (restarts > 0 || entries_end == 0).then_some((entries_end, restarts))
        })();
        Self {
            entries_end: trailer.map(|(end, _)| end),
            restarts: trailer.map_or(0, |(_, restarts)| restarts),
            payload,
            position: 0,
            key: Vec::new(),
            value: None,
        }
    }

    fn header(&self, position: usize) -> Option<Header> {
        let rest = self.payload.get(position..self.entries_end?)?;
        let mut reader = Reader::new(rest);
        let shared = reader.len()?;
        let unshared = reader.len()?;
        let value_len = match reader.u8()? {
            STORED => Some(reader.len()?),
            REMOVED => None,
            _ => return None,
        };
        Some(Header {
            shared,
            unshared,
            value_len,
            len: rest.len() - reader.remaining(),
        })
    }

    /// The whole key stored at restart point `index`.
    fn restart_key(&self, index: usize) -> Option<(usize, &[u8])> {
        let position = read_u32(&self.payload, self.entries_end? + index * U32_BYTES)?;
        let header = self.header(position)?;
        if header.shared != 0 {
            return None;
        }
        let start = position + header.len;
        let key = self
            .payload
            .get(start..start.checked_add(header.unshared)?)?;
        Some((position, key))
    }

    /// Place the walk so that the next [`advance`](Self::advance) yields the
    /// last restart entry whose key is not above `key`, or the first entry
    /// when there is none.  `None` if the block does not decode.
    pub(crate) fn seek(&mut self, key: &[u8]) -> Option<()> {
        self.entries_end?;
        let (mut low, mut high) = (0, self.restarts);
        let mut position = 0;
        while low < high {
            let middle = low + (high - low) / 2;
            let (at, restart) = self.restart_key(middle)?;
            if restart <= key {
                position = at;
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        self.position = position;
        self.key.clear();
        self.value = None;
        Some(())
    }

    /// Move to the next entry.  `Some(false)` at the end of the block,
    /// `None` if the block does not decode.
    pub(crate) fn advance(&mut self) -> Option<bool> {
        let end = self.entries_end?;
        if self.position == end {
            return Some(false);
        }
        let header = self.header(self.position)?;
        if header.shared > self.key.len() {
            return None;
        }
        let suffix = self.position + header.len;
        let value_start = suffix.checked_add(header.unshared)?;
        let next = value_start.checked_add(header.value_len.unwrap_or(0))?;
        if next > end {
            return None;
        }
        self.key.truncate(header.shared);
        self.key
            .extend_from_slice(&self.payload[suffix..value_start]);
        self.value = header.value_len.map(|_| (value_start, next));
        self.position = next;
        Some(true)
    }

    pub(crate) fn key(&self) -> &[u8] {
        &self.key
    }

    pub(crate) fn op(&self) -> OpRef<'_> {
        match self.value {
            Some((start, end)) => OpRef::Put(&self.payload[start..end]),
            None => OpRef::Delete,
        }
    }
}

fn read_u32(bytes: &[u8], at: usize) -> Option<usize> {
    let field = bytes.get(at..at.checked_add(U32_BYTES)?)?;
    Some(u32::from_le_bytes(field.try_into().ok()?) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(payload: Vec<u8>) -> Option<Vec<(Vec<u8>, Op)>> {
        let mut iter = BlockIter::new(Arc::new(payload));
        let mut out = Vec::new();
        while iter.advance()? {
            out.push((iter.key().to_vec(), iter.op().to_owned()));
        }
        Some(out)
    }

    fn sample() -> Vec<(Vec<u8>, Op)> {
        vec![
            (b"".to_vec(), Op::Put(b"empty key".to_vec())),
            (b"apple".to_vec(), Op::Put(Vec::new())),
            (b"applesauce".to_vec(), Op::Delete),
            (b"apply".to_vec(), Op::Put(vec![7; 5000])),
            (b"b".to_vec(), Op::Delete),
        ]
    }

    #[test]
    fn entries_round_trip_with_shared_prefixes() {
        let mut builder = BlockBuilder::default();
        for (key, op) in sample() {
            builder.add(&key, op.as_ref());
        }
        let built = builder.take();
        assert!(builder.is_empty());
        assert_eq!(
            (built.first.as_slice(), built.last.as_slice()),
            (&b""[..], &b"b"[..])
        );
        assert_eq!(built.hashes.len(), 5);
        assert!(built.payload.len() < 5000 + 60, "prefixes are shared");
        assert_eq!(decode(built.payload), Some(sample()));
    }

    /// `entries` closed as a block with one restart point at its start.
    fn closed(entries: &[u8]) -> Vec<u8> {
        let mut payload = entries.to_vec();
        payload.extend_from_slice(&0u32.to_le_bytes());
        payload.extend_from_slice(&1u32.to_le_bytes());
        payload
    }

    fn numbered(count: u32) -> Vec<(Vec<u8>, Op)> {
        (0..count)
            .map(|n| {
                let key = format!("key/{:05}", n * 2).into_bytes();
                let op = if n % 7 == 3 {
                    Op::Delete
                } else {
                    Op::Put(n.to_le_bytes().repeat(n as usize % 5))
                };
                (key, op)
            })
            .collect()
    }

    fn build(entries: &[(Vec<u8>, Op)]) -> Built {
        let mut builder = BlockBuilder::default();
        for (key, op) in entries {
            builder.add(key, op.as_ref());
        }
        builder.take()
    }

    /// The first entry at or after `key`, found by way of the restart points.
    fn sought(payload: &Arc<Vec<u8>>, key: &[u8]) -> Option<(Vec<u8>, Op)> {
        let mut iter = BlockIter::new(Arc::clone(payload));
        iter.seek(key).unwrap();
        while iter.advance().unwrap() {
            if iter.key() >= key {
                return Some((iter.key().to_vec(), iter.op().to_owned()));
            }
        }
        None
    }

    #[test]
    fn a_block_without_entries_has_none() {
        assert_eq!(decode(0u32.to_le_bytes().to_vec()), Some(Vec::new()));
        assert_eq!(decode(Vec::new()), None, "no restart count");
    }

    #[test]
    fn the_reported_length_is_the_length_of_the_block() {
        let mut builder = BlockBuilder::default();
        assert!(builder.is_empty());
        for (key, op) in numbered(40) {
            builder.add(&key, op.as_ref());
            let len = builder.len();
            let mut copy = BlockBuilder::default();
            std::mem::swap(&mut copy, &mut builder);
            let built = copy.take();
            assert_eq!(built.payload.len(), len);
            builder = BlockBuilder::default();
            for (key, op) in decode(built.payload).unwrap() {
                builder.add(&key, op.as_ref());
            }
        }
    }

    #[test]
    fn a_long_block_round_trips_across_restart_points() {
        for count in [1, RESTART_INTERVAL as u32, RESTART_INTERVAL as u32 + 1, 100] {
            let entries = numbered(count);
            assert_eq!(decode(build(&entries).payload), Some(entries));
        }
    }

    #[test]
    fn seeking_finds_every_key_and_every_gap() {
        for count in [1, 15, 16, 17, 32, 33, 100] {
            let entries = numbered(count);
            let payload = Arc::new(build(&entries).payload);
            for (index, (key, op)) in entries.iter().enumerate() {
                assert_eq!(sought(&payload, key), Some((key.clone(), op.clone())));
                let mut below = key.clone();
                *below.last_mut().unwrap() -= 1;
                assert_eq!(sought(&payload, &below).as_ref(), Some(&entries[index]));
                let mut above = key.clone();
                above.push(0);
                assert_eq!(sought(&payload, &above).as_ref(), entries.get(index + 1));
            }
            assert_eq!(sought(&payload, b"").as_ref(), entries.first());
            assert_eq!(sought(&payload, b"zzz"), None);
        }
    }

    #[test]
    fn seeking_decodes_no_more_than_one_restart_interval() {
        let entries = numbered(100);
        let payload = Arc::new(build(&entries).payload);
        for (key, _) in &entries {
            let mut iter = BlockIter::new(Arc::clone(&payload));
            iter.seek(key).unwrap();
            let mut steps = 0;
            while iter.advance().unwrap() {
                steps += 1;
                if iter.key() >= key.as_slice() {
                    break;
                }
            }
            assert!(steps <= RESTART_INTERVAL, "{steps} entries decoded");
        }
    }

    #[test]
    fn a_block_cut_short_does_not_decode() {
        let payload = build(&sample()).payload;
        for len in 0..payload.len() {
            let cut = decode(payload[..len].to_vec());
            assert!(cut.is_none_or(|entries| entries.len() < 5), "cut at {len}");
        }
        assert_eq!(
            decode(closed(&[9, 0, 0, 0])),
            None,
            "shares more than the previous key has"
        );
        assert_eq!(decode(closed(&[0, 1, 5, b'k'])), None, "unknown flag");
        assert_eq!(
            decode(closed(&[0, 1, 0, 9, b'k'])),
            None,
            "value runs into the restart offsets"
        );
    }

    #[test]
    fn restart_offsets_that_point_nowhere_do_not_decode() {
        let entries = numbered(40);
        let mut payload = build(&entries).payload;
        let len = payload.len();
        payload[len - 8..len - 4].copy_from_slice(&u32::MAX.to_le_bytes());
        let mut iter = BlockIter::new(Arc::new(payload.clone()));
        assert_eq!(iter.seek(b"key/99999"), None);
        payload[len - 4..].copy_from_slice(&u32::MAX.to_le_bytes());
        let mut iter = BlockIter::new(Arc::new(payload));
        assert_eq!(iter.seek(b"key/00000"), None);
        assert_eq!(iter.advance(), None);
    }
}
