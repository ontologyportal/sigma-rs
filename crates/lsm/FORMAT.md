# On-disk format, revision 2

A store is a flat directory. All integers are little-endian unless marked as
a *varint* (seven-bit groups, low group first). A *checksum* is the xxHash64
of the bytes it covers, with seed 0, stored in 8 bytes.

## Files

| Name | Contents |
|---|---|
| `MANIFEST-A`, `MANIFEST-B` | The current state, in two slots written alternately |
| `run-<n>` | One immutable sorted run of table entries |
| `blob-<n>` | The blobs stored by one commit, one after another |

`<n>` is a decimal file number. Numbers are never reused while a file of
that number is live.

## Manifest

```
magic        u64      0x5349474d414c534d ("SIGMALSM")
format       u32      1
sequence     varint   counts commits; the valid slot with the higher one is current
next_file    varint   no live file has this number or a higher one
next_table   varint   the next unused table id
tables       varint count, then per table: name (varint length, bytes), id varint
runs         varint count, then per run, newest first: number varint, length varint
blobs        varint count, then per blob: name (varint length, bytes),
             file number varint, offset varint, length varint, checksum u64
checksum     u64      over everything above
```

A commit writes the slot holding the older sequence and syncs it. A slot that
fails its checksum is ignored. A directory with no valid slot is a new store
if it holds no `run-` or `blob-` file, and is refused otherwise.

## Run

```
[data block][checksum] ... [index][checksum][footer]
```

### Data block

Entries of one table in ascending key order. Each entry:

```
shared       varint   bytes of key shared with the previous entry in the block
unshared     varint   remaining key bytes
flag         u8       0 = stored, 1 = removed
value_len    varint   stored entries only
key suffix   unshared bytes
value        value_len bytes, stored entries only
```

Every 16th entry, counting from the first, is a restart point: its `shared`
is 0, so its key is stored whole and decoding can begin there. The entries
are followed by:

```
restart      u32 LE   offset of a restart entry in the block, one per restart
                      point, ascending
restarts     u32 LE   number of restart points
```

A lookup binary-searches the restart keys for the last one not above the
key it wants and decodes forward from that entry.

A block is closed when it reaches the target size; an entry at least that
large is a block of its own.

### Index

One row per data block:

```
section      u8       0 = streamed, 1 = buffered
table        varint   table id
first key    varint length, bytes
last key     varint length, bytes
offset       varint   of the block in the file
length       varint   of the block, without its checksum
filter       varint length, bytes
```

Within one section, the blocks of a table cover disjoint key ranges. Where
both sections hold a key, the buffered one is the run's answer.

The filter is a Bloom filter over the block's keys: 6 probes per key, taken
from `h = xxHash64(key, seed 0x9E3779B9)` as `(low32(h) + i * (high32(h) | 1))
mod bits` for `i` in `0..6`. An empty filter admits every key.

### Footer (48 bytes)

```
index_offset u64
index_length u64      without its checksum
entries      u64
format       u32      1
reserved     u32      0
magic        u64
checksum     u64      over the 40 bytes above
```

The index, its checksum and the footer end the file exactly.

## Blob file

Blob bytes back to back, with no framing. The manifest records each blob's
offset, length and checksum. Bytes no live blob covers are ignored.

## Reading across runs

A table's name maps to an id in the manifest; clearing a table gives the
name a new id, so entries under the old one are unreachable. A lookup asks
each run, newest first, and the first that holds the key answers, with its
value or with its removal.
