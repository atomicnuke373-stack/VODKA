//! Variable-length commands in a thin list.

/// Copy full words once, even when a source starts off a word boundary.
/// Each blob starts on its own word, so only its last partial word needs padding.
#[inline]
pub(crate) fn append(words: &mut Vec<u64>, op: u64, args: &[u64], blobs: &[&[u8]]) {
    let at = words.len();
    words.push(0);
    words.extend_from_slice(args);
    for blob in blobs {
        let n = blob.len().div_ceil(8);
        let from = words.len();
        words.reserve(n);
        // SAFETY: reserve provides n complete writable words beyond the old length.
        // A partial last word is padded before copying. Source bytes cannot
        // overlap the exclusively borrowed Vec. Publish only initialized words.
        unsafe {
            let dst = words.as_mut_ptr().add(from);
            if blob.len() % 8 != 0 {
                dst.add(n - 1).write(0);
            }
            std::ptr::copy_nonoverlapping(blob.as_ptr(), dst.cast(), blob.len());
            words.set_len(from + n);
        }
    }
    let len = (words.len() - at - 1) as u64;
    words[at] = op | len << 16;
}

#[cfg(test)]
mod tests {
    use super::append;
    use std::hint::black_box;
    use std::time::Instant;

    // Keep the previous encoder as the byte-for-byte reference and timing control.
    #[inline]
    fn previous(words: &mut Vec<u64>, op: u64, args: &[u64], blobs: &[&[u8]]) {
        let at = words.len();
        words.push(0);
        words.extend_from_slice(args);
        for blob in blobs {
            let from = words.len();
            words.resize(from + blob.len().div_ceil(8), 0);
            // SAFETY: resize provided enough trailing bytes, disjoint from the source slice.
            unsafe {
                std::ptr::copy_nonoverlapping(blob.as_ptr(), words.as_mut_ptr().add(from).cast(), blob.len())
            };
        }
        let len = (words.len() - at - 1) as u64;
        words[at] = op | len << 16;
    }

    #[test]
    fn variable_commands_match_previous_encoding() {
        let data: Vec<u8> = (0..65544).map(|i| (i * 37 + 5) as u8).collect();
        let mut words = vec![u64::MAX; 512];
        let mut expected = Vec::new();
        for offset in 0..8 {
            for len in (0..=33).chain([40, 63, 64, 127, 128, 3071, 3072, 3073, 65536]) {
                words.clear();
                expected.clear();
                let payload = &data[offset..offset + len];
                let blobs: &[&[u8]] = &[&data[1..6], &[], payload, &data[3..14]];
                for (op, args, parts) in [
                    (1, &[][..], &[][..]),
                    (2, &[u64::MAX, 7][..], &[payload][..]),
                    (3, &[12][..], blobs),
                    (4, &[][..], &[&data[..1]][..]),
                ] {
                    previous(&mut expected, op, args, parts);
                    append(&mut words, op, args, parts);
                }
                assert_eq!(words, expected, "offset {offset}, length {len}");
            }
        }
    }

    type Command<'a> = (&'a [u64], &'a [&'a [u8]]);

    // The cold case models the 384-word handoff boundary with an empty
    // buffer pool. It includes allocator misses but no worker or queue locks.
    fn sample<const NEW: bool, const COLD: bool>(words: &mut Vec<u64>, batch: &[Command<'_>], rounds: usize) -> f64 {
        let start = Instant::now();
        for _ in 0..rounds {
            if COLD {
                *words = Vec::with_capacity(384 + 256);
            } else {
                words.clear();
            }
            for &(args, blobs) in black_box(batch) {
                if NEW {
                    append(words, 1, args, blobs);
                } else {
                    previous(words, 1, args, blobs);
                }
                if COLD && words.len() >= 384 {
                    black_box(words.as_slice());
                    *words = Vec::with_capacity(384 + 256);
                }
            }
            black_box(words.as_slice());
        }
        start.elapsed().as_nanos() as f64 / (rounds * batch.len()) as f64
    }

    fn compare<const COLD: bool>(name: &str, batch: &[Command<'_>], rounds: usize) {
        let mut expected = Vec::new();
        sample::<false, COLD>(&mut expected, batch, 64);
        let mut words = Vec::with_capacity(expected.len());
        sample::<true, COLD>(&mut words, batch, 64);
        assert_eq!(words, expected);
        let capacity = words.capacity();
        let mut times = [Vec::new(), Vec::new()];
        let mut changes = Vec::new();
        for block in 0..12 {
            let mut pair = [0.0; 2];
            for slot in [0, 1, 1, 0] {
                let side = slot ^ (block % 2);
                let ns = if side == 0 {
                    sample::<false, COLD>(&mut words, batch, rounds)
                } else {
                    sample::<true, COLD>(&mut words, batch, rounds)
                };
                assert_eq!(words, expected);
                assert_eq!(words.capacity(), capacity);
                times[side].push(ns);
                pair[side] += ns;
            }
            changes.push((pair[1] / pair[0] - 1.0) * 100.0);
        }
        for series in &mut times {
            series.sort_unstable_by(f64::total_cmp);
        }
        changes.sort_unstable_by(f64::total_cmp);
        let median = |v: &[f64]| (v[v.len() / 2 - 1] + v[v.len() / 2]) / 2.0;
        eprintln!(
            "{name} ns/command, 12 alternating ABBA/BAAB blocks, old/new median {:.2}/{:.2}, p95 {:.2}/{:.2}, median paired change {:+.2}%, faster in {}/12",
            median(&times[0]), median(&times[1]), times[0][22], times[1][22], median(&changes),
            changes.iter().filter(|&&v| v < 0.0).count()
        );
    }

    /// Synthetic encoder throughput only. No device, title data or translation workers.
    #[test]
    #[ignore = "run with --release --ignored --nocapture --test-threads=1"]
    fn bench_variable_command_encoding() {
        let b: Vec<u8> = (0..4104).map(|i| (i * 37 + 5) as u8).collect();
        // Root constants, vertex/index bindings, viewports and a clear with an empty rect list.
        let short: &[Command<'_>] = &[
            (&[0, 1], &[&b[..4]]),
            (&[1, 2], &[&b[4..12]]),
            (&[2, 3], &[&b[..12]]),
            (&[1], &[&b[..16]]),
            (&[1], &[&b[..24]]),
            (&[0, 1], &[&b[..32]]),
            (&[0], &[&b[..64], &b[..16], &[]]),
        ];
        // Arrays of barriers with 16-, 40- and 64-byte records.
        let large: &[Command<'_>] = &[
            (&[16], &[&b[..256]]),
            (&[2, 1, 0, 2], &[&b[..1024], &b[..80]]),
            (&[64], &[&b[..4096]]),
            (&[3, 1, 0, 1, 2], &[&b[..512], &b[..2048], &b[..640]]),
        ];
        compare::<false>("short", short, 65536);
        compare::<false>("large", large, 4096);
        compare::<true>("cold-short", short, 8192);
        compare::<true>("cold-large", large, 2048);
    }
}
