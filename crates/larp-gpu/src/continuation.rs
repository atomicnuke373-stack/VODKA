//! Release policy for the additional rendering paths. No config edits or
//! experiment files. All decisions are made once using the launch facts and
//! the adapter actually selected by the gameplay host.
use std::sync::OnceLock;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct Launch {
    clean: bool,
    native: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct Features {
    // The two CPU memoization paths retain their full per-use validation.
    reuse: bool,
    // All device-sensitive work requires the exact approved adapter and plan.
    rendering: bool,
}

static REQUEST: OnceLock<Launch> = OnceLock::new();
static SELECTED: OnceLock<Features> = OnceLock::new();

fn reserved(key: &str) -> bool {
    key.to_ascii_uppercase().starts_with("VODKA_TEST_")
}

/// No lab switches are valid for any command in a release process.
pub fn valid_environment() -> bool {
    std::env::vars_os().all(|(k, _)| !reserved(&k.to_string_lossy()))
}

#[cfg(test)]
#[test]
fn private_renderer_environment_is_rejected_before_device_or_pipeline_setup() {
    assert!(!reserved("VODKA_BUILD_ID"));
    for k in ["VODKA_TEST_DISPATCH_UAV", "VODKA_TEST_JOINT_PLAN", "vodka_test_layouts",
              "VODKA_TEST_UNKNOWN", "VODKA_TEST_ROOT_ROWS", "VODKA_TEST_UPLOAD_SEARCH"] {
        assert!(reserved(k));
    }
}

fn allowed(name: &str) -> bool {
    let key = name.to_ascii_uppercase();
    !(cfg!(feature = "local-performance") && key == "LARP_LOCAL_PERFORMANCE")
        && !key.starts_with("VODKA_TEST_")
        && !crate::joint::overrides(&key)
        && !key.starts_with("LARP_THIN_")
        && !key.starts_with("LARP_CAPTURE")
        && !key.starts_with("LARP_SHADER_PROFILE")
        && !key.starts_with("LARP_PSO_")
        && !key.starts_with("LARP_ROOM_")
        && !matches!(key.as_str(),
            "LARP_SUBRENDER_WORKERS" | "LARP_NATIVE_ASYNC_RECORDING" | "LARP_ASYNC_COMPUTE"
            | "LARP_ASYNC_PRELUDE_SPLIT" | "LARP_ONE_QUEUE" | "LARP_PRESENT_GATE"
            | "LARP_CARD_CLOCK" | "LARP_CARD_HEAP_MB" | "LARP_FRAME_PACING"
            | "LARP_EXTERNAL_MODS" | "LARP_REFLEX_OVERLAP" | "LARP_REFLEX_CPU_SLEEP"
            | "LARP_CARD_TIMES" | "LARP_GPU_TIMING" | "LARP_RECORD" | "LARP_SUBMIT_AHEAD"
            | "LARP_FRAME_WAITABLE_TIMER" | "LARP_FED_DIRECT" | "LARP_ALIAS_SHARE"
            | "LARP_INFLATE_CACHE_MB" | "LARP_ARENA_KEEP" | "LARP_DIRECT_SLAB_INDEX"
            | "LARP_GPU_UPLOAD" | "LARP_MESH_DRAIN" | "LARP_INLINE_GRAPHICS_BIND"
            | "LARP_INLINE_COMPUTE" | "LARP_INLINE_COMPUTE_V2" | "LARP_DEFER_LISTS"
            | "LARP_DEFER_CLOSE" | "LARP_REDIRECT_COPIES" | "LARP_ALLOCATOR_RESETS"
            | "LARP_STREAM_SPEED_RULE" | "LARP_ADAPTIVE_MIP_LIMITS" | "LARP_TEXTURE_DROP"
            | "VODKA_SCOPED_BARRIERS" | "LARP_D3D12_BG_MODE" | "LARP_TEXTURE_ALLOC_INFO_CACHE"
            | "LARP_SL_PRELOAD" | "LARP_MFG_UNLOCKER" | "LARP_DLSS_INT8" | "LARP_DLSS_INT8_FG"
            | "LARP_DLSS_INT8_DIR" | "LARP_XESS_FG" | "LARP_SHADER_REPLACE_DIR"
        )
}

// The normal launcher always sets LARP_SHADER_REPLACE. Resolve only its
// bundled folder. A custom replacement path cannot activate the GPU plan.
fn bundled_replacements() -> bool {
    let Some(root) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(std::path::Path::to_owned)) else {
        return false;
    };
    let bundled = root.join("shader-replace");
    let candidate = std::env::var_os("LARP_SHADER_REPLACE").map(std::path::PathBuf::from)
        .unwrap_or_else(|| bundled.clone());
    if !candidate.is_absolute() || !bundled.is_dir() {
        return false;
    }
    matches!((candidate.canonicalize(), bundled.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

/// Called once after the supported image and effective settings have been
/// checked. Preparation and inspection do not call this entry point.
/// `misses` says what keeps the settings from the native profile. The reasons
/// are only logged: they never widen what [`arm`] accepts.
pub fn request(clean: bool, mut misses: Vec<String>) {
    let native = misses.is_empty();
    let build = !cfg!(feature = "diagnostics") && !larp_tracy::ON;
    #[cfg(feature = "local-performance")]
    let combined = crate::local_performance::combined::requested();
    #[cfg(feature = "local-performance")]
    let profiling = combined && native && crate::local_performance::combined::profiling_request();
    let mut held: Vec<String> = std::env::vars_os()
        .filter(|(k, _)| {
            #[cfg(feature = "local-performance")]
            if (combined && crate::local_performance::combined::member(&k.to_string_lossy()))
                || (profiling && k.to_string_lossy().eq_ignore_ascii_case("LARP_CARD_TIMES"))
            {
                return false;
            }
            let _ = k;
            true
        })
        .map(|(k, _)| k.to_string_lossy().into_owned())
        .filter(|k| !allowed(k)).collect();
    held.sort();
    let valid = clean && build && held.is_empty();
    let bundled = bundled_replacements();
    if !clean {
        misses.push("no mods (some are loaded)".into());
    }
    if !build {
        misses.push("a build without diagnostics".into());
    }
    // Names only. A value can hold a personal path.
    misses.extend(held.into_iter().map(|k| format!("{k} not set")));
    if !bundled {
        misses.push("the shader-replace folder of this build".into());
    }
    if !misses.is_empty() {
        tracing::info!("graphics: native fast mode off, needs {}", misses.join(", "));
    }
    // Private comparisons can measure CPU choices independently. In the
    // public build this is only a request until the exact GPU plan loads.
    #[cfg(feature = "local-performance")]
    crate::local_performance::combined::publish(
        combined && valid && (!cfg!(feature = "windows-performance") || (native && bundled)),
        profiling && bundled,
    );
    let _ = REQUEST.set(Launch { clean: valid, native: valid && native && bundled });
}

fn select(
    launch: Option<Launch>, windows: bool, basic: bool, device_ok: bool,
    activate: impl FnOnce() -> bool,
) -> Features {
    let Some(Launch { clean: true, native }) = launch else { return Features::default() };
    if !windows || !basic {
        return Features::default();
    }
    Features { reuse: true, rendering: native && device_ok && activate() }
}

pub(crate) fn arm(vendor: u32, device: u32, driver: Option<u64>, wave32: bool, native_windows: bool) {
    let launch = REQUEST.get().copied();
    let basic = crate::vendor::selected()
        && crate::cardmem::effective_budget(u64::MAX) == u64::MAX
        && !crate::rrraw::configured() && !crate::rrraw::armed()
        && !cfg!(feature = "diagnostics") && !larp_tracy::ON;
    let device_ok = crate::vendor::Vendor::from(vendor) == crate::vendor::Vendor::Nvidia && wave32
        && crate::vendor::supports_band_trial() && larp_shader::emit::supports_mesh_timing();
    let profile = SELECTED.get_or_init(|| {
        select(launch, native_windows, basic, device_ok, || {
            crate::pipeline::host::variant_replay::plan::load_release(device, driver)
        })
    });
    #[cfg(feature = "windows-performance")]
    crate::local_performance::combined::select_device(profile.rendering);
    #[cfg(feature = "local-performance")]
    if crate::local_performance::combined::approved() {
        tracing::info!(rendering = profile.rendering, "graphics: native GPU plan with experimental CPU and streaming paths");
        if crate::local_performance::combined::observing_waits() {
            tracing::info!(rendering = profile.rendering, "graphics: unscored scripted frame waits");
        }
        if crate::local_performance::combined::profiling() {
            tracing::info!(rendering = profile.rendering, "graphics: unscored scripted GPU timestamps");
        }
    }
    if profile.reuse {
        tracing::info!(rendering = profile.rendering, "graphics: verified command and read reuse");
    }
    if refused_by_card(launch, *profile) {
        tracing::info!(
            device = format_args!("{device:04x}"), driver = driver.map(driver_name),
            "graphics: native fast mode off, not checked on this graphics card and driver"
        );
    }
}

/// The launch asked for the native plan and only the adapter turned it down.
fn refused_by_card(launch: Option<Launch>, profile: Features) -> bool {
    launch.is_some_and(|l| l.clean && l.native) && profile.reuse && !profile.rendering
}

/// NVIDIA's public number: the last five digits of the Windows version.
fn driver_name(version: u64) -> String {
    let n = (version >> 16 & 0xffff) % 10 * 10_000 + (version & 0xffff);
    format!("{}.{:02}", n / 100, n % 100)
}

// During selection the plan loader can check active(). Use get(), never
// get_or_init(), to avoid re-entry and stale results from a pre-host call.
#[inline]
pub(crate) fn enabled() -> bool {
    SELECTED.get().is_some_and(|it| it.rendering)
}

#[inline]
pub(crate) fn reuse() -> bool {
    SELECTED.get().is_some_and(|it| it.reuse)
}

fn recording(
    request: Option<Launch>, manual: bool, compatible: bool, open: impl FnOnce() -> bool,
) -> bool {
    matches!(request, Some(Launch { clean: true, native: true })) && !manual && compatible && open()
}

/// Use the existing gameplay device, once, before choosing the title's
/// recording layout. There is no second adapter selection or separate
/// device. SDK hooks and mandatory prewarm remain at their normal sites.
pub fn native_recording(manual: bool) -> bool {
    let launch = REQUEST.get().copied();
    if !launch.is_some_and(|l| l.native) || manual {
        return false;
    }
    let compatible = !crate::host::on_wine() && !crate::dlss::external_requested()
        && !crate::dlssfg::dlss_asked_at_start() && !crate::streamline::preload_requested();
    recording(launch, manual, compatible, || crate::host::host().is_some() && enabled())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_worker_selection_requires_the_actual_supported_device_and_an_automatic_choice() {
        let native = Launch { clean: true, native: true };
        for launch in [None, Some(Launch::default()), Some(Launch { clean: false, ..native }),
                       Some(Launch { native: false, ..native })] {
            assert!(!recording(launch, false, true, || unreachable!()));
        }
        assert!(!recording(Some(native), true, true, || unreachable!()));
        assert!(!recording(Some(native), false, false, || unreachable!()));
        assert!(!recording(Some(native), false, true, || false));
        assert!(recording(Some(native), false, true, || true));
    }

    #[test]
    fn only_a_refused_card_is_reported_as_one() {
        let native = Launch { clean: true, native: true };
        let cpu = Features { reuse: true, rendering: false };
        assert!(refused_by_card(Some(native), cpu));
        assert!(!refused_by_card(Some(native), Features { rendering: true, ..cpu }));
        assert!(!refused_by_card(Some(native), Features::default()));
        for launch in [None, Some(Launch::default()), Some(Launch { native: false, ..native })] {
            assert!(!refused_by_card(launch, cpu));
        }
        assert_eq!(driver_name(0x0020_0000_0010_0863), "621.47");
        assert_eq!(driver_name(0x0020_0000_000f_1a04), "566.60");
    }

    #[cfg(feature = "local-performance")]
    #[test]
    fn a_partial_comparison_cannot_inherit_either_automatic_path() {
        for key in ["LARP_LOCAL_PERFORMANCE", "larp_local_performance"] {
            assert!(!allowed(key));
            for native in [false, true] {
                let clean = allowed(key);
                let launch = Launch { clean, native: clean && native };
                assert_eq!(select(Some(launch), true, true, true, || unreachable!()), Features::default());
            }
        }
        assert!(allowed("LARP_LOCAL_PERFORMANCE_EXTRA"));
        assert!(allowed("LARP_NO_MODS"));
    }

    #[test]
    fn release_unknown_inputs_and_overrides_cannot_install_programs() {
        for name in ["LARP_ALIAS_SHARE", "VODKA_TEST_JOINT_PLAN", "vodka_test_unknown", "LARP_CAPTURE_FRAMES",
            "larp_shader_profiles", "LARP_NATIVE_ASYNC_RECORDING", "LARP_ONE_QUEUE", "LARP_THIN_TRACE_MS",
            "LARP_SUBRENDER_WORKERS", "LARP_ARENA_KEEP", "LARP_INFLATE_CACHE_MB", "LARP_CARD_TIMES"] {
            assert!(!allowed(name), "{name}");
        }
        for name in ["APPDATA", "LARP_SCREENSHOT_DIR", "LARP_GAME_DIR", "LARP_DATA_DIR",
                     "LARP_WINDOW_MEMORY", "LARP_EVIDENCE_TELEMETRY", "LARP_RESOLUTION", "LARP_SHADER_REPLACE"] {
            assert!(allowed(name), "{name}");
        }
        let main = Launch { clean: true, native: true };
        for req in [None, Some(Launch::default()), Some(Launch { clean: false, native: true })] {
            assert_eq!(select(req, true, true, true, || unreachable!()), Features::default());
        }
        for (windows, basic) in [(false, true), (true, false), (false, false)] {
            assert_eq!(select(Some(main), windows, basic, true, || unreachable!()), Features::default());
        }
        let cpu = Features { reuse: true, rendering: false };
        assert_eq!(select(Some(main), true, true, false, || unreachable!()), cpu);
        assert_eq!(select(Some(Launch { native: false, ..main }), true, true, true, || unreachable!()), cpu);
        assert_eq!(select(Some(main), true, true, true, || false), cpu);
        assert_eq!(select(Some(main), true, true, true, || true), Features { rendering: true, ..cpu });
    }
}
