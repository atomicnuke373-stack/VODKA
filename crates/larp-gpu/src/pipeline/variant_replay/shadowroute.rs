//! Extra indirect-only programs observed on the pinned V25 measurement.
//! The immutable plan already proves device, driver, sites, method and both
//! code digests. Narrow the command route independently of PSO availability.
use super::{DispatchSource, plan, selection::Method};
use crate::pipeline::host::HostPipeline;
use DispatchSource::{Cpu, FixedParts, Unread};
use Method::{Ladder, Schedule};

type Rule = (u64, DispatchSource, Method, &'static [u32]);
const RULES: &[Rule] = &[
    (0x2302_56e2_0bfd_61ab, Unread, Schedule, &[13]),
    (0x231d_2daa_6678_9312, Unread, Schedule, &[2, 3, 13]),
    (0x2bf9_1065_944b_cff4, Unread, Schedule, &[5, 6, 8, 9, 10, 12]),
    (0x3499_2f2b_65a7_89a5, FixedParts, Schedule, &[8, 15]),
    (0x3a65_9496_1b92_47e7, Unread, Schedule, &[2, 3, 13]),
    (0x3b47_1c12_2be7_9b3e, Cpu, Schedule, &[8]),
    (0x3b9d_6c2d_daae_83d8, Unread, Schedule, &[2, 3]),
    (0x5002_dc85_5d7c_1bdd, Unread, Schedule, &[9, 12]),
    (0x6608_1415_3af4_3185, Unread, Schedule, &[5, 7, 9, 12]),
    (0x731a_3917_1b56_8298, FixedParts, Schedule, &[4]),
    (0x764c_a63d_aec9_c616, Cpu, Schedule, &[8]),
    (0x87bf_9e3f_2bf2_f052, Unread, Schedule, &[1, 2, 4, 7, 8, 11, 15]),
    (0x9a6e_b0b3_5e95_6927, Unread, Schedule, &[6, 8, 10]),
    (0x9f01_7d90_1137_7efa, Unread, Schedule, &[1, 2, 4, 7, 8, 11, 15]),
    (0xa539_9b21_4713_f180, Unread, Schedule, &[2, 3]),
    (0xa53a_7977_fe76_2268, Unread, Schedule, &[15]),
    (0xa5dc_db5a_b74b_eaeb, Unread, Schedule, &[2, 3, 15]),
    (0xa732_84b6_0aa3_03ed, Unread, Schedule, &[12]),
    (0xaa10_7f09_0718_11ca, Unread, Schedule, &[9, 12]),
    (0xb48d_48f8_304e_5bd3, Unread, Schedule, &[5, 8, 9, 12]),
    (0xba8d_7e91_86d1_3c60, Unread, Schedule, &[15]),
    (0xbe6c_e5d8_49d5_1127, Unread, Ladder, &[2]),
    (0xd013_0073_bb6f_7a7d, Unread, Schedule, &[9, 12]),
    (0xd2c5_2fcd_9369_85b4, Unread, Schedule, &[5, 6, 10]),
];

// These exact local rows share one late-bind path and one original writer
// record. A rejected command cannot become a generic pre-bind or direct trial.
#[cfg(all(feature = "local-performance", not(feature = "continuation")))]
const WRITERS: &[Rule] = &[
    (plan::RAY_MASKS, DispatchSource::Writer, Method::March, &[24]),
    (plan::GATHER_0, DispatchSource::Writer, Method::GuardSat, &[7]),
    (plan::GATHER_19, DispatchSource::Writer, Method::GuardSat, &[9]),
];

#[cfg(all(feature = "local-performance", not(feature = "continuation")))]
fn writer_slot(program: u64) -> Option<usize> {
    WRITERS.iter().position(|r| r.0 == program)
}

#[cfg(all(feature = "local-performance", not(feature = "continuation")))]
impl super::Trial {
    pub(crate) fn fixed_writer(&self) -> bool {
        self.planned && writer_slot(self.program).is_some()
    }

    pub(crate) fn writer_marker(&self, recorded: bool) {
        use std::sync::Once;
        static ELIGIBLE: [Once; WRITERS.len()] = [const { Once::new() }; WRITERS.len()];
        static RECORDED: [Once; WRITERS.len()] = [const { Once::new() }; WRITERS.len()];
        let Some(slot) = writer_slot(self.program) else { return };
        let mark = if recorded { &RECORDED[slot] } else { &ELIGIBLE[slot] };
        mark.call_once(|| {
            let sites = WRITERS[slot].3[0];
            match (self.program == plan::RAY_MASKS, recorded) {
                (true, false) => tracing::info!(program = "982f3cccd5c04294", profile = 1, sites, "ray masks: eligible writer"),
                (true, true) => tracing::info!(program = "982f3cccd5c04294", arm = 2, "ray masks: recorded and restored"),
                (false, false) => tracing::info!(program = %format_args!("{:016x}", self.program), sites,
                    "guard sat: eligible writer"),
                (false, true) => tracing::info!(program = %format_args!("{:016x}", self.program), sites, arm = 2,
                    "guard sat: recorded and restored"),
            }
        });
    }
}

fn rule(program: u64) -> Option<&'static Rule> {
    #[cfg(all(feature = "local-performance", not(feature = "continuation")))]
    if let Some(slot) = writer_slot(program) {
        return Some(&WRITERS[slot]);
    }
    let i = RULES.binary_search_by_key(&program, |r| r.0).ok()?;
    RULES.get(i)
}

