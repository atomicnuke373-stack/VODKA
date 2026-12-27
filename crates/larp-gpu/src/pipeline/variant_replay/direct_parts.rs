//! Additional direct group calls. Reuse the unchanged renderer iterator.
//! One selection and one span cover all SetRoot + Dispatch pairs and restore.
//! No synthetic argument copies, rewritten thread counts or padded tail.
use super::{Opcode, Skip, Trial, plan, selection, shadowroute, work};
use crate::dispatch_witness::Shape;
use crate::indirect::{PART, SPLIT};
use crate::pipeline::host::HostPipeline;
use selection::Method;

fn admitted(program: u64, method: Method, slot: u32) -> bool {
    method == Method::Schedule && matches!((program, slot),
        (0x66d8_f8f6_a74f_eddb | 0xffdb_4344_5541_c981, 4)
        | (0xcb6a_dcc6_da26_13ff, 1 | 2)
    )
}

fn allowed(program: u64) -> bool {
    plan::entry(program).is_some_and(|row| admitted(program, row.method, row.sites))
}

fn shape([x, y, z]: [u32; 3]) -> Option<Shape> {
    if x <= PART || x > PART * SPLIT || y == 0 || z == 0 || y > PART || z > PART {
        return None;
    }
    let total = x.checked_mul(y)?.checked_mul(z)?;
    let mut parts = [[0; 3]; SPLIT as usize];
    let mut next = 0;
    let mut n = 0;
    for (base, count) in crate::draw::direct_trial_chunks(x) {
        if base != next || count == 0 || count != (x - base).min(PART) {
            return None;
        }
        *parts.get_mut(n)? = [count, y, z];
        next = base.checked_add(count)?;
        n += 1;
    }
    (next == x && n >= 2).then_some((total, parts, n))
}

// Called only when ordinary work() says this was a split, before rotating
// the sequence or touching the PSO. All other methods keep their old path.
pub(super) fn guarded_work(
    trial: &Trial, op: Opcode, grid: [u32; 3], clamped: bool, host: Option<&HostPipeline>,
) -> Result<u32, Skip> {
    match work(op, grid, clamped) {
        Err(Skip::Split) => {
            let p = host.ok_or(Skip::Split)?;
            if !trial.direct_groups_only || !trial.planned || trial.late.is_some()
                || trial.indirect.is_some() || p.group_base.is_none()
                || !p.trial.as_deref().is_some_and(|owner| std::ptr::eq(owner, trial))
                || !allowed(trial.program) || !shadowroute::pipeline(trial.program, p)
            {
                return Err(Skip::Split);
            }
            shape(grid).map(|s| s.0).ok_or(Skip::Split)
        }
        original => original,
    }
}

// Validate the exact shape both before the timestamp and when it lands.
// Any inconsistency is an unusable measurement, never a scalar fallback.
pub(crate) fn recorded(name: &str, grid: [u32; 3], groups: u32) -> Option<Shape> {
    let (key, _) = selection::parse_arm(name)?;
    let program = u64::from_str_radix(key, 16).ok()?;
    if !plan::recording_commands() || !allowed(program) {
        return None;
    }
    let s = shape(grid)?;
    (s.0 == groups).then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_trial_split_exact_schedule_only() {
        let ids = [
            (0x66d8_f8f6_a74f_eddb, &[4][..]),
            (0xcb6a_dcc6_da26_13ff, &[1, 2][..]),
            (0xffdb_4344_5541_c981, &[4][..]),
        ];
        for (key, slots) in ids {
            assert!(super::super::source_of(key).is_none());
            for n in 0..=16 {
                assert_eq!(admitted(key, Method::Schedule, n), slots.contains(&n));
                for method in [Method::Aligned, Method::Predicate, Method::Ladder, Method::Authored] {
                    assert!(!admitted(key, method, n));
                }
            }
        }
        assert!(!admitted(0xbe6c_e5d8_49d5_1127, Method::Schedule, 2));
    }

    #[test]
    fn direct_trial_split_preserves_physical_axes_and_terminal_count() {
        for n in 2..=SPLIT {
            for tail in [1, 31, PART-1, PART] {
                let x = (n-1)*PART + tail;
                for (y, z) in [(1,1), (2,3), (3,2)] {
                    let (total, parts, count) = shape([x,y,z]).unwrap();
                    assert_eq!(count, n as usize);
                    assert_eq!(total, x*y*z);
                    for (i, &axes) in parts.iter().enumerate() {
                        let want = if i+1 < count { [PART,y,z] }
                            else if i+1 == count { [tail,y,z] } else { [0;3] };
                        assert_eq!(axes, want);
                    }
                }
            }
        }
        assert_ne!(shape([PART+1,2,3]), shape([PART+1,3,2]));
        for bad in [
            [0,1,1], [PART,1,1], [PART+1,0,1], [PART+1,1,0],
            [PART+1,PART+1,1], [PART+1,1,PART+1], [PART*SPLIT+1,1,1],
            [PART+1,PART,2], [u32::MAX,1,1],
        ] { assert!(shape(bad).is_none()); }
        let grid = [PART+1,1,1];
        assert_eq!(work(Opcode::Threads, grid, false), Err(Skip::Threads));
        assert_eq!(work(Opcode::Indirect, grid, false), Err(Skip::Indirect));
        assert_eq!(work(Opcode::Groups, grid, true), Err(Skip::Clamped));
        assert_eq!(work(Opcode::Groups, grid, false), Err(Skip::Split));
    }
}
