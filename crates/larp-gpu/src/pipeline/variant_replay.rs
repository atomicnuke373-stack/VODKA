//! Compare a small set of already validated translations on the same workload.
//! The optional list is a set of program IDs and expected code digests. Never
//! read program bytes from it. Production shaders and caches stay unchanged.

use std::io::Read;
use std::path::Path;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicUsize, Ordering},
};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{IUnknown, Interface};

use super::{FirstBind, Stage};
use larp_shader::emit;

#[path = "variant_replay/alignment.rs"]
pub(crate) mod alignment;
#[path = "variant_replay/issued.rs"]
pub(crate) mod issued;
#[path = "variant_replay/mesh_exports.rs"]
pub(crate) mod mesh_exports;
#[path = "variant_replay/series.rs"]
mod series;
#[path = "variant_replay/plan.rs"]
pub(crate) mod plan;
#[path = "variant_replay/selection.rs"]
pub(crate) mod selection;
use selection::{ARMS, LIMIT, List};

mod authored {
    //! The compiler lab can compare one independently validated CS binary against
    //! the corresponding original sidecar. Both the request and the exact bytes
    //! must match a compiled-in entry. The ordinary shader cache never sees it.
    use std::io::Read;
    use std::path::Path;

    struct Proven {
        id: u64,
        stock: [u8; 32],
        next: [u8; 32],
        signature: [u8; 16],
        size: usize,
    }

    const PROVEN: &[Proven] = &[
        Proven {
            id: 0x2dc364df5d3278b8,
            stock: [
                177, 91, 154, 93, 207, 254, 14, 87, 171, 85, 100, 60, 178, 38, 122, 111, 26, 13,
                93, 254, 145, 99, 8, 208, 150, 142, 169, 158, 191, 53, 74, 165,
            ],
            next: [
                9, 97, 176, 18, 14, 170, 208, 23, 92, 173, 251, 110, 85, 103, 59, 58, 164, 177,
                109, 168, 55, 192, 10, 169, 39, 26, 92, 133, 123, 78, 8, 19,
            ],
            signature: [
                180, 36, 191, 164, 189, 179, 94, 104, 28, 184, 181, 83, 49, 70, 7, 168,
            ],
            size: 16916,
        },
        Proven {
            id: 0x940c2635dc1312f4,
            stock: [
                169, 11, 135, 147, 206, 46, 8, 24, 150, 240, 228, 73, 182, 150, 129, 235, 92, 180,
                114, 214, 104, 111, 205, 49, 14, 71, 2, 18, 62, 81, 28, 85,
            ],
            next: [
                126, 31, 104, 193, 184, 213, 177, 251, 94, 73, 254, 230, 143, 194, 185, 101, 233,
                51, 125, 178, 139, 3, 40, 76, 209, 77, 42, 118, 173, 249, 40, 16,
            ],
            signature: [
                4, 201, 79, 215, 151, 224, 251, 18, 126, 34, 236, 233, 62, 41, 85, 41,
            ],
            size: 19404,
        },
        Proven {
            id: 0x2dc364df5d3278b8,
            stock: [
                177, 91, 154, 93, 207, 254, 14, 87, 171, 85, 100, 60, 178, 38, 122, 111, 26, 13,
                93, 254, 145, 99, 8, 208, 150, 142, 169, 158, 191, 53, 74, 165,
            ],
            next: [
                114, 69, 68, 52, 226, 24, 78, 243, 53, 185, 179, 13, 151, 12, 174, 152, 153, 190,
                201, 46, 67, 61, 217, 182, 209, 126, 26, 71, 148, 255, 110, 27,
            ],
            signature: [
                168, 246, 228, 34, 192, 165, 28, 90, 117, 12, 61, 242, 106, 127, 4, 42,
            ],
            size: 17260,
        },
        Proven {
            id: 0xf0c91b4d2578f5bf,
            stock: [
                37, 64, 140, 86, 255, 125, 148, 128, 52, 142, 8, 19, 220, 122, 95, 86, 8, 229, 67,
                67, 27, 81, 31, 242, 249, 107, 142, 204, 214, 250, 183, 177,
            ],
            next: [
                207, 113, 190, 247, 227, 243, 128, 204, 226, 150, 30, 21, 246, 51, 82, 252, 167,
                191, 241, 175, 248, 57, 202, 215, 88, 52, 239, 219, 141, 117, 38, 227,
            ],
            signature: [
                21, 48, 105, 167, 155, 241, 237, 209, 244, 81, 222, 62, 89, 222, 202, 30,
            ],
            size: 23344,
        },
        Proven {
            id: 0xf0c91b4d2578f5bf,
            stock: [
                37, 64, 140, 86, 255, 125, 148, 128, 52, 142, 8, 19, 220, 122, 95, 86, 8, 229, 67,
                67, 27, 81, 31, 242, 249, 107, 142, 204, 214, 250, 183, 177,
            ],
            next: [
                250, 36, 252, 241, 65, 50, 235, 46, 104, 201, 61, 47, 205, 35, 112, 203, 199, 77,
                203, 15, 101, 61, 150, 27, 52, 88, 112, 217, 207, 42, 164, 203,
            ],
            signature: [
                203, 225, 228, 128, 228, 17, 99, 249, 92, 212, 252, 80, 162, 154, 30, 238,
            ],
            size: 23500,
        },
        Proven {
            id: 0x34fb51b8a0312e82,
            stock: [
                153, 207, 168, 157, 147, 184, 111, 232, 242, 102, 75, 199, 236, 218, 60, 254, 148,
                234, 145, 246, 190, 153, 81, 78, 1, 214, 235, 246, 21, 201, 129, 19,
            ],
            next: [
                194, 61, 106, 3, 97, 193, 100, 126, 69, 174, 187, 248, 118, 70, 172, 109, 224, 55,
                198, 221, 100, 187, 139, 192, 79, 91, 126, 224, 159, 75, 59, 12,
            ],
            signature: [
                3, 47, 159, 238, 244, 203, 176, 255, 15, 167, 128, 126, 124, 80, 134, 116,
            ],
            size: 14776,
        },
    ];

