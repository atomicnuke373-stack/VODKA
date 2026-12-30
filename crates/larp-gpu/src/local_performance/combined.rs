//! Validate the complete launcher contract before adapter selection.
//! A partial comparison must not opt into the fixed native GPU plan.
use std::sync::OnceLock;

pub(crate) const EXPECTED: &[(&str, &str)] = &[
    ("LARP_BARRIER_SEARCH", "combined"),
    ("LARP_BUFFER_HEAP_SEARCH", "combined"),
    ("LARP_CARD_REFRESH_SEARCH", "owner"),
    ("LARP_CBV_SCRATCH_REUSE", "index"),
    ("LARP_CLAMP_SINGLE", "all"),
    ("LARP_COMPACT_LOOKUP", "combined"),
    ("LARP_COPY_SLAB_BATCH", "native"),
    ("LARP_COPY_SLAB_RETURN", "tracked"),
    ("LARP_COPY_SLAB_SEARCH", "bound"),
    ("LARP_DESCRIPTOR_REUSE", "verified"),
    ("LARP_DETILE_GROUP", "combined"),
    ("LARP_DIRECT_SLAB_FIT", "compact"),
    ("LARP_FED_DIRECT", "1"),
    ("LARP_HEAP_SCATTER", "1"),
    ("LARP_HEAP_SCATTER_GROUP", "mixed"),
    ("LARP_INFLATE_PEERS", "recover"),
    ("LARP_INFLATE_REUSE", "workers64"),
    ("LARP_LAZY_PIPELINES", "0"),
    ("LARP_LOCAL_MESH_DELIVERY", "read"),
    ("LARP_LOCAL_NATIVE", "1"),
    ("LARP_LOCAL_PERFORMANCE", "1"),
    ("LARP_MIP_FOOTPRINTS", "combined"),
    ("LARP_MIP_RECORDS", "combined"),
    ("LARP_NO_MODS", "1"),
    ("LARP_PIPELINE_BLOB_READ", "combined"),
    ("LARP_PSO_BIND_HANDOFF", "spread"),
    ("LARP_PSO_FIRST_BIND_LOCK", "1"),
    ("LARP_PSO_HOLD_REUSE", "fused"),
    ("LARP_PSO_PREBIND", "1"),
    ("LARP_RESIDENCY_TRACKING", "combined"),
    ("LARP_RESOLUTION", "3440x1440"),
    ("LARP_ROOT_CONSTANT_SCAN", "both"),
    ("LARP_ROOT_LOOKUP", "combined"),
    ("LARP_RT", "hardware"),
    ("LARP_RT_BUILD_ORDER", "combined"),
    ("LARP_RT_DECODE_DISPATCH", "reuse"),
    ("LARP_RT_DECODE_REUSE", "pooled"),
    ("LARP_RT_INPUT_WRITES", "span"),
    ("LARP_RT_INSTANCE_SEARCH", "three"),
    ("LARP_RT_INSTANCE_TABLE", "guarded"),
    ("LARP_RT_PACKED_READS", "blocks"),
    ("LARP_RT_POSITION_READS", "adjacent"),
    ("LARP_RT_PREBUILD_MEMO", "combined"),
    ("LARP_RT_TRANSIENT_POOL", "combined"),
    ("LARP_RT_TRIANGLE_COPIES", "pairs"),
    ("LARP_SEND_AS_PREPARED_SEARCH", "regions"),
    ("LARP_SNAPSHOT_MERGE", "combined"),
    ("LARP_SNAPSHOT_RANGES", "bounds"),
    ("LARP_SNAPSHOT_RETURN", "stream"),
    ("LARP_SNAPSHOT_SCAN", "slots"),
    ("LARP_SNAPSHOT_SCATTER", "chunks"),
    ("LARP_SPLIT_COMMANDS", "combined"),
    ("LARP_TEXTURE_BUDGET_READS", "masked"),
    ("LARP_TEXTURE_INFO_REUSE", "combined"),
    ("LARP_THIN_LARGEST_FIRST", "reuse"),
    ("LARP_THIN_STEAL_SMALLEST", "1"),
    ("LARP_TIGHT_HASH_BUFFERS", "1"),
    ("LARP_UPLOAD_HOLDS", "staged"),
    ("LARP_UPSCALER", "off"),
];

