//! G53. Discover the ordinary graphics PSOs after any driver retry.
//! Successful registration only grants a label for recording route metadata.
use super::Stage;
use crate::draw::tile_gs::SCREEN_LIMIT;
use larp_shader::HwStage;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::Relaxed},
};

const PRIMARY: &str = "60aa3af524b8e3d4";
const CONTROL: &str = "1cd9bc634417a981";
const VERTEX: &str = "25ebc92075b62822";
const PRIOR: &str = "499504e30fad56284854cc192ad5740c7ded84e01c582ee93fa21e133164e2f0";

fn fingerprint(bytes: &[u8]) -> blake3::Hash {
    if bytes.len() < 32 || !bytes.starts_with(b"DXBC")
        || bytes[24..28] != (bytes.len() as u32).to_le_bytes()
        || bytes[4..20] == [0;16]
    {
        return [0;32].into();
    }
    blake3::Hasher::new().update(&bytes[..4]).update(&bytes[20..]).finalize()
}

fn abi(s: &Stage, stage: HwStage, replaced: bool) -> Option<blake3::Hash> {
    let t = s.shader.translated.get()?.as_ref()?;
    (t.host.stage == stage && t.replaced == replaced && Arc::ptr_eq(t.plan.get()?, &s.plan))
        .then(|| blake3::Hash::from(crate::shader_cache::abi_digest(&t.host)))
}

fn source(s: &Stage) -> bool {
    u64::from_str_radix(&s.shader.hash, 16).is_ok_and(|id| s.matches_source_program(id))
}

#[cold]
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub(super) fn observe(
    stages: &[Stage], codes: &[Option<Arc<[u8]>>], gs: Option<&[u8]>,
    key: &str, root: &[u8], state: &str, rectangles: bool, zero: bool, other: bool,
) -> u8 {
    let [v, p, ..] = stages else { return 0 };
    let pixel = p.shader.hash.as_str();
    if v.shader.hash != VERTEX || !matches!(pixel, PRIMARY | CONTROL) {
        return 0;
    }
    let ([_, _], [Some(vs), Some(ps)]) = (stages, codes) else {
        tracing::info!("screen26-incomplete");
        return 0;
    };
    // Reserve once per actual creation, even if two creators built the same key.
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let Ok(i) = NEXT.fetch_update(Relaxed, Relaxed, |i| (i <= SCREEN_LIMIT).then_some(i + 1))
        else { return 0 };
    if i == SCREEN_LIMIT {
        tracing::info!("screen26-overflow");
        return 0;
    }
    let slot = (i + 1) as u8;
    let (mode, kind) = if gs.is_some() {
        ("gs", "graphics rectangles")
    } else if zero {
        ("zero", "graphics rectangles zero-gs")
    } else if rectangles {
        ("fallback", "graphics")
    } else {
        ("plain", "graphics")
    };
    let mut full = blake3::Hasher::new();
    for part in [kind.as_bytes(),root,vs.as_ref(),ps.as_ref()]
        .into_iter().chain(gs).chain([state.as_bytes()])
    {
        full.update(&(part.len() as u64).to_le_bytes());
        full.update(part);
    }
    let id = full.finalize();
    let (vb, pb) = (fingerprint(vs), fingerprint(ps));
    let nil = blake3::Hash::from([0;32]);
    let gb = gs.map_or(nil, fingerprint);
    let va = abi(v, HwStage::Vs, zero).unwrap_or(nil);
    let pa = abi(p, HwStage::Ps, false).unwrap_or(nil);
    let flags = [
        !rectangles || gs.is_some() == zero,
        other || stages.iter().any(|s| s.quad || s.lean || s.fallback),
        crate::pipeline::inline_v2::trying_pair()
            || stages.iter().any(|s| s.plan.needs_inline_v2 || s.plan.inline.is_some() || s.class_slots.is_some()),
        v.shader.stage != "vertex" || p.shader.stage != "pixel" || !source(v) || !source(p),
        va == nil || pa == nil,
        vb == nil || pb == nil || (gs.is_some() && gb == nil),
        state.is_empty() || root.is_empty() || &id.to_hex()[..32] != key,
        pixel == PRIMARY && (ps.len() != 80_238 || pb.to_hex().as_str() != PRIOR),
        pixel == CONTROL,
    ];
    let deny = flags.iter().enumerate().fold(0u16, |m,(i,&b)| m | (u16::from(b) << i));
    let (sv,sp) = (blake3::hash(&v.shader.container),blake3::hash(&p.shader.container));
    let (rh,sh) = (blake3::hash(root),blake3::hash(state.as_bytes()));
    let len = ps.len();
    tracing::info!(
        "screen26-create {slot} {VERTEX} {pixel} {mode} {deny} {key} {id} {len} {vb} {pb} {gb} {va} {pa} {sv} {sp} {rh} {sh}"
    );
    slot
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn screen26_dxcontainer_rejects_unsigned_or_malformed() {
        let mut bytes = [0u8;32];
        bytes[..4].copy_from_slice(b"DXBC");
        bytes[24] = 32;
        let nil = blake3::Hash::from([0;32]);
        assert_eq!(fingerprint(&bytes),nil);
        bytes[9] = 1;
        let a = fingerprint(&bytes);
        assert_ne!(a,nil);
        bytes[9] = 2;
        assert_eq!(fingerprint(&bytes),a);
        bytes[30] = 1;
        assert_ne!(fingerprint(&bytes),a);
        assert_eq!(fingerprint(&bytes[..31]),nil);
        bytes[24] = 33;
        assert_eq!(fingerprint(&bytes),nil);
    }
}
