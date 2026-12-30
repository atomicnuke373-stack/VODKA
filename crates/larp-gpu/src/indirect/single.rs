//! A one-thread clamp for a single nonrepeating argument. Keep the
//! ordinary pass for driver identity, unsupported shapes and failures.

use super::{
    Clamp, FINAL_GATHER, IN_PARTS, PART_BYTES, Pass, SPLIT, make_pass, program_source,
    validate_layout,
};
use windows::Win32::Graphics::Direct3D12::{
    ID3D12Device, ID3D12PipelineState, ID3D12RootSignature,
};

#[cfg(test)]
mod readback;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Observe,
    Split,
    Guarded,
    All,
}

fn mode(requested: &str, native: bool, clean: bool, joint: bool) -> Option<Mode> {
    if !native || !clean || joint {
        return None;
    }
    Some(match requested {
        "observe" => Mode::Observe,
        "split" => Mode::Split,
        "guarded" => Mode::Guarded,
        "all" => Mode::All,
        _ => return None,
    })
}

fn eligible(mode: Mode, passes: &[Pass]) -> bool {
    // In particular, a hoisted run is described by records == 1 but its
    // upload word may grow to four executions after recording. Never
    // select the scalar pass for repeats, checks or rectangle expansion.
    let &[(_, _, _, [kind, stride, 1, args, flags, count], 1)] = passes else {
        return false;
    };
    // The only ordinary clamp producers are bound_split and bound_guarded.
    if kind != 2 {
        return false;
    }
    let split = u64::from(stride) == PART_BYTES
        && (flags == IN_PARTS || flags == (IN_PARTS | FINAL_GATHER));
    if !(split || flags == 0 || flags == 1)
        || validate_layout((kind, stride, 1), u64::from(args), (flags == 1).then_some(u64::from(count))).is_none()
    {
        return false;
    }
    match mode {
        Mode::Observe | Mode::All => true,
        Mode::Split => split,
        Mode::Guarded => !split,
    }
}

pub(super) struct Trial {
    mode: Mode,
    scalar: Option<ID3D12PipelineState>,
}

impl Trial {
    pub(super) fn configured(device: &ID3D12Device, root: &ID3D12RootSignature) -> Option<Self> {
        let requested = crate::trial_env::var("LARP_CLAMP_SINGLE").ok()?;
        let selected = mode(
            &requested,
            cfg!(target_os = "windows") && !crate::vendor::runs_under_wine(),
            std::env::var("LARP_NO_MODS").as_deref() == Ok("1"),
            crate::joint::active() || std::env::var_os("VODKA_TEST_JOINT").is_some(),
        )?;
        let scalar = if selected == Mode::Observe {
            None
        } else {
            match make_pass(device, &source(), root) {
                Ok(pso) => Some(pso),
                Err(error) => {
                    tracing::warn!(%error, "Single-record clamp unavailable, keeping the ordinary clamp");
                    None
                }
            }
        };
        Some(Self { mode: selected, scalar })
    }
}

pub(super) fn pipeline<'a>(clamp: &'a Clamp, passes: &[Pass]) -> &'a ID3D12PipelineState {
    let Some(trial) = &clamp.single else {
        return &clamp.pso;
    };
    #[cfg(feature = "diagnostics")]
    crate::trial_counts::CLAMP_CHECKED.add(1);
    if !eligible(trial.mode, passes) {
        return &clamp.pso;
    }
    #[cfg(feature = "diagnostics")]
    crate::trial_counts::CLAMP_ELIGIBLE.add(1);
    let Some(pso) = &trial.scalar else {
        return &clamp.pso;
    };
    #[cfg(feature = "diagnostics")]
    crate::trial_counts::CLAMP_SINGLE.add(1);
    pso
}