fn exact(mut matches: impl FnMut(&str, &str) -> bool) -> bool {
    EXPECTED.iter().all(|&(key, value)| matches(key, value))
}

pub(crate) fn requested() -> bool {
    !cfg!(all(feature = "windows-performance", feature = "continuation"))
        && exact(|key, expected| std::env::var(key).as_deref() == Ok(expected))
}

pub(crate) fn member(name: &str) -> bool {
    EXPECTED.iter().any(|(key, _)| name.eq_ignore_ascii_case(key))
}

// A separate, unscored run can identify which GPU work dominates.
// The launcher never sets these. Do not accept variant lists, standalone
// timing, or a timed run mixed with the interval score.
fn scripted_profile(mut get: impl FnMut(&str) -> Option<std::ffi::OsString>) -> bool {
    get("LARP_CARD_TIMES").as_deref() == Some(std::ffi::OsStr::new("1"))
        && get("LARP_LOG_HITCH_DETAIL").is_none() && get("LARP_HITCH_MS").is_none()
        && scripted_only(get)
}

// Sample the *existing* two waits on an independent replay. Exclude GPU
// timestamps, which add work to the queues and change the measured waits.
fn scripted_waits(mut get: impl FnMut(&str) -> Option<std::ffi::OsString>) -> bool {
    get("LARP_CARD_TIMES").is_none()
        && get("LARP_LOG_HITCH_DETAIL").as_deref() == Some(std::ffi::OsStr::new("1"))
        && get("LARP_HITCH_MS").as_deref() == Some(std::ffi::OsStr::new("25"))
        && scripted_only(get)
}

fn scripted_only(mut get: impl FnMut(&str) -> Option<std::ffi::OsString>) -> bool {
    [
        ("LARP_EVIDENCE_TELEMETRY", "1"),
        ("LARP_WINDOW_MEMORY", "0"),
    ].iter().all(|&(k, v)| get(k).as_deref() == Some(std::ffi::OsStr::new(v)))
        && ["LARP_EVIDENCE_INVENTORY", "LARP_INPUT_SCRIPT"]
            .iter().all(|k| get(k).is_some_and(|v| !v.is_empty()))
        && ["LARP_LOG_FRAME_INTERVALS", "LARP_LOG_TRIAL_COUNTS", "LARP_CAPTURE",
            "LARP_CAPTURE_SCENE", "LARP_GPU_TIMING"].iter().all(|k| get(k).is_none())
}

pub(crate) fn profiling_request() -> bool {
    scripted_profile(|k| std::env::var_os(k))
}

static APPROVED: OnceLock<(bool, bool, bool)> = OnceLock::new();
#[cfg(feature = "windows-performance")]
static PENDING: OnceLock<(bool, bool, bool)> = OnceLock::new();

pub(crate) fn publish(on: bool, profiling: bool) {
    let waits = on && !profiling && scripted_waits(|k| std::env::var_os(k));
    #[cfg(feature = "windows-performance")]
    let target = &PENDING;
    #[cfg(not(feature = "windows-performance"))]
    let target = &APPROVED;
    let _ = target.set((on, on && profiling, waits));
}

// Mesh delivery must choose a process identity before device creation.
// The candidate is independently checked against its exact vendor, ID
// and UMD. Opening the session still requires the final device decision.
#[cfg(all(feature = "windows-performance", vodka_local_mesh_db))]
pub(crate) fn pending() -> bool {
    PENDING.get().is_some_and(|v| v.0)
}

// The host calls this once, only for gameplay. Rendering requires the
// effective native profile, the bundled replacements and the exact selected
// adapter and driver checked by load_release. A CPU-only launch is insufficient.
#[cfg(feature = "windows-performance")]
pub(crate) fn select_device(rendering: bool) {
    if rendering && let Some(&request) = PENDING.get() {
        let _ = APPROVED.set(request);
    }
}

#[cfg(feature = "windows-performance")]
pub(crate) mod trial_env {
    use std::env::VarError;
    use std::ffi::OsString;

