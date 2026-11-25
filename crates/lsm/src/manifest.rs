//! The manifest: which files make up the store.
//!
//! It is kept in two slots written alternately.  A commit writes the slot
//! holding the older state and syncs it; until that sync the other slot is
//! intact, so an interrupted commit leaves the previous state in force.

use std::collections::BTreeMap;

use crate::format::{checksum, corrupt, put_bytes, put_varint, Reader, FORMAT, MAGIC};
use crate::{Dir, Error, Result};

/// The two manifest slots.
pub(crate) const SLOTS: [&str; 2] = ["MANIFEST-A", "MANIFEST-B"];

/// The name of the blob file numbered `number`.  One file holds every blob
/// stored by one commit.
pub(crate) fn blob_name(number: u64) -> String {
    format!("blob-{number}")
}

/// A live run file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RunRef {
    pub(crate) number: u64,
    pub(crate) bytes: u64,
}

/// A live blob: a stretch of a blob file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BlobRef {
    pub(crate) number: u64,
    pub(crate) offset: u64,
    pub(crate) len: u64,
    pub(crate) checksum: u64,
}

/// One state of the store.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Manifest {
    /// Counts commits; the slot with the higher one is current.
    pub(crate) sequence: u64,
    /// No live file has this number or a higher one.
    pub(crate) next_file: u64,
    pub(crate) next_table: u32,
    /// Table name to the id its entries are stored under.
    pub(crate) tables: BTreeMap<String, u32>,
    /// Newest first.
    pub(crate) runs: Vec<RunRef>,
    pub(crate) blobs: BTreeMap<String, BlobRef>,
}

impl Manifest {
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&MAGIC.to_le_bytes());
        out.extend_from_slice(&FORMAT.to_le_bytes());
        put_varint(&mut out, self.sequence);
        put_varint(&mut out, self.next_file);
        put_varint(&mut out, u64::from(self.next_table));
        put_varint(&mut out, self.tables.len() as u64);
        for (name, id) in &self.tables {
            put_bytes(&mut out, name.as_bytes());
            put_varint(&mut out, u64::from(*id));
        }
        put_varint(&mut out, self.runs.len() as u64);
        for run in &self.runs {
            put_varint(&mut out, run.number);
            put_varint(&mut out, run.bytes);
        }
        put_varint(&mut out, self.blobs.len() as u64);
        for (name, blob) in &self.blobs {
            put_bytes(&mut out, name.as_bytes());
            put_varint(&mut out, blob.number);
            put_varint(&mut out, blob.offset);
            put_varint(&mut out, blob.len);
            out.extend_from_slice(&blob.checksum.to_le_bytes());
        }
        let sum = checksum(&out);
        out.extend_from_slice(&sum.to_le_bytes());
        out
    }

    /// Decode the contents of the slot called `slot`.
    pub(crate) fn decode(slot: &str, bytes: &[u8]) -> Result<Self> {
        let bad = |detail: &str| corrupt(slot, detail);
        let (body, sum) = bytes
            .len()
            .checked_sub(8)
            .and_then(|at| bytes.split_at_checked(at))
            .ok_or_else(|| bad("too short"))?;
        if checksum(body).to_le_bytes() != sum {
            return Err(bad("checksum mismatch"));
        }
        let mut reader = Reader::new(body);
        if reader.u64() != Some(MAGIC) {
            return Err(bad("not a manifest"));
        }
        let format = reader.u32().ok_or_else(|| bad("no format revision"))?;
        if format != FORMAT {
            return Err(Error::Format {
                found: format,
                expected: FORMAT,
            });
        }
        let name = |reader: &mut Reader<'_>| String::from_utf8(reader.bytes()?.to_vec()).ok();
        let decoded = (|| {
            let mut manifest = Manifest {
                sequence: reader.varint()?,
                next_file: reader.varint()?,
                next_table: u32::try_from(reader.varint()?).ok()?,
                ..Manifest::default()
            };
            for _ in 0..reader.len()? {
                let table = name(&mut reader)?;
                manifest
                    .tables
                    .insert(table, u32::try_from(reader.varint()?).ok()?);
            }
            for _ in 0..reader.len()? {
                manifest.runs.push(RunRef {
                    number: reader.varint()?,
                    bytes: reader.varint()?,
                });
            }
            for _ in 0..reader.len()? {
                let blob = name(&mut reader)?;
                manifest.blobs.insert(
                    blob,
                    BlobRef {
                        number: reader.varint()?,
                        offset: reader.varint()?,
                        len: reader.varint()?,
                        checksum: reader.u64()?,
                    },
                );
            }
            reader.is_empty().then_some(manifest)
        })();
        decoded.ok_or_else(|| bad("does not decode"))
    }

    /// Write this state into slot `slot` of `dir` and make it durable.
    pub(crate) fn write(&self, dir: &dyn Dir, slot: usize) -> Result<()> {
        let mut file = dir.create(SLOTS[slot])?;
        file.append(&self.encode())?;
        file.sync()
    }
}

