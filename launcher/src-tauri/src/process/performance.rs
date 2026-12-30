//! Windows performance profiles. Each tier extends the
//! previous one. Play and Balanced must receive the same values. Never enable
//! hardware ray tracing or disable a mod on the user’s behalf.
use std::process::Command;

const STREAMING: &[(&str, &str)] = &[
    ("LARP_PIPELINE_BLOB_READ", "borrow"),
    ("LARP_INFLATE_REUSE", "workers"),
    ("LARP_INFLATE_PEERS", "recover"),
];

const REUSE: &[(&str, &str)] = &[
    ("LARP_TEXTURE_INFO_REUSE", "combined"),
    ("LARP_TEXTURE_BUDGET_READS", "masked"),
    ("LARP_MIP_FOOTPRINTS", "combined"),
    ("LARP_MIP_RECORDS", "combined"),
    ("LARP_UPLOAD_HOLDS", "staged"),
    ("LARP_COMPACT_LOOKUP", "combined"),
    ("LARP_BUFFER_HEAP_SEARCH", "combined"),
    ("LARP_ROOT_LOOKUP", "combined"),
    ("LARP_ROOT_CONSTANT_SCAN", "both"),
    ("LARP_CBV_SCRATCH_REUSE", "index"),
];

// Keep the complete set in sync with scripts/lib/trial-plan.mjs.
const COMBINED: &[(&str, &str)] = &[
    ("LARP_HEAP_SCATTER", "1"),
    ("LARP_FED_DIRECT", "1"),
    ("LARP_PSO_FIRST_BIND_LOCK", "1"),
    ("LARP_THIN_STEAL_SMALLEST", "1"),
    ("LARP_PSO_BIND_HANDOFF", "spread"),
    ("LARP_COPY_SLAB_RETURN", "tracked"),
    ("LARP_COPY_SLAB_SEARCH", "bound"),
    ("LARP_COPY_SLAB_BATCH", "native"),
    ("LARP_BARRIER_SEARCH", "combined"),
    ("LARP_SNAPSHOT_SCATTER", "chunks"),
    ("LARP_DIRECT_SLAB_FIT", "compact"),
    ("LARP_TIGHT_HASH_BUFFERS", "1"),
    ("LARP_SPLIT_COMMANDS", "combined"),
    ("LARP_CLAMP_SINGLE", "all"),
    ("LARP_RT_DECODE_REUSE", "compact"),
    ("LARP_RT_DECODE_DISPATCH", "both"),
    ("LARP_RT_PREBUILD_MEMO", "combined"),
    ("LARP_HEAP_SCATTER_GROUP", "mixed"),
    ("LARP_SNAPSHOT_MERGE", "combined"),
    ("LARP_SNAPSHOT_SCAN", "slots"),
    ("LARP_SEND_AS_PREPARED_SEARCH", "skip"),
    ("LARP_SNAPSHOT_RETURN", "combined"),
    ("LARP_SNAPSHOT_RANGES", "bounds"),
    ("LARP_RT_INSTANCE_TABLE", "guarded"),
    ("LARP_RT_INSTANCE_SEARCH", "three"),
    ("LARP_RT_INPUT_WRITES", "span"),
    ("LARP_RT_TRIANGLE_COPIES", "pairs"),
    ("LARP_RT_PACKED_READS", "blocks"),
    ("LARP_RT_POSITION_READS", "adjacent"),
    ("LARP_RT_BUILD_ORDER", "combined"),
    ("LARP_CARD_REFRESH_SEARCH", "owner"),
    ("LARP_PSO_HOLD_REUSE", "fused"),
    ("LARP_RESIDENCY_TRACKING", "combined"),
    ("LARP_DETILE_GROUP", "combined"),
    ("LARP_THIN_LARGEST_FIRST", "reuse"),
    ("LARP_RT_TRANSIENT_POOL", "combined"),
];

// The local selector owns these comparison controls. A stale value
// inherited from a terminal must not leak into Standard or a modded run.
pub(super) fn managed(key: &str) -> bool {
    matches!(key, "LARP_PSO_PREBIND" | "LARP_LOCAL_MESH_DELIVERY" | "LARP_LOCAL_NATIVE") || key.starts_with("LARP_") && STREAMING.iter().chain(REUSE).chain(COMBINED)
        .any(|(name, _)| *name == key)
}