pub(super) fn source(program: u64) -> Option<DispatchSource> {
    rule(program).map(|r| r.1)
}

fn admitted(row: &Rule, method: Method, slot: u32) -> bool {
    row.2 == method && row.3.contains(&slot)
}

pub(super) fn allowed(program: u64) -> bool {
    let Some(rule) = rule(program) else { return false };
    plan::entry(program).is_some_and(|row| admitted(rule, row.method, row.sites))
}

// Check the actual shape and root declaration against the ordinary program.
// The retained alternative is already required to share the complete ABI.
// No implicit group base, aliasing dword or unindexed root is admitted.
fn root_matches(
    declared: Option<(u32, u32)>,
    group: Option<(u32, u32)>,
    mut words: impl Iterator<Item = (u32, bool)>,
) -> bool {
    match group {
        None => !words.any(|(_, base)| base),
        Some((param, offset)) => {
            let Some((root, size)) = declared else { return false };
            if root != param || param >= 64 || size > 64 || offset >= size {
                return false;
            }
            let mut seen = false;
            for (word, base) in words {
                if word == offset || base {
                    if seen || word != offset || !base { return false; }
                    seen = true;
                }
            }
            seen
        }
    }
}

pub(super) fn pipeline(program: u64, p: &HostPipeline) -> bool {
    let [stage] = p.stages.as_slice() else { return false };
    #[cfg(all(feature = "local-performance", not(feature = "continuation")))]
    if matches!(program, plan::GATHER_0 | plan::GATHER_19)
        && (stage.plan.needs_inline_v2 || crate::pipeline::inline_v2::trying_pair())
    {
        return false;
    }
    if !p.compute || p.mesh || p.quad_stage || stage.quad || stage.lean || stage.fallback
        || stage.shader.stage != "compute" || stage.shader.hash.len() != 16
        || u64::from_str_radix(&stage.shader.hash, 16).ok() != Some(program)
    {
        return false;
    }
    let t = stage.translated();
    let Some([x, y, z]) = t.threads else { return false };
    let group = larp_shader::RootType::Other(larp_shader::emit::USER_GROUP_BASE);
    !t.replaced && x > 0 && y > 0 && (1..=64).contains(&z)
        && x.checked_mul(y).and_then(|xy| xy.checked_mul(z)).is_some_and(|n| n <= 1024)
        && root_matches(stage.user_data, p.group_base,
            t.host.user_data.iter().map(|word| (word.index, word.root == group)))
}

fn records(source: DispatchSource, bytes: u64, stride: u32, actual: u32) -> bool {
    // One source command, even when the renderer already turned its
    // arguments into exactly six tightly packed scratch records.
    stride >= 12 && stride.is_multiple_of(4) && bytes == u64::from(stride)
        && if source == FixedParts {
            u64::from(actual) == crate::indirect::PART_BYTES
        } else {
            actual == stride
        }
}

