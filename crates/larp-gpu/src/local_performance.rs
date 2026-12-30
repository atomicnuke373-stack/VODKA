//! Exact CPU metadata reuse in an explicitly requested local comparison.
//! Only the gameplay adapter can authorize it. Shader preparation never does.
use std::sync::OnceLock;

pub(crate) mod combined;
#[cfg(not(feature = "continuation"))]
pub(crate) mod coverage;

static DESCRIPTORS: OnceLock<bool> = OnceLock::new();

fn verified(
    requested: Option<&str>,
    no_mods: Option<&str>,
    rt: Option<&str>,
    clean: bool,
    native_profile: bool,
) -> bool {
    requested == Some("verified")
        && no_mods == Some("1")
        && rt == Some("hardware")
        && clean
        && !native_profile
}

pub(crate) fn arm(windows: bool) {
    let request = crate::trial_env::var("LARP_DESCRIPTOR_REUSE").ok();
    let on = verified(
        request.as_deref(),
        std::env::var("LARP_NO_MODS").ok().as_deref(),
        std::env::var("LARP_RT").ok().as_deref(),
        windows && crate::vendor::selected() && crate::vendor::nvidia()
            && !cfg!(feature = "diagnostics") && !larp_tracy::ON
            && !cfg!(feature = "continuation")
            && std::env::var_os("VODKA_TEST_JOINT").is_none(),
        crate::joint::active(),
    );
    if DESCRIPTORS.set(on).is_ok() && request.is_some() {
        tracing::info!(enabled = on, "graphics: local descriptor reuse");
    }
}

#[inline]
pub(crate) fn descriptors() -> bool {
    DESCRIPTORS.get().copied().unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_reuse_requires_an_explicit_clean_comparison() {
        for request in [None, Some("verified"), Some("1"), Some("Verified")] {
            for mods in [None, Some("1"), Some("0")] {
                for rt in [None, Some("hardware"), Some("off")] {
                    for clean in [false, true] {
                        for native in [false, true] {
                            assert_eq!(verified(request, mods, rt, clean, native),
                                (request, mods, rt, clean, native) ==
                                (Some("verified"), Some("1"), Some("hardware"), true, false));
                        }
                    }
                }
            }
        }
    }
}
