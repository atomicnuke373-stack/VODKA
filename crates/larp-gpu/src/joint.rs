//! The opt-in combined comparison uses the same code paths for observation,
//! images and elapsed-time runs. No switch here changes a player setting.
use std::ffi::OsString;
use std::sync::OnceLock;

const FLAG: &str = "VODKA_TEST_JOINT";
const TILES: &str = "VODKA_TEST_PRIVATE_TILES";
const OWN: &str = "LARP_ALIAS_OWN";
const DONOR: &str = "VODKA_TEST_TEXTURE_DONOR";
// Keep the ordinary alias defaults identical across both 7 GiB arms.
// WHOLE, SHARE and MIN are also denied in the common profile below.
const TILE_EXCLUDE: &[&str] = &[
    "LARP_ALIAS_SHARE_MIN",
    "LARP_ALIAS_TILED",
    "LARP_ALIAS_OVERLAP_LIMIT",
    "LARP_ALIAS_LET_GO",
    "LARP_ALIAS_DIRECT",
    "LARP_ALIAS_POOL_DUMP",
    "LARP_RESIDENCY_ALIAS_POOL",
    "LARP_RESET_TARGET_VIEWS",
    "LARP_POOL_PACK",
    "LARP_UHD_PACK",
];
const REQUIRED: &[(&str, &str)] = &[
    ("VODKA_TEST_FOLLOW_PRIMARY", "1"),
    ("VODKA_TEST_COMBINED", "active"),
    ("LARP_NO_MODS", "1"),
    ("LARP_EVIDENCE_TELEMETRY", "1"),
    ("LARP_RESOLUTION", "3440x1440"),
    ("LARP_RT", "hardware"),
    ("LARP_WINDOW_MEMORY", "0"),
    ("LARP_LAZY_PIPELINES", "0"),
    ("LARP_REFLEX_OVERLAP", "1"),
    ("LARP_FED_DIRECT", "1"),
    ("LARP_ARENA_KEEP", "128"),
    ("LARP_INFLATE_CACHE_MB", "128"),
];

const EXCLUDE: &[&str] = &[
    "LARP_REFLEX_CPU_SLEEP",
    "LARP_FRAME_PACING",
    "LARP_PRESENT_GATE",
    "LARP_FRAME_WAITABLE_TIMER",
    "LARP_SUBMIT_AHEAD",
    "LARP_ONE_QUEUE",
    "LARP_NATIVE_ASYNC_RECORDING",
    "LARP_SUBRENDER_WORKERS",
    "LARP_ASYNC_COMPUTE",
    "LARP_CARD_CLOCK",
    "LARP_GPU_TIMING",
    "LARP_SHADER_PROFILES",
    "LARP_RECORD",
    "LARP_INLINE_GRAPHICS_BIND",
    "LARP_MESH_DRAIN",
    "LARP_ALLOCATOR_RESETS",
    "LARP_TEXTURE_DROP",
    "LARP_ADAPTIVE_MIP_LIMITS",
    "LARP_STREAM_SPEED_RULE",
    "LARP_ALIAS_WHOLE",
    "LARP_ALIAS_MIN",
    "LARP_TEX_BLOCK_MB",
    "LARP_GEOMETRY_CHUNK_MB",
    "LARP_COPY_ADMIT_RESERVE_MB",
    "VODKA_SCOPED_BARRIERS",
    "LARP_INLINE_COMPUTE",
    "LARP_INLINE_COMPUTE_V2",
    "LARP_ALIAS_SHARE",
    "LARP_GEOMETRY_FULLEST_FIRST",
    "LARP_TILES_AFTER_COPIES",
    "LARP_THIN_LARGEST_FIRST",
    "LARP_THIN_STEAL_SMALLEST",
    "LARP_PSO_BIND_TRACE_US",
    "LARP_DEFER_LISTS",
    "LARP_DEFER_CLOSE",
    "LARP_THIN_THREADS",
    "LARP_THIN_PRIORITY",
    "LARP_THIN_EARLY_PRIORITY",
    "LARP_THIN_PREFIX_FLUSH",
    "LARP_THIN_BACKGROUND_MAX",
];

const TRACE: &[(&str, &str)] = &[
    ("LARP_THIN_TRACE_MS", "8"),
    ("LARP_HITCH_MS", "27"),
    ("LARP_LOG_HITCH_DETAIL", "1"),
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    Off,
    Active,
    Active5,
    Audit,
    Visual,
    Visual5,
    Memory,
    Measure,
    Qwork8,
    Qwork5,
    Qtime8,
    Qtime5,
    Gatewatch8,
    Pwork8,
}

// Publish the optional pair together with the successfully validated mode.
// None means the original profile. Some(false) observes the eager backing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Profile {
    mode: Mode,
    tiles: Option<bool>,
    donor: Option<bool>,
}

