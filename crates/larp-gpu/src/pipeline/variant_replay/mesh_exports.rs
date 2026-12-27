//! Mesh exports. The continuation build permits only the reviewed,
//! locally regenerated rows image on the fixed single-record indirect
//! path. Both builders share the ordinary-image and live binding checks.
use super::{Compiled, FirstBind, Stage, combined, emit, fingerprint, plan, selection};
use std::{
    io::Read,
    path::Path,
    sync::{Arc, atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed}},
};
use windows::Win32::Graphics::Direct3D12::{ID3D12PipelineState, ID3D12RootSignature};
use windows::core::{Interface, IUnknown};

pub(crate) const MESH: u64 = 0xda22_b2ad_fd4f_76d3;
const PS: &str = "d4f7cbbbf181e452";
const KEY: &str = "30371bda1c6d00511055bca062a667ac";
const STOCK: &str = "58d041ca873061d989fd71f015f52feec0d6fdd7c39bf11d85fb805af5b9ea41";
const MAX_SIZE: usize = 65536;
const CREATE_LIMIT: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Pin {
    mode: &'static str,
    size: usize,
    signature: u128,
    body: &'static str,
    // Reviewed SHA-256 request identifier. The generator verifies this
    // over the complete signed file. Runtime verifies the exact 16 bytes
    // plus BLAKE3 over all remaining bytes, then the independent emitter.
    signed: &'static str,
}

// Independent signed-DXIL review. Only rows is eligible for continuation.
const REVIEWED: &[Pin] = &[
    Pin { mode: "count", size: 15453, signature: 0x288ced98df097f47ccd12628ea9714a2,
          body: "4ed0e70913dad97917feefa8b76070601b030d8f10daec6e6661adf121e61152", signed: "76c81f36e03d10cc758c2c9ed1046fabfc08986004715b4a2d591771d9726472" },
    Pin { mode: "local", size: 14765, signature: 0x0e76007325a3c5f1fdb1b8adb8c30741,
          body: "54bef8e898175e6cd344c822fa4e95c4dfb6a77e585923c1192cef073c825f05", signed: "2bbd6a4623fa941cee277e3ec5d7c699ae4462c373c6458b09f8b8f7beab5ef7" },
    Pin { mode: "rows", size: 14749, signature: 0x0276bcc91a1e32f3c65470c29707da1e,
          body: "9ab8f91944c273d43818c182a9fb26b3ba997f7eb8cdb983bf8e8a669098e0e9", signed: "ea6f56495dda8e05d60905b58544a716bd579c487aebb7815e809f3aa7766d55" },
];

fn digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().any(|b| b != b'0')
        && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn select(rows: &[Pin], row: &str) -> Option<Pin> {
    let (mode, signed) = row.split_once(' ')?;
    if !matches!(mode, "count" | "local" | "rows") || !digest(signed) || rows.len() > 3 {
        return None;
    }
    let &pin = rows.iter().find(|p| p.mode == mode && p.signed == signed)?;
    (rows.iter().filter(|p| p.mode == mode || p.body == pin.body || p.signed == signed).count() == 1
        && digest(pin.body) && pin.body != STOCK && pin.signed != STOCK
        && pin.signed != pin.body && (32..=MAX_SIZE).contains(&pin.size)
        && pin.signature != 0 && pin.signature != 0xa7cbc4e195c64da973e0a19cef0ecf54)
        .then_some(pin)
}

fn checked(pin: Pin, bytes: &[u8]) -> bool {
    bytes.len() == pin.size
        && bytes.get(4..20) == Some(pin.signature.to_be_bytes().as_slice())
        && fingerprint(bytes).is_some_and(|h| blake3::Hash::from(h).to_hex().as_str() == pin.body)
}

fn same_body(signed: &[u8], generated: &[u8]) -> bool {
    fingerprint(signed).is_some() && fingerprint(generated).is_some()
        && signed[20..] == generated[20..]
}

enum Image {
    Sidecar(Box<[u8]>),
    #[cfg(feature = "continuation")]
    LocalRows,
}

pub(crate) struct Request {
    pin: Pin,
    image: Image,
    labels: [String; selection::ARMS],
    indirect: [String; selection::ARMS],
    builds: AtomicUsize,
}