    // The two narrower launcher profiles have separate contracts. They never
    // grant native rendering, an RT decoder, or any of the combined-only keys.
    const STREAMING: &[(&str, &str)] = &[
        ("LARP_LOCAL_PERFORMANCE", "1"), ("LARP_NO_MODS", "1"), ("LARP_RT", "hardware"),
        ("LARP_PIPELINE_BLOB_READ", "borrow"), ("LARP_INFLATE_REUSE", "workers"),
        ("LARP_INFLATE_PEERS", "recover"),
    ];
    const REUSE: &[&str] = &[
        "LARP_DESCRIPTOR_REUSE", "LARP_TEXTURE_INFO_REUSE", "LARP_TEXTURE_BUDGET_READS",
        "LARP_MIP_FOOTPRINTS", "LARP_MIP_RECORDS", "LARP_UPLOAD_HOLDS", "LARP_COMPACT_LOOKUP",
        "LARP_BUFFER_HEAP_SEARCH", "LARP_ROOT_LOOKUP", "LARP_ROOT_CONSTANT_SCAN",
        "LARP_CBV_SCRATCH_REUSE",
    ];

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Tier { Off, Streaming, Reuse }

    fn lower_profile(mut get: impl FnMut(&str) -> Option<OsString>) -> Tier {
        let matches = |value: Option<OsString>, text: &str| value.as_deref() == Some(std::ffi::OsStr::new(text));
        if !STREAMING.iter().all(|&(k, v)| matches(get(k), v)) || get("LARP_LOCAL_NATIVE").is_some() {
            return Tier::Off;
        }
        let reuse = get("LARP_DESCRIPTOR_REUSE").is_some();
        for &(key, expected) in super::EXPECTED {
            if STREAMING.iter().any(|&(name, _)| key == name)
                || matches!(key, "LARP_LAZY_PIPELINES" | "LARP_RESOLUTION" | "LARP_UPSCALER") {
                continue;
            }
            let raw = get(key);
            if reuse && REUSE.contains(&key) {
                if !matches(raw, expected) { return Tier::Off; }
            } else if raw.is_some() {
                return Tier::Off;
            }
        }
        if reuse { Tier::Reuse } else { Tier::Streaming }
    }

    fn lower_value(name: &str, tier: Tier) -> Option<&'static str> {
        if tier != Tier::Off && name == "LARP_PIPELINE_BLOB_READ" {
            return Some("borrow");
        }
        if tier != Tier::Reuse || !REUSE.contains(&name) {
            return None;
        }
        super::EXPECTED.iter().find_map(|&(key, value)| (key == name).then_some(value))
    }

    // Freeze checked values. No selector can opt itself into a wider tier by
    // rereading inherited or changed environment variables after selection.
    fn value(name: &str, approved: bool) -> Option<&'static str> {
        if approved {
            return super::EXPECTED.iter().find_map(|&(key, value)| (key == name).then_some(value));
        }
        static LOWER: std::sync::OnceLock<Tier> = std::sync::OnceLock::new();
        let tier = LOWER.get_or_init(|| lower_profile(|key| std::env::var_os(key)));
        lower_value(name, *tier)
    }

    #[test]
    fn windows_narrow_profiles_only_allow_verified_subsets() {
        let mut vars: std::collections::BTreeMap<_, _> = STREAMING.iter().copied().collect();
        let read = |v: &std::collections::BTreeMap<&str, &str>| lower_profile(|k| v.get(k).map(OsString::from));
        assert_eq!(read(&vars), Tier::Streaming);
        assert_eq!(lower_value("LARP_PIPELINE_BLOB_READ", read(&vars)), Some("borrow"));
        assert_eq!(lower_value("LARP_DESCRIPTOR_REUSE", read(&vars)), None);
        for key in REUSE {
            let &(name, text) = super::EXPECTED.iter().find(|(k, _)| k == key).unwrap();
            vars.insert(name, text);
        }
        assert_eq!(read(&vars), Tier::Reuse);
        for key in REUSE {
            assert!(lower_value(key, read(&vars)).is_some());
            let mut incomplete = vars.clone();
            incomplete.remove(key);
            assert_eq!(read(&incomplete), Tier::Off);
        }
        for key in ["LARP_RT_POSITION_READS", "LARP_RT_PACKED_READS", "LARP_LOCAL_NATIVE"] {
            assert_eq!(lower_value(key, read(&vars)), None);
            let mut unexpected = vars.clone();
            unexpected.insert(key, "1");
            assert_eq!(read(&unexpected), Tier::Off);
        }
    }

    pub(crate) fn var(name: &str) -> Result<String, VarError> {
        value(name, super::approved()).map(str::to_owned).ok_or(VarError::NotPresent)
    }

    pub(crate) fn var_os(name: &str) -> Option<OsString> {
        value(name, super::approved()).map(OsString::from)
    }
}

