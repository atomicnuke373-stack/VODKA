//! Keep at most one empty pair of short key buffers per compiler thread.
//! The shared cache owns all resident keys and COM references. A second
//! read can observe another worker's completed entry after serialization.

use super::{CachedRoot, ROOT_CACHE, RootKey, RootParamKey, StaticSamplerKey, tracing};
use std::sync::Arc;
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{OnceLock, RwLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Off,
    Scratch,
    Probe,
    Combined,
}

fn choose(value: Option<&str>, allowed: impl FnOnce() -> bool) -> Mode {
    let mode = match value {
        Some("scratch") => Mode::Scratch,
        Some("probe") => Mode::Probe,
        Some("combined") => Mode::Combined,
        _ => return Mode::Off,
    };
    if allowed() { mode } else { Mode::Off }
}

pub(super) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| choose(crate::trial_env::var("LARP_ROOT_LOOKUP").ok().as_deref(), || {
        cfg!(target_os = "windows") && !crate::vendor::runs_under_wine()
            && std::env::var("LARP_NO_MODS").as_deref() == Ok("1")
            && std::env::var("LARP_RT").as_deref() == Ok("hardware")
            && std::env::var_os("VODKA_TEST_JOINT").is_none()
            && !crate::joint::active()
    }))
}

const PARAMS: usize = 64;
const SAMPLERS: usize = 32;

#[derive(Default)]
pub(super) struct Scratch {
    params: Vec<RootParamKey>,
    samplers: Vec<StaticSamplerKey>,
}

thread_local! {
    static SPARE: Cell<Scratch> = const { Cell::new(Scratch {
        params: Vec::new(),
        samplers: Vec::new(),
    }) };
}

fn fill<T>(mut spare: Vec<T>, source: impl ExactSizeIterator<Item = T>) -> Vec<T> {
    debug_assert!(spare.is_empty());
    // Collect with the original iterator when growing. A drained worker
    // buffer must not leave a doubled allocation in the resident map.
    if source.len() > spare.capacity() {
        return source.collect();
    }
    spare.extend(source);
    spare
}

impl Scratch {
    pub(super) fn build(
        self,
        device: usize,
        flags: i32,
        params: impl ExactSizeIterator<Item = RootParamKey>,
        samplers: impl ExactSizeIterator<Item = StaticSamplerKey>,
    ) -> RootKey {
        #[cfg(feature = "diagnostics")]
        {
            use crate::trial_counts as counts;
            if params.len() != 0 && self.params.capacity() >= params.len() {
                counts::LAYOUT_PARAMS.add(1);
            }
            if samplers.len() != 0 && self.samplers.capacity() >= samplers.len() {
                counts::LAYOUT_SAMPLERS.add(1);
            }
        }
        RootKey {
            device, flags,
            params: fill(self.params, params),
            samplers: fill(self.samplers, samplers),
        }
    }
}

fn retain<T>(mut incoming: Vec<T>, slot: &mut Vec<T>, bound: usize) {
    if incoming.capacity() <= bound && incoming.capacity() > slot.capacity() {
        incoming.clear();
        *slot = incoming;
    }
}

impl Mode {
    fn scratch(self) -> bool {
        matches!(self, Self::Scratch | Self::Combined)
    }

    pub(super) fn take(self) -> Option<Scratch> {
        #[cfg(feature = "diagnostics")]
        crate::trial_counts::LAYOUT_LOOKUP.add(1);
        self.scratch().then(|| SPARE.try_with(Cell::take).unwrap_or_default())
    }

    // Only recycle a private, fully compared query. No TLS borrow or
    // map guard crosses serialization or CreateRootSignature.
    pub(super) fn hit(self, key: RootKey) {
        if self.scratch() {
            let _ = SPARE.try_with(|cell| {
                let mut spare = cell.take();
                retain(key.params, &mut spare.params, PARAMS);
                retain(key.samplers, &mut spare.samplers, SAMPLERS);
                cell.set(spare);
            });
        }
    }

