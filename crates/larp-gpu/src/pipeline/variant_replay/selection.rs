//! Deterministic order of the compiler measurements within a process.
//! No program bytes, driver settings or executable arguments come from this list.

use std::collections::BTreeMap;

pub(super) const LIMIT: usize = 112;
pub(crate) const ARMS: usize = 7;
pub(super) type Digests = [[u8; 32]; 6];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Method {
    Profile,
    Schedule,
    Blend,
    OffsetBlend,
    March,
    Planes,
    Ladder,
    Vote,
    PairFirst,
    Taps,
    Authored,
    Cbv,
    Broad,
    Aligned,
    Flags,
    Predicate,
    GuardSat,
}

pub(super) struct List {
    pub(super) method: Method,
    pub(super) table: BTreeMap<u64, Digests>,
}

pub(super) fn measurement_list(text: &str, late: bool) -> Option<List> {
    let list = parse_list(text)?;
    ((list.method == Method::Aligned) == late).then_some(list)
}

pub(super) fn parse_list(text: &str) -> Option<List> {
    let (method, body) = if let Some(body) = text.strip_prefix("wave-v1\n") {
        (Method::Vote, body)
    } else if let Some(body) = text.strip_prefix("paired-v1\n") {
        (Method::PairFirst, body)
    } else if let Some(body) = text.strip_prefix("tap-v1\n") {
        (Method::Taps, body)
    } else if let Some(body) = text.strip_prefix("authored-v1\n") {
        (Method::Authored, body)
    } else if let Some(body) = text.strip_prefix("cbv-v1\n") {
        (Method::Cbv, body)
    } else if let Some(body) = text.strip_prefix("aligned-v1\n") {
        (Method::Aligned, body)
    } else if let Some(body) = text.strip_prefix("flags-v1\n") {
        (Method::Flags, body)
    } else if let Some(body) = text.strip_prefix("predicate-v1\n") {
        (Method::Predicate, body)
    } else if let Some(body) = text.strip_prefix("broad-v1\n") {
        (Method::Broad, body)
    } else {
        return Some(List {
            method: Method::Profile,
            table: parse(text)?,
        });
    };
    let table = parse(body)?;
    // One alternative only, three slots against four unchanged controls.
    if table.values().any(|ds| owners(ds) != [0, 0, 2, 2, 2, 0, 0]) {
        return None;
    }
    Some(List { method, table })
}

fn program_id(s: &str) -> Option<u64> {
    if s.len() != 16 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(s, 16).ok().filter(|&v| v != 0)
}

pub(super) fn parse(text: &str) -> Option<BTreeMap<u64, Digests>> {
    parse_digests::<6>(text, LIMIT)
}

/// An absent sampler switch preserves the fixed-pair experiment. An invalid
/// sampler request must never turn into permanent use of the alternative.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MeshMode {
    Fixed,
    Sample,
    // Preserve the ordinary PSO, selecting the alternative per command.
    FrozenDirect,
    Stock,
}

pub(super) fn mesh_mode(
    request: Option<&std::ffi::OsStr>,
    timer: Option<&std::ffi::OsStr>,
) -> MeshMode {
    let one = Some(std::ffi::OsStr::new("1"));
    match request {
        None => MeshMode::Fixed,
        _ if request == one && timer == one => MeshMode::Sample,
        _ => MeshMode::Stock,
    }
}

/// Same single-alternative schedule as the paired compute experiment.
pub(super) fn draw_candidate(arm: usize) -> bool {
    matches!(arm, 2..=4)
}

pub(crate) type DrawKey<'a> = (&'a str, &'a str, &'a str, &'a str);