#[inline]
pub(crate) fn observing_waits() -> bool {
    APPROVED.get().is_some_and(|v| v.2) && crate::joint::rendering()
}

#[inline]
pub(crate) fn approved() -> bool {
    APPROVED.get().is_some_and(|v| v.0)
}

#[inline]
pub(crate) fn profiling() -> bool {
    APPROVED.get().is_some_and(|v| v.1)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_wait_recording_never_overlaps_a_score_capture_or_gpu_timing() {
        let env = std::collections::BTreeMap::from([
            ("LARP_EVIDENCE_TELEMETRY", "1"), ("LARP_WINDOW_MEMORY", "0"),
            ("LARP_INPUT_SCRIPT", "walk"), ("LARP_EVIDENCE_INVENTORY", "inventory"),
            ("LARP_LOG_HITCH_DETAIL", "1"), ("LARP_HITCH_MS", "25"),
        ]);
        let check = |v: &std::collections::BTreeMap<&str, &str>| {
            let read = |k: &str| v.get(k).copied().map(std::ffi::OsString::from);
            (scripted_waits(read), scripted_profile(read))
        };
        assert_eq!(check(&env), (true, false));
        for &k in env.keys() {
            let mut copy = env.clone();
            copy.remove(k);
            assert_eq!(check(&copy), (false, false));
            copy.insert(k, "");
            assert_eq!(check(&copy), (false, false));
        }
        for k in ["LARP_CARD_TIMES", "LARP_LOG_FRAME_INTERVALS", "LARP_LOG_TRIAL_COUNTS",
            "LARP_CAPTURE", "LARP_CAPTURE_SCENE", "LARP_GPU_TIMING"] {
            let mut copy = env.clone();
            copy.insert(k, "1");
            assert_eq!(check(&copy), (false, false));
        }
    }

    #[test]
    fn local_card_timing_is_a_separate_scripted_observation_only() {
        let env = std::collections::BTreeMap::from([
            ("LARP_CARD_TIMES", "1"), ("LARP_EVIDENCE_TELEMETRY", "1"),
            ("LARP_WINDOW_MEMORY", "0"), ("LARP_INPUT_SCRIPT", "walk"),
            ("LARP_EVIDENCE_INVENTORY", "inventory"),
        ]);
        let ok = |v: &std::collections::BTreeMap<&str, &str>| {
            scripted_profile(|k| v.get(k).copied().map(std::ffi::OsString::from))
        };
        assert!(ok(&env));
        for key in env.keys() {
            let mut copy = env.clone();
            copy.remove(key);
            assert!(!ok(&copy));
            copy.insert(*key, "");
            assert!(!ok(&copy));
        }
        for (key, value) in [
            ("LARP_LOG_FRAME_INTERVALS", "1"), ("LARP_CAPTURE", "screen"),
            ("LARP_LOG_TRIAL_COUNTS", "1"), ("LARP_CARD_TIMES", "variants:external"),
            ("LARP_GPU_TIMING", "0"), ("LARP_WINDOW_MEMORY", "1"),
        ] {
            let mut copy = env.clone();
            copy.insert(key, value);
            assert!(!ok(&copy));
        }
        assert!(!member("LARP_CARD_TIMES"));
    }

    #[test]
    fn combined_native_requires_every_launcher_value_and_no_debug_controls() {
        let pairs: std::collections::BTreeMap<_, _> = EXPECTED.iter().copied().collect();
        assert_eq!(pairs.len(), EXPECTED.len());
        assert!(exact(|k, v| pairs.get(k) == Some(&v)));
        for (name, value) in pairs.iter() {
            assert!(member(&name.to_ascii_lowercase()));
            assert!(name.starts_with("LARP_") && !value.is_empty());
            let mut changed = pairs.clone();
            changed.remove(name);
            assert!(!exact(|k, v| changed.get(k) == Some(&v)));
            changed.insert(*name, "invalid");
            assert!(!exact(|k, v| changed.get(k) == Some(&v)));
        }
        for held in ["LARP_CAPTURE", "LARP_SUBRENDER_WORKERS", "LARP_THIN_THREADS",
                     "VODKA_TEST_JOINT", "LARP_PSO_BIND_TRACE_US", "LARP_PSO_PREBIND_EXTRA"] {
            assert!(!member(held));
        }
    }
}