    pub(super) fn resident(self, mut key: RootKey) -> RootKey {
        if self.scratch() && (key.params.capacity() > key.params.len()
            || key.samplers.capacity() > key.samplers.len())
        {
            // Give the cache only the exact payload. A large query
            // followed by a small miss can still lend to the next hit.
            let params = compact(&mut key.params);
            let samplers = compact(&mut key.samplers);
            self.hit(RootKey { device: 0, flags: 0, params, samplers });
        }
        key
    }

    pub(super) fn watch<'a>(self, stamps: &'a Stamps, key: &RootKey) -> Watch<'a> {
        if matches!(self, Self::Probe | Self::Combined) {
            let stamp = stamps.slot(key);
            Watch(Some((stamp, stamp.load(Relaxed))))
        } else {
            Watch(None)
        }
    }
}

fn compact<T>(items: &mut Vec<T>) -> Vec<T> {
    if items.capacity() == items.len() {
        return Vec::new();
    }
    let len = items.len();
    #[cfg(feature = "diagnostics")]
    if len != 0 {
        crate::trial_counts::LAYOUT_REPACK.add(1);
    }
    let mut spare = std::mem::replace(items, Vec::with_capacity(len));
    items.append(&mut spare);
    spare
}

// Advisory only. Different keys sharing a slot may cost one extra lookup.
// Missing an update, including counter wrap, runs the ordinary creation.
// The cache lock and full key are the only authority on object identity.
const SLOTS: usize = 128;
pub(super) struct Stamps([AtomicUsize; SLOTS]);
pub(super) static STAMPS: Stamps = Stamps::new();

impl Stamps {
    const fn new() -> Self {
        Self([const { AtomicUsize::new(0) }; SLOTS])
    }

    fn slot(&self, key: &RootKey) -> &AtomicUsize {
        let group = key.params.len().wrapping_mul(37)
            ^ key.samplers.len().wrapping_mul(17)
            ^ key.flags as usize;
        &self.0[group % SLOTS]
    }
}

#[derive(Clone, Copy)]
pub(super) struct Watch<'a>(Option<(&'a AtomicUsize, usize)>);

impl Watch<'_> {
    pub(super) fn published(self) {
        if let Some((stamp, _)) = self.0 {
            stamp.fetch_add(1, Relaxed);
        }
    }

    fn publish<T, V>(
        self,
        map: &RwLock<Option<HashMap<RootKey, T>>>,
        key: RootKey,
        candidate: T,
        copy: impl FnOnce(&T) -> V,
    ) -> V {
        use std::collections::hash_map::Entry;

        let mut cache = map.write().unwrap_or_else(|e| e.into_inner());
        let winner = match cache.get_or_insert_with(HashMap::new).entry(key) {
            Entry::Vacant(slot) => {
                let inserted = slot.insert(candidate);
                self.published();
                return copy(inserted);
            }
            Entry::Occupied(slot) => copy(slot.get()),
        };
        // Another worker won during creation. Release the unused
        // signature and its serialized bytes outside the write lock.
        drop(cache);
        drop(candidate);
        winner
    }

    pub(super) fn late<T, V>(
        self,
        map: &RwLock<Option<HashMap<RootKey, T>>>,
        key: &RootKey,
        copy: impl FnOnce(&T) -> V,
    ) -> Option<V> {
        let (stamp, before) = self.0?;
        if stamp.load(Relaxed) == before {
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::LAYOUT_QUIET.add(1);
            return None;
        }
        #[cfg(feature = "diagnostics")]
        crate::trial_counts::LAYOUT_PROBE.add(1);
        let Ok(shared) = map.try_read() else {
            #[cfg(feature = "diagnostics")]
            crate::trial_counts::LAYOUT_BUSY.add(1);
            return None;
        };
        let value = shared.as_ref()?.get(key).map(copy)?;
        drop(shared);
        #[cfg(feature = "diagnostics")]
        crate::trial_counts::LAYOUT_PEER.add(1);
        Some(value)
    }
}

