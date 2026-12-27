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
    !key.starts_with("VODKA_TEST_")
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
pub fn request(clean: bool, native: bool) {
    let valid = clean && !cfg!(feature = "diagnostics") && !larp_tracy::ON
        && std::env::vars_os().all(|(k, _)| allowed(&k.to_string_lossy()));
    let native = valid && native && bundled_replacements();
    let _ = REQUEST.set(Launch { clean: valid, native });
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
    let device_ok = vendor == 0x10de && wave32
        && crate::vendor::supports_band_trial() && larp_shader::emit::supports_mesh_timing();
    let profile = SELECTED.get_or_init(|| {
        select(launch, native_windows, basic, device_ok, || {
            crate::pipeline::host::variant_replay::plan::load_release(device, driver)
        })
    });
    if profile.reuse {
        tracing::info!(rendering = profile.rendering, "graphics: verified command and read reuse");
    }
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