    fn nominee<'a>(
        candidates: &'a [Proven],
        program: u64,
        expected: &super::selection::Digests,
    ) -> Option<&'a Proven> {
        if program == 0 || super::selection::owners(expected) != [0, 0, 2, 2, 2, 0, 0] {
            return None;
        }
        let mut matches = candidates.iter().filter(|entry| {
            entry.id == program
                && entry.stock == expected[0]
                && entry.next == expected[1]
                && (32..=262144).contains(&entry.size)
        });
        let result = matches.next()?;
        matches.next().is_none().then_some(result)
    }

    fn checked(entry: &Proven, data: &[u8]) -> bool {
        entry.signature != [0; 16]
            && data.len() == entry.size
            && data.get(4..20) == Some(entry.signature.as_slice())
            && super::fingerprint(data) == Some(entry.next)
    }

    // Joint runs use their own exact stock/candidate pairs. This table
    // cannot authorize a different legacy flavor of the same program.
    const GI_SIX: &[Proven] = &[
        Proven {
            id: 0x2dc364df5d3278b8,
            stock: [
                177, 91, 154, 93, 207, 254, 14, 87, 171, 85, 100, 60, 178, 38, 122, 111, 26, 13,
                93, 254, 145, 99, 8, 208, 150, 142, 169, 158, 191, 53, 74, 165,
            ],
            next: [
                163, 41, 214, 86, 49, 255, 61, 183, 136, 88, 191, 118, 226, 99, 39, 65, 159, 248,
                84, 239, 2, 77, 232, 23, 48, 17, 83, 253, 178, 154, 178, 41,
            ],
            signature: [
                16, 2, 201, 231, 240, 203, 52, 124, 79, 234, 230, 85, 205, 229, 160, 40,
            ],
            size: 17120,
        },
        Proven {
            id: 0x940c2635dc1312f4,
            stock: [
                169, 11, 135, 147, 206, 46, 8, 24, 150, 240, 228, 73, 182, 150, 129, 235, 92, 180,
                114, 214, 104, 111, 205, 49, 14, 71, 2, 18, 62, 81, 28, 85,
            ],
            next: [
                29, 86, 215, 191, 212, 86, 200, 162, 192, 243, 74, 23, 238, 221, 113, 210, 98, 61,
                111, 130, 141, 253, 155, 110, 224, 76, 62, 223, 27, 60, 8, 95,
            ],
            signature: [
                195, 71, 76, 43, 218, 175, 75, 53, 238, 207, 248, 44, 76, 248, 106, 196,
            ],
            size: 19608,
        },
    ];

    pub(super) fn admits_six(program: u64, expected: &super::selection::Digests) -> bool {
        matches!(program, 0x2dc3_64df_5d32_78b8 | 0x940c_2635_dc13_12f4)
            && nominee(GI_SIX, program, expected).is_some()
    }

    pub(super) fn six(
        list: &Path,
        program: u64,
        expected: &super::selection::Digests,
    ) -> Option<Vec<u8>> {
        if !list.is_absolute() || !admits_six(program, expected) {
            return None;
        }
        let reviewed = nominee(GI_SIX, program, expected)?;
        let dir = list.parent()?;
        let path = dir.join(format!("gi-six-{program:016x}.dxil"));
        read_reviewed(reviewed, dir, list, &path)
    }

    #[cfg(test)]
    pub(super) fn gi_rows() -> Vec<(u64, String, String)> {
        fn encode(digest: &[u8]) -> String {
            digest.iter().map(|n| format!("{n:02x}")).collect()
        }
        assert_eq!(GI_SIX.len(), 2);
        GI_SIX
            .iter()
            .map(|row| {
                let entry = [
                    row.stock, row.next, row.next, row.next, row.stock, row.stock,
                ];
                assert!(admits_six(row.id, &entry));
                assert!(nominee(PROVEN, row.id, &entry).is_none());
                assert!(six(Path::new("relative.txt"), row.id, &entry).is_none());
                (row.id, encode(&row.stock), encode(&row.next))
            })
            .collect()
    }

    pub(super) fn alternative(
        program: u64,
        expected: &super::selection::Digests,
    ) -> Option<Vec<u8>> {
        let reviewed = nominee(PROVEN, program, expected)?;
        if std::env::var("LARP_NO_MODS").as_deref() != Ok("1")
            || std::env::var("LARP_EVIDENCE_TELEMETRY").as_deref() != Ok("1")
            || std::env::var("LARP_WINDOW_MEMORY").as_deref() != Ok("0")
            || std::env::var("LARP_RT").as_deref() != Ok("hardware")
            || std::env::var_os("VODKA_TEST_MESH_PAIR").is_some()
            || std::env::var_os("VODKA_TEST_MESH_IDLE").is_some()
            || !larp_shader::emit::supports_mesh_timing()
        {
            return None;
        }
        let environment = std::env::var("LARP_CARD_TIMES").ok()?;
        let list = Path::new(environment.strip_prefix("variants:")?);
        if !list.is_absolute() || list.file_name()?.to_str()? != "measured-shaders.txt" {
            return None;
        }
        let dir = list.parent()?;
        let path = dir.join(format!("{program:016x}.tested.dxil"));
        read_reviewed(reviewed, dir, list, &path)
    }

    fn read_reviewed(reviewed: &Proven, dir: &Path, list: &Path, path: &Path) -> Option<Vec<u8>> {
        use std::os::windows::fs::MetadataExt;
        // Only an exact built-in identity can open its diagnostic sidecar.
        for p in [dir, list, path] {
            if std::fs::symlink_metadata(p).ok()?.file_attributes() & 0x400 != 0 {
                return None;
            }
        }
        let file = std::fs::File::open(path).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() != reviewed.size as u64 {
            return None;
        }
        let mut code = Vec::with_capacity(reviewed.size);
        file.take((reviewed.size + 1) as u64)
            .read_to_end(&mut code)
            .ok()?;
        checked(reviewed, &code).then_some(code)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn authored_probe_arms_never_mix_a_table_or_a_stock_source() {
            // Both variants for the first program share the same original.
            // They must be selected by the candidate's digest as well.
            let first = 0x2dc3_64df_5d32_78b8;
            let second = 0x940c_2635_dc13_12f4;
            for (key, other, expected) in [(first, second, 2), (second, first, 1)] {
                let arms: Vec<_> = PROVEN.iter().filter(|a| a.id == key).collect();
                assert_eq!(arms.len(), expected);
                for item in &arms {
                    let (a, b) = (item.stock, item.next);
                    assert_ne!(a, b);
                    let digests = [a, b, b, b, a, a];
                    let selected = nominee(PROVEN, key, &digests).unwrap();
                    assert!(std::ptr::eq(selected, *item));
                    assert!(nominee(PROVEN, other, &digests).is_none());
                    let mix = [a, b, b, arms[0].next, a, a];
                    assert_eq!(nominee(PROVEN, key, &mix).is_some(), arms[0].next == b);
                }
            }
        }
        #[test]
        fn authored_code_requires_reviewed_hashes_and_validation_signature() {
            let mut s = vec![0u8; 32];
            s[..4].copy_from_slice(b"DXBC");
            s[24] = 32;
            s[4..20].fill(5);
            let hash = super::super::fingerprint(&s).unwrap();
            let make = || Proven {
                id: 42,
                stock: [1; 32],
                next: hash,
                signature: [5; 16],
                size: 32,
            };
            let ds = [[1; 32], hash, hash, hash, [1; 32], [1; 32]];
            let one = [make()];
            let e = nominee(&one, 42, &ds).unwrap();
            assert!(checked(e, &s));
            let mut blank = s.clone();
            blank[4..20].fill(0);
            let unsigned = Proven {
                signature: [0; 16],
                ..make()
            };
            assert!(!checked(&unsigned, &blank));
            assert!(nominee(&[], 42, &ds).is_none());
            assert!(nominee(&[make(), make()], 42, &ds).is_none());
            assert!(nominee(&one, 41, &ds).is_none());
            for i in 0..ds.len() {
                let mut changed = ds;
                changed[i][2] ^= 1;
                assert!(nominee(&one, 42, &changed).is_none());
            }
            for i in 0..32 {
                s[i] ^= 1;
                assert!(!checked(e, &s));
                s[i] ^= 1;
            }
            assert!(!checked(e, &s[..31]));
            s.push(0);
            assert!(!checked(e, &s));
        }
    }
}

fn trial_source_matches(method: selection::Method, replaced: bool) -> bool {
    (method == selection::Method::Authored) == replaced
}

fn read_list() -> Option<List> {
    if cfg!(feature = "native-profile") {
        return None;
    }
    let setting = std::env::var("LARP_CARD_TIMES").ok()?;
    let path = Path::new(setting.strip_prefix("variants:")?);
    selection::measurement_list(
        &read_bounded(path, LIMIT * 420)?,
        crate::draw::bias::requested_timing(),
    )
}

