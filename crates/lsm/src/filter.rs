//! A Bloom filter over the keys of one data block.

/// Probes per lookup.
const PROBES: u64 = 6;

/// The hash a filter is built from and queried with.
pub(crate) fn hash(key: &[u8]) -> u64 {
    xxhash_rust::xxh64::xxh64(key, 0x9E37_79B9)
}

fn probes(bits: u64, hash: u64) -> impl Iterator<Item = usize> {
    let (first, step) = (hash & 0xffff_ffff, (hash >> 32) | 1);
    (0..PROBES).map(move |i| ((first + i * step) % bits) as usize)
}

/// A filter admitting every key in `hashes`, with `bits_per_entry` bits for
/// each.  Zero bits per entry gives an empty filter, which admits anything.
pub(crate) fn build(hashes: &[u64], bits_per_entry: u32) -> Vec<u8> {
    if bits_per_entry == 0 || hashes.is_empty() {
        return Vec::new();
    }
    let bytes = (hashes.len() * bits_per_entry as usize).div_ceil(8).max(8);
    let mut filter = vec![0u8; bytes];
    for &hash in hashes {
        for bit in probes(bytes as u64 * 8, hash) {
            filter[bit / 8] |= 1 << (bit % 8);
        }
    }
    filter
}

/// `false` only when no key with this hash was given to [`build`].
pub(crate) fn may_hold(filter: &[u8], hash: u64) -> bool {
    filter.is_empty()
        || probes(filter.len() as u64 * 8, hash).all(|bit| filter[bit / 8] & (1 << (bit % 8)) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u32) -> u64 {
        hash(&n.to_be_bytes())
    }

    #[test]
    fn every_key_is_admitted_and_about_one_stranger_in_a_hundred() {
        let hashes: Vec<u64> = (0..10_000).map(key).collect();
        let filter = build(&hashes, 10);
        assert!(hashes.iter().all(|&h| may_hold(&filter, h)));
        let admitted = (10_000..110_000)
            .filter(|&n| may_hold(&filter, key(n)))
            .count();
        assert!(admitted < 2_000, "{admitted} of 100000 strangers admitted");
    }

    #[test]
    fn small_blocks_keep_the_rate_too() {
        let mut admitted = 0;
        for block in 0..500u32 {
            let hashes: Vec<u64> = (0..130).map(|n| key(block * 1000 + n)).collect();
            let filter = build(&hashes, 10);
            assert!(hashes.iter().all(|&h| may_hold(&filter, h)));
            admitted += (500..700)
                .filter(|&n| may_hold(&filter, key(block * 1000 + n)))
                .count();
        }
        assert!(admitted < 3_000, "{admitted} of 100000 strangers admitted");
    }

    #[test]
    fn an_empty_filter_admits_anything() {
        assert!(build(&[1, 2, 3], 0).is_empty());
        assert!(may_hold(&[], 42));
    }
}