// Keep the release key construction and serializer in host.rs untouched.
// The compatibility test compares both mappings and the complete description,
// error paths and bytes consumed by CreateRootSignature before accepting a trial.
fn root_key(
    device: usize,
    params: &[D3D12_ROOT_PARAMETER1],
    samplers: &[D3D12_STATIC_SAMPLER_DESC],
    flags: D3D12_ROOT_SIGNATURE_FLAGS,
    scratch: Option<Scratch>,
) -> RootKey {
    let params = params
        .iter()
        .map(|p| {
            // SAFETY: union arm matches `p.ParameterType`; single-range tables
            // point to live `D3D12_DESCRIPTOR_RANGE1` owned by our caller.
            unsafe {
                match p.ParameterType {
                    D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS => {
                        let c = p.Anonymous.Constants;
                        RootParamKey::Constants {
                            reg: c.ShaderRegister,
                            space: c.RegisterSpace,
                            count: c.Num32BitValues,
                            vis: p.ShaderVisibility.0,
                        }
                    }
                    D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE => {
                        let t = p.Anonymous.DescriptorTable;
                        let r = *t.pDescriptorRanges;
                        RootParamKey::Table1 {
                            range_type: r.RangeType.0,
                            reg: r.BaseShaderRegister,
                            space: r.RegisterSpace,
                            count: r.NumDescriptors,
                            flags: r.Flags.0,
                            vis: p.ShaderVisibility.0,
                        }
                    }
                    kind => {
                        let d = p.Anonymous.Descriptor;
                        RootParamKey::Descriptor {
                            kind: kind.0,
                            reg: d.ShaderRegister,
                            space: d.RegisterSpace,
                            flags: d.Flags.0,
                            vis: p.ShaderVisibility.0,
                        }
                    }
                }
            }
        });
    let samplers = samplers
        .iter()
        .map(|s| StaticSamplerKey {
            filter: s.Filter.0,
            address: [s.AddressU.0, s.AddressV.0, s.AddressW.0],
            mip_lod_bias: s.MipLODBias.to_bits(),
            max_anisotropy: s.MaxAnisotropy,
            comparison: s.ComparisonFunc.0,
            border: s.BorderColor.0,
            min_lod: s.MinLOD.to_bits(),
            max_lod: s.MaxLOD.to_bits(),
            reg: s.ShaderRegister,
            space: s.RegisterSpace,
            vis: s.ShaderVisibility.0,
        });
    if let Some(scratch) = scratch {
        return scratch.build(device, flags.0, params, samplers);
    }
    RootKey { device, flags: flags.0, params: params.collect(), samplers: samplers.collect() }
}

pub(super) fn signature(
    device: &ID3D12Device,
    params: &[D3D12_ROOT_PARAMETER1],
    samplers: &[D3D12_STATIC_SAMPLER_DESC],
    flags: D3D12_ROOT_SIGNATURE_FLAGS,
) -> windows::core::Result<(ID3D12RootSignature, Arc<[u8]>)> {
    let mode = mode();
    if mode == Mode::Off && !cfg!(feature = "diagnostics") {
        return super::root_signature(device, params, samplers, flags);
    }
    root_signature_for(
        device, params, samplers, flags,
        mode,
        #[cfg(test)]
        |_| {},
    )
}