fn read_bounded(path: &Path, max_len: usize) -> Option<String> {
    if !path.is_absolute() || !path.is_file() {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > max_len as u64 {
        return None;
    }
    let mut text = String::new();
    file.take((max_len + 1) as u64)
        .read_to_string(&mut text)
        .ok()?;
    if text.len() > max_len {
        return None;
    }
    Some(text)
}

// Optional MS/PS trial for the private benchmark. Only digests enter
// through this file, never program bytes, signatures or driver objects.
struct MeshEntry {
    choice: selection::MeshChoice,
    expected: [[u8; 32]; 4],
    codes: OnceLock<Option<MeshCode>>,
}

pub(super) struct MeshCode {
    inputs: [[u8; 32]; 2],
    abi: [[u8; 32]; 2],
    pub(super) mesh: Vec<u8>,
    pub(super) pixel: Vec<u8>,
}

type MeshPolicy = std::collections::BTreeMap<u64, MeshEntry>;

pub(super) use selection::MeshMode;

pub(super) fn mesh_mode() -> MeshMode {
    if cfg!(feature = "native-profile") {
        return MeshMode::Stock;
    }
    if plan::mesh().is_some() {
        return if plan::measuring() && !plan::pixels() {
            MeshMode::Sample
        } else if combined::mode() == combined::Mode::Active {
            MeshMode::FrozenDirect
        } else {
            MeshMode::Stock
        };
    }
    static MODE: OnceLock<MeshMode> = OnceLock::new();
    *MODE.get_or_init(|| {
        // A missing, rejected or not-yet-armed private plan may not turn
        // into an older fixed replacement or poison the cached code list.
        if std::env::var_os("VODKA_TEST_JOINT").is_some()
            || std::env::var_os("VODKA_TEST_JOINT_PLAN").is_some()
        {
            return MeshMode::Stock;
        }
        selection::mesh_mode(
            std::env::var_os("VODKA_TEST_DRAW_ARMS").as_deref(),
            std::env::var_os("LARP_CARD_TIMES").as_deref(),
        )
    })
}

pub(crate) fn sampling_draws() -> bool {
    mesh_mode() == MeshMode::Sample || pixel_measuring() || crate::joint::measuring_pixel_promotion()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PixelPromotion {
    Sample,
    #[cfg(feature = "local-performance")]
    Native,
}

#[cfg(feature = "local-performance")]
fn native_pixel_request(
    combined: bool, rendering: bool, sampling: bool, continuation: bool,
) -> Option<PixelPromotion> {
    (combined && rendering && !sampling && !continuation).then_some(PixelPromotion::Native)
}

pub(crate) fn promoted_request() -> Option<PixelPromotion> {
    #[cfg(feature = "local-performance")]
    {
        native_pixel_request(crate::local_performance::combined::approved(),
            crate::joint::rendering(), crate::joint::measuring_pixel_promotion(), cfg!(feature = "continuation"))
    }
    #[cfg(not(feature = "local-performance"))]
    {
        crate::joint::measuring_pixel_promotion().then_some(PixelPromotion::Sample)
    }
}

// Only the original G23 sampler can reserve a timestamp pair. The native
// path keeps normal command attribution even during scripted observation.
pub(crate) fn promoted_mode() -> Option<PixelPromotion> {
    let mode = promoted_request()?;
    let clocks = match mode {
        // Window placement is an isolation constraint for laboratory replays only.
        PixelPromotion::Sample => crate::cardzones::times() && !crate::gamedisplay::memory_enabled(),
        #[cfg(feature = "local-performance")]
        PixelPromotion::Native => !crate::cardzones::times()
            || crate::local_performance::combined::profiling(),
    };
    (clocks && crate::joint::rendering()
        && !crate::joint::auditing() && !crate::joint::memory()
        && combined::mode() == combined::Mode::Active
        && plan::installed() && !plan::measuring() && plan::mesh().is_none()
        && !plan::pixels() && plan::fixed_exports().is_none() && plan::exports().is_none()
        && mesh_mode() == MeshMode::Stock
        && !crate::draw::bias::timing()
        && !crate::rrraw::configured() && !crate::rrraw::armed()
        && !crate::meshdrain::on() && !crate::pipeline::inline_v2::trying_pair()
        && emit::view_heap_limit() == 999_999 && emit::heap_view_slot() == 606_783
        && crate::sampler::upscaler_bias_is_whole()
        && selection::idle_host_allowed(
            crate::vendor::selected(), emit::supports_mesh_timing(), emit::host_max_wave(),
        )).then_some(mode)
}

// Keep the source container private to the pipeline and the result local
// to the exact-profile draw. The caller then checks the signed image.
pub(crate) fn promoted_image(stage: &Stage, original: &emit::HostShader) -> Option<emit::HostShader> {
    match promoted_mode()? {
        PixelPromotion::Sample => {}
        #[cfg(feature = "local-performance")]
        PixelPromotion::Native => {
            // Same immutable eight-row approval, exact driver/device and
            // locally regenerated ground export policy. No external images.
            mesh_exports::release_request()?;
        }
    }
    emit::trial_pixel_promoted(&stage.shader.container, original)
}

fn read_mesh_list() -> Option<MeshPolicy> {
    if cfg!(feature = "native-profile") {
        return None;
    }
    if let Some(text) = plan::mesh() {
        if (plan::measuring() && !crate::cardzones::times())
            || (!plan::measuring() && mesh_mode() != MeshMode::FrozenDirect)
            || !selection::idle_host_allowed(
                crate::vendor::selected(),
                emit::supports_mesh_timing(),
                emit::host_max_wave(),
            )
            || crate::gamedisplay::memory_enabled()
            || crate::rrraw::armed()
        {
            return None;
        }
        return Some(
            selection::primitive_table(text)?
                .into_iter()
                .map(|(id, expected)| {
                    (
                        id,
                        MeshEntry {
                            choice: selection::MeshChoice::Primitive,
                            expected,
                            codes: OnceLock::new(),
                        },
                    )
                })
                .collect(),
        );
    }
    let trim = std::env::var_os("VODKA_TEST_MESH_PAIR");
    let idle = std::env::var_os("VODKA_TEST_MESH_IDLE");

    let broad = std::env::var_os("VODKA_TEST_MESH_WORDS");
    let choice = selection::mesh_experiment(trim.is_some(), idle.is_some(), broad.is_some())?;
    if broad.is_some() && mesh_mode() != MeshMode::Sample {
        return None;
    }
    let path = trim.or(idle).or(broad)?;
    // A trial should never replace what a saved play session runs.
    if crate::gamedisplay::memory_enabled()
        || crate::rrraw::armed()
        || std::env::var("LARP_CARD_TIMES").is_ok_and(|v| v.starts_with("variants:"))
    {
        return None;
    }
    let text = read_bounded(Path::new(&path), 4 * 288)?;
    let choice = if choice == selection::MeshChoice::Broad && text.starts_with("primitive-v1\n") {
        selection::MeshChoice::Primitive
    } else {
        choice
    };
    let table = match choice {
        selection::MeshChoice::Trim => selection::mesh_table(&text)?,
        selection::MeshChoice::Idle
        | selection::MeshChoice::Broad
        | selection::MeshChoice::Primitive => {
            if !selection::idle_host_allowed(
                crate::vendor::selected(),
                emit::supports_mesh_timing(),
                emit::host_max_wave(),
            ) {
                return None;
            }
            if choice == selection::MeshChoice::Primitive {
                selection::primitive_table(&text)?
            } else {
                selection::idle_table(&text)?
            }
        }
    };
    Some(
        table
            .into_iter()
            .map(|(id, expected)| {
                (
                    id,
                    MeshEntry {
                        choice,
                        expected,
                        codes: OnceLock::new(),
                    },
                )
            })
            .collect(),
    )
}

pub(super) fn mesh_code(
    stages: &[Stage],
    ms: &[u8],
    ps: &[u8],
    key: &str,
) -> Option<(&'static MeshCode, MeshMode)> {
    let mode = mesh_mode();
    if mode == MeshMode::Stock {
        return None;
    }
    static SELECTED: OnceLock<Option<MeshPolicy>> = OnceLock::new();
    let policy = SELECTED.get_or_init(read_mesh_list).as_ref()?;
    let [m, p] = stages else {
        return None;
    };
    if m.shader.stage != "mesh"
        || p.shader.stage != "pixel"
        || stages.iter().any(|s| {
            s.lean
                || s.quad
                || s.fallback
                || s.shader.container.is_empty()
                || s.translated().replaced
                || s.plan.needs_inline_v2
        })
    {
        return None;
    }
    let id = u64::from_str_radix(&m.shader.hash, 16).ok()?;
    let entry = policy.get(&id)?;
    // Test the full ordinary PSO name before consulting a shader pair's
    // shared translation. Different PSOs can use exactly the same pair.
    if mode == MeshMode::FrozenDirect {
        if entry.choice != selection::MeshChoice::Primitive {
            return None;
        }
        plan::direct(&m.shader.hash, &p.shader.hash, key)?;
    }
    if fingerprint(ms) != Some(entry.expected[0]) || fingerprint(ps) != Some(entry.expected[1]) {
        // This mesh also appears with other pixel shaders.
        return None;
    }
    let (m_in, p_in) = (&m.shader.container, &p.shader.container);
    if emit::key::program_id(m_in) != id
        || emit::key::program_id(p_in) != u64::from_str_radix(&p.shader.hash, 16).ok()?
    {
        return None;
    }
    let inputs = [
        *blake3::hash(m_in).as_bytes(),
        *blake3::hash(p_in).as_bytes(),
    ];
    let (m_meta, p_meta) = (&m.translated().host, &p.translated().host);
    let abi = [
        crate::shader_cache::abi_digest(m_meta),
        crate::shader_cache::abi_digest(p_meta),
    ];
    let pair=entry.codes.get_or_init(|| {
        // The ordinary translation moves the bytecode into the pipeline.
        // Restore the exact retained buffers before proving the pair.
        let mut m_full=m_meta.clone();
        let mut p_full=p_meta.clone();
        m_full.dxil=ms.to_vec();
        p_full.dxil=ps.to_vec();
        let result = match entry.choice {
            selection::MeshChoice::Trim => emit::trial_mesh_pair(m_in,p_in,&m_full,&p_full),
            selection::MeshChoice::Primitive => {
                if selection::primitive_pixel(id)? != emit::key::program_id(p_in) {
                    return None;
                }
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    emit::trial_primitive_final(m_in,&m_full)
                })).ok()?.map(|host| (host,p_full))
            }
            selection::MeshChoice::Broad => {
                if emit::key::program_id(p_in) != 0x2af1_5279_e972_b948 {
                    return None;
                }
                emit::trial_broad(m_in,&m_full).map(|host| (host,p_full))
            }
            selection::MeshChoice::Idle => {
                if emit::key::program_id(p_in) != 0x2af1_5279_e972_b948 {
                    return None;
                }
                emit::trial_mesh_idle(m_in,&m_full).map(|host| (host,p_full))
            }
        };
        let Some((m_new,p_new))=result else {
            tracing::warn!(mesh=%m.shader.hash,pixel=%p.shader.hash,"mesh trial: ineligible translation");
            return None;
        };
        if [crate::shader_cache::abi_digest(&m_new),crate::shader_cache::abi_digest(&p_new)]!=abi
          || fingerprint(&m_new.dxil)!=Some(entry.expected[2]) || fingerprint(&p_new.dxil)!=Some(entry.expected[3]) {
            tracing::warn!(mesh=%m.shader.hash,pixel=%p.shader.hash,"mesh trial: unverified pair");
            return None;
        }
        Some(MeshCode{inputs,abi,mesh:m_new.dxil,pixel:p_new.dxil})
    }).as_ref()?;
    (pair.inputs == inputs && pair.abi == abi).then_some((pair, mode))
}