const OFF: Profile = Profile {
    mode: Mode::Off,
    tiles: None,
    donor: None,
};

fn other(name: &str) -> bool {
    let key = name.to_ascii_uppercase();
    (key.starts_with("LARP_THIN_") && key != "LARP_THIN_TRACE_MS")
        || key.starts_with("LARP_CARRIER_")
        || key.starts_with("VODKA_TEST_")
            && name != TILES && name != DONOR
            && !matches!(
                key.as_str(),
                FLAG | "VODKA_TEST_COMBINED"
                    | "VODKA_TEST_FOLLOW_PRIMARY"
                    | "VODKA_TEST_NATIVE_BANDS"
                    | "VODKA_TEST_JOINT_PLAN"
            )
}

// Two observational forms of the same frozen gameplay plan. Only the
// native five-worker arm may use the existing native recording switch.
const NATIVE: &str = "LARP_NATIVE_ASYNC_RECORDING";
const QUEUE_CONTROLS: &[(&str, &str)] = &[
    ("LARP_LOG", "info"),
    ("LARP_ULTRAWIDE", "0"),
    ("LARP_WEATHER_FIX", "1"),
    ("LARP_RAIN_FIX", "1"),
    ("LARP_OVERLAY_THEME", "ember"),
    ("LARP_DS_TRIGGER_STRENGTH", "strong"),
];
const QUEUE_INPUTS: &[&str] = &[
    "VODKA_TEST_JOINT_PLAN",
    "LARP_MNK_BINDINGS",
    "LARP_SHADER_REPLACE",
    "LARP_GAME_DIR",
    "LARP_DATA_DIR",
    "LARP_CACHE_DIR",
    "LARP_DLSS_PATH",
    "LARP_XESS_PATH",
    "LARP_FSR_PATH",
    "LARP_STREAMLINE_DIR",
    "LARP_EVIDENCE_INVENTORY",
    "LARP_INPUT_SCRIPT",
];

fn queue_role(name: Option<&str>) -> Option<Mode> {
    match name? {
        "pwork8" => Some(Mode::Pwork8),
        "qwork8" => Some(Mode::Qwork8),
        "qwork5" => Some(Mode::Qwork5),
        "qtime8" => Some(Mode::Qtime8),
        "qtime5" => Some(Mode::Qtime5),
        "gatewatch8" => Some(Mode::Gatewatch8),
        _ => None,
    }
}

fn queue_profiled(mode: Mode) -> bool {
    matches!(mode, Mode::Qwork8 | Mode::Qwork5 | Mode::Pwork8)
}

pub(crate) fn queue_work() -> bool {
    MODE.get().is_some_and(|p| matches!(p.mode, Mode::Qwork8 | Mode::Qwork5))
}

/// Select the same optional sibling at pipeline creation and at draw time.
/// Native promotion never asks for timers or changes the stock blob key.
#[inline]
pub(crate) fn pixel_promoted() -> bool {
    crate::pipeline::host::variant_replay::promoted_request().is_some()
}

// A separate timing run. This arm never rotates compute choices, enables
// the frozen geometry option, records pictures or counts as elapsed FPS.
#[inline]
pub(crate) fn measuring_pixel_promotion() -> bool {
    MODE.get().is_some_and(|p| p.mode == Mode::Pwork8)
}

// Same frozen plan and controls as qtime8, with private CPU observations.
#[inline]
pub(crate) fn gate_watch() -> bool {
    #[cfg(feature = "local-performance")]
    if crate::local_performance::combined::observing_waits() {
        return true;
    }
    MODE.get().is_some_and(|p| p.mode == Mode::Gatewatch8)
}

// A fixed geometry sibling requires an explicit frozen plan and a
// matching visual replay. The timing audit and queue controls remain independent.
fn accepts_geometry(mode: Mode) -> bool {
    matches!(mode, Mode::Active | Mode::Visual | Mode::Active5 | Mode::Visual5)
}

pub(crate) fn fixed_geometry() -> bool {
    MODE.get().is_some_and(|p| accepts_geometry(p.mode))
}

// Only an unscored visual comparison uses the existing diagnostic logger.
const VISUAL_LOG: &str =
    "info,larp_gpu::dlss::nr::timing=debug,larp_gpu::heapfeed=debug,larp_gpu::shadow::typed=debug";

fn native_replay(requested: Option<&str>) -> bool {
    matches!(requested, Some("active5" | "visual5"))
}

fn replay_excludes(requested: Option<&str>, name: &str) -> bool {
    if requested == Some("visual5") && matches!(name, "LARP_CAPTURE_SCENE" | "LARP_CAPTURE" | "LARP_CAPTURE_FRAMES") {
        return false;
    }
    unexpected(queue_role(requested).is_some() || native_replay(requested), name)
}