impl Request {
    pub(crate) fn arm(&self, name: &str) -> Option<usize> {
        self.labels.iter().position(|label| !label.is_empty() && label.as_str() == name)
    }

    pub(crate) fn indirect_arm(&self, name: &str) -> Option<usize> {
        self.indirect.iter().position(|label| !label.is_empty() && label.as_str() == name)
    }

    pub(crate) fn witnessed(&self, key: selection::DrawKey<'_>) -> bool {
        selection::parse_draw_arm(&self.indirect[0]).is_some_and(|(expected, _)| expected == key)
    }

    fn new(pin: Pin, signed: Vec<u8>) -> Self {
        Self {
            pin,
            image: Image::Sidecar(signed.into_boxed_slice()),
            labels: std::array::from_fn(|i| {
                format!("draws: mesh {MESH:016x} + pixel {PS} pso {KEY} direct trial {i}")
            }),
            indirect: std::array::from_fn(|i| {
                format!("draws: mesh {MESH:016x} + pixel {PS} pso {KEY} indirect trial {i}")
            }),
            builds: AtomicUsize::new(0),
        }
    }

    #[cfg(feature = "continuation")]
    fn local_rows(pin: Pin) -> Self {
        Self {
            pin, image: Image::LocalRows, labels: Default::default(), indirect: Default::default(),
            builds: AtomicUsize::new(0),
        }
    }

    fn fixed(&self) -> bool {
        match &self.image {
            // A failed live check must never turn this into a timing request.
            #[cfg(feature = "continuation")]
            Image::LocalRows => true,
            Image::Sidecar(_) => plan::fixed_exports().is_some_and(|r| std::ptr::eq(r, self)),
        }
    }

    fn verified<'a>(&'a self, generated: &'a [u8]) -> Option<&'a [u8]> {
        match &self.image {
            Image::Sidecar(bytes) => {
                (checked(self.pin, bytes) && same_body(bytes, generated)).then_some(bytes.as_ref())
            }
            #[cfg(feature = "continuation")]
            Image::LocalRows => {
                // Require every byte of the player's own regeneration,
                // including its original DXBC signature. Never patch it.
                (self.pin == release_pin(REVIEWED)? && checked(self.pin, generated))
                    .then_some(generated)
            }
        }
    }
}

#[cfg(feature = "continuation")]
fn release_pin(rows: &[Pin]) -> Option<Pin> {
    let pin = select(rows, "rows ea6f56495dda8e05d60905b58544a716bd579c487aebb7815e809f3aa7766d55")?;
    (pin.size == 14749 && pin.signature == 0x0276bcc91a1e32f3c65470c29707da1e
        && pin.body == "9ab8f91944c273d43818c182a9fb26b3ba997f7eb8cdb983bf8e8a669098e0e9")
        .then_some(pin)
}

#[cfg(feature = "continuation")]
fn release_host(native: bool, device: u32, driver: Option<u64>) -> bool {
    native && device == 0x2c05 && driver == Some(0x0020_0000_0010_0863)
}

#[cfg(feature = "continuation")]
fn release_active() -> bool {
    // enabled() is published only after the exact eight-program release
    // inventory and native adapter were verified at gameplay device creation.
    crate::continuation::enabled() && crate::joint::active() && plan::installed()
        && !plan::measuring() && !crate::cardzones::times() && !crate::joint::pixel_promoted()
}

#[cfg(feature = "continuation")]
fn release_request() -> Option<&'static Request> {
    static REQUEST: std::sync::OnceLock<Request> = std::sync::OnceLock::new();
    if !release_active() || plan::pixels() || plan::mesh().is_some()
        || plan::fixed_exports().is_some() || !crate::vendor::selected()
    {
        return None;
    }
    let host = crate::vendor::policy();
    if !release_host(crate::vendor::supports_band_trial(), host.device_id, host.driver_version) {
        return None;
    }
    let pin = release_pin(REVIEWED)?;
    Some(REQUEST.get_or_init(|| Request::local_rows(pin)))
}