// The public build honors the saved graphics mode, including an explicit
// non-native render scale. A dormant DLSS preference with the upscaler off
// is not an active effect. The saved file is never rewritten here.
#[cfg(feature = "windows-performance")]
pub(super) fn release_profile<'a>(
    launch: &'a crate::config::LaunchOptions,
    settings: &crate::settings::Values,
    bundled: bool,
    hardware: bool,
    available: fn() -> bool,
) -> &'a str {
    let profile = launch.performance_profile.as_str();
    if !launch.disable_native_mods || !hardware || !bundled {
        return "standard";
    }
    if profile != "experimental" {
        return profile;
    }
    let saved = |key| settings.get(key).map(String::as_str);
    if launch.console == "series-x" && launch.resolution == "3440x1440"
        && !launch.lazy_pipelines && launch.async_compute
        && saved("upscaler") == Some("off")
        && matches!(saved("scaling_mode"), None | Some("1/1"))
        && matches!(saved("frame_generation"), None | Some("off"))
        && available()
    {
        profile
    } else {
        "standard"
    }
}

/// Only Play and Balanced reach this point. Auto may happen to choose the
/// same dimensions but must keep using the player's regular settings.
pub(super) fn apply_native(child: &mut Command, launch: &crate::config::LaunchOptions) -> bool {
    if launch.performance_profile != "experimental" || !launch.disable_native_mods
        || launch.console != "series-x" || launch.resolution != "3440x1440"
    {
        return false;
    }
    // Skip preparing external upscalers entirely. The title's native size
    // hook runs independently, selected through the shared settings policy.
    child.env("LARP_LOCAL_NATIVE", "1").env("LARP_UPSCALER", "off");
    true
}