// For the queue comparison use only the exact private launch vocabulary.
// All other profiles retain the original exclusions. No probe may be
// silently activated by an inherited variable with an unfamiliar name.
fn unexpected(queue: bool, name: &str) -> bool {
    if !queue {
        return other(name);
    }
    let upper = name.to_ascii_uppercase();
    if !upper.starts_with("LARP_") && !upper.starts_with("VODKA_") {
        return false;
    }
    !matches!(
        name,
        FLAG | NATIVE | "LARP_LOG_FRAME_INTERVALS" | "LARP_CARD_TIMES"
    ) && !QUEUE_INPUTS.contains(&name)
        && !REQUIRED
            .iter()
            .chain(QUEUE_CONTROLS)
            .any(|&(k, _)| k == name)
}

fn choose(
    requested: Option<&str>,
    gameplay: bool,
    mixed: bool,
    launch_limit: u64,
    get: impl Fn(&str) -> Option<OsString>,
) -> Profile {
    let value = |k: &str, v: &str| get(k).is_some_and(|s| s == v);
    let absent = |k: &str| get(k).is_none();
    let queue = queue_role(requested);
    let native = matches!(queue, Some(Mode::Qwork5 | Mode::Qtime5)) || native_replay(requested);
    if !gameplay
        || mixed
        || !REQUIRED.iter().all(|&(k, v)| value(k, v))
        || EXCLUDE
            .iter()
            .any(|&k| !(native && k == NATIVE) && !absent(k))
    {
        return OFF;
    }
    // Neither switch is legal by itself. Ordinary memory trials keep their
    // previous controls. The two opt-in arms differ only by the defer bit.
    let tiles = if absent(OWN) && absent(TILES) {
        None
    } else if requested == Some("memory")
        && launch_limit == 7 << 30
        && value(OWN, "26")
        && (value(TILES, "observe") || value(TILES, "1"))
        && TILE_EXCLUDE.iter().all(|k| absent(k))
    {
        Some(value(TILES, "1"))
    } else {
        return OFF;
    };
    // Exact auxiliary arm of the existing unscored joint memory run.
    // No fallback to a stand-alone experiment when the plan is refused.
    let donor = if absent(DONOR) {
        None
    } else if requested == Some("memory")
        && launch_limit == 7 << 30
        && (value(DONOR, "observe") || value(DONOR, "1"))
        && TILE_EXCLUDE.iter().all(|k| absent(k))
        && ["LARP_COMPACT_TEXTURES", "LARP_TEXTURE_ALLOC_INFO_CACHE", "LARP_TEXHEAP_FAST_SEARCH"]
            .iter().all(|k| absent(k))
    {
        Some(value(DONOR, "1"))
    } else {
        return OFF;
    };
    let timed = value("LARP_LOG_FRAME_INTERVALS", "1");
    let no_time = absent("LARP_LOG_FRAME_INTERVALS");
    let profiled = value("LARP_CARD_TIMES", "1");
    let clear = TRACE.iter().all(|&(k, _)| absent(k));
    let pictures = ["LARP_CAPTURE_SCENE", "LARP_CAPTURE", "LARP_CAPTURE_FRAMES"];
    let no_pictures = pictures.iter().all(|k| absent(k));
    let no_budget = [
        "VODKA_TEST_NATIVE_BANDS",
        "LARP_CARD_HEAP_MB",
        "LARP_MEM_LOG",
    ]
    .iter()
    .all(|k| absent(k));
    let elapsed = timed && absent("LARP_CARD_TIMES") && no_pictures && no_budget;
    if let Some(mode) = queue {
        let timing_ok = if queue_profiled(mode) {
            profiled && no_time && no_pictures && no_budget
        } else {
            elapsed
        };
        if !timing_ok
            || !clear
            || tiles.is_some()
            || launch_limit != u64::MAX
            || !requested.is_some_and(|name| value(FLAG, name))
            || (native && !value(NATIVE, "1"))
            || !absent("LARP_ASYNC_PRELUDE_SPLIT")
            || !QUEUE_CONTROLS.iter().all(|&(k, v)| value(k, v))
            || !QUEUE_INPUTS
                .iter()
                .all(|k| get(k).is_some_and(|s| !s.is_empty()))
        {
            return OFF;
        }
        return Profile { mode, tiles: None, donor: None };
    }
    if native_replay(requested) {
        let mode = match requested {
            Some("active5") if elapsed => Mode::Active5,
            Some("visual5") if no_time && no_budget && profiled && value("LARP_CAPTURE_SCENE", "1")
                && pictures.iter().all(|k| get(k).is_some_and(|s| !s.is_empty())) => Mode::Visual5,
            _ => return OFF,
        };
        if !clear || !value(NATIVE, "1") || !requested.is_some_and(|name| value(FLAG, name))
            || !absent("LARP_ASYNC_PRELUDE_SPLIT") || launch_limit != u64::MAX
            || !QUEUE_CONTROLS.iter().all(|&(k, expected)| {
                let capture = mode == Mode::Visual5 && k == "LARP_LOG";
                value(k, if capture { VISUAL_LOG } else { expected })
            })
            || !QUEUE_INPUTS.iter().all(|k| get(k).is_some_and(|s| !s.is_empty()))
        {
            return OFF;
        }
        return Profile { mode, tiles: None, donor: None };
    }
    let mode = match requested {
        Some("active") if elapsed && clear => Mode::Active,
        Some("measure")
            if clear
                && no_time
                && no_pictures
                && no_budget
                && profiled
                && !absent("VODKA_TEST_JOINT_PLAN") =>
        {
            Mode::Measure
        }
        Some("audit") if elapsed && TRACE.iter().all(|&(k, v)| value(k, v)) => Mode::Audit,
        Some("visual")
            if clear
                && no_time
                && no_budget
                && profiled
                && value("LARP_CAPTURE_SCENE", "1")
                && pictures
                    .iter()
                    .all(|k| get(k).is_some_and(|s| !s.is_empty())) =>
        {
            Mode::Visual
        }
        Some("memory")
            if clear
                && no_time
                && no_pictures
                && profiled
                && value("VODKA_TEST_NATIVE_BANDS", "1")
                && value("LARP_MEM_LOG", "1")
                && value("LARP_CARD_HEAP_MB", "32") =>
        {
            Mode::Memory
        }
        _ => return OFF,
    };
    Profile { mode, tiles, donor }
}