pub(super) fn read(path: &Path, row: &str) -> Option<Request> {
    if cfg!(feature = "continuation") {
        return None;
    }
    let pin = select(REVIEWED, row)?;
    let file = path.with_file_name(format!("mesh-exports-{}-{}.dxil", pin.mode, pin.signed));
    if !file.is_absolute() || !file.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let f = std::fs::File::open(&file).ok()?;
    let meta = f.metadata().ok()?;
    if !meta.is_file() || meta.len() != pin.size as u64 {
        return None;
    }
    let mut bytes = Vec::with_capacity(pin.size);
    f.take((pin.size + 1) as u64).read_to_end(&mut bytes).ok()?;
    checked(pin, &bytes).then(|| Request::new(pin, bytes))
}

pub(crate) struct Trial {
    request: &'static Request,
    ordinal: usize,
    issued: [AtomicBool; 4],
    pub(crate) base: ID3D12PipelineState,
    pub(crate) root: ID3D12RootSignature,
    pub(crate) next: Compiled,
    pub(crate) name: Arc<str>,
}

fn supported(fixed: bool) -> bool {
    #[cfg(feature = "continuation")]
    let mode = fixed && release_active();
    #[cfg(not(feature = "continuation"))]
    let mode = if fixed {
        crate::joint::fixed_geometry() && !plan::measuring()
    } else {
        super::pixel_measuring() && crate::cardzones::times()
    };
    mode && combined::mode() == combined::Mode::Active
        && !crate::joint::auditing()
        // Window placement is an isolation constraint for laboratory replays only.
        && (cfg!(feature = "continuation") || !crate::gamedisplay::memory_enabled())
        && !crate::rrraw::configured() && !crate::rrraw::armed()
        && !crate::meshdrain::on()
        && selection::idle_host_allowed(
            crate::vendor::selected(), emit::supports_mesh_timing(), emit::host_max_wave(),
        )
        && emit::view_heap_limit() == 999_999 && emit::heap_view_slot() == 606_783
        && crate::sampler::upscaler_bias_is_whole()
        && !crate::pipeline::inline_v2::trying_pair()
}

impl Trial {
    pub(crate) fn fixed(&self) -> bool {
        self.request.fixed()
    }

    pub(crate) fn can_fix_indirect(&self) -> bool {
        self.fixed() && self.request.pin.mode == "rows" && supported(true)
    }

    pub(crate) fn pick(&self, frame: u64, indirect: bool) -> Option<(&'static str, bool)> {
        if !plan::exports().is_some_and(|r| std::ptr::eq(self.request, r)) || !supported(false) {
            return None;
        }
        let (i, choice) = super::pixel_pick(MESH, frame);
        let labels = if indirect { &self.request.indirect } else { &self.request.labels };
        Some((labels.get(i)?.as_str(), choice))
    }

    pub(crate) fn declined(&self, reason: &'static str) {
        if self.fixed() {
            static FIRST: AtomicBool = AtomicBool::new(false);
            if !FIRST.load(Relaxed) && !FIRST.swap(true, Relaxed) {
                tracing::warn!(reason, "mesh fixed fallback");
            }
        } else {
            crate::cardzones::miss_draws(1, reason);
        }
    }