/// Validation may update the DXBC signature in bytes 4..20. Include the
/// container length, section table, code, resources and every other byte.
fn fingerprint(code: &[u8]) -> Option<[u8; 32]> {
    if code.len() < 32
        || !code.starts_with(b"DXBC")
        || u32::from_le_bytes(code[24..28].try_into().ok()?) as usize != code.len()
    {
        return None;
    }
    Some(
        *blake3::Hasher::new()
            .update(&code[..4])
            .update(&code[20..])
            .finalize()
            .as_bytes(),
    )
}

/// A PS measurement never rotates its mesh baseline. An approved frozen
/// geometry key must actually have its matched alternative available.
pub(crate) fn pixel_measuring() -> bool {
    plan::pixels() && plan::measuring()
}

pub(crate) fn pixel_pick(mesh: u64, frame: u64) -> (usize, bool) {
    let index = selection::pick(mesh, frame);
    (index, selection::draw_candidate(index))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn pixel_trial(
    stages: &[Stage],
    key: &str,
    ms: &[u8],
    ps: &[u8],
    normal: &ID3D12PipelineState,
    root: &ID3D12RootSignature,
    geometry: Option<&DrawTrial>,
    make: impl FnOnce(&[u8], &[u8]) -> Option<(ID3D12PipelineState, Arc<str>)>,
) -> Option<Arc<crate::draw::pixel_shift::Trial>> {
    use crate::draw::pixel_shift::{self, Trial as PixelTrial};
    let selected = plan::pixels();
    if (!selected && !crate::joint::auditing())
        || combined::mode() != combined::Mode::Active
        || crate::gamedisplay::memory_enabled()
        || crate::rrraw::configured()
        || crate::rrraw::armed()
        || !selection::idle_host_allowed(
            crate::vendor::selected(),
            emit::supports_mesh_timing(),
            emit::host_max_wave(),
        )
        || (plan::measuring() && !crate::cardzones::times())
    {
        return None;
    }
    let [m, p] = stages else { return None };
    let (mesh, pixel) = (m.shader.hash.as_str(), p.shader.hash.as_str());
    if !matches!(mesh, "fd08d25a8c755b78" | "18bbb989c875c8fb") || pixel != "2af15279e972b948" {
        return None;
    }
    let row = selected.then(|| plan::pixel(mesh, pixel, key)).flatten();
    let proof = pixel_shift::layout(stages, ms, ps, key);
    if crate::joint::auditing() || plan::measuring() {
        // Setup only. Record the identity of the ordinary PSO even on a
        // plan miss. A refused layout can never enable an alternate.
        static SEEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if SEEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 64 {
            tracing::info!(%mesh, %pixel, pso=%key, selected, planned=row.is_some(),
                layout=proof.is_some(), geometry=geometry.is_some(), "pixel setup v2");
        }
    }
    if selected && row.is_none() {
        return None;
    }
    let proof = proof?;
    let (base, base_ms) = match (plan::direct(mesh, pixel, key), geometry) {
        (None, None) => (normal, ms),
        (Some(expected), Some(DrawTrial::Direct { arm, row })) if std::ptr::eq(expected, *row) => {
            let (code, mode) = mesh_code(stages, ms, ps, key)?;
            if mode != MeshMode::FrozenDirect || code.pixel.as_slice() != ps {
                return None;
            }
            (&arm.alternative.as_deref()?.pso, code.mesh.as_slice())
        }
        _ => return None,
    };
    let shifted = if let Some(row) = row {
        let pin = plan::PIXEL_PIN?;
        let mut original = p.translated().host.clone();
        original.dxil = ps.to_vec();
        let candidate = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            emit::trial_pixel_shift(&p.shader.container, &original)
        }))
        .ok()??;
        let actual = blake3::Hash::from(fingerprint(&candidate.dxil)?);
        if actual.to_hex().as_str() != pin
            || fingerprint(ps)? == *actual.as_bytes()
            || crate::shader_cache::abi_digest(&original)
                != crate::shader_cache::abi_digest(&candidate)
        {
            return None;
        }
        original.dxil.clone_from(&candidate.dxil);
        if original != candidate {
            return None;
        }
        let (pso, name) = make(base_ms, &candidate.dxil)?;
        let unknown = pso.cast::<IUnknown>().ok()?;
        if unknown.as_raw() == normal.cast::<IUnknown>().ok()?.as_raw()
            || unknown.as_raw() == base.cast::<IUnknown>().ok()?.as_raw()
        {
            return None;
        }
        let compiled = Compiled {
            pso,
            unknown,
            first: FirstBind::default(),
        };
        if plan::measuring() {
            // Allocate bounded labels during setup, never on the recording path.
            let _ = row.pixel_labels();
        }
        tracing::info!(%mesh, %pixel, pso = %key, geometry = geometry.is_some(),
            measure = plan::measuring(), digest = %actual, "pixel shift ready");
        Some((row, compiled, name))
    } else {
        // Observation can qualify a real ordinary pair before any pin exists.
        // It has no candidate object and cannot request a timing span.
        None
    };
    Some(PixelTrial::new(
        proof,
        root.as_raw() as usize,
        base,
        shifted,
        plan::measuring(),
        geometry.is_some(),
    ))
}

pub(crate) struct Compiled {
    pub(crate) pso: ID3D12PipelineState,
    pub(crate) unknown: IUnknown,
    pub(crate) first: FirstBind,
}

pub(crate) struct Arm {
    pub(crate) label: &'static str,
    pub(crate) alternative: Option<Arc<Compiled>>,
}

/// A frozen draw cannot be sampled or become a compute dispatch. The
/// verified alternative has ordinary PSO retention and first-bind handling.
pub(crate) enum DrawTrial {
    Sample(Box<Trial>),
    Direct {
        arm: Box<Arm>,
        row: &'static plan::Direct,
    },
}