static MODE: OnceLock<Profile> = OnceLock::new();

#[cfg(feature = "native-profile")]
pub(super) fn overrides(key: &str) -> bool {
    EXCLUDE.contains(&key) || TILE_EXCLUDE.contains(&key) || key == OWN
}

// Called only on the gameplay device, after adapter selection. There is no
// environment discovery in a draw, no activation during preparation and
// no change to the shader cache key.
pub(crate) fn arm(device: u32, driver: Option<u64>) {
    // A release never interprets lab switches or opens a choice list.
    if cfg!(feature = "native-profile") {
        return;
    }
    let Some(flag) = std::env::var_os(FLAG) else {
        return;
    };
    let supported = !cfg!(feature = "diagnostics")
        && !larp_tracy::ON
        && crate::vendor::selected()
        && crate::vendor::supports_band_trial()
        && !crate::gamedisplay::memory_enabled()
        && !crate::rrraw::configured()
        && !crate::rrraw::armed()
        && larp_shader::emit::supports_mesh_timing();
    let queue = queue_role(flag.to_str()).is_some();
    let mixed = std::env::vars_os().any(|(name, _)| replay_excludes(flag.to_str(), &name.to_string_lossy()));
    // The CLI sets the cap before gameplay device creation. Passing MAX
    // distinguishes this exact launch request from a smaller DXGI budget.
    let profile = choose(
        flag.to_str(),
        supported,
        mixed,
        crate::cardmem::effective_budget(u64::MAX),
        |k| std::env::var_os(k),
    );
    let mode = profile.mode;
    if mode == Mode::Off || MODE.get().is_some() {
        tracing::warn!("combined renderer: rejected request");
        return;
    }
    if let Some(path) = std::env::var_os("VODKA_TEST_JOINT_PLAN") {
        if !crate::pipeline::host::variant_replay::plan::load(
            std::path::Path::new(&path),
            device,
            driver,
            mode == Mode::Measure,
            accepts_geometry(mode),
            mode == Mode::Pwork8,
        ) {
            tracing::warn!("combined renderer: rejected choice plan");
            return;
        }
    } else if mode == Mode::Measure || queue || native_replay(flag.to_str()) {
        return;
    }
    if MODE.set(profile).is_ok() {
        tracing::info!(?mode, "combined renderer: active");
        if let Some(exchange) = profile.donor {
            tracing::info!(exchange, limit_mb = 7168u32, "joint memory: texture donor");
        }
        if let Some(defer) = profile.tiles {
            tracing::info!(defer, limit_mb = 7168u32, "joint memory: private tile pair");
        }
    } else {
        tracing::warn!("combined renderer: repeated gameplay initialization");
    }
}

/// Driver-checked GPU implementation and its command lifetime guarantees.
/// These remain in force when a validated local policy owns CPU choices.
#[inline]
pub(crate) fn rendering() -> bool {
    #[cfg(feature = "native-profile")]
    { crate::continuation::enabled() }
    #[cfg(not(feature = "native-profile"))]
    { MODE.get().is_some() }
}

/// The fixed profile normally owns all choices. The private combined
/// launch supplies its own checked dispatch grouping, slab index,
/// decompression and RT decode policies instead of layering two owners.
#[inline]
fn fixed_policy(enabled: bool) -> bool {
    #[cfg(feature = "local-performance")]
    if crate::local_performance::combined::approved() {
        return false;
    }
    enabled
}