    pub(crate) fn issued(&self, switched: bool, indirect: bool) {
        let seen = &self.issued[2 * usize::from(indirect) + usize::from(switched)];
        if !seen.load(Relaxed) && !seen.swap(true, Relaxed) {
            let id = self.ordinal;
            if indirect {
                tracing::info!("mesh-exports-v1 indirect issued id={id} changed={switched}");
            } else {
                tracing::info!("mesh-exports-v1 issued id={id} changed={switched}");
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build(
    stages: &[Stage],
    codes: &[Option<Arc<[u8]>>],
    key: &str,
    root_blob: &[u8],
    state: &str,
    ordinary: bool,
    masked: bool,
    fallback: bool,
    normal: &ID3D12PipelineState,
    root: &ID3D12RootSignature,
    make: impl FnOnce(&[u8], &[u8]) -> Option<(ID3D12PipelineState, Arc<str>)>,
) -> Option<Arc<Trial>> {
    if key != KEY {
        return None;
    }
    #[cfg(feature = "continuation")]
    let request = release_request()?;
    #[cfg(not(feature = "continuation"))]
    let request = plan::exports().or_else(plan::fixed_exports)?;
    let fixed = request.fixed();
    let ordinal = request.builds.fetch_add(1, Relaxed);
    let result = (|| {
        if ordinal >= CREATE_LIMIT || !supported(fixed) || !super::super::ground_audit::inspect(
            stages, codes, key, root_blob, state, ordinary, masked, fallback, None,
        )? {
            return None;
        }
        let [m, _] = stages else { return None };
        let [Some(ms), Some(ps)] = codes else { return None };
        let pin = request.pin;
        let mut original = m.translated().host.clone();
        original.dxil = ms.to_vec();
        let projected = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            emit::offline_mesh_exports(&m.shader.container, &original, pin.mode)
        })).ok()??;
        let signed = request.verified(&projected.dxil)?;
        if crate::shader_cache::abi_digest(&original) != crate::shader_cache::abi_digest(&projected)
        {
            return None;
        }
        original.dxil.clone_from(&projected.dxil);
        if original != projected {
            return None;
        }
        // Keep the exact authored pixel slice from the ordinary creation.
        let (pso, name) = make(signed, ps)?;
        let unknown = pso.cast::<IUnknown>().ok()?;
        if normal.as_raw().is_null() || root.as_raw().is_null() || pso.as_raw().is_null()
            || pso.as_raw() == normal.as_raw() || unknown.as_raw() == normal.cast::<IUnknown>().ok()?.as_raw()
            || (cfg!(feature = "continuation") && unknown.as_raw() == root.cast::<IUnknown>().ok()?.as_raw())
        {
            return None;
        }
        let next = Compiled { pso, unknown, first: FirstBind::default() };
        let trial = Arc::new(Trial {
            request, ordinal, issued: [const { AtomicBool::new(false) }; 4],
            base: normal.clone(), root: root.clone(), next, name,
        });
        tracing::info!(
            "mesh-exports-v1 ready id={ordinal} mode={} mesh={MESH:016x} pixel={PS} pso={KEY} body={} signed={}",
            pin.mode, pin.body, pin.signed,
        );
        Some(trial)
    })();
    if result.is_none() {
        if fixed {
            tracing::warn!("mesh fixed setup refused");
        } else {
            crate::cardzones::miss_draws(1, "mesh exports setup refused");
        }
    }
    result
}

#[cfg(test)]
fn fixture() -> (Pin, Vec<u8>) {
        let mut b = vec![0; 48];
        b[..4].copy_from_slice(b"DXBC");
        b[24] = 48;
        b[4..20].copy_from_slice(&12u128.to_be_bytes());
        let body = blake3::Hash::from(fingerprint(&b).unwrap()).to_hex().to_string().leak();
        let signed = blake3::hash(&b).to_hex().to_string().leak();
        (Pin { mode: "rows", size: 48, signature: 12, body, signed }, b)
}

#[cfg(test)]
pub(super) fn test_request() -> Request {
    let (pin, bytes) = fixture();
    Request::new(pin, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "continuation")]
    #[test]
    fn mesh_exports_release_requires_exact_native_host_and_only_reviewed_rows() {
        let driver = Some(0x0020_0000_0010_0863);
        assert!(release_host(true, 0x2c05, driver));
        for (native, device, version) in [
            (false, 0x2c05, driver), (true, 0x2c04, driver), (true, 0x2c05, None),
            (true, 0x2c05, Some(0)), (true, 0x2c05, Some(0x0020_0000_0010_0862)),
        ] {
            assert!(!release_host(native, device, version));
        }
        let pin = release_pin(REVIEWED).unwrap();
        assert_eq!(pin.mode, "rows");
        assert!(release_pin(&[pin, pin]).is_none());
        assert!(release_pin(&[]).is_none());
        for bad in [
            Pin { mode: "local", ..pin }, Pin { mode: "count", ..pin },
            Pin { body: REVIEWED[0].body, ..pin }, Pin { signed: REVIEWED[0].signed, ..pin },
            Pin { size: pin.size - 1, ..pin }, Pin { signature: pin.signature ^ 1, ..pin },
        ] {
            assert!(release_pin(&[bad]).is_none());
        }
    }