fn root_signature_for(
    device: &ID3D12Device,
    params: &[D3D12_ROOT_PARAMETER1],
    samplers: &[D3D12_STATIC_SAMPLER_DESC],
    flags: D3D12_ROOT_SIGNATURE_FLAGS,
    mode: Mode,
    #[cfg(test)]
    stage: impl Fn(Step),
) -> windows::core::Result<(ID3D12RootSignature, Arc<[u8]>)> {
    let key = root_key(
        device.as_raw() as usize, params, samplers, flags,
        mode.take(),
    );
    #[cfg(feature = "diagnostics")]
    crate::trial_counts::LAYOUT_BUFFERS.add(u64::from(!params.is_empty()) + u64::from(!samplers.is_empty()));
    let copy = |cached: &CachedRoot| (cached.0.clone(), cached.1.clone());
    let shared = ROOT_CACHE.read().unwrap_or_else(|e| e.into_inner());
    if let Some(pair) = shared.as_ref().and_then(|map| map.get(&key)).map(copy) {
        drop(shared);
        mode.hit(key);
        return Ok(pair);
    }
    let publication = mode.watch(&STAMPS, &key);
    drop(shared);
    let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: windows::Win32::Graphics::Direct3D12::D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
            Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                NumParameters: params.len() as u32,
                pParameters: params.as_ptr(),
                NumStaticSamplers: samplers.len() as u32,
                pStaticSamplers: samplers.as_ptr(),
                Flags: flags,
            },
        },
    };
    // SAFETY: the description points at live arrays; the blob is read in
    // full before it is released.
    let (root, bytes) = unsafe {
        let mut blob: Option<ID3DBlob> = None;
        let mut error: Option<ID3DBlob> = None;
        if let Err(e) = D3D12SerializeVersionedRootSignature(&desc, &mut blob, Some(&mut error)) {
            if let Some(error) = error {
                let text = std::slice::from_raw_parts(
                    error.GetBufferPointer().cast::<u8>(),
                    error.GetBufferSize(),
                );
                tracing::warn!("host root signature: not serialized: {}", String::from_utf8_lossy(text));
            }
            return Err(e);
        }
        let blob = blob.ok_or_else(windows::core::Error::empty)?;
        // A matching worker may have published while we serialized.
        // A failed serialization or missing blob must still fail.
        #[cfg(test)]
        stage(Step::Serialized);
        if let Some(pair) = publication.late(&ROOT_CACHE, &key, copy) {
            mode.hit(key);
            return Ok(pair);
        }
        #[cfg(feature = "diagnostics")]
        crate::trial_counts::LAYOUT_CREATE.add(1);
        #[cfg(test)]
        stage(Step::Create);
        let bytes =
            std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        (device.CreateRootSignature(0, bytes)?, Arc::<[u8]>::from(bytes))
    };
    Ok(publication.publish(&ROOT_CACHE, mode.resident(key), CachedRoot(root, bytes), copy))
}

#[cfg(test)]
pub(super) enum Step { Serialized, Create }

#[cfg(test)]
mod tests {
    use super::*;

    fn constants(width: u32) -> D3D12_ROOT_PARAMETER1 {
        D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Constants: D3D12_ROOT_CONSTANTS {
                    ShaderRegister: 1, RegisterSpace: 3, Num32BitValues: width,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        }
    }

    fn layout(device: usize, width: u32, count: usize, samplers: usize, mode: Mode) -> RootKey {
        let sampler = D3D12_STATIC_SAMPLER_DESC {
            ShaderRegister: 4, RegisterSpace: 8, ..Default::default()
        };
        root_key(device, &vec![constants(width); count], &vec![sampler; samplers],
            D3D12_ROOT_SIGNATURE_FLAG_NONE, mode.take())
    }

    fn clear() {
        SPARE.with(|cell| cell.set(Scratch::default()));
    }

    #[test]
    fn only_recognised_modes_on_the_requested_backend_enable_work() {
        for (s, mode) in [("combined", Mode::Combined), ("scratch", Mode::Scratch), ("probe", Mode::Probe)] {
            assert_eq!(choose(Some(s), || true), mode);
            assert_eq!(choose(Some(s), || false), Mode::Off);
        }
        for s in [None, Some("0"), Some("1"), Some(" combined"), Some("Probe")] {
            assert_eq!(choose(s, || panic!("unexpected prerequisite check")), Mode::Off);
        }
    }

    #[test]
    fn local_buffers_rebuild_parameters_and_sampler_keys_without_stale_tails() {
        clear();
        let first = layout(11, 6, 12, 7, Mode::Scratch);
        let ptrs = (first.params.as_ptr(), first.samplers.as_ptr());
        Mode::Scratch.hit(first);
        assert!(Mode::Probe.take().is_none());
        let next = layout(14, 8, 4, 2, Mode::Combined);
        assert_eq!(ptrs, (next.params.as_ptr(), next.samplers.as_ptr()));
        assert!(next == layout(14, 8, 4, 2, Mode::Off));
        assert!(next != layout(11, 6, 12, 7, Mode::Off));
        Mode::Combined.hit(next);
        let empty = layout(16, 1, 0, 0, Mode::Scratch);
        assert!(empty == layout(16, 1, 0, 0, Mode::Off));
        clear();
    }