// Private frozen writers and the two explicit mixed forms must prove the
// actual command input. Other legacy forms retain their existing route.
fn extra_input(key: u64, method: Method, sites: u32) -> Option<Option<DispatchSource>> {
    #[cfg(all(feature = "local-performance", not(feature = "continuation")))]
    if let Some(slot) = writer_slot(key) {
        let row = &WRITERS[slot];
        return admitted(row, method, sites).then_some(Some(row.1));
    }
    match method {
        Method::Blend => {
            if !matches!((key, sites), (0x7168_dd78_1ca7_efb9, 2) | (0xa47d_0bb7_c7e1_e8ca, 1))
                || super::source_of(key) != Some(Unread)
            {
                return None;
            }
            Some(Some(Unread))
        }
        Method::OffsetBlend | Method::March | Method::Planes => None,
        _ => Some(source(key)),
    }
}

fn active_base(
    group: Option<(u32, u32)>,
    user_data: Option<(u32, u32)>,
    proof: impl FnOnce(u32, u32, u32) -> bool,
) -> bool {
    let Some((param, dword)) = group else { return true };
    let Some((root, len)) = user_data else { return false };
    root == param && param < 64 && dword < len && len <= 64 && proof(param, dword, len)
}

impl super::Trial {
    pub(crate) fn exact_indirect_input(
        &self, p: &HostPipeline, bytes: u64, stride: u32, actual: u32,
        proof: impl FnOnce(u32, u32, u32) -> bool,
    ) -> bool {
        let Some(row) = plan::entry(self.program) else { return false };
        let route = match extra_input(self.program, row.method, row.sites) {
            Some(Some(route)) => route,
            Some(None) => return true,
            None => return false,
        };
        p.trial.as_deref().is_some_and(|owner| std::ptr::eq(owner, self))
            && records(route, bytes, stride, actual) && pipeline(self.program, p)
            && active_base(p.group_base, p.stages[0].user_data, proof)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::indirect::{Bound, SPLIT, bounded, guarded};
    use super::super::IndirectRoute;

    const SHADOW: u64 = 0xbe6c_e5d8_49d5_1127;

    #[cfg(all(feature = "local-performance", not(feature = "continuation")))]
    #[test]
    fn local_guard_sat_needs_distinct_original_writer_records_and_real_root_proof() {
        assert_eq!(writer_slot(plan::RAY_MASKS), Some(0));
        assert_eq!(writer_slot(plan::GATHER_0), Some(1));
        assert_eq!(writer_slot(plan::GATHER_19), Some(2));
        assert_eq!(writer_slot(SHADOW), None);
        for (key, sites, wrong) in [(plan::GATHER_0, 7, 9), (plan::GATHER_19, 9, 7)] {
            let id = format!("{key:016x}");
            assert_eq!(bounded(&id), Some(Bound::Writer));
            assert!(!guarded(&id));
            let route = extra_input(key, Method::GuardSat, sites).unwrap().unwrap();
            assert_eq!(route, DispatchSource::Writer);
            assert_eq!(extra_input(key, Method::GuardSat, wrong), None);
            for method in [Method::March, Method::Aligned, Method::Predicate, Method::Flags] {
                assert_eq!(extra_input(key, method, sites), None);
            }
            let r = IndirectRoute {
                live: true, base: Some((3, 6)), parts: None, n: 1,
                original: true, scratch: false, bounded: Some(Bound::Writer),
            };
            assert!(r.permits(key));
            for bad in [
                IndirectRoute { live: false, ..r }, IndirectRoute { scratch: true, ..r },
                IndirectRoute { n: 2, ..r }, IndirectRoute { n: 0, ..r },
                IndirectRoute { original: false, ..r }, IndirectRoute { parts: r.base, ..r },
                IndirectRoute { base: Some((64, 6)), ..r }, IndirectRoute { bounded: None, ..r },
                IndirectRoute { bounded: Some(Bound::Cpu), ..r },
            ] { assert!(!bad.permits(key)); }
            assert!(records(route, 12, 12, 12));
            assert!(records(route, 16, 16, 16));
            for (bytes, stride, actual) in [(8,8,8), (12,12,16), (14,14,14), (24,12,12)] {
                assert!(!records(route, bytes, stride, actual));
            }
            let declared = Some((3, 8));
            assert!(root_matches(declared, r.base, [(6, true)].into_iter()));
            assert!(!root_matches(declared, r.base, [(6, true), (6, false)].into_iter()));
            assert!(!root_matches(declared, r.base, [(7, true)].into_iter()));
            assert!(!active_base(r.base, declared, |_,_,_| false));
            assert!(!active_base(r.base, Some((2, 8)), |_,_,_| panic!("wrong root")));
            assert!(active_base(r.base, declared, |p,w,n| (p,w,n) == (3,6,8)));
        }
    }

    #[cfg(all(feature = "local-performance", not(feature = "continuation")))]
    #[test]
    fn local_ray_masks_only_accept_one_original_writer_with_exact_record_and_live_base() {
        let key = plan::RAY_MASKS;
        let id = format!("{key:016x}");
        assert_eq!(bounded(&id), Some(Bound::Writer));
        assert!(!guarded(&id));
        let route = extra_input(key, Method::March, 24).unwrap().unwrap();
        assert_eq!(route, DispatchSource::Writer);
        for (method, sites) in [(Method::March, 2), (Method::March, 26),
            (Method::Predicate, 24), (Method::Aligned, 24), (Method::Schedule, 24)] {
            assert_eq!(extra_input(key, method, sites), None);
        }
        assert_eq!(extra_input(key ^ 1, Method::March, 24), None);
        let r = IndirectRoute {
            live: true, base: Some((1, 6)), parts: None, n: 1,
            original: true, scratch: false, bounded: Some(Bound::Writer),
        };
        assert!(r.permits(key));
        for bad in [
            IndirectRoute { live: false, ..r }, IndirectRoute { scratch: true, ..r },
            IndirectRoute { base: Some((1, 64)), ..r }, IndirectRoute { original: false, ..r },
            IndirectRoute { parts: r.base, ..r }, IndirectRoute { n: 0, ..r },
            IndirectRoute { n: 2, ..r }, IndirectRoute { bounded: None, ..r },
            IndirectRoute { bounded: Some(Bound::Unread), ..r },
        ] { assert!(!bad.permits(key)); }
        assert!(records(route, 12, 12, 12));
        assert!(records(route, 16, 16, 16));
        for (bytes, stride, actual) in [(8,8,8), (12,12,16), (14,14,14), (24,12,12)] {
            assert!(!records(route, bytes, stride, actual));
        }
        assert!(!active_base(r.base, Some((1, 8)), |_,_,_| false));
        assert!(active_base(r.base, Some((1, 8)), |p,w,n| (p,w,n) == (1,6,8)));
    }

    #[test]
    fn shadowroute_only_named_policy_and_exact_original_source() {
        assert_eq!(RULES.len(), 24);
        assert!(RULES.windows(2).all(|r| r[0].0 < r[1].0));
        assert_eq!(source(0), None);
        assert_eq!(source(SHADOW), Some(Unread));
        let mut classes = [0; 3];
        for row in RULES {
            let &(id, route, method, slots) = row;
            assert_eq!(rule(id), Some(row));
            let key = format!("{id:016x}");
            assert!(!guarded(&key));
            assert_eq!(method == Ladder, id == SHADOW);
            assert!(!slots.is_empty() && slots.windows(2).all(|w| w[0] < w[1]));
            for slot in 0..=16 {
                assert_eq!(admitted(row, method, slot), slots.contains(&slot));
                for wrong in [Method::Aligned, Method::Predicate, Method::Flags,
                              if method == Ladder { Schedule } else { Ladder }] {
                    assert!(!admitted(row, wrong, slot));
                }
            }
            let reason = match route {
                Cpu => { classes[0] += 1; Some(Bound::Cpu) }
                Unread => { classes[1] += 1; Some(Bound::Unread) }
                FixedParts => { classes[2] += 1; None }
                _ => panic!("unexpected added source"),
            };
            assert_eq!(bounded(&key), reason);
            let split = route == FixedParts;
            let r = IndirectRoute {
                live: true, base: Some((2, 7)), parts: split.then_some((2, 7)),
                n: if split { SPLIT } else { 1 }, original: !split, scratch: split, bounded: reason,
            };
            assert!(r.permits(id));
            for bad in [
                IndirectRoute { live: false, ..r },
                IndirectRoute { n: 0, ..r },
                IndirectRoute { n: 2, ..r },
                IndirectRoute { n: SPLIT+1, ..r },
                IndirectRoute { original: split, ..r },
                IndirectRoute { scratch: !split, ..r },
                IndirectRoute { parts: Some((3, 7)), ..r },
                IndirectRoute { base: Some((64, 7)), ..r },
                IndirectRoute { bounded: Some(Bound::Writer), ..r },
                IndirectRoute { bounded: Some(Bound::Screen), ..r },
            ] { assert!(!bad.permits(id)); }
        }
        assert_eq!(classes, [2, 20, 2]);
    }

    #[test]
    fn shadowroute_both_blended_unread_routes_require_exact_active_input() {
        use super::super::selection::Method;
        for (key, sites) in [(0x7168_dd78_1ca7_efb9,2),(0xa47d_0bb7_c7e1_e8ca,1)] {
            let route = extra_input(key, Method::Blend, sites).unwrap().unwrap();
            assert_eq!(route, Unread);
            assert!(records(route,12,12,12));
            assert!(!records(route,16,12,12));
            assert!(!records(route,12,12,16));
            assert!(!records(route,8,8,8));
            let base=Some((1,3));
            assert!(active_base(base,Some((1,4)),|_,_,_| true));
            assert!(!active_base(base,None,|_,_,_| true));
            assert!(!active_base(base,Some((1,4)),|_,_,_| false));
            assert_eq!(extra_input(key,Method::Blend,sites+1), None);
            assert_eq!(extra_input(key,Method::OffsetBlend,sites), None);
            assert_eq!(extra_input(key,Method::Schedule,4),Some(None));
        }
        assert_eq!(extra_input(0x2dc3_64df_5d32_78b8,Method::Blend,2), None);
    }

    #[test]
    fn shadowroute_requires_registered_active_base() {
        let group = Some((1, 7));
        let words = Some((1, 8));
        assert!(active_base(None, words, |_, _, _| panic!("no implicit read")));
        assert!(active_base(group, words, |p, i, n| (p, i, n) == (1, 7, 8)));
        assert!(!active_base(group, words, |_, _, _| false));
        for missing in [None, Some((2, 8)), Some((1, 7)), Some((1, 65))] {
            assert!(!active_base(group, missing, |_, _, _| panic!("invalid declaration")));
        }
    }

    #[test]
    fn shadowroute_metadata_requires_the_real_base_and_record_length() {
        let check = |declared, group, words: &[(u32,bool)]| {
            root_matches(declared, group, words.iter().copied())
        };
        let a = Some((2,8));
        let b = Some((2,7));
        assert!(check(a,b,&[(7,true),(1,false)]));
        assert!(check(None,None,&[]));
        assert!(!check(a,None,&[(7,true)]));
        assert!(!check(None,b,&[(7,true)]));
        for words in [vec![],vec![(7,false)],vec![(6,true)],vec![(7,true),(7,false)],
                      vec![(7,true),(7,true)],vec![(7,true),(1,true)]] {
            assert!(!check(a,b,&words));
        }
        assert!(!check(a,Some((1,7)),&[(7,true)]));
        assert!(!check(a,Some((2,8)),&[(8,true)]));
        assert!(records(Unread,16,16,16));
        assert!(records(FixedParts,16,16,12));
        for route in [Cpu, Unread, FixedParts] {
            assert!(!records(route,24,12,12));
            assert!(!records(route,8,8,8));
            assert!(!records(route,13,13,13));
            assert!(!records(route,12,12,16));
        }
    }
}