    #[cfg(feature = "continuation")]
    #[test]
    fn mesh_exports_release_has_no_timing_or_file_fallback() {
        let local = Request::local_rows(release_pin(REVIEWED).unwrap());
        assert!(local.fixed());
        assert!(!supported(false));
        assert!(local.arm("").is_none() && local.indirect_arm("").is_none());
        let (fake, bytes) = fixture();
        let lab = Request::new(fake, bytes.clone());
        assert!(lab.verified(&bytes).is_some());
        for name in lab.labels.iter().chain(&lab.indirect) {
            assert!(local.arm(name).is_none() && local.indirect_arm(name).is_none());
        }
        // A valid private sidecar or its synthetic pin cannot qualify as
        // the local projection, even with internally consistent hashes.
        assert!(local.verified(&bytes).is_none());
        assert!(Request::local_rows(fake).verified(&bytes).is_none());
        let mut different = bytes.clone();
        different[4] ^= 1;
        assert!(lab.verified(&different).is_some());
        assert!(local.verified(&different).is_none());
        assert!(!checked(fake, &different));
        different[20] ^= 1;
        assert!(lab.verified(&different).is_none());
    }

    #[test]
    fn mesh_exports_rejects_unknown_duplicate_cross_mode_or_stock_identity() {
        let (pin, _) = fixture();
        let row = format!("rows {}", pin.signed);
        assert!(select(&[pin], &row).is_some());
        assert!(select(&[], &row).is_none());
        for alt in [
            Pin { mode: "local", ..pin }, Pin { mode: "count", ..pin },
            Pin { body: STOCK, ..pin }, Pin { signature: 0, ..pin },
            Pin { body: pin.signed, ..pin }, Pin { size: MAX_SIZE + 1, ..pin },
        ] {
            assert!(select(&[alt], &row).is_none());
            assert!(select(&[pin, alt], &row).is_none());
        }
        for bad in [row.to_uppercase(), format!("{row} "), format!(" {row}"),
                    format!("{row}\n"), row.replace("rows", "local"), format!("rows {}", pin.body)] {
            assert!(select(&[pin], &bad).is_none());
        }
    }

    #[test]
    fn mesh_exports_requires_signed_bytes_and_independent_projection() {
        let (pin, b) = fixture();
        assert!(checked(pin, &b));
        let mut plain = b.clone();
        plain[4..20].fill(0);
        assert!(!checked(pin, &plain));
        assert!(same_body(&b, &plain));
        for i in 0..b.len() {
            let mut altered = b.clone();
            altered[i] ^= 1;
            assert!(!checked(pin, &altered));
            assert_eq!(same_body(&altered, &plain), (4..20).contains(&i));
        }
        assert!(!same_body(&b, &plain[..47]));
        assert!(!checked(Pin { body: pin.signed, ..pin }, &b));
        assert!(!checked(Pin { signature: 13, ..pin }, &b));
    }

    #[test]
    fn mesh_exports_keeps_both_paths_distinct_on_all_seven_arms() {
        let (pin, bytes) = fixture();
        let r = Request::new(pin, bytes);
        for (i, label) in r.labels.iter().enumerate() {
            assert_eq!(r.arm(label), Some(i));
            let indirect = &r.indirect[i];
            assert_eq!(r.indirect_arm(indirect), Some(i));
            assert_eq!(r.indirect_arm(label), None);
            assert_eq!(r.arm(indirect), None);
            assert_eq!(r.indirect_arm(&indirect.replace(KEY, "30371bda1c6d00511055bca062a667ad")), None);
            assert_eq!(selection::parse_draw_arm(indirect),
                Some((("da22b2adfd4f76d3", PS, KEY, "indirect"), i)));
            assert_eq!(r.arm(&label.replace("direct", "indirect")), None);
            assert_eq!(r.arm(&label.replace(KEY, "30371bda1c6d00511055bca062a667ad")), None);
            assert_eq!(selection::parse_draw_arm(label),
                Some((("da22b2adfd4f76d3", PS, KEY, "direct"), i)));
            assert_eq!(selection::draw_candidate(i), (2..=4).contains(&i));
        }
    }
}