pub(crate) fn parse_draw_arm(name: &str) -> Option<(DrawKey<'_>, usize)> {
    let (mesh, rest) = name.strip_prefix("draws: mesh ")?.split_once(" + pixel ")?;
    let (pixel, rest) = rest.split_once(" pso ")?;
    program_id(mesh)?;
    program_id(pixel)?;
    let (pso, rest) = rest.split_once(' ')?;
    if pso.len() != 32 || !pso.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let (path, arm) = rest.split_once(" trial ")?;
    if !matches!(path, "direct" | "indirect")
        || arm.len() != 1
        || !arm.as_bytes()[0].is_ascii_digit()
    {
        return None;
    }
    let index = usize::from(arm.as_bytes()[0] - b'0');
    (index < ARMS).then_some(((mesh, pixel, pso, path), index))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MeshChoice {
    Trim,
    Idle,
    Broad,
    Primitive,
}

pub(super) fn mesh_experiment(trim: bool, idle: bool, broad: bool) -> Option<MeshChoice> {
    if broad {
        return (!idle && !trim).then_some(MeshChoice::Broad);
    }
    mesh_pick(trim, idle)
}

pub(super) fn mesh_pick(trim: bool, idle: bool) -> Option<MeshChoice> {
    match (trim, idle) {
        (true, false) => Some(MeshChoice::Trim),
        (false, true) => Some(MeshChoice::Idle),
        _ => None,
    }
}

pub(super) fn idle_host_allowed(selected: bool, nvidia: bool, max_wave: u32) -> bool {
    selected && nvidia && max_wave == 32
}

/// Use the existing pixel program without any change. The input roster
/// contains only the two original digests and the candidate mesh digest.
pub(super) fn idle_table(text: &str) -> Option<BTreeMap<u64, [[u8; 32]; 4]>> {
    let table = parse_digests::<3>(text, 2)?;
    table
        .into_iter()
        .map(|(k, [base, pixel, mesh])| {
            let supported = matches!(k, 0xfd08_d25a_8c75_5b78 | 0x18bb_b989_c875_c8fb);
            (supported && base != pixel && mesh != base && mesh != pixel)
                .then_some((k, [base, pixel, mesh, pixel]))
        })
        .collect()
}

pub(super) fn primitive_pixel(mesh: u64) -> Option<u64> {
    Some(match mesh {
        0xfd08_d25a_8c75_5b78 | 0x18bb_b989_c875_c8fb => 0x2af1_5279_e972_b948,
        0xb683_7618_1e9c_8b2f => 0xb3d0_5023_ed08_e15e,
        0xba98_65c7_1b8d_1947 => 0xa6e1_5c9b_7799_fbf5,
        _ => return None,
    })
}

// A distinct header in the existing sampled-only channel. Never accepted as a
// persistent replacement or as either earlier pair experiment.
pub(super) fn primitive_table(text: &str) -> Option<BTreeMap<u64, [[u8; 32]; 4]>> {
    let table = parse_digests::<3>(text.strip_prefix("primitive-v1\n")?, 4)?;
    if table.len() != 4 {
        return None;
    }
    table
        .into_iter()
        .map(|(id, [base, pixel, trial])| {
            primitive_pixel(id)?;
            (base != pixel && trial != base && trial != pixel)
                .then_some((id, [base, pixel, trial, pixel]))
        })
        .collect()
}

pub(super) fn mesh_table(text: &str) -> Option<BTreeMap<u64, [[u8; 32]; 4]>> {
    let table = parse_digests::<4>(text, 4)?;
    if table
        .values()
        .any(|pair| pair[0] == pair[2] || pair[1] == pair[3])
    {
        return None;
    }
    Some(table)
}

pub(super) fn parse_digests<const N: usize>(
    text: &str,
    limit: usize,
) -> Option<BTreeMap<u64, [[u8; 32]; N]>> {
    let mut records = BTreeMap::new();
    for row in text.lines() {
        if records.len() >= limit {
            return None;
        }
        let mut fields = row.split_ascii_whitespace();
        let program = program_id(fields.next()?)?;
        let mut digests = [[0u8; 32]; N];
        for digest in &mut digests {
            let s = fields.next()?;
            if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            for (j, b) in digest.iter_mut().enumerate() {
                *b = u8::from_str_radix(&s[2 * j..2 * j + 2], 16).ok()?;
            }
        }
        if fields.next().is_some() || records.insert(program, digests).is_some() {
            return None;
        }
    }
    (!records.is_empty()).then_some(records)
}

/// Slots zero and one both use the actual production PSO. If a compiler
/// alternative produced exactly the same code, also reuse that first PSO.
pub(super) fn owners(digests: &Digests) -> [usize; ARMS] {
    std::array::from_fn(|arm| {
        let digest = digests[arm.saturating_sub(1)];
        let first = digests.iter().position(|v| *v == digest).unwrap();
        if first == 0 { 0 } else { first + 1 }
    })
}

/// Distribute assignments across programs and across time. Every block of
/// seven frame numbers visits each arm once. Change the offset and stride
/// each block so a pass sampled every other frame can also hit all arms.
/// Frame numbers are recording times. Counts still need to be checked.
pub(super) fn pick(program: u64, frame: u64) -> usize {
    let block = frame / ARMS as u64;
    let f = frame % ARMS as u64;
    let mut x = block
        .wrapping_add(program.rotate_left(27))
        .wrapping_mul(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    let step = 1 + x % (ARMS - 1) as u64;
    (((x >> 32) + step * f) % ARMS as u64) as usize
}

pub(crate) fn parse_arm(name: &str) -> Option<(&str, usize)> {
    let (id, arm) = name.strip_prefix("compute ")?.split_once(" trial ")?;
    program_id(id)?;
    if arm.len() != 1 || !arm.as_bytes()[0].is_ascii_digit() {
        return None;
    }
    let index = usize::from(arm.as_bytes()[0] - b'0');
    (index < ARMS).then_some((id, index))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_table_preserves_pixel_and_requires_exact_mesh() {
        let [base, pixel, ms] = ["a1".repeat(32), "b2".repeat(32), "c3".repeat(32)];
        let id = "fd08d25a8c755b78";
        let id2 = "18bbb989c875c8fb";
        let first = format!("{id} {base} {pixel} {ms}");
        let other = format!("{id2} {base} {pixel} {ms}");
        let table = idle_table(&format!("{first}\n{other}\n")).unwrap();
        assert_eq!(table.len(), 2);
        let value = &table[&0xfd08_d25a_8c75_5b78];
        assert_eq!(value, &[[0xa1; 32], [0xb2; 32], [0xc3; 32], [0xb2; 32]]);
        assert!(idle_table(&other).is_some());
        assert!(mesh_table(&other).is_none());
        for bad in [
            first.replace(id, "1000000000000001"),
            first.replace(&ms, &base),
            first.replace(&ms, &pixel),
            first.replace(&base, &pixel),
            format!("{first} {pixel}"),
            format!("{first}\n{first}"),
            String::new(),
        ] {
            assert!(idle_table(&bad).is_none());
        }
    }

    #[test]
    fn idle_target_requires_real_nvidia_wave32_and_exclusive_roster() {
        for real in [false, true] {
            for nvidia in [false, true] {
                for max in [0, 16, 32, 64] {
                    assert_eq!(
                        idle_host_allowed(real, nvidia, max),
                        real && nvidia && max == 32
                    );
                }
            }
        }
        assert!(matches!(mesh_pick(false, true), Some(MeshChoice::Idle)));
        assert!(matches!(mesh_pick(true, false), Some(MeshChoice::Trim)));
        assert!(mesh_pick(true, true).is_none());
        assert!(mesh_pick(false, false).is_none());
    }

    #[test]
    fn draw_arms_are_exclusive_and_keep_the_old_opt_in_unchanged() {
        use std::ffi::OsStr;
        for timer in [
            None,
            Some(""),
            Some("0"),
            Some("1"),
            Some("dispatches"),
            Some("variants:x"),
        ] {
            let time = timer.map(OsStr::new);
            assert_eq!(mesh_mode(None, time), MeshMode::Fixed);
            for request in ["", "0", "1", "true", " 1"] {
                let expected = if request == "1" && timer == Some("1") {
                    MeshMode::Sample
                } else {
                    MeshMode::Stock
                };
                assert_eq!(mesh_mode(Some(OsStr::new(request)), time), expected);
            }
        }
    }

    #[test]
    fn draw_arms_use_one_candidate_exactly_three_times_in_each_block() {
        for key in [1, 0xfd08_d25a_8c75_5b78, u64::MAX] {
            for block in 0..160 {
                let mut counts = [0usize; ARMS];
                let mut changed = 0;
                for offset in 0..ARMS {
                    let arm = pick(key, block * ARMS as u64 + offset as u64);
                    counts[arm] += 1;
                    changed += usize::from(draw_candidate(arm));
                }
                assert_eq!(counts, [1; ARMS]);
                assert_eq!(changed, 3);
            }
        }
        assert_eq!(
            std::array::from_fn(draw_candidate),
            [false, false, true, true, true, false, false]
        );
    }

    #[test]
    fn draw_arms_never_parse_compute_or_generic_draw_names() {
        let label = "draws: mesh 0123456789abcdef + pixel fedcba9876543210 pso 00112233445566778899aabbccddeeff direct trial 6";
        let valid = parse_draw_arm(label).unwrap();
        assert_eq!(
            valid,
            (
                (
                    "0123456789abcdef",
                    "fedcba9876543210",
                    "00112233445566778899aabbccddeeff",
                    "direct"
                ),
                6
            )
        );
        assert!(parse_arm(label).is_none());
        for bad in [
            "compute 0123456789abcdef trial 6".to_owned(),
            label.replace(" direct ", " compute "),
            label.replace("fedcba9876543210", "0000000000000000"),
            label.replace("00112233", "gg112233"),
            label.replace(" trial 6", " trial 7"),
            label.replace(" trial 6", " trial 06"),
            label.replace("mesh ", "vertex "),
            format!("{label} extra"),
        ] {
            assert!(parse_draw_arm(&bad).is_none());
        }
    }

    #[test]
    fn mesh_trial_requires_a_complete_distinct_pair() {
        let fields = ["1", "2", "3", "4"].map(|s| s.repeat(64));
        let [m, p, m2, p2] = &fields;
        let line = |id: u64| format!("{id:016x} {m} {p} {m2} {p2}");
        let valid = line(77);
        assert_eq!(mesh_table(&valid).unwrap()[&77][3], [0x44; 32]);
        assert!(parse(&valid).is_none());
        assert!(mesh_table(&format!("000000000000004d {m} {p} {m} {p2}")).is_none());
        assert!(mesh_table(&format!("000000000000004d {m} {p} {m2} {p}")).is_none());
        assert!(mesh_table(&format!("{valid} {m}")).is_none());
        assert!(mesh_table(&format!("{valid}\n{valid}\n")).is_none());
        assert!(mesh_table(&line(0)).is_none());
        assert!(mesh_table(&valid[..valid.len() - 1]).is_none());
        assert!(mesh_table(&(1..=5).map(line).collect::<Vec<_>>().join("\n")).is_none());
        assert!(mesh_table(&(1..=4).map(line).collect::<Vec<_>>().join("\n")).is_some());
    }

    #[test]
    fn predicate_header_cannot_request_a_material_or_late_trial() {
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let row = format!("0a5ecfee6b79e13b {a} {b} {b} {b} {a} {a}\n");
        let text = format!("predicate-v1\n{row}");
        let chosen = measurement_list(&text, false).unwrap();
        assert_ne!(
            chosen.method,
            measurement_list(&format!("flags-v1\n{row}"), false)
                .unwrap()
                .method
        );
        assert_eq!(
            owners(chosen.table.get(&0x0a5e_cfee_6b79_e13b).unwrap()),
            [0, 0, 2, 2, 2, 0, 0]
        );
        assert!(measurement_list(&text, true).is_none());
        for bad in [
            format!("{text}{row}"),
            format!("flags-v1\n{text}"),
            format!("predicate-v2\n{row}"),
            "predicate-v1\n".to_owned(),
        ] {
            assert!(measurement_list(&bad, false).is_none());
        }
    }

    #[test]
    fn flags_table_admits_only_an_isolated_arm_and_complete_control() {
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let row = format!("5cf00dc39042edaf {a} {b} {b} {b} {a} {a}\n");
        let text = format!("flags-v1\n{row}");
        let selected = measurement_list(&text, false).unwrap();
        assert!(measurement_list(&text, true).is_none());
        let values = selected.table.get(&0x5cf0_0dc3_9042_edaf).unwrap();
        assert_eq!(owners(values), [0, 0, 2, 2, 2, 0, 0]);
        for head in [
            "flags-v2\n",
            "flags-v1\nbroad-v1\n",
            "flags-v1\naligned-v1\n",
        ] {
            assert!(measurement_list(&format!("{head}{row}"), false).is_none());
        }
        assert!(measurement_list(&format!("{text}{row}"), false).is_none());
        assert!(measurement_list("flags-v1\n", false).is_none());
        let broad = measurement_list(&format!("broad-v1\n{row}"), false).unwrap();
        assert_ne!(selected.method, broad.method);
    }

    #[test]
    fn primitive_roster_keeps_four_stock_pairs_and_never_enters_the_fixed_modes() {
        let ids = [
            "fd08d25a8c755b78",
            "18bbb989c875c8fb",
            "b68376181e9c8b2f",
            "ba9865c71b8d1947",
        ];
        let a = "a".repeat(64);
        let p = "b".repeat(64);
        let m = "c".repeat(64);
        let rows: String = ids.iter().map(|id| format!("{id} {a} {p} {m}\n")).collect();
        let text = format!("primitive-v1\n{rows}");
        assert!(idle_table(&text).is_none() && mesh_table(&text).is_none());
        let table = primitive_table(&text).unwrap();
        assert_eq!(table.len(), 4);
        for (i, id) in ids.iter().enumerate() {
            let id = u64::from_str_radix(id, 16).unwrap();
            assert_eq!(table[&id], [[0xaa; 32], [0xbb; 32], [0xcc; 32], [0xbb; 32]]);
            assert_eq!(
                primitive_pixel(id),
                Some(
                    [
                        0x2af1_5279_e972_b948,
                        0x2af1_5279_e972_b948,
                        0xb3d0_5023_ed08_e15e,
                        0xa6e1_5c9b_7799_fbf5
                    ][i]
                )
            );
        }
        assert_eq!(primitive_pixel(0), None);
        for bad in [
            rows.clone(),
            text.replace("primitive-v1", "primitive-v2"),
            text.replace(ids[2], ids[1]),
            text.replace(ids[3], "7777777777777777"),
            text.replace(&m, &a),
            text.replace(&p, &m),
            text.replace(&p, &a),
            format!("primitive-v1\n{rows}{rows}"),
            format!(
                "primitive-v1\n{}",
                rows.lines().take(3).collect::<Vec<_>>().join("\n")
            ),
        ] {
            assert!(primitive_table(&bad).is_none());
        }
    }

    #[test]
    fn broad_mesh_never_combines_with_another_experiment() {
        for mask in 0..8 {
            let tag = mesh_experiment(mask & 1 != 0, mask & 2 != 0, mask & 4 != 0);
            assert!(
                tag == match mask {
                    1 => Some(MeshChoice::Trim),
                    2 => Some(MeshChoice::Idle),
                    4 => Some(MeshChoice::Broad),
                    _ => None,
                }
            );
        }
    }

    #[test]
    fn late_selection_refuses_crossed_or_malformed_rosters() {
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let row = format!("0000000000000001 {a} {b} {b} {b} {a} {a}\n");
        let aligned = format!("aligned-v1\n{row}");
        assert!(measurement_list(&aligned, true).is_some());
        assert!(measurement_list(&aligned, false).is_none());
        for prefix in [
            "",
            "wave-v1\n",
            "paired-v1\n",
            "tap-v1\n",
            "cbv-v1\n",
            "broad-v1\n",
            "authored-v1\n",
        ] {
            let text = format!("{prefix}{row}");
            assert!(measurement_list(&text, false).is_some());
            assert!(measurement_list(&text, true).is_none());
        }
        for active in [false, true] {
            for text in ["aligned-v1\n", "aligned-v2\n", "aligned-v1\nmalformed"] {
                assert!(measurement_list(text, active).is_none());
            }
        }
    }

    #[test]
    fn wave_mode_is_explicit_and_never_changes_a_normal_roster() {
        let base = "a".repeat(64);
        let variant = "b".repeat(64);
        let row = format!("0000000000000001 {base} {variant} {variant} {variant} {base} {base}");
        let tagged = format!("wave-v1\n{row}\n");
        let normal = parse_list(&row).unwrap();
        assert_eq!(normal.method, Method::Profile);
        let wave = parse_list(&tagged).unwrap();
        assert_eq!(wave.method, Method::Vote);
        let paired = parse_list(&format!("paired-v1\n{row}\n")).unwrap();
        assert_eq!(paired.method, Method::PairFirst);
        assert_eq!(paired.table, normal.table);
        let tap = parse_list(&format!("tap-v1\n{row}\n")).unwrap();
        assert_eq!(tap.method, Method::Taps);
        assert_eq!(tap.table, normal.table);
        for (prefix, method) in [
            ("authored-v1", Method::Authored),
            ("cbv-v1", Method::Cbv),
            ("broad-v1", Method::Broad),
        ] {
            let matched = parse_list(&format!("{prefix}\n{row}\n")).unwrap();
            assert_eq!(matched.method, method);
            assert_eq!(matched.table, normal.table);
            assert!(parse_list(&format!("{prefix}\n")).is_none());
            assert!(parse_list(&format!("{prefix}x\n{row}")).is_none());
            assert!(parse_list(&format!("{prefix}\n{tagged}")).is_none());
            assert!(
                parse_list(&format!("{prefix}\n{}", row.replacen(&variant, &base, 1))).is_none()
            );
            assert!(parse_list(&format!("{prefix}\n{row}\n{row}")).is_none());
        }
        assert!(parse_list("tap-v1\n").is_none());
        assert!(parse_list(&format!("tap-v2\n{row}")).is_none());
        assert!(parse_list(&format!("tap-v1\n{tagged}")).is_none());
        assert!(parse_list(&format!("tap-v1\n{}", row.replacen(&variant, &base, 1))).is_none());
        assert!(parse_list("paired-v1\n").is_none());
        assert!(parse_list(&format!("paired-v1\n{tagged}")).is_none());
        assert!(parse_list(&format!("paired-v1\n{}", row.replacen(&variant, &base, 1))).is_none());
        assert_eq!(wave.table, normal.table);
        assert_eq!(owners(&wave.table[&1]), [0, 0, 2, 2, 2, 0, 0]);
        assert!(parse_list("wave-v1\n").is_none());
        assert!(parse_list(&format!("wave-v2\n{row}")).is_none());
        assert!(parse_list(&tagged.replacen(&variant, &base, 1)).is_none());
        assert!(parse_list(&tagged.replace(&variant, &base)).is_none());
        assert!(parse_list(&format!("wave-v1\n{tagged}")).is_none());
    }

    fn row(key: &str) -> String {
        format!(
            "{key} {}",
            (0..6u8)
                .map(|n| format!("{n:02x}").repeat(32))
                .collect::<Vec<_>>()
                .join(" ")
        )
    }

    #[test]
    fn require_verified_identifiers_and_a_bounded_measurement_set() {
        let good = row("1256def0abcd0001");
        let accepted = parse(&good).unwrap();
        assert_eq!(accepted.len(), 1);
        assert_eq!(accepted[&0x1256_def0_abcd_0001][5], [5; 32]);
        for bad in [
            String::new(),
            row("0"),
            row("0000000000000000"),
            row("g000000000000000"),
            format!("{good}\n{good}"),
            format!("{good} 9"),
            good[..good.len() - 1].to_owned(),
            row("0000_12345678901"),
            (0..=LIMIT)
                .map(|n| row(&format!("{:016x}", n + 1)))
                .collect::<Vec<_>>()
                .join("\n"),
        ] {
            assert!(parse(&bad).is_none());
        }
    }

    #[test]
    fn each_block_covers_two_controls_and_every_alternative() {
        for seed in [1, 42, 0xe650_1cd6_2a11_0000, u64::MAX] {
            for group in 0..5000 {
                let first = group * ARMS as u64;
                let mut seen = [false; ARMS];
                for f in first..first + ARMS as u64 {
                    let a = pick(seed, f);
                    assert!(!seen[a]);
                    seen[a] = true;
                    assert_eq!(pick(seed, f), a);
                }
                assert!(seen.iter().all(|b| *b));
            }
            assert!(pick(seed, u64::MAX) < ARMS);
        }
    }

    #[test]
    fn avoid_lockstep_with_periodic_work() {
        for period in 1..=16 {
            let mut n = [0usize; ARMS];
            for i in 0..4000 {
                n[pick(0xf135_9912_1548_0123, i * period)] += 1;
            }
            assert!(
                n.iter().all(|&v| (440..690).contains(&v)),
                "period {period} {n:?}"
            );
        }
    }

    #[test]
    fn names_distinguish_controls_without_accepting_titles() {
        assert_eq!(
            parse_arm("compute 12345678abcdef01 trial 6"),
            Some(("12345678abcdef01", 6))
        );
        for bad in [
            "compute 0000000000000000 trial 0",
            "compute 12345678abcdef01",
            "compute 182 trial 1",
            "compute 12345678abcdef01 trial 7",
            "compute 12345678abcdef01 trial 1 extra",
            "compute name [compute 12345678abcdef01]",
        ] {
            assert_eq!(parse_arm(bad), None);
        }
    }

    #[test]
    fn equal_code_is_another_measurement_of_the_same_program() {
        let inputs = [[3; 32], [3; 32], [4; 32], [8; 32], [4; 32], [8; 32]];
        assert_eq!(owners(&inputs), [0, 0, 0, 3, 4, 3, 4]);
        assert_eq!(owners(&[[0; 32]; 6]), [0; ARMS]);
    }
}
