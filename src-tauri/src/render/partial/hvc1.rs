//! Some hvc1 recordings leave reserved bits and array_completeness unset.
//! Predict only those changes, hashing the entire decoder configuration,
//! including NAL lengths, parameter sets and any other arrays.
use sha2::{Digest, Sha256};
use std::fmt::Write;

pub(super) fn hash(bytes: &[u8]) -> String {
    let mut value = String::from("SHA256:");
    for byte in Sha256::digest(bytes) {
        write!(value, "{byte:02x}").unwrap();
    }
    value
}

pub(super) fn muxed_hash(mut config: Vec<u8>, source_hash: &str) -> Option<String> {
    visit(&mut config, source_hash, |_, _| Some(()))?;
    Some(hash(&config))
}

// hev1 can change parameter sets at an IDR. For NVENC accept just one
// unambiguous set of each kind and match the in-band NALs byte for byte.
pub(super) fn parameter_sets(mut config: Vec<u8>, source_hash: &str) -> Option<[Vec<u8>; 3]> {
    // Main, 4:2:0, 8-bit luma and chroma, four-byte NAL lengths.
    if config.len() < 23
        || config[1] & 31 != 1
        || config[16] & 3 != 1
        || config[17] & 7 != 0
        || config[18] & 7 != 0
        || config[21] & 3 != 3
    {
        return None;
    }
    let mut sets = [const { Vec::new() }; 3];
    visit(&mut config, source_hash, |kind, nal| {
        if (32..=34).contains(&kind) {
            let set = &mut sets[usize::from(kind - 32)];
            if !set.is_empty() || nal.len() < 3 || nal[1] != 1 {
                return None;
            }
            set.extend_from_slice(nal);
        }
        Some(())
    })?;
    Some(sets)
}

fn visit(
    config: &mut [u8],
    source_hash: &str,
    mut on_nal: impl FnMut(u8, &[u8]) -> Option<()>,
) -> Option<()> {
    if config.len() < 23 || config[0] != 1 || hash(config) != source_hash {
        return None;
    }
    config[13] |= 0xf0;
    config[15] |= 0xfc;
    config[16] |= 0xfc;
    config[17] |= 0xf8;
    config[18] |= 0xf8;
    let array_count = config[22];
    let mut arrays = &mut config[23..];
    let mut present = [false; 3];
    for _ in 0..array_count {
        let (header, mut rest) = arrays.split_at_mut_checked(3)?;
        let kind = header[0] & 0x3f;
        let count = u16::from_be_bytes([header[1], header[2]]);
        if count == 0 {
            return None;
        }
        if (32..=34).contains(&kind) {
            header[0] |= 0x80;
            present[usize::from(kind - 32)] = true;
        }
        for _ in 0..count {
            let (length, data) = rest.split_at_mut_checked(2)?;
            let length = usize::from(u16::from_be_bytes([length[0], length[1]]));
            let (nal, remaining) = data.split_at_mut_checked(length)?;
            if nal.len() < 2 || nal[0] >> 1 != kind {
                return None;
            }
            on_nal(kind, nal)?;
            rest = remaining;
        }
        arrays = rest;
    }
    (arrays.is_empty() && present.iter().all(|&found| found)).then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_unambiguous_main_8_bit_sets_and_the_original_hash() {
        let mut config = vec![0; 23];
        for (i, v) in [(0, 1), (1, 1), (16, 1), (21, 3), (22, 3)] {
            config[i] = v;
        }
        for kind in [32, 33, 34] {
            config.extend([kind, 0, 1, 0, 3, kind << 1, 1, 42]);
        }
        assert!(parameter_sets(config.clone(), &hash(&config)).is_some());
        assert!(parameter_sets(config.clone(), "wrong").is_none());
        for (i, v) in [(1, 2), (16, 3), (17, 2), (18, 2), (21, 1), (22, 2), (25, 0)] {
            let mut invalid = config.clone();
            invalid[i] = v;
            assert!(parameter_sets(invalid.clone(), &hash(&invalid)).is_none());
        }
        config[22] += 1;
        config.extend_from_within(23..31);
        assert!(parameter_sets(config.clone(), &hash(&config)).is_none());
    }

    #[test]
    fn only_normalizes_reserved_bits_and_parameter_array_flags() {
        let mut config = vec![0; 23];
        config[0] = 1;
        config[16] = 1;
        config[21] = 7;
        config[22] = 4;
        for kind in [32, 33, 34, 39] {
            config.extend([kind, 0, 1, 0, 3, kind << 1, 1, 42]);
        }
        let source = hash(&config);
        let predicted = muxed_hash(config.clone(), &source).unwrap();
        let mut muxed = config.clone();
        muxed[13..19].copy_from_slice(&[0xf0, 0, 0xfc, 0xfd, 0xf8, 0xf8]);
        for start in [23, 31, 39] {
            muxed[start] |= 0x80;
        }
        assert_eq!(predicted, hash(&muxed));
        for index in [16, 21, 30, 38, 46, 54] {
            let mut changed = config.clone();
            changed[index] ^= 1;
            assert!(muxed_hash(changed.clone(), &source).is_none());
            assert_ne!(
                muxed_hash(changed.clone(), &hash(&changed)).unwrap(),
                predicted
            );
        }
        for (index, value) in [(22, 3), (22, 5), (23, 33), (25, 0), (27, 255)] {
            let mut invalid = config.clone();
            invalid[index] = value;
            assert!(muxed_hash(invalid.clone(), &hash(&invalid)).is_none());
        }
    }
}