/// Only private comparisons can select this policy independently of the GPU.
#[cfg(feature = "local-performance")]
#[inline]
pub fn combined_experiments() -> bool {
    crate::local_performance::combined::approved()
}

#[inline]
pub fn active() -> bool {
    fixed_policy(rendering())
}

#[inline]
pub fn reuse() -> bool {
    #[cfg(feature = "native-profile")]
    { fixed_policy(crate::continuation::reuse()) }
    #[cfg(not(feature = "native-profile"))]
    { active() }
}

#[inline]
pub fn auditing() -> bool {
    MODE.get().is_some_and(|p| p.mode == Mode::Audit)
}

#[inline]
pub(crate) fn memory() -> bool {
    MODE.get().is_some_and(|p| p.mode == Mode::Memory)
}

#[inline]
pub(crate) fn private_tiles() -> Option<bool> {
    MODE.get().and_then(|p| p.tiles)
}

#[inline]
pub(crate) fn texture_donor() -> Option<bool> {
    MODE.get().filter(|p| p.mode == Mode::Memory).and_then(|p| p.donor)
}

pub(crate) fn report(frame: u64) {
    crate::draw::pixel_shift::report(frame);
    crate::draw::indirect_pixel::promoted::report(frame);
    if gate_watch() {
        crate::host::scratch_demand::report(frame);
    }
    if auditing() {
        tracing::info!(frame, "combined renderer: progress");
        crate::signature::report(frame);
        crate::list::worker_cost_report(frame);
        crate::host::scratch_demand::report(frame);
        crate::joint_gpu::report(frame);
        #[cfg(feature = "compiler-trials")]
        crate::host::twins27::report(frame);
        crate::draw::combined::report(frame);
        crate::pipeline::host::decal_route::report(frame);
        crate::draw::indirect_pixel::report(frame);
        crate::draw::tile_gs::report(frame);
        crate::draw::words::report(frame);
        crate::directslab::report_trial(frame);
    }
    #[cfg(all(feature = "local-performance", not(feature = "continuation")))]
    crate::host::twins27::report_profile(frame);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    type Map = BTreeMap<&'static str, &'static str>;
    fn setup() -> Map {
        let mut data = REQUIRED.iter().copied().collect::<Map>();
        data.insert("LARP_LOG_FRAME_INTERVALS", "1");
        data
    }
    fn check(name: &str, map: &Map) -> Mode {
        choose(Some(name), true, map.keys().any(|k| other(k)), 7 << 30, |k| {
            map.get(k).map(OsString::from)
        }).mode
    }
    #[test]
    fn five_worker_replay_needs_its_exact_role_and_inputs() {
        for (name, mode) in [("active5", Mode::Active5), ("visual5", Mode::Visual5)] {
            let mut base = queue_map(name);
            if name == "visual5" {
                base.remove("LARP_LOG_FRAME_INTERVALS");
                base.insert("LARP_CARD_TIMES", "1");
                base.insert("LARP_CAPTURE_SCENE", "1");
                base.insert("LARP_LOG", VISUAL_LOG);
                base.insert("LARP_CAPTURE", "scene");
                base.insert("LARP_CAPTURE_FRAMES", "500");
            }
            let run = |m: &Map, limit| {
                let mixed = m.keys().any(|k| replay_excludes(Some(name), k));
                choose(Some(name), true, mixed, limit, |k| m.get(k).map(OsString::from)).mode
            };
            assert_eq!(run(&base, u64::MAX), mode);
            assert_eq!(run(&base, 7 << 30), OFF.mode);
            let mut cross = base.clone();
            cross.insert("LARP_LOG", if name == "visual5" { "info" } else { VISUAL_LOG });
            assert_eq!(run(&cross, u64::MAX), OFF.mode);
            for &k in base.keys() {
                let mut missing = base.clone();
                missing.remove(k);
                assert_eq!(run(&missing, u64::MAX), OFF.mode, "missing {k}");
                missing.insert(k, "");
                assert_eq!(run(&missing, u64::MAX), OFF.mode, "empty {k}");
            }
            for k in ["LARP_OTHER", "LARP_CAPTURE_OTHER", "LARP_ASYNC_PRELUDE_SPLIT",
                "LARP_CARD_HEAP_MB", "VODKA_TEST_NATIVE_BANDS", "VODKA_UNKNOWN",
                if name == "visual5" { "LARP_LOG_FRAME_INTERVALS" } else { "LARP_CAPTURE" }]
            {
                let mut extra = base.clone();
                extra.insert(k, "1");
                assert_eq!(run(&extra, u64::MAX), OFF.mode, "mixed {k}");
            }
        }
    }

    #[test]
    fn fixed_mesh_is_exclusive_to_elapsed_and_visual_replay() {
        for allowed in [Mode::Active, Mode::Visual, Mode::Active5, Mode::Visual5] {
            assert!(accepts_geometry(allowed));
        }
        for rejected in [OFF.mode, Mode::Audit, Mode::Measure, Mode::Memory, Mode::Gatewatch8,
            Mode::Qtime5, Mode::Qtime8, Mode::Qwork5, Mode::Qwork8, Mode::Pwork8]
        {
            assert!(!accepts_geometry(rejected));
        }
    }

    fn queue_map(role: &'static str) -> Map {
        let mut m = setup();
        m.extend(QUEUE_CONTROLS.iter().copied());
        for &k in QUEUE_INPUTS {
            m.insert(k, "fixture");
        }
        m.insert(FLAG, role);
        if role.ends_with('5') {
            m.insert(NATIVE, "1");
        }
        if role.starts_with("qwork") || role == "pwork8" {
            m.remove("LARP_LOG_FRAME_INTERVALS");
            m.insert("LARP_CARD_TIMES", "1");
        }
        m
    }

    fn queue_check(name: &str, m: &Map, game: bool, limit: u64) -> Profile {
        let scope = queue_role(Some(name)).is_some();
        choose(Some(name), game, m.keys().any(|k| unexpected(scope, k)), limit, |k| {
            m.get(k).map(OsString::from)
        })
    }

    #[test]
    fn queue_arms_only_accept_exact_frozen_recording_and_pacing_controls() {
        for (role, mode) in [
            ("qtime8", Mode::Qtime8),
            ("gatewatch8", Mode::Gatewatch8),
            ("qtime5", Mode::Qtime5),
            ("qwork8", Mode::Qwork8),
            ("pwork8", Mode::Pwork8),
            ("qwork5", Mode::Qwork5),
        ] {
            let data = queue_map(role);
            let run = |m: &Map| queue_check(role, m, true, u64::MAX);
            assert_eq!(run(&data), Profile { mode, tiles: None, donor: None });
            assert_eq!(queue_profiled(mode), role.starts_with("qwork") || role == "pwork8");
            assert_eq!(queue_check(role, &data, false, u64::MAX), OFF);
            assert_eq!(queue_check(role, &data, true, 7 << 30), OFF);
            for &k in data.keys() {
                let mut m = data.clone();
                m.remove(k);
                assert_eq!(run(&m), OFF, "{role} missing {k}");
                m.insert(k, "");
                assert_eq!(run(&m), OFF, "{role} empty {k}");
                if !QUEUE_INPUTS.contains(&k) {
                    m.insert(k, "invalid");
                    assert_eq!(run(&m), OFF, "{role} invalid {k}");
                }
            }
            for &tag in &["pwork8", "pwork5", "qwork8", "qwork5", "qtime8", "qtime5", "Qtime5", "qwork6", "gatewatch8", "gatewatch5"] {
                if tag != role {
                    assert_eq!(queue_check(tag, &data, true, u64::MAX), OFF);
                }
            }
            for key in EXCLUDE.iter().copied().chain([
                OWN,
                TILES,
                "LARP_ASYNC_PRELUDE_SPLIT",
                "LARP_CARD_TIMES",
                "LARP_LOG_FRAME_INTERVALS",
                "LARP_CAPTURE",
                "LARP_CAPTURE_SCENE",
                "LARP_CAPTURE_FRAMES",
                "LARP_MEM_LOG",
                "LARP_CARD_HEAP_MB",
                "VODKA_TEST_NATIVE_BANDS",
                "VODKA_TEST_THIN_CLOCK",
                "VODKA_SCOPED_BARRIERS",
                "LARP_THIN_TRACE_MS",
                "LARP_LOG_HITCH_DETAIL",
                "LARP_HITCH_MS",
                "LARP_FUTURE_SWITCH",
                "vodka_test_joint",
                "larp_native_async_recording",
            ]) {
                if data.contains_key(key) {
                    continue;
                }
                for v in ["", "0", "1", "always", "auto", "7"] {
                    let mut m = data.clone();
                    m.insert(key, v);
                    assert_eq!(run(&m), OFF, "{role} unexpected {key}={v}");
                }
            }
        }
    }

    #[test]
    fn queue_roles_leave_ordinary_isolation_and_measurement_unchanged() {
        for mode in [
            Mode::Off,
            Mode::Active,
            Mode::Audit,
            Mode::Visual,
            Mode::Memory,
            Mode::Measure,
        ] {
            assert!(!queue_profiled(mode));
        }
        for key in [
            "LARP_FUTURE_SWITCH",
            NATIVE,
            "VODKA_TEST_JOINT",
            TILES,
            "LARP_THIN_OTHER",
        ] {
            assert_eq!(unexpected(false, key), other(key));
        }
        for key in ["PATH", "SystemRoot"] {
            assert!(!unexpected(true, key));
        }
        for name in ["active", "audit", "measure", "memory", "visual"] {
            let mut m = queue_map("qtime5");
            m.insert(FLAG, name);
            assert_eq!(queue_check(name, &m, true, u64::MAX), OFF);
        }
    }

    #[test]
    fn joint_profile_requires_every_control_and_isolation() {
        let base = setup();
        assert_eq!(check("active", &base), Mode::Active);
        for name in ["", "Active", "audit", "visual", "memory", "1"] {
            assert_eq!(check(name, &base), Mode::Off);
        }
        for key in base.keys() {
            let mut m = base.clone();
            m.remove(*key);
            assert_eq!(check("active", &m), Mode::Off);
            m.insert(*key, "invalid");
            assert_eq!(check("active", &m), Mode::Off);
        }
        for k in EXCLUDE.iter().copied().chain([
            OWN,
            TILES,
            "LARP_CARD_TIMES",
            "LARP_CAPTURE",
            "LARP_CAPTURE_FRAMES",
            "LARP_HITCH_MS",
            "LARP_CARD_HEAP_MB",
            "LARP_MEM_LOG",
            "LARP_CAPTURE_SCENE",
            "VODKA_TEST_HOLD_US",
            "VODKA_TEST_NATIVE_BANDS",
            "vodka_test_slab_index",
            "VODKA_TEST_THIN_CLOCK",
            "larp_thin_threads",
            "LARP_THIN_NEW",
            "larp_carrier_run_words",
        ]) {
            let mut m = base.clone();
            m.insert(k, "1");
            assert_eq!(check("active", &m), Mode::Off, "{k}");
        }
        assert_eq!(
            choose(Some("active"), false, false, 7 << 30, |k| base
                .get(k)
                .map(OsString::from))
            .mode,
            Mode::Off
        );
    }

    #[test]
    fn texture_donor_requires_exact_memory_profile_and_preserves_tile_arms() {
        let mut base = setup();
        base.remove("LARP_LOG_FRAME_INTERVALS");
        base.extend([("LARP_CARD_TIMES", "1"), ("LARP_MEM_LOG", "1"),
            ("LARP_CARD_HEAP_MB", "32"), ("VODKA_TEST_NATIVE_BANDS", "1")]);
        let seven = 7 << 30;
        let run = |map: &Map| queue_check("memory", map, true, seven);
        assert_eq!(run(&base), Profile { mode: Mode::Memory, tiles: None, donor: None });
        for (tag, exchange) in [("1",true),("observe",false)] {
            let mut map = base.clone();
            map.insert(DONOR,tag);
            let exact = Profile { mode: Mode::Memory, tiles: None, donor: Some(exchange) };
            assert_eq!(run(&map), exact);
            for cap in [0,seven-1,seven+1,8 << 30,u64::MAX] {
                assert_eq!(queue_check("memory",&map,true,cap),OFF);
            }
            assert_eq!(queue_check("memory",&map,false,seven),OFF);
            for name in ["active","visual","measure","audit","qtime8"] {
                assert_eq!(queue_check(name,&map,true,seven),OFF);
            }
            for k in base.keys() {
                let mut missing = map.clone();
                missing.remove(k);
                assert_eq!(run(&missing),OFF);
            }
            for k in ["LARP_COMPACT_TEXTURES","LARP_TEXTURE_ALLOC_INFO_CACHE","LARP_TEXHEAP_FAST_SEARCH",
                "VODKA_TEST_TEXTURE_DONOR_OTHER","LARP_CAPTURE","LARP_LOG_FRAME_INTERVALS","LARP_ALIAS_DIRECT"] {
                let mut mixed = map.clone();
                mixed.insert(k,"1");
                assert_eq!(run(&mixed),OFF);
            }
            for (other,defer) in [("1",true),("observe",false)] {
                let mut tiles = map.clone();
                tiles.extend([(OWN,"26"),(TILES,other)]);
                assert_eq!(run(&tiles), Profile {tiles: Some(defer), ..exact});
                tiles.remove(OWN);
                assert_eq!(run(&tiles),OFF);
            }
        }
        for wrong in ["0","true",""," observe","Observe","1 "] {
            let mut map = base.clone();
            map.insert(DONOR,wrong);
            assert_eq!(run(&map),OFF);
        }
        assert!(other("vodka_test_texture_donor"));
    }

    #[test]
    fn joint_private_tiles_require_the_exact_unscored_seven_gib_pair() {
        let mut original = setup();
        original.remove("LARP_LOG_FRAME_INTERVALS");
        original.extend([
            ("LARP_CARD_TIMES", "1"),
            ("LARP_MEM_LOG", "1"),
            ("LARP_CARD_HEAP_MB", "32"),
            ("VODKA_TEST_NATIVE_BANDS", "1"),
        ]);
        let inspect = |name: &str, env: &Map, cap, supported| {
            choose(
                Some(name),
                supported,
                env.keys().any(|k| other(k)),
                cap,
                |k| env.get(k).map(OsString::from),
            )
        };
        let seven = 7 << 30;
        let run = |m: &Map| inspect("memory", m, seven, true);
        assert_eq!(
            run(&original),
            Profile {
                mode: Mode::Memory,
                tiles: None,
                donor: None,
            }
        );
        for (tag, defer) in [("observe", false), ("1", true)] {
            let mut pair = original.clone();
            pair.extend([(OWN, "26"), (TILES, tag)]);
            let admitted = Profile {
                mode: Mode::Memory,
                tiles: Some(defer),
                donor: None,
            };
            assert_eq!(run(&pair), admitted);
            assert_eq!(inspect("memory", &pair, seven, false), OFF);
            for cap in [0, seven - 1, seven + 1, 8 << 30, u64::MAX] {
                assert_eq!(inspect("memory", &pair, cap, true), OFF);
            }
            for k in pair.keys().copied() {
                let mut changed = pair.clone();
                changed.remove(k);
                assert_eq!(run(&changed), OFF, "missing {k}");
                changed.insert(k, "invalid");
                assert_eq!(run(&changed), OFF, "malformed {k}");
            }
            for (key, val) in [
                (OWN, "26,28"),
                (OWN, ""),
                (OWN, " 26"),
                (TILES, "true"),
                (TILES, "0"),
                ("LARP_CARD_HEAP_MB", "64"),
            ] {
                let mut changed = pair.clone();
                changed.insert(key, val);
                assert_eq!(run(&changed), OFF, "{key} {val}");
            }
            for k in EXCLUDE.iter().chain(TILE_EXCLUDE).copied().chain([
                "VODKA_TEST_RESIDENCY_MAP",
                "VODKA_TEST_PIECE_CENSUS",
                "VODKA_TEST_SLAB_INDEX",
                "VODKA_TEST_ALIAS_GROUPS",
                "LARP_LOG_FRAME_INTERVALS",
                "LARP_HITCH_MS",
                "LARP_THIN_TRACE_MS",
                "LARP_CAPTURE",
                "LARP_CAPTURE_FRAMES",
                "LARP_CAPTURE_SCENE",
            ]) {
                let mut changed = pair.clone();
                changed.insert(k, "1");
                assert_eq!(run(&changed), OFF, "extra {k}");
            }
            for mode in ["active", "visual", "measure", "audit", "Memory"] {
                assert_eq!(inspect(mode, &pair, seven, true), OFF);
            }
            pair.insert("VODKA_TEST_JOINT_PLAN", "frozen");
            // The existing device/driver-bound load still precedes publication.
            assert_eq!(run(&pair), admitted);
        }
    }

    #[test]
    fn joint_profile_rejects_mixed_measurements() {
        let mut data = setup();
        data.extend(TRACE.iter().copied());
        assert_eq!(check("audit", &data), Mode::Audit);
        assert_eq!(check("active", &data), Mode::Off);
        data.insert("LARP_CARD_TIMES", "1");
        assert_eq!(check("audit", &data), Mode::Off);
        let mut vis = setup();
        vis.remove("LARP_LOG_FRAME_INTERVALS");
        vis.extend([
            ("LARP_CARD_TIMES", "1"),
            ("LARP_CAPTURE_SCENE", "1"),
            ("LARP_CAPTURE", "scene"),
            ("LARP_CAPTURE_FRAMES", "3,5,7"),
        ]);
        assert_eq!(check("visual", &vis), Mode::Visual);
        let mut measured = vis.clone();
        for key in ["LARP_CAPTURE_SCENE", "LARP_CAPTURE", "LARP_CAPTURE_FRAMES"] {
            measured.remove(key);
        }
        assert_eq!(check("measure", &measured), Mode::Off);
        measured.insert("VODKA_TEST_JOINT_PLAN", "test");
        assert_eq!(check("measure", &measured), Mode::Measure);
        assert_eq!(check("active", &measured), Mode::Off);
        measured.insert("LARP_LOG_FRAME_INTERVALS", "1");
        assert_eq!(check("measure", &measured), Mode::Off);
        assert_eq!(check("active", &measured), Mode::Off);
        assert_eq!(check("active", &vis), Mode::Off);
        let mut mem = setup();
        mem.remove("LARP_LOG_FRAME_INTERVALS");
        mem.extend([
            ("LARP_CARD_TIMES", "1"),
            ("LARP_MEM_LOG", "1"),
            ("LARP_CARD_HEAP_MB", "32"),
            ("VODKA_TEST_NATIVE_BANDS", "1"),
        ]);
        assert_eq!(check("memory", &mem), Mode::Memory);
        assert_eq!(check("visual", &mem), Mode::Off);
        for map in [&mut vis, &mut mem] {
            map.insert("LARP_LOG_FRAME_INTERVALS", "1");
            for tag in ["active", "audit", "memory", "visual"] {
                assert_eq!(check(tag, map), Mode::Off);
            }
        }
    }
}