pub(super) fn apply(child: &mut Command, profile: &str, no_mods: bool) {
    if !no_mods {
        return;
    }
    let (reuse, combined) = match profile {
        "streaming" => (false, false),
        "reuse" => (true, false),
        "experimental" => (true, true),
        _ => return,
    };
    // A comparison must not be mixed with automatic native playback or
    // silently inherit its older streaming policy. This key also separates
    // their warm manifests without invalidating the stored shader blobs.
    child.env("LARP_LOCAL_PERFORMANCE", "1").envs(STREAMING.iter().copied());
    if reuse {
        child.envs(REUSE.iter().copied()).env("LARP_DESCRIPTOR_REUSE", "verified");
    }
    if combined {
        // Prebind is an additional startup step. It records only the PSOs
        // that the ordinary retention policy already accepted.
        child.envs(COMBINED.iter().copied())
            .env("LARP_PSO_PREBIND", "1")
            // Widen the two baseline streaming choices in the full profile.
            // Keep borrowing aligned bytes and verified worker loan returns.
            .env("LARP_PIPELINE_BLOB_READ", "combined")
            .env("LARP_INFLATE_REUSE", "workers64")
            // Reuse bounded decode vectors and existing upload space.
            // Keep the same prepared-send boundaries and snapshot union.
            .env("LARP_RT_DECODE_REUSE", "pooled")
            .env("LARP_RT_DECODE_DISPATCH", "reuse")
            .env("LARP_SEND_AS_PREPARED_SEARCH", "regions")
            .env("LARP_SNAPSHOT_RETURN", "stream")
            .env("LARP_LOCAL_MESH_DELIVERY", "read");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[cfg(feature = "windows-performance")]
    #[test]
    fn public_profiles_never_override_upscaling_generation_or_mods() {
        let mut launch = crate::config::LaunchOptions::default();
        launch.console = "series-x".into();
        launch.resolution = "3440x1440".into();
        launch.disable_native_mods = true;
        launch.performance_profile = "experimental".into();
        launch.lazy_pipelines = false;
        launch.async_compute = true;
        let mut values = crate::settings::Values::from([
            ("upscaler".into(), "off".into()),
            ("raw_reflections".into(), "on".into()),
            ("frame_generator".into(), "dlss".into()),
            ("upscaler_mode".into(), "ultra performance".into()),
        ]);
        let enabled = |options: &crate::config::LaunchOptions, prefs: &crate::settings::Values| {
            release_profile(options, prefs, true, true, || true) == "experimental"
        };
        assert!(enabled(&launch, &values));
        assert!(!enabled(&launch, &crate::settings::Values::new()));
        assert_eq!(release_profile(&launch, &values, true, true, || false), "standard");
        assert_eq!(release_profile(&launch, &values, true, false, || true), "standard");
        assert_eq!(release_profile(&launch, &values, false, true, || true), "standard");
        for (key, choice) in [
            ("upscaler", "dlss"), ("upscaler", "fsr"), ("upscaler", "default"),
            ("frame_generation", "2x"), ("scaling_mode", "2/3"),
        ] {
            let mut test = values.clone();
            test.insert(key.into(), choice.into());
            assert!(!enabled(&launch, &test), "{key}={choice}");
        }
        values.insert("frame_generation".into(), "off".into());
        values.insert("scaling_mode".into(), "1/1".into());
        assert!(enabled(&launch, &values));
        launch.disable_native_mods = false;
        assert!(!enabled(&launch, &values));
        launch.disable_native_mods = true;
        launch.lazy_pipelines = true;
        assert!(!enabled(&launch, &values));
        launch.lazy_pipelines = false;
        launch.async_compute = false;
        assert!(!enabled(&launch, &values));
        launch.async_compute = true;
        launch.resolution = "default".into();
        assert!(!enabled(&launch, &values));
        launch.resolution = "3440x1440".into();
        launch.console = "series-s".into();
        assert!(!enabled(&launch, &values));
        launch.console = "series-x".into();
        for profile in ["standard", "streaming", "reuse"] {
            launch.performance_profile = profile.into();
            assert_eq!(release_profile(&launch, &values, true, true, || false), profile);
        }
    }

    fn selected(profile: &str, disabled: bool) -> BTreeMap<String, String> {
        let mut child = Command::new("vodka");
        apply(&mut child, profile, disabled);
        child.get_envs().map(|(k, v)| (
            k.to_str().unwrap().to_owned(), v.unwrap().to_str().unwrap().to_owned()
        )).collect()
    }

    #[test]
    fn the_local_launcher_clears_inherited_comparison_switches() {
        for key in selected("experimental", true).keys() {
            assert!(super::super::is_managed_larp_env(key), "{key}");
        }
        assert!(!managed("LARP_PIPELINE_BLOB_READ_EXTRA"));
        assert!(!managed("LARP_LOG_FRAME_INTERVALS"));
    }

    #[test]
    fn this_local_build_opts_existing_unmodded_installations_into_the_combined_plan() {
        let config: crate::config::Config = serde_json::from_str(r#"{"launch":{"disableNativeMods":true}}"#).unwrap();
        let launch = config.launch;
        let setup = selected(&launch.performance_profile, launch.disable_native_mods);
        assert_eq!(setup, selected("experimental", true));
        assert_eq!(setup["LARP_DESCRIPTOR_REUSE"], "verified");
        assert_eq!(setup["LARP_PSO_FIRST_BIND_LOCK"], "1");
        assert_eq!(setup["LARP_INFLATE_PEERS"], "recover");
        assert_eq!(setup["LARP_SPLIT_COMMANDS"], "combined");
    }

    #[test]
    fn local_profiles_do_not_change_vanilla_or_modded_play() {
        for profile in ["standard", "", "invalid", "STREAMING"] {
            assert!(selected(profile, true).is_empty());
        }
        for profile in ["standard", "streaming", "reuse", "experimental"] {
            assert!(selected(profile, false).is_empty());
        }
    }

    #[test]
    fn local_profiles_preserve_lower_tiers_and_never_change_user_settings() {
        let stream = selected("streaming", true);
        let reuse = selected("reuse", true);
        let full = selected("experimental", true);
        assert_eq!(stream.len(), STREAMING.len() + 1);
        assert_eq!(stream["LARP_LOCAL_PERFORMANCE"], "1");
        assert_eq!(stream["LARP_INFLATE_PEERS"], "recover");
        assert_eq!(reuse.len(), stream.len() + REUSE.len() + 1);
        assert_eq!(reuse["LARP_DESCRIPTOR_REUSE"], "verified");
        assert_eq!(full.len(), reuse.len() + COMBINED.len() + 2);
        assert_eq!(full["LARP_PIPELINE_BLOB_READ"], "combined");
        assert_eq!(full["LARP_INFLATE_REUSE"], "workers64");
        assert_eq!(full["LARP_RT_DECODE_REUSE"], "pooled");
        assert_eq!(full["LARP_RT_DECODE_DISPATCH"], "reuse");
        assert_eq!(full["LARP_SEND_AS_PREPARED_SEARCH"], "regions");
        assert_eq!(full["LARP_SNAPSHOT_RETURN"], "stream");
        assert_eq!(full["LARP_LOCAL_MESH_DELIVERY"], "read");
        assert_eq!(full["LARP_PSO_PREBIND"], "1");
        assert_eq!(full["LARP_PSO_BIND_HANDOFF"], "spread");
        assert!(stream.iter().all(|(k,v)| &reuse[k] == v));
        assert!(reuse.iter().all(|(k, v)| {
            matches!(k.as_str(), "LARP_PIPELINE_BLOB_READ" | "LARP_INFLATE_REUSE") || &full[k] == v
        }));
        for k in full.keys() {
            assert!(k.starts_with("LARP_"));
            assert!(!matches!(k.as_str(),
                "LARP_RT" | "LARP_NO_MODS" | "LARP_RESOLUTION" | "LARP_DISPLAY"
                | "LARP_LAZY_PIPELINES" | "LARP_SUBRENDER_WORKERS" | "LARP_ASYNC_COMPUTE"
                | "LARP_DLSS_PRESET" | "LARP_RR_PRESET" | "LARP_CAPTURE" | "LARP_CARD_TIMES"));
        }
    }
}
