//! Successful creation only. Carry the creation ordinal on this actual PSO for the separate issue audit.
use super::Stage;
use larp_shader::{HwStage, emit};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::Relaxed},
};

const COUNT: usize = 64;
const M: &str = "da22b2adfd4f76d3";
const P: &str = "d4f7cbbbf181e452";
const MS: &str = "58d041ca873061d989fd71f015f52feec0d6fdd7c39bf11d85fb805af5b9ea41";
const PS: &str = "1c150c1d32cca62789f1e67f545edddd921b961e94d0eac2fbb3f45b158e70a5";

fn code(bytes: &[u8]) -> (blake3::Hash, u128) {
    if bytes.len() < 32
        || !bytes.starts_with(b"DXBC")
        || bytes[24..28] != (bytes.len() as u32).to_le_bytes()
    {
        return (blake3::Hash::from([0u8; 32]), 0);
    }
    let digest = blake3::Hasher::new()
        .update(&bytes[..4])
        .update(&bytes[20..])
        .finalize();
    let mut sig = [0; 16];
    sig.copy_from_slice(&bytes[4..20]);
    (digest, u128::from_be_bytes(sig))
}

// Inspect only the regular translation already published by the builder.
// Never translate, reload shed bytes or ask a driver or the descriptor manager.
fn binding(s: &Stage, kind: HwStage, replaced: bool) -> Option<blake3::Hash> {
    let t = s.shader.translated.get()?.as_ref()?;
    (t.host.stage == kind && t.replaced == replaced && Arc::ptr_eq(t.plan.get()?, &s.plan))
        .then(|| blake3::Hash::from(crate::shader_cache::abi_digest(&t.host)))
}

#[cold]
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub(super) fn observe(
    stages: &[Stage],
    codes: &[Option<Arc<[u8]>>],
    key: &str,
    root: &[u8],
    state: &str,
    ordinary: bool,
    masked: bool,
    fallback: bool,
) -> Option<(u8, bool)> {
    let [m, p] = stages else { return None };
    if m.shader.hash != M || p.shader.hash != P {
        return None;
    }
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Relaxed);
    if n >= COUNT {
        if n == COUNT {
            tracing::info!("ground27-v1 overflow");
        }
        return None;
    }
    inspect(stages, codes, key, root, state, ordinary, masked, fallback, Some(n))
        .map(|pinned| (n as u8, pinned))
}

// Reuse the G38 producer proof at creation, without inventing an audit
// ordinal or emitting an audit event in an instrumented measurement.
#[allow(clippy::too_many_arguments)]
pub(super) fn inspect(
    stages: &[Stage],
    codes: &[Option<Arc<[u8]>>],
    key: &str,
    root: &[u8],
    state: &str,
    ordinary: bool,
    masked: bool,
    fallback: bool,
    ordinal: Option<usize>,
) -> Option<bool> {
    let [m, p] = stages else { return None };
    if m.shader.hash != M || p.shader.hash != P {
        return None;
    }
    let [Some(ms), Some(ps)] = codes else {
        if ordinal.is_some() {
            tracing::info!("ground27-v1 incomplete");
        }
        return None;
    };
    let (mb, mt) = code(ms);
    let (pb, pt) = code(ps);
    let sm = blake3::hash(&m.shader.container);
    let sp = blake3::hash(&p.shader.container);
    let ma = binding(m, HwStage::Ms, false).unwrap_or_else(|| blake3::Hash::from([0u8; 32]));
    let pa = binding(p, HwStage::Ps, true).unwrap_or_else(|| blake3::Hash::from([0u8; 32]));
    let mut full = blake3::Hasher::new();
    for part in [
        b"mesh triangles".as_slice(),
        root,
        ms.as_ref(),
        ps.as_ref(),
        state.as_bytes(),
    ] {
        full.update(&(part.len() as u64).to_le_bytes());
        full.update(part);
    }
    let id = full.finalize();
    let flags = [
        !ordinary,
        masked || m.quad || p.quad,
        fallback || m.fallback || p.fallback,
        m.lean || p.lean,
        crate::pipeline::inline_v2::trying_pair()
            || stages.iter().any(|s| {
                s.plan.needs_inline_v2 || s.plan.inline.is_some() || s.class_slots.is_some()
            }),
        m.shader.stage != "mesh" || p.shader.stage != "pixel",
        m.shader.container.is_empty() || &sm.to_hex()[..16] != M,
        p.shader.container.is_empty() || &sp.to_hex()[..16] != P,
        ma.as_bytes() == &[0; 32],
        pa.as_bytes() == &[0; 32],
        ms.len() != 15453 || mb.to_hex().as_str() != MS,
        mt != 0xa7cbc4e195c64da973e0a19cef0ecf54,
        ps.len() != 102816 || pb.to_hex().as_str() != PS,
        pt != 0x36d5fa164c68b08f986c51f030b86265,
        emit::view_heap_limit() != 999_999
            || emit::heap_view_slot() != 606_783
            || !crate::sampler::upscaler_bias_is_whole(),
        root.is_empty() || state.is_empty() || &id.to_hex()[..32] != key,
    ];
    let deny = flags
        .iter()
        .enumerate()
        .fold(0u16, |mask, (i, &bad)| mask | (u16::from(bad) << i));
    let (ml, pl) = (ms.len(), ps.len());
    let (rh, sh) = (blake3::hash(root), blake3::hash(state.as_bytes()));
    if let Some(n) = ordinal {
        tracing::info!(
            "ground27-v1 n={n} key={key} id={id} deny={deny:04x} ordinary={ordinary} \
             sm={sm} sp={sp} ml={ml} mb={mb} mt={mt:032x} pl={pl} pb={pb} pt={pt:032x} \
             ma={ma} pa={pa} root={rh} state={sh}"
        );
    }
    // xjaudit-a1. Body and signature proofs remain in deny. An unfamiliar
    // root, render state, source or translated ABI is observation-only.
    let pinned = deny == 0
        && id.to_hex().as_str() == "30371bda1c6d00511055bca062a667ac05ae157e49cfa3ea1b1c5a28c62c924c"
        && sm.to_hex().as_str() == "da22b2adfd4f76d3c60ec4c677a5bcf425ebd56efab5bb6bfaadc865cda827e7"
        && sp.to_hex().as_str() == "d4f7cbbbf181e45291ac22a0d244c1aa2e75f8e82678ac94631a2f217b34b50f"
        && ma.to_hex().as_str() == "5a0a0164cf48f6c7bd06c89ad5a48074112875a8776212e090d60b7c5f0720fb"
        && pa.to_hex().as_str() == "a911651930e4f020a8a852122f522755ea0dd107a6086304de70026065cc9be1"
        && rh.to_hex().as_str() == "3ca29e9d8b2c158ec2d2fc4fdae985503779b30c7ef1cbf8f6cc5afdcdca92cc"
        && sh.to_hex().as_str() == "7234023ed44d6845c073f35757c89d40b8dcba9bf815d9a69bb0f0768bc58f11";
    Some(pinned)
}