    #[test]
    fn miss_keeps_only_the_exact_payload_and_returns_the_large_spare() {
        clear();
        let first = layout(3, 2, 35, 14, Mode::Combined);
        let ptrs = (first.params.as_ptr(), first.samplers.as_ptr());
        Mode::Combined.hit(first);
        let key = Mode::Combined.resident(layout(3, 4, 5, 0, Mode::Combined));
        assert_eq!((key.params.capacity(), key.samplers.capacity()), (5, 0));
        assert!(key == layout(3, 4, 5, 0, Mode::Off));
        let again = layout(3, 5, 31, 10, Mode::Combined);
        assert_eq!(ptrs, (again.params.as_ptr(), again.samplers.as_ptr()));
        assert!(key == layout(3, 4, 5, 0, Mode::Off));
    }

    #[test]
    fn independent_limits_and_nested_returns_preserve_only_empty_allocations() {
        clear();
        let first = layout(1, 2, 12, SAMPLERS + 1, Mode::Combined);
        let second = layout(1, 4, PARAMS + 1, 13, Mode::Combined);
        let ptrs = (first.params.as_ptr(), second.samplers.as_ptr());
        Mode::Combined.hit(second);
        Mode::Combined.hit(first);
        let s = Mode::Combined.take().unwrap();
        assert!(s.params.is_empty() && s.samplers.is_empty());
        assert_eq!(ptrs, (s.params.as_ptr(), s.samplers.as_ptr()));
        let other = Mode::Scratch.take().unwrap();
        assert_eq!((other.params.capacity(), other.samplers.capacity()), (0, 0));
    }

    #[test]
    fn repeated_rebuilds_preserve_device_flags_ranges_and_bit_exact_sampler_fields() {
        clear();
        for n in 0..512u32 {
            let range = D3D12_DESCRIPTOR_RANGE1 {
                RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV, NumDescriptors: n + 1,
                BaseShaderRegister: 7, RegisterSpace: 5,
                Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE,
                OffsetInDescriptorsFromTableStart: 0,
            };
            let table = D3D12_ROOT_PARAMETER1 {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER1_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                        NumDescriptorRanges: 1, pDescriptorRanges: &range,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            };
            let flags = if n % 2 == 0 { D3D12_ROOT_SIGNATURE_FLAG_NONE }
                else { D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT };
            let key = |mode: Mode, bits: u32| {
                let sampler = D3D12_STATIC_SAMPLER_DESC {
                    MipLODBias: f32::from_bits(bits), ..Default::default()
                };
                root_key((n % 3) as usize, &[table, constants(n % 20 + 1)], &[sampler], flags, mode.take())
            };
            let scratch = key(Mode::Combined, n);
            assert!(scratch == key(Mode::Off, n));
            assert!(scratch != key(Mode::Off, n ^ (1 << 31)));
            Mode::Combined.hit(scratch);
        }
        clear();
    }

    #[test]
    fn quiet_unchanged_and_wrapped_stamps_take_the_creation_path() {
        let stamps = Stamps::new();
        let key = layout(1, 4, 1, 0, Mode::Off);
        let map = RwLock::new(Some(HashMap::from([(layout(1, 4, 1, 0, Mode::Off), 37u32)])));
        let watch = Mode::Probe.watch(&stamps, &key);
        let off = Mode::Scratch.watch(&stamps, &key);
        assert!(watch.late(&map, &key, |&v| v).is_none());
        let other = layout(1, 4, 2, 0, Mode::Off);
        Mode::Combined.watch(&stamps, &other).published();
        assert!(watch.late(&map, &key, |&v| v).is_none());
        stamps.slot(&key).store(usize::MAX, Relaxed);
        watch.published();
        assert!(watch.late(&map, &key, |&v| v).is_none());
        watch.published();
        assert!(off.late(&map, &key, |&v| v).is_none());
        assert_eq!(watch.late(&map, &key, |&v| v), Some(37));
    }