// Constant buffers, bounds, diagnostic probes and output stores are
// shared with the ordinary clamp. There is exactly one participating
// lane, including when the count buffer turns the operation into a no-op.
const ENTRY: &str = r#"[numthreads(1, 1, 1)]
void main(uint3 id : SV_DispatchThreadID, uint gi : SV_GroupIndex) {
"#;

const CHARGE: &str = r#"    bool over = false;
    if (active) {
        // A zero-cost record remains valid even after exhaustion.
        if (cost != 0u) {
            uint before;
            InterlockedOr(budget[0], 0u, before);
            [allow_uav_condition]
            while (before < BUDGET) {
                uint next = before + min(cost, BUDGET - before);
                uint previous;
                InterlockedCompareExchange(budget[0], before, next, previous);
                if (previous == before) break;
                before = previous;
            }
            over = cost > BUDGET - min(BUDGET, before);
        }
"#;

const REPORT: &str = r#"        uint was;
        if (rkind > 2 && asked != 0u) {
            InterlockedMax(budget[1], asked, was);
            InterlockedAdd(budget[2], min(asked, 1u << 24), was);
        }
        InterlockedAdd(budget[6], 1u, was);
        if (changed) {
            InterlockedAdd(budget[5], 1u, was);
        }
    }
"#;

pub(super) fn supports_split(clamp: &Clamp) -> bool {
    clamp.single.as_ref().is_some_and(|trial| {
        matches!(trial.mode, Mode::Split | Mode::All) && trial.scalar.is_some()
    })
}

pub(super) fn with_output(output: &str) -> String {
    program_source(SPLIT, ENTRY, "", CHARGE, REPORT, output)
}

fn source() -> String {
    with_output(super::OUTPUT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pass(kind: u32, stride: u32, flags: u32) -> Pass {
        (16, 32, 48, [kind, stride, 1, 4, flags, 8], 1)
    }

    #[test]
    fn request_requires_supported_native_trials() {
        for (name, expected) in [
            ("observe", Mode::Observe), ("split", Mode::Split),
            ("guarded", Mode::Guarded), ("all", Mode::All),
        ] {
            for i in 0..8 {
                assert_eq!(mode(name, i & 1 != 0, i & 2 != 0, i & 4 != 0), (i == 3).then_some(expected));
            }
        }
        for bad in ["", "1", "yes", "ALL", "all ", "draw", "mesh"] {
            assert_eq!(mode(bad, true, true, false), None);
        }
    }

    #[test]
    fn refuses_repeats_rectangles_checks_bad_layouts_and_multiple_records() {
        assert!(!eligible(Mode::All, &[]));
        for kind in [0, 1, 2, 3, 10, u32::MAX] {
            for stride in [0, 8, 12, 15, 16, 20, 24, 36] {
                for flags in (0..256).chain([u32::MAX]) {
                    let valid = match kind {
                        0 => stride >= 16,
                        1 => stride >= 20,
                        2 | 10 => stride >= 12,
                        _ => false,
                    } && stride % 4 == 0;
                    let one = pass(kind, stride, flags);
                    let split = kind == 2 && stride == 12 &&
                        (flags == 4 || cfg!(feature = "diagnostics") && flags == 68);
                    let base = kind == 2 && valid && (flags <= 1 || split);
                    assert_eq!(eligible(Mode::All, &[one]), base);
                    assert_eq!(eligible(Mode::Observe, &[one]), base);
                    assert_eq!(eligible(Mode::Split, &[one]), base && split);
                    assert_eq!(eligible(Mode::Guarded, &[one]), base && !split);
                    assert!(!eligible(Mode::All, &[one, one]));
                }
            }
        }
        for (i, value) in [(2, 0), (2, 2), (3, 2), (5, 7)] {
            let mut one = pass(2, 12, 1);
            one.3[i] = value;
            assert!(!eligible(Mode::All, &[one]));
        }
        let mut many = pass(2, 12, 0);
        many.4 = 2;
        assert!(!eligible(Mode::All, &[many]));
    }

    #[test]
    fn scalar_uses_the_same_shapes_and_outputs_without_group_synchronization() {
        use super::super::{BINDINGS, CHANGED, CONSTRAIN, LOAD, OUTPUT, clamp_source};
        let ordinary = clamp_source(SPLIT);
        let scalar = source();
        for block in [BINDINGS, LOAD, CONSTRAIN, CHANGED, OUTPUT] {
            assert!(ordinary.contains(block) && scalar.contains(block));
        }
        assert!(ordinary.contains("[numthreads(64, 1, 1)]"));
        assert!(scalar.contains("[numthreads(1, 1, 1)]"));
        assert!(scalar.contains("InterlockedCompareExchange(budget[0]"));
        assert!(!scalar.contains("GroupMemoryBarrierWithGroupSync"));
        assert!(!scalar.contains("groupshared"));
    }
}