#[derive(Clone, Copy)]
pub(crate) enum DrawTag {
    Sample(&'static str),
    Direct(&'static plan::Direct),
}

// Missing command information, including an absent sample, is never
// equivalent to direct work. No frame number or timestamp participates.
fn frozen_choice<T>(
    active: bool,
    direct: bool,
    indirect: bool,
    alternative: Option<T>,
) -> Option<T> {
    if active && direct && !indirect {
        alternative
    } else {
        None
    }
}

impl DrawTrial {
    pub(super) fn new(
        mode: MeshMode,
        stages: &[Stage],
        key: &str,
        normal: &ID3D12PipelineState,
        alternative: ID3D12PipelineState,
    ) -> Option<Self> {
        match mode {
            MeshMode::Sample => Trial::draw(stages, key, normal, alternative).map(Self::Sample),
            MeshMode::FrozenDirect if mesh_mode() == mode => {
                let [m, p] = stages else { return None };
                let row = plan::direct(&m.shader.hash, &p.shader.hash, key)?;
                let unknown = alternative.cast::<IUnknown>().ok()?;
                if normal.cast::<IUnknown>().ok()?.as_raw() == unknown.as_raw() {
                    return None;
                }
                let compiled = Arc::new(Compiled {
                    pso: alternative,
                    unknown,
                    first: FirstBind::default(),
                });
                let arm = Box::new(Arm {
                    // Frozen commands never get a timed draw label.
                    label: "",
                    alternative: Some(compiled),
                });
                Some(Self::Direct { arm, row })
            }
            _ => None,
        }
    }

    pub(crate) fn select(
        &self,
        direct: bool,
        indirect: bool,
        timed: bool,
    ) -> Option<(&Arm, DrawTag)> {
        match self {
            Self::Sample(trial) if timed => {
                let (arm, label) = trial.draw_arm(indirect)?;
                Some((arm, DrawTag::Sample(label)))
            }
            Self::Direct { arm, row } => frozen_choice(
                crate::joint::rendering(),
                direct,
                indirect,
                arm.alternative
                    .as_ref()
                    .map(|_| (arm.as_ref(), DrawTag::Direct(*row))),
            ),
            _ => None,
        }
    }
}

#[cfg(test)]
mod frozen_draw_tests {
    use super::frozen_choice;

    #[test]
    fn only_an_explicitly_direct_verified_command_can_select_the_alternative() {
        for active in [false, true] {
            for direct in [false, true] {
                for indirect in [false, true] {
                    let choose = |pso| frozen_choice(active, direct, indirect, pso);
                    assert_eq!(choose(None), None);
                    let expected = match (active, direct, indirect) {
                        (true, true, false) => Some(22),
                        _ => None,
                    };
                    assert_eq!(choose(Some(22)), expected);
                }
            }
        }
    }

    #[test]
    fn direct_indirect_direct_reselects_on_the_same_pipeline_and_after_replay() {
        // Use distinct stand-ins for the ordinary and alternative PSOs.
        // Reuse is by the actual selected object, never by the pair ID.
        let mut current = 0;
        let mut binds = Vec::new();
        for (direct, indirect, eligible, replay, expected) in [
            (true, false, true, false, 22),
            (true, false, true, false, 22),
            (false, true, true, false, 11),
            (false, true, true, false, 11),
            (true, false, true, false, 22),
            (true, false, false, false, 11),
            (true, false, true, false, 22),
            (true, false, true, true, 22),
            (false, false, true, false, 11),
        ] {
            if replay {
                current = 0;
            }
            let chosen =
                frozen_choice(true, direct, indirect, eligible.then_some(22)).unwrap_or(11);
            if current != chosen {
                binds.push(chosen);
                current = chosen;
            }
            assert_eq!(current, expected);
        }
        assert_eq!(binds, [22, 11, 22, 11, 22, 22, 11]);
    }
}

/// Private fixed-arm replay. Both comparison processes create the same
/// alternatives. Neither the adapter defaults nor any cache key are changed.
mod combined {
    use super::selection::{Digests, Method};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum Mode {
        Off,
        Rejected,
        Control,
        Active,
    }

    pub(super) fn classify(flag: Option<&str>, eligible: bool, conflict: bool) -> Mode {
        match flag {
            None => Mode::Off,
            Some("control") if eligible && !conflict => Mode::Control,
            Some("active") if eligible && !conflict => Mode::Active,
            Some(_) => Mode::Rejected,
        }
    }

    pub(super) fn mode() -> Mode {
        #[cfg(feature = "native-profile")]
        if cfg!(feature = "native-profile") {
            return if crate::continuation::enabled() { Mode::Active } else { Mode::Off };
        }
        static MODE: std::sync::OnceLock<Mode> = std::sync::OnceLock::new();
        *MODE.get_or_init(|| {
            let Some(flag) = std::env::var_os("VODKA_TEST_COMBINED") else {
                return Mode::Off;
            };
            let eligible = [
                ("LARP_NO_MODS", "1"),
                ("LARP_EVIDENCE_TELEMETRY", "1"),
                ("LARP_WINDOW_MEMORY", "0"),
                ("LARP_RT", "hardware"),
                ("LARP_RESOLUTION", "3440x1440"),
            ]
            .into_iter()
            .all(|(k, v)| std::env::var(k).as_deref() == Ok(v))
                && crate::vendor::supports_band_trial()
                && larp_shader::emit::supports_mesh_timing();
            let conflict = [
                "VODKA_TEST_MESH_PAIR",
                "VODKA_TEST_MESH_IDLE",
                "VODKA_TEST_DRAW_ARMS",
                "VODKA_TEST_INSTANCE_TIMES",
                "VODKA_TEST_NATIVE_BANDS",
                "VODKA_TEST_TEXTURE_DONOR",
                "VODKA_TEST_OBJECT_UPLOADS",
                "LARP_SHADER_PROFILES",
                "VODKA_TEST_MESH_WORDS",
            ]
            .iter()
            .any(|k| {
                !(crate::joint::memory() && *k == "VODKA_TEST_NATIVE_BANDS")
                    && !(crate::joint::texture_donor().is_some() && *k == "VODKA_TEST_TEXTURE_DONOR")
                    && std::env::var_os(k).is_some()
            }) || std::env::var_os("LARP_CARD_TIMES").is_some_and(|s| s != "1")
                || (std::env::var_os("VODKA_TEST_JOINT").is_some() && !crate::joint::rendering());
            classify(Some(flag.to_str().unwrap_or("")), eligible, conflict)
        })
    }

    // Generated from the matching offline inventory and held-out GPU
    // measurements. The key, full ordinary code, and the alternate code
    // must all match. Reuse the existing ABI guard and PSO fallback.
    pub(super) const TABLE: &[(u64, Method, Digests)] = &[
        (
            0x0e90505eff274aa4,
            Method::Vote,
            single(
                [
                    45, 206, 74, 141, 69, 202, 190, 34, 56, 94, 136, 108, 255, 52, 228, 121, 245,
                    220, 151, 206, 84, 82, 86, 22, 106, 20, 142, 36, 142, 101, 64, 187,
                ],
                [
                    29, 194, 102, 99, 159, 23, 68, 238, 18, 213, 11, 242, 182, 128, 59, 70, 179,
                    180, 206, 195, 239, 47, 157, 56, 146, 103, 187, 241, 207, 234, 163, 120,
                ],
            ),
        ),
        (
            0x2cc4c197ee29e291,
            Method::Vote,
            single(
                [
                    101, 132, 118, 192, 167, 141, 116, 156, 24, 190, 92, 144, 170, 171, 118, 19,
                    42, 46, 114, 133, 115, 249, 36, 213, 42, 249, 54, 12, 53, 198, 172, 37,
                ],
                [
                    240, 116, 157, 133, 173, 153, 166, 81, 6, 102, 190, 49, 38, 117, 138, 128, 155,
                    239, 85, 56, 43, 19, 67, 99, 15, 165, 160, 57, 41, 139, 250, 226,
                ],
            ),
        ),
        (
            0xbad01f53f53248e5,
            Method::PairFirst,
            single(
                [
                    100, 119, 3, 137, 114, 164, 216, 117, 245, 149, 204, 128, 250, 26, 34, 166,
                    188, 230, 55, 234, 239, 123, 149, 95, 125, 120, 64, 53, 239, 90, 242, 222,
                ],
                [
                    242, 163, 43, 156, 188, 164, 138, 235, 240, 2, 136, 55, 9, 194, 73, 136, 81,
                    20, 169, 110, 13, 110, 33, 74, 43, 64, 3, 70, 143, 143, 71, 54,
                ],
            ),
        ),
    ];

    const fn single(stock: [u8; 32], picked: [u8; 32]) -> Digests {
        [stock, picked, picked, picked, stock, stock]
    }

    pub(super) fn entry(program: u64) -> Option<(Method, &'static Digests)> {
        let i = TABLE.binary_search_by_key(&program, |e| e.0).ok()?;
        Some((TABLE[i].1, &TABLE[i].2))
    }

    pub(super) fn legacy(program: u64, has_plan: bool) -> Option<(Method, &'static Digests)> {
        if has_plan { None } else { entry(program) }
    }
    #[test]
    fn exhaustive_plan_omissions_always_keep_stock() {
        for (key, method, digests) in TABLE {
            assert_eq!(legacy(*key, false), Some((*method, digests)));
            assert!(legacy(*key, true).is_none());
        }
    }

    pub(super) fn choice(
        mode: Mode,
        counting: bool,
        pick: impl FnOnce() -> usize,
    ) -> Option<usize> {
        match mode {
            Mode::Active => Some(2),
            Mode::Control => Some(0),
            Mode::Off if counting => Some(pick()),
            _ => None,
        }
    }
}

// Each eligible direct command advances its prepared pipeline once after
// binding. Unmeasured and excluded routes consume no ordinal. Losing a stamp
// invalidates measurement. Completion and work are reconciled at landing.
#[derive(Default)]
struct BindSequence(std::sync::atomic::AtomicU64);

impl BindSequence {
    fn next(&self, program: u64) -> usize {
        let cursor = self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        selection::pick(program, cursor)
    }
}

#[cfg(test)]
mod bind_sequence_tests {
    use super::{ARMS, BindSequence, plan};

    #[test]
    fn fixed_selection_and_unmeasured_calls_do_not_advance_or_rotate() {
        let cursor = BindSequence::default();
        for i in 0..1000 {
            let next = || cursor.next(i);
            assert_eq!(plan::choose(false, false, next), Some(2));
            assert_eq!(plan::choose(false, true, next), Some(2));
            assert_eq!(plan::choose(true, false, next), None);
        }
        assert_eq!(cursor.0.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    #[test]
    fn complete_bind_blocks_cover_seven_slots_and_partial_windows_stay_bounded() {
        for program in [0, 0x0e90505eff274aa4, 0xbad01f53f53248e5, u64::MAX] {
            let cursor = BindSequence::default();
            let draws: Vec<_> = (0..2800)
                .map(|_| plan::choose(true, true, || cursor.next(program)).unwrap())
                .collect();
            for block in draws.chunks_exact(ARMS) {
                let mut seen = [false; ARMS];
                for &slot in block {
                    assert!(!seen[slot]);
                    seen[slot] = true;
                }
                assert!(seen.into_iter().all(|v| v));
            }
            for length in [190, 200, 207, 210, 217] {
                for window in draws.windows(length) {
                    let mut n = [0usize; ARMS];
                    for &slot in window {
                        n[slot] += 1;
                    }
                    let lo = *n.iter().min().unwrap();
                    let hi = *n.iter().max().unwrap();
                    assert!(lo >= 25 && hi - lo <= 2 && hi * 100 <= lo * 108);
                }
            }
        }
    }

    #[test]
    fn parallel_recording_shares_only_the_trial_ordinal() {
        let a = BindSequence::default();
        let b = BindSequence::default();
        let mut totals = [0usize; ARMS];
        std::thread::scope(|scope| {
            let mut jobs = Vec::new();
            for _ in 0..3 {
                jobs.push(scope.spawn(|| {
                    let mut counts = [0usize; ARMS];
                    for _ in 0..700 {
                        counts[a.next(42)] += 1;
                    }
                    counts
                }));
            }
            for job in jobs {
                for (n, count) in totals.iter_mut().zip(job.join().unwrap()) {
                    *n += count;
                }
            }
        });
        assert_eq!(totals, [300; ARMS]);
        assert_eq!(b.0.load(std::sync::atomic::Ordering::Relaxed), 0);
    }
}

pub(crate) struct Trial {
    sequence: BindSequence,
    ledger: Option<&'static issued::Ledger>,
    planned: bool,
    // The two new general compute methods may only serve audited group
    // dispatches. Their indirect-only keys have a separate admission path.
    direct_groups_only: bool,
    late: Option<crate::draw::bias::Word>,
    announced: std::sync::atomic::AtomicBool,
    program: u64,
    arms: [Arm; ARMS],
    // A draw trial keeps distinct command names for direct/indirect work.
    // A compute trial never has this table.
    indirect: Option<Box<[&'static str; ARMS]>>,
}

impl Trial {
    pub(crate) fn build(
        stage: &Stage,
        root: &ID3D12RootSignature,
        group: Option<(u32, u32)>,
        ordinary: &ID3D12PipelineState,
        base_code: &[u8],
    ) -> Option<Box<Self>> {
        static POLICY: OnceLock<Option<List>> = OnceLock::new();
        static ATTEMPTS: AtomicUsize = AtomicUsize::new(0);
        let mode = combined::mode();
        let rotating = POLICY.get_or_init(read_list).as_ref();
        if crate::draw::bias::requested_timing()
            && (mode != combined::Mode::Off || rotating.is_none())
        {
            return None;
        }
        if mode == combined::Mode::Rejected || (mode == combined::Mode::Off) != rotating.is_some() {
            return None;
        }
        if stage.quad
            || stage.lean
            || stage.fallback
            || stage.shader.stage != "compute"
            || crate::rrraw::armed()
        {
            return None;
        }
        let program = u64::from_str_radix(&stage.shader.hash, 16).ok()?;
        let planned = plan::entry(program);
        let (method, expected) = match (planned, rotating) {
            (Some(row), None) if mode == combined::Mode::Active => (row.method, &row.exact),
            (None, Some(policy)) => (policy.method, policy.table.get(&program)?),
            (None, None) => combined::legacy(program, plan::installed())?,
            _ => return None,
        };
        let container = &stage.shader.container;
        let stock = stage.translated();
        if container.is_empty()
            || !trial_source_matches(method, stock.replaced)
            || emit::key::program_id(container) != program
        {
            return None;
        }
        if ATTEMPTS.fetch_add(1, Ordering::Relaxed) >= LIMIT {
            return None;
        }
        let hash = &stage.shader.hash;
        // The builder holds the exact bytes used in the ordinary descriptor.
        // Never authorize this PSO from a later reload of the same program.
        if fingerprint(base_code) != Some(expected[0]) {
            tracing::warn!(%hash, "compiler trial: different base code");
            return None;
        }
        let abi = crate::shader_cache::abi_digest(&stock.host);
        let device = &crate::host::host()?.device;
        let owners = selection::owners(expected);
        // One independently audited alternative. Reject mixed and
        // partially specified control tables before constructing any PSO.
        if matches!(
            method,
            selection::Method::Flags | selection::Method::Predicate | selection::Method::GuardSat
                | selection::Method::Schedule | selection::Method::Ladder
                | selection::Method::Blend | selection::Method::OffsetBlend
                | selection::Method::March | selection::Method::Planes
        ) && (owners != [0, 0, 2, 2, 2, 0, 0]
            || (mode != combined::Mode::Off && planned.is_none())
            || crate::draw::bias::timing())
        {
            return None;
        }
        let timed_word = matches!(method, selection::Method::Aligned | selection::Method::OffsetBlend);
        let mut late = None;
        if timed_word {
            let enabled = if planned.is_some() {
                mode == combined::Mode::Active
                    && crate::joint::rendering()
                    && !crate::draw::bias::requested_timing()
                    && !crate::rrraw::configured()
                    && !stage.plan.needs_inline_v2
                    && !crate::pipeline::inline_v2::trying_pair()
                    && crate::vendor::policy().compute_run_limit == 0
            } else {
                mode == combined::Mode::Off && crate::draw::bias::timing()
            };
            if !enabled || owners != [0, 0, 2, 2, 2, 0, 0] {
                return None;
            }
        }
        let mut arms: [Arm; ARMS] = std::array::from_fn(|_| Arm {
            label: "",
            alternative: None,
        });
        for i in 2..ARMS {
            let previous = owners[i];
            if previous != i {
                arms[i].alternative = arms[previous].alternative.clone();
                continue;
            }
            let code = if method == selection::Method::Authored {
                // This is a reviewed replacement of a replacement. The
                // binding layout was checked against this exact stock
                // fingerprint offline. No file can extend the allowlist.
                if let Some(row) = planned {
                    row.authored.as_ref()?.clone()
                } else {
                    authored::alternative(program, expected)?
                }
            } else {
                let translated = match method {
                    selection::Method::Blend | selection::Method::March | selection::Method::Planes => {
                        if i != 2 || mode != combined::Mode::Active {
                            return None;
                        }
                        let n = planned?.sites;
                        let id = series::profile(program, method, n, expected)?;
                        let mut ordinary = stock.host.clone();
                        ordinary.dxil = base_code.to_vec();
                        let (out, count) = match method {
                            selection::Method::Blend => {
                                let (out, count, word) = emit::trial_compound(container, &ordinary, id)?;
                                if word.is_some() {
                                    return None;
                                }
                                (out, count)
                            }
                            selection::Method::March if id == 0 => emit::trial_ray_merge(container, &ordinary)?,
                            selection::Method::March if id == 1 || id == 2 => {
                                emit::trial_ray_masks(container, &ordinary, id == 2)?
                            }
                            selection::Method::Planes if id == 0 => emit::offline_lds_planes(container, &ordinary)?,
                            _ => return None,
                        };
                        (n != 0 && count == n).then_some(out)
                    }
                    selection::Method::Schedule => {
                        if i != 2 {
                            return None;
                        }
                        let mut ordinary = stock.host.clone();
                        ordinary.dxil = base_code.to_vec();
                        emit::trial_schedule(container, &ordinary, planned?.sites)
                    }
                    selection::Method::Profile => emit::translate_for_timing(container, i - 2),
                    selection::Method::Vote => emit::translate_wave_for_timing(container),
                    selection::Method::PairFirst => emit::translate_pair_for_timing(container),
                    selection::Method::Taps => emit::translate_tap_for_timing(container),
                    selection::Method::Cbv => emit::translate_cbv_for_timing(container),
                    selection::Method::Broad => {
                        let mut original = stock.host.clone();
                        original.dxil = base_code.to_vec();
                        emit::trial_broad(container, &original)
                    }
                    selection::Method::Flags
                    | selection::Method::Ladder
                    | selection::Method::Predicate
                    | selection::Method::GuardSat => {
                        if i != 2 {
                            return None;
                        }
                        let mut original = stock.host.clone();
                        original.dxil = base_code.to_vec();
                        let (out, sites) =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                if method == selection::Method::Flags {
                                    emit::trial_material_flags(container, &original)
                                } else if method == selection::Method::Ladder {
                                    emit::trial_paired_ladder(container, &original)
                                } else if method == selection::Method::Predicate {
                                    emit::trial_wave_pred(container, &original)
                                } else {
                                    emit::trial_guard_sat(
                                        container,
                                        &original,
                                        program,
                                        planned?.sites,
                                    )
                                }
                            }))
                            .ok()??;
                        if sites == 0 || planned.is_some_and(|row| row.sites != sites) {
                            return None;
                        }
                        Some(out)
                    }
                    selection::Method::Aligned | selection::Method::OffsetBlend => {
                        if late.is_some() || i != 2 {
                            return None;
                        }
                        let mut original = stock.host.clone();
                        original.dxil = base_code.to_vec();
                        // Optional translator work only. Existing program state remains
                        // untouched on failure and no GPU commands have been issued.
                        let (out, index, uses) =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                if method == selection::Method::OffsetBlend {
                                    if mode != combined::Mode::Active {
                                        return None;
                                    }
                                    let id = series::profile(program, method, planned?.sites, expected)?;
                                    let (out, uses, word) = emit::trial_compound(container, &original, id)?;
                                    Some((out, word?, uses))
                                } else {
                                    emit::trial_srv_bias(container, &original)
                                }
                            }))
                            .ok()??;
                        if let Some(row) = planned
                            && (uses != row.sites
                                || !alignment::layout(
                                    program,
                                    index,
                                    uses,
                                    stage.user_data,
                                    &stock.host.promoted_srvs,
                                ))
                        {
                            return None;
                        }
                        late = Some(crate::draw::bias::specialization(
                            stage,
                            group,
                            index,
                            uses,
                            planned.is_some(),
                        )?);
                        Some(out)
                    }
                    selection::Method::Authored => return None,
                };
                let Some(out) = translated else {
                    tracing::warn!(%hash, i, "compiler trial: unavailable");
                    return None;
                };
                if crate::shader_cache::abi_digest(&out) != abi {
                    tracing::warn!(%hash, i, "compiler trial: different bindings");
                    return None;
                }
                out.dxil
            };
            if fingerprint(&code) != Some(expected[i - 1]) {
                tracing::warn!(%hash, i, "compiler trial: different code");
                return None;
            }
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::ManuallyDrop::new(Some(root.clone())),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: code.as_ptr().cast(),
                    BytecodeLength: code.len(),
                },
                ..Default::default()
            };
            // SAFETY: the signature and the checked code are live through
            // this synchronous call. The descriptor never owns the code.
            let result = unsafe { device.CreateComputePipelineState::<ID3D12PipelineState>(&desc) };
            drop(std::mem::ManuallyDrop::into_inner(desc.pRootSignature));
            let pso = match result {
                Ok(pso) => pso,
                Err(error) => {
                    tracing::warn!(%hash, i, %error, "compiler trial: driver declined a pipeline");
                    return None;
                }
            };
            // Hold the same COM identity as the ordinary batched bind path.
            // No alternate may be selected if we cannot retain it.
            let unknown = pso.cast::<IUnknown>().ok()?;
            if unknown.as_raw() == ordinary.cast::<IUnknown>().ok()?.as_raw() {
                tracing::warn!(%hash, i, "compiler trial: driver returned the ordinary pipeline");
                return None;
            }
            arms[i].alternative = Some(Arc::new(Compiled {
                pso,
                unknown,
                first: FirstBind::default(),
            }));
        }
        // Allocate only for complete trials. Lists outlive the pipeline
        // object. As in cardzones::pipeline, their names live for the
        // process. At most LIMIT * ARMS short strings are created.
        if late.is_some() != timed_word {
            return None;
        }
        Self::name_arms(program, &mut arms);
        if mode == combined::Mode::Off {
            tracing::info!("compiler trial ready {hash} targets {owners:?}");
        } else if let Some(row) = planned {
            tracing::info!(%hash, ?method, sites=row.sites, measure=plan::measuring(), "joint shader choices: ready");
        } else {
            tracing::info!(%hash, ?mode, ?method, "fixed compute pair");
        }
        Some(Box::new(Self {
            program,
            arms,
            sequence: BindSequence::default(),
            ledger: planned.and_then(|row| row.ledger.as_deref()),
            announced: std::sync::atomic::AtomicBool::new(false),
            late,
            planned: planned.is_some(),
            direct_groups_only: planned.is_some()
                && matches!(method, selection::Method::Ladder | selection::Method::Schedule
                    | selection::Method::Blend | selection::Method::March | selection::Method::Planes)
                && !issued::witnessed(program),
            indirect: None,
        }))
    }

    /// Called only after the ordinary pipeline and the already verified
    /// candidate pair succeeded with exactly the same root and render state.
    pub(super) fn draw(
        stages: &[Stage],
        key: &str,
        normal: &ID3D12PipelineState,
        alternative: ID3D12PipelineState,
    ) -> Option<Box<Self>> {
        let [m, p] = stages else { return None };
        let program = u64::from_str_radix(&m.shader.hash, 16).ok()?;
        let pixel = u64::from_str_radix(&p.shader.hash, 16).ok()?;
        if mesh_mode() != MeshMode::Sample
            || !crate::cardzones::times()
            || key.len() != 32
            || !key.bytes().all(|b| b.is_ascii_hexdigit())
            || program == 0
            || pixel == 0
        {
            return None;
        }
        let unknown = alternative.cast::<IUnknown>().ok()?;
        if normal.cast::<IUnknown>().ok()?.as_raw() == unknown.as_raw() {
            return None;
        }
        // Lists can outlive pipelines. Bound permanent label storage, as for
        // compute. A declined trial always leaves the original PSO in use.
        static TARGETS: AtomicUsize = AtomicUsize::new(0);
        if TARGETS.fetch_add(1, Ordering::Relaxed) >= 1024 {
            return None;
        }
        let alt = Arc::new(Compiled {
            pso: alternative,
            unknown,
            first: FirstBind::default(),
        });
        let mut arms = std::array::from_fn(|i| Arm {
            label: "",
            alternative: selection::draw_candidate(i).then(|| Arc::clone(&alt)),
        });
        let indirect = Self::name_draw_arms(program, pixel, key, &mut arms);
        Some(Box::new(Self {
            program,
            arms,
            sequence: BindSequence::default(),
            ledger: None,
            announced: std::sync::atomic::AtomicBool::new(false),
            late: None,
            indirect: Some(indirect),
            planned: false,
            direct_groups_only: false,
        }))
    }

    fn name_draw_arms(
        mesh: u64,
        pixel: u64,
        key: &str,
        arms: &mut [Arm; ARMS],
    ) -> Box<[&'static str; ARMS]> {
        let name = |path: &str, i: usize| -> &'static str {
            Box::leak(
                format!("draws: mesh {mesh:016x} + pixel {pixel:016x} pso {key} {path} trial {i}")
                    .into_boxed_str(),
            )
        };
        Box::new(std::array::from_fn(|i| {
            arms[i].label = name("direct", i);
            name("indirect", i)
        }))
    }

    fn draw_arm_at(&self, frame: u64, indirect: bool) -> Option<(&Arm, &'static str)> {
        let names = self.indirect.as_ref()?;
        let i = selection::pick(self.program, frame);
        let arm = &self.arms[i];
        Some((arm, if indirect { names[i] } else { arm.label }))
    }

    pub(crate) fn draw_arm(&self, indirect: bool) -> Option<(&Arm, &'static str)> {
        self.draw_arm_at(crate::frame::current(), indirect)
    }

    fn name_arms(program: u64, arms: &mut [Arm; ARMS]) {
        for (index, arm) in arms.iter_mut().enumerate() {
            arm.label = Box::leak(format!("compute {program:016x} trial {index}").into_boxed_str());
        }
    }

    pub(crate) fn begin_direct(
        &self,
        binding: crate::draw::bias::Binding,
    ) -> Option<crate::draw::bias::Dispatch> {
        Some(crate::draw::bias::Dispatch::new(self.late?, binding))
    }

    pub(crate) fn joint_late(&self) -> bool {
        self.planned && self.late.is_some()
    }

    pub(crate) fn late_measurement(&self) -> bool {
        !self.planned || plan::measuring()
    }

    pub(crate) fn late_issued(&self, choice: Option<(&Arm, u32)>) {
        if self.joint_late() {
            let row = choice.map(|(arm, groups)| {
                self.bound_compute(arm);
                (arm.alternative.is_some(), groups)
            });
            alignment::record(self.program, row);
        }
    }

    pub(crate) fn late_arm(&self, ready: crate::draw::bias::Ready) -> Option<&Arm> {
        if !ready.confirms(self.late) || self.indirect.is_some() {
            return None;
        }
        let pick = || selection::pick(self.program, crate::frame::current());
        let index = if self.planned {
            if combined::mode() != combined::Mode::Active || !crate::joint::rendering() {
                return None;
            }
            let measure = plan::measuring();
            plan::choose(measure, measure && crate::cardzones::times(), || {
                self.sequence.next(self.program)
            })?
        } else {
            if combined::mode() != combined::Mode::Off {
                return None;
            }
            pick()
        };
        let arm = self.arms.get(index)?;
        ((2..=4).contains(&index) == arm.alternative.is_some()).then_some(arm)
    }

    pub(crate) fn arm(&self, counting: bool) -> Option<&Arm> {
        // A conditional PSO must be unreachable from every pre-bind
        // selector, including ExecuteIndirect and failed dispatches.
        if self.late.is_some() || self.ledger.is_some() || self.indirect_only() || self.direct_groups_only {
            return None;
        }
        let mode = combined::mode();
        if self.planned {
            if mode != combined::Mode::Active || self.indirect.is_some() || !crate::joint::rendering()
                || plan::measuring()
            {
                return None;
            }
            let index = 2; // frozen choice only; measurements authorize after binding
            let arm = self.arms.get(index)?;
            return (selection::draw_candidate(index) == arm.alternative.is_some()).then_some(arm);
        }
        let index = combined::choice(mode, counting, || {
            selection::pick(self.program, crate::frame::current())
        })?;
        let arm = self.arms.get(index)?;
        if mode != combined::Mode::Off {
            if (index != 0) != arm.alternative.is_some() || self.indirect.is_some() {
                return None;
            }
        }
        Some(arm)
    }

    pub(crate) fn bound_compute(&self, arm: &Arm) {
        if self.announced.load(Ordering::Relaxed) || combined::mode() == combined::Mode::Off {
            return;
        }
        let Some(index) = self
            .arms
            .iter()
            .position(|candidate| std::ptr::eq(candidate, arm))
        else {
            return;
        };
        if !self.announced.swap(true, Ordering::Relaxed) {
            if self.planned {
                tracing::info!(
                    program = self.program,
                    index,
                    "joint shader choices: first bind"
                );
            } else {
                tracing::info!(program = self.program, index, "fixed compute first bind");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "local-performance")]
    #[test]
    fn pixel_promoted_native_needs_both_approvals_and_excludes_sampler_and_continuation() {
        for combined in [false, true] {
            for rendering in [false, true] {
                for sampling in [false, true] {
                    let expected = match (combined, rendering, sampling) {
                        (true, true, false) => Some(PixelPromotion::Native),
                        _ => None,
                    };
                    assert_eq!(native_pixel_request(combined, rendering, sampling, false), expected);
                    assert_eq!(native_pixel_request(combined, rendering, sampling, true), None);
                }
            }
        }
        #[cfg(feature = "continuation")]
        assert_eq!(promoted_request(), None);
    }

    #[test]
    fn authored_and_retranslated_trials_require_opposite_stock_sources() {
        use super::selection::Method;
        for method in [
            Method::Schedule,
            Method::Ladder,
            Method::Authored,
            Method::Cbv,
            Method::Broad,
            Method::Flags,
            Method::Predicate,
            Method::GuardSat,
            Method::Profile,
            Method::Vote,
            Method::Taps,
            Method::PairFirst,
        ] {
            let authored = method == Method::Authored;
            assert_eq!(trial_source_matches(method, true), authored);
            assert_eq!(trial_source_matches(method, false), !authored);
        }
    }

    #[test]
    fn combined_compute_has_no_partial_or_implicit_activation() {
        use super::combined::{Mode, classify};
        assert_eq!(classify(None, false, true), Mode::Off);
        for (k, want) in [("control", Mode::Control), ("active", Mode::Active)] {
            assert_eq!(classify(Some(k), true, false), want);
            assert_eq!(classify(Some(k), false, false), Mode::Rejected);
            assert_eq!(classify(Some(k), true, true), Mode::Rejected);
        }
        for bad in ["", "Active", "1", " true", "all"] {
            assert_eq!(classify(Some(bad), true, false), Mode::Rejected);
        }
    }

    #[test]
    fn combined_compute_replays_only_single_evidenced_alternatives() {
        use super::combined::{TABLE, entry};
        assert!(!TABLE.is_empty() && TABLE.len() <= super::selection::LIMIT);
        assert!(TABLE.windows(2).all(|w| w[0].0 < w[1].0));
        for (key, mode, ds) in TABLE {
            assert_ne!(*key, 0);
            assert!(matches!(
                mode,
                super::selection::Method::Vote
                    | super::selection::Method::PairFirst
                    | super::selection::Method::Taps
            ));
            assert_eq!(super::selection::owners(ds), [0, 0, 2, 2, 2, 0, 0]);
            assert!(ds.iter().all(|d| *d != [0; 32]));
            let (m, expected) = entry(*key).unwrap();
            assert_eq!((*mode, ds), (m, expected));
        }
        assert!(entry(0).is_none());
    }

    #[test]
    fn combined_compute_choice_is_constant_and_normal_sampling_stays_isolated() {
        use super::combined::{Mode, choice};
        for frame in 0..512 {
            let pick = || super::selection::pick(77, frame);
            assert_eq!(choice(Mode::Active, false, pick), Some(2));
            assert_eq!(choice(Mode::Active, true, pick), Some(2));
            assert_eq!(choice(Mode::Control, true, pick), Some(0));
            assert_eq!(choice(Mode::Control, false, pick), Some(0));
            assert_eq!(choice(Mode::Rejected, true, pick), None);
            assert_eq!(choice(Mode::Off, false, pick), None);
            assert_eq!(choice(Mode::Off, true, pick), Some(pick()));
        }
    }

    #[test]
    fn draw_arms_keep_the_same_assignment_for_direct_indirect_and_different_psos() {
        let (mesh, pixel) = (0xfd08_d25a_8c75_5b78, 0x2af1_5279_e972_b948);
        let make = |pso| {
            let mut arms = std::array::from_fn(|_| Arm {
                label: "",
                alternative: None,
            });
            let indirect = Trial::name_draw_arms(mesh, pixel, pso, &mut arms);
            Trial {
                program: mesh,
                arms,
                sequence: BindSequence::default(),
                ledger: None,
                announced: std::sync::atomic::AtomicBool::new(false),
                late: None,
                indirect: Some(indirect),
                planned: false,
                direct_groups_only: false,
            }
        };
        let a = make("0123456789abcdef0123456789abcdef");
        let b = make("10101010101010101010101010101010");
        for frame in 0..140 {
            let slot = selection::pick(mesh, frame);
            let (direct, d) = a.draw_arm_at(frame, false).unwrap();
            let (indirect, i) = a.draw_arm_at(frame, true).unwrap();
            assert!(std::ptr::eq(direct, indirect));
            let ((_, _, k, path), index) = selection::parse_draw_arm(d).unwrap();
            assert_eq!((path, index), ("direct", slot));
            let ((_, _, ki, path), index) = selection::parse_draw_arm(i).unwrap();
            assert_eq!((ki, path, index), (k, "indirect", slot));
            let (_, other) = b.draw_arm_at(frame, false).unwrap();
            let ((_, _, k2, _), index) = selection::parse_draw_arm(other).unwrap();
            assert_ne!(k, k2);
            assert_eq!(index, slot);
        }
    }

    #[test]
    fn late_trials_never_answer_prebind_or_indirect_selection() {
        let mut trial = Trial {
            program: 0x68029c67dca01425,
            arms: std::array::from_fn(|_| Arm {
                label: "",
                alternative: None,
            }),
            sequence: BindSequence::default(),
            ledger: None,
            announced: std::sync::atomic::AtomicBool::new(false),
            late: Some(crate::draw::bias::Word::test_shift_word()),
            indirect: None,
            planned: true,
            direct_groups_only: false,
        };
        for planned in [true, false] {
            trial.planned = planned;
            assert_eq!(trial.joint_late(), planned);
            assert!(trial.arm(false).is_none());
            assert!(trial.arm(true).is_none());
            assert!(trial.draw_arm_at(7, true).is_none());
            assert!(!trial.announced.load(Ordering::Relaxed));
        }
    }

    #[test]
    fn trial_labels_are_borrowed_across_lists() {
        let mut arms = std::array::from_fn(|_| Arm {
            label: Default::default(),
            alternative: None,
        });
        Trial::name_arms(0x123, &mut arms);
        let labels: [&'static str; ARMS] = arms.map(|a| a.label);
        for (i, label) in labels.into_iter().enumerate() {
            assert_eq!(selection::parse_arm(label), Some(("0000000000000123", i)));
        }
    }

    #[test]
    fn compute_trial_source_cannot_authorize_an_earlier_pso_from_reloaded_dxil() {
        use super::super::compute_trial_source;
        let mut bytes = [0u8; 96];
        bytes[..4].copy_from_slice(b"DXBC");
        bytes[24..28].copy_from_slice(&96u32.to_le_bytes());
        let original: Arc<[u8]> = Arc::from(&bytes[..]);
        let cs = D3D12_SHADER_BYTECODE {
            pShaderBytecode: original.as_ptr().cast(),
            BytecodeLength: original.len(),
        };
        // Same program, same-sized reload, different code. Only the reload
        // has the hypothetical approved digest for this test.
        bytes[40] = 1;
        let reloaded: Arc<[u8]> = Arc::from(&bytes[..]);
        let approved = fingerprint(&reloaded).unwrap();
        assert!(compute_trial_source(&cs, None).is_none());
        assert!(compute_trial_source(&cs, Some(reloaded)).is_none());
        let short = D3D12_SHADER_BYTECODE { BytecodeLength: original.len() - 1, ..cs };
        assert!(compute_trial_source(&short, Some(original.clone())).is_none());
        let allocation = Arc::downgrade(&original);
        let held = compute_trial_source(&cs, Some(original)).unwrap();
        assert_eq!(held.as_ptr().cast(), cs.pShaderBytecode);
        assert_ne!(fingerprint(&held).unwrap(), approved);
        drop(held);
        assert!(allocation.upgrade().is_none());
    }

    #[test]
    fn trial_fingerprint_checks_every_byte_outside_the_signature() {
        let mut code = [0; 96];
        code[..4].copy_from_slice(b"DXBC");
        code[24..28].copy_from_slice(&96u32.to_le_bytes());
        let full = fingerprint(&code).unwrap();
        for i in 0..code.len() {
            let mut changed = code;
            changed[i] ^= 1;
            assert_eq!(fingerprint(&changed) == Some(full), (4..20).contains(&i));
            assert!(fingerprint(&code[..i]).is_none());
        }
    }
}