    #[test]
    fn a_signal_never_substitutes_for_the_exact_device_and_layout() {
        let stamps = Stamps::new();
        let key = layout(3, 4, 1, 1, Mode::Off);
        let map = RwLock::new(None);
        let watch = Mode::Combined.watch(&stamps, &key);
        let mut wrong_flags = layout(3, 4, 1, 1, Mode::Off);
        wrong_flags.flags ^= 128;
        let mut wrong_sampler = layout(3, 4, 1, 1, Mode::Off);
        wrong_sampler.samplers[0].max_lod = 7;
        for other in [layout(4, 4, 1, 1, Mode::Off), layout(3, 5, 1, 1, Mode::Off), wrong_flags, wrong_sampler] {
            assert!(std::ptr::eq(stamps.slot(&key), stamps.slot(&other)));
            let writer = Mode::Probe.watch(&stamps, &other);
            *map.write().unwrap() = Some(HashMap::from([(other, 17)]));
            writer.published();
            assert!(watch.late(&map, &key, |&v| v).is_none());
        }
    }

    #[test]
    fn a_losing_publication_releases_after_unlock_without_signalling_again() {
        use std::rc::Rc;

        struct Probe(u8, Option<Box<dyn Fn()>>);
        impl Drop for Probe {
            fn drop(&mut self) {
                if let Some(check) = &self.1 { check(); }
            }
        }

        let stamps = Stamps::new();
        let cache = Rc::new(RwLock::new(None));
        let key = || layout(4, 3, 1, 0, Mode::Off);
        let copy = |p: &Probe| p.0;
        let first = Mode::Combined.watch(&stamps, &key());
        let second = Mode::Combined.watch(&stamps, &key());
        // Both workers have passed the last read before creation.
        assert_eq!(first.publish(&cache, key(), Probe(1, None), copy), 1);
        assert_eq!(stamps.slot(&key()).load(Relaxed), 1);
        let released = Rc::new(Cell::new(false));
        let flag = released.clone();
        let weak = Rc::downgrade(&cache);
        let loser = Probe(2, Some(Box::new(move || {
            flag.set(weak.upgrade().unwrap().try_write().is_ok());
        })));
        assert_eq!(second.publish(&cache, key(), loser, copy), 1);
        assert!(released.get());
        assert_eq!(stamps.slot(&key()).load(Relaxed), 1);
        assert_eq!(second.late(&cache, &key(), copy), Some(1));
    }

    #[test]
    fn another_worker_may_publish_without_waiting_on_a_busy_or_poisoned_cache() {
        let stamps = Stamps::new();
        let map = RwLock::new(None);
        let key = layout(4, 3, 1, 0, Mode::Off);
        let watch = Mode::Probe.watch(&stamps, &key);
        std::thread::scope(|s| {
            s.spawn(|| {
                let other = layout(4, 3, 1, 0, Mode::Combined);
                let writer = Mode::Combined.watch(&stamps, &other);
                let mut held = map.write().unwrap();
                *held = Some(HashMap::from([(other, 53u32)]));
                writer.published();
            }).join().unwrap();
        });
        {
            let _held = map.write().unwrap();
            assert!(watch.late(&map, &key, |&v| v).is_none());
        }
        assert_eq!(watch.late(&map, &key, |&v| v), Some(53));
        let failure = std::panic::catch_unwind(|| {
            let _held = map.write().unwrap();
            panic!("simulate an interrupted publisher");
        });
        assert!(failure.is_err());
        assert!(watch.late(&map, &key, |&v| v).is_none());
    }

    #[test]
    fn spare_buffers_stay_local_across_overlapping_queries() {
        clear();
        Mode::Combined.hit(layout(1, 1, 20, 14, Mode::Combined));
        std::thread::spawn(|| {
            let scratch = Mode::Combined.take().unwrap();
            assert_eq!((scratch.params.capacity(), scratch.samplers.capacity()), (0, 0));
            Mode::Combined.hit(layout(2, 2, 41, 26, Mode::Combined));
        }).join().unwrap();
        let own = Mode::Combined.take().unwrap();
        assert_eq!((own.params.capacity(), own.samplers.capacity()), (20, 14));
    }