/// What the manifest slots of a directory hold.
pub(crate) enum Found {
    /// The current state and the slot it is in.
    Current(Manifest, usize),
    /// No slot holds a state.  `format` is set if one was written by
    /// another revision of the format.
    Nothing { format: Option<Error> },
}

/// Read both slots of `dir` and pick the current state.
pub(crate) fn read(dir: &dyn Dir) -> Result<Found> {
    let mut best: Option<(Manifest, usize)> = None;
    let mut format = None;
    for (slot, name) in SLOTS.iter().enumerate() {
        let file = match dir.open(name) {
            Ok(file) => file,
            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        let len = usize::try_from(file.len()?).map_err(|_| corrupt(name, "too large"))?;
        let mut bytes = vec![0u8; len];
        file.read_at(0, &mut bytes)?;
        match Manifest::decode(name, &bytes) {
            Ok(manifest) => {
                if best
                    .as_ref()
                    .is_none_or(|(held, _)| manifest.sequence > held.sequence)
                {
                    best = Some((manifest, slot));
                }
            }
            Err(e @ Error::Format { .. }) => format = Some(e),
            Err(_) => {}
        }
    }
    Ok(match best {
        Some((manifest, slot)) => Found::Current(manifest, slot),
        None => Found::Nothing { format },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemDir;

    fn sample(sequence: u64) -> Manifest {
        Manifest {
            sequence,
            next_file: 12,
            next_table: 4,
            tables: BTreeMap::from([("sentences".to_owned(), 1), ("symbols".to_owned(), 3)]),
            runs: vec![
                RunRef {
                    number: 9,
                    bytes: 1000,
                },
                RunRef {
                    number: 2,
                    bytes: 123_456_789_012,
                },
            ],
            blobs: BTreeMap::from([(
                "residue".to_owned(),
                BlobRef {
                    number: 11,
                    offset: 4096,
                    len: 70_000_000,
                    checksum: 0xDEAD_BEEF_0BAD_F00D,
                },
            )]),
        }
    }

    #[test]
    fn a_manifest_round_trips() {
        let manifest = sample(5);
        assert_eq!(Manifest::decode("m", &manifest.encode()).unwrap(), manifest);
        let empty = Manifest::default();
        assert_eq!(Manifest::decode("m", &empty.encode()).unwrap(), empty);
    }

    #[test]
    fn any_damage_to_a_manifest_is_refused() {
        let bytes = sample(5).encode();
        for at in 0..bytes.len() {
            let mut damaged = bytes.clone();
            damaged[at] ^= 0xff;
            assert!(
                Manifest::decode("m", &damaged).is_err(),
                "byte {at} flipped"
            );
            assert!(
                Manifest::decode("m", &bytes[..at]).is_err(),
                "cut to {at} bytes"
            );
        }
    }

    #[test]
    fn the_slot_with_the_higher_sequence_is_current() {
        let dir = MemDir::new();
        assert!(matches!(
            read(&dir).unwrap(),
            Found::Nothing { format: None }
        ));
        sample(1).write(&dir, 0).unwrap();
        sample(2).write(&dir, 1).unwrap();
        assert!(matches!(read(&dir).unwrap(), Found::Current(m, 1) if m.sequence == 2));
        sample(3).write(&dir, 0).unwrap();
        assert!(matches!(read(&dir).unwrap(), Found::Current(m, 0) if m.sequence == 3));

        dir.corrupt(SLOTS[0], 20);
        assert!(matches!(read(&dir).unwrap(), Found::Current(m, 1) if m.sequence == 2));
        dir.truncate(SLOTS[1], 3);
        assert!(matches!(
            read(&dir).unwrap(),
            Found::Nothing { format: None }
        ));
    }

    #[test]
    fn a_manifest_of_another_format_revision_is_reported_as_such() {
        let mut bytes = sample(1).encode();
        bytes.truncate(bytes.len() - 8);
        bytes[8] = bytes[8].wrapping_add(1);
        let sum = checksum(&bytes);
        bytes.extend_from_slice(&sum.to_le_bytes());
        assert!(matches!(
            Manifest::decode("m", &bytes),
            Err(Error::Format { .. })
        ));

        let dir = MemDir::new();
        let mut file = dir.create(SLOTS[0]).unwrap();
        file.append(&bytes).unwrap();
        assert!(matches!(
            read(&dir).unwrap(),
            Found::Nothing { format: Some(_) }
        ));
    }
}