    #[test]
    #[ignore = "requires the Windows software adapter"]
    fn warp_interleaves_exact_and_conflicting_publications_before_creation() {
        use std::cell::RefCell;

        clear();
        let device = crate::device_test::warp().expect("WARP device required");
        let flags = D3D12_ROOT_SIGNATURE_FLAG_NONE;
        // Key-only checks, no driver call for these fabricated descriptions.
        // Compare every parameter arm and non-empty sampler vectors against
        // the unmodified release function on an actual device identity.
        for n in 0..256u32 {
            let range = D3D12_DESCRIPTOR_RANGE1 {
                RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
                NumDescriptors: 1 + n,
                BaseShaderRegister: n % 23,
                RegisterSpace: n % 5,
                Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE,
                OffsetInDescriptorsFromTableStart: 0,
            };
            let table = D3D12_ROOT_PARAMETER1 {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER1_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                        NumDescriptorRanges: 1, pDescriptorRanges: &range,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            };
            let descriptor = D3D12_ROOT_PARAMETER1 {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
                Anonymous: D3D12_ROOT_PARAMETER1_0 {
                    Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                        ShaderRegister: n % 11, RegisterSpace: n % 3,
                        Flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_VERTEX,
            };
            let params = [table, descriptor, constants(n % 23 + 1)];
            let s = D3D12_STATIC_SAMPLER_DESC {
                MipLODBias: f32::from_bits(n << 24), MinLOD: -(n as f32), MaxLOD: n as f32,
                ShaderRegister: n % 7, RegisterSpace: n % 3, MaxAnisotropy: n % 16 + 1,
                ..Default::default()
            };
            let samplers = [s, D3D12_STATIC_SAMPLER_DESC { ShaderRegister: n + 10, ..s }];
            let selected_flags = if n & 1 == 0 { flags } else { D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT };
            let expected = super::super::root_key(&device, &params, &samplers, selected_flags);
            for mode in [Mode::Off, Mode::Scratch, Mode::Probe, Mode::Combined] {
                let actual = root_key(device.as_raw() as usize, &params, &samplers, selected_flags, mode.take());
                assert!(expected == actual);
                mode.hit(actual);
            }
        }
        clear();
        // Run the second request synchronously at the exact point a
        // concurrent publisher could have completed. It exercises both
        // serializer calls and avoids races in the expected call counts.
        for (mode, outer, inner, expected) in [
            (Mode::Off, 2, 2, 2), (Mode::Scratch, 3, 3, 2),
            (Mode::Probe, 4, 4, 1), (Mode::Combined, 5, 5, 1),
            (Mode::Combined, 6, 7, 2),
        ] {
            let calls = Cell::new(0);
            let second = RefCell::new(None);
            let first = root_signature_for(&device, &[constants(outer)], &[], flags, mode, |step| {
                match step {
                    Step::Serialized => {
                        let result = root_signature_for(&device, &[constants(inner)], &[], flags, mode, |s| {
                            if matches!(s, Step::Create) {
                                calls.set(calls.get() + 1);
                            }
                        }).unwrap();
                        *second.borrow_mut() = Some(result);
                    }
                    Step::Create => calls.set(calls.get() + 1),
                }
            }).unwrap();
            let peer = second.into_inner().expect("missing nested request");
            assert_eq!(calls.get(), expected);
            assert_eq!(Arc::ptr_eq(&first.1, &peer.1), outer == inner);
            assert_eq!(first.1 == peer.1, outer == inner);
            let again = root_signature_for(&device, &[constants(outer)], &[], flags, mode, |_| {
                panic!("a warm layout reached serialization");
            }).unwrap();
            assert!(again.0 == first.0 && Arc::ptr_eq(&again.1, &first.1));
            let stock = super::super::root_signature(&device, &[constants(outer)], &[], flags).unwrap();
            assert!(stock.0 == first.0 && Arc::ptr_eq(&stock.1, &first.1));
            let inputs = [constants(outer)];
            let expected = super::super::root_key(&device, &inputs, &[], flags);
            let observed = root_key(device.as_raw() as usize, &inputs, &[], flags, mode.take());
            assert!(expected == observed);
        }
        clear();
        eprintln!("WARP root layouts verified five publications, five warm hits, five stock matches and 1024 key checks");
    }
}
