//! One dispatch for a prelude's fed snapshots ([`FedSnapshots`]) in place of
//! a `CopyBufferRegion` a snapshot (`LARP_SNAPSHOT_SCATTER=0` for the copies).
//!
//! A frame has thousands of snapshots in some twenty batches, and recording
//! a copy for each is most of what they cost the submission thread. Here the
//! CPU writes 16 bytes a snapshot into the list's own scratch memory, which
//! lives as long as the slabs do, and the shader fills the slot: the payload
//! and its zero tail in one write a dword, so the two need no order.
//!
//! When the bytes are read does not change. The dispatch stands where the
//! copies stood: behind the frame's uploads, ahead of the list's first run.

use super::*;

#[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
mod packed;
#[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
mod mixed;
#[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
mod chunks;

const SCATTER_HLSL: &str = r#"
cbuffer Params : register(b0) { uint first; };
ByteAddressBuffer entries : register(t0);
ByteAddressBuffer src : register(t1);
RWByteAddressBuffer dst : register(u0);

[numthreads(64, 1, 1)]
void main(uint3 group : SV_GroupID, uint thread : SV_GroupIndex) {
    // Source and destination offsets, dwords to copy, dwords in all.
    uint4 e = entries.Load4((first + group.x) * 16);
    for (uint i = thread; i < e.w; i += 64) {
        uint value = 0;
        // Nothing past the payload is read, not even to be thrown away.
        [branch] if (i < e.z) {
            value = src.Load(e.x + i * 4);
        }
        dst.Store(e.y + i * 4, value);
    }
}
"#;

/// Fewer snapshots than this are copied: a dispatch has state to set.
pub(super) const LEAST: usize = 8;
/// More runs than this are copied: batches read one heap into a slab or two.
const MOST_RUNS: usize = 8;
/// The most thread groups of one dispatch along one axis.
const MOST_GROUPS: u32 = 65_535;

/// Snapshots next to each other in the table with one source and one slab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Run {
    /// Index of the source, `None` while the run has only zeros to write.
    src: Option<u32>,
    slab: u32,
    first: u32,
    count: u32,
    #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
    extent: packed::Extent,
}

type Runs = smallvec::SmallVec<[Run; 2]>;

pub(super) struct Table {
    gpu: u64,
    runs: Runs,
    shader: &'static Shader,
    #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
    repairs: mixed::Repairs,
    #[cfg(all(feature = "compiler-trials", not(feature = "continuation"), feature = "diagnostics"))]
    previous: u32,
}

struct Shader {
    #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
    mode: packed::Mode,
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| !std::env::var("LARP_SNAPSHOT_SCATTER").is_ok_and(|v| v.trim() == "0"))
}

/// The shader, made at the first call. `None` if off or it cannot be made.
fn shader(host: &Host) -> Option<&'static Shader> {
    static SHADER: OnceLock<Option<Shader>> = OnceLock::new();
    if !on() {
        return None;
    }
    SHADER
        .get_or_init(|| match Shader::new(host) {
            Ok(shader) => {
                tracing::info!("fed snapshots: one dispatch a batch");
                Some(shader)
            }
            Err(e) => {
                tracing::warn!(error = %e, "fed snapshots: no shader, copying each");
                None
            }
        })
        .as_ref()
}

/// Makes the shader ahead of the first frame.
pub(super) fn prewarm(host: &Host) {
    let _ = shader(host);
}

impl Shader {
    fn new(host: &Host) -> windows::core::Result<Self> {
        #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
        {
            // Prepare the wide fallback independently of the short shader.
            let mode = match packed::requested() {
                packed::Mode::Chunks => {
                    let _ = chunks::shader(host);
                    packed::Mode::Mixed
                }
                other => other,
            };
            if mode != packed::Mode::Original {
                match packed::build(&host.device, mode) {
                    Ok(shader) => return Ok(shader),
                    Err(error) => tracing::warn!(%error, ?mode, "fed snapshots: using the ordinary shader"),
                }
            }
        }
        Self::build(&host.device, SCATTER_HLSL, 1)
    }

    fn build(device: &ID3D12Device, source: &str, constants: u32) -> windows::core::Result<Self> {
        use windows::core::s;
        let code = compile(source, s!("main"), s!("cs_5_1"))?;
        let root = root_signature_from_params(
            device,
            &[
                root_param_constants(0, constants),
                root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, 0),
                root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, 1),
                root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
            ],
        )?;
        // SAFETY: the bytecode and root signature live through the call, and
        // the description borrows the signature without a count of its own.
        let pso = unsafe {
            device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            })?
        };
        Ok(Self {
            #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
            mode: packed::Mode::Original,
            root, pso,
        })
    }

    /// # Safety
    ///
    /// This shader and its root must be bound, with live, validated
    /// buffers covering the run's entries, source and destination.
    unsafe fn dispatch(&self, list: &ID3D12GraphicsCommandList, run: &Run) {
        #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
        if self.mode != packed::Mode::Original {
            // SAFETY: the trial shader has the matching four constants.
            unsafe { packed::dispatch(list, self.mode, run) };
            return;
        }
        // SAFETY: the original table has one group per slot.
        unsafe {
            list.SetComputeRoot32BitConstant(0, run.first, 0);
            list.Dispatch(run.count, 1, 1);
        }
    }
}

/// The table's entry for `copy`: what the shader reads. `None` if a dword
/// access cannot do it: the shader moves whole dwords at 32-bit offsets.
fn entry(copy: &FedSnapshot) -> Option<[u32; 4]> {
    let src = if copy.copy_len == 0 { 0 } else { u32::try_from(copy.src_offset).ok()? };
    src.checked_add(copy.copy_len)?;
    let all = copy.copy_len.checked_add(copy.pad_len)?;
    copy.dst_offset.checked_add(all)?;
    ((src | copy.dst_offset | copy.copy_len | copy.pad_len) & 3 == 0)
        .then_some([src, copy.dst_offset, copy.copy_len / 4, all / 4])
}

/// The dispatches for `copies`, or `None` if they are to be copied.
fn plan(copies: &[FedSnapshot]) -> Option<Runs> {
    plan_with(copies, |_, _| {})
}

fn plan_with(copies: &[FedSnapshot], mut observe: impl FnMut(&FedSnapshot, u32)) -> Option<Runs> {
    if copies.len() < LEAST {
        return None;
    }
    let mut runs = Runs::new();
    for (i, copy) in copies.iter().enumerate() {
        let words = entry(copy)?[3];
        observe(copy, words);
        let src = (copy.copy_len != 0).then_some(copy.src_idx);
        if let Some(run) = runs.last_mut()
            && run.slab == copy.slab_idx
            && run.count < MOST_GROUPS
            && (src.is_none() || run.src.is_none() || run.src == src)
        {
            run.src = run.src.or(src);
            run.count += 1;
            #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
            run.extent.include(words);
            continue;
        }
        if runs.len() == MOST_RUNS {
            return None;
        }
        runs.push(Run {
            src, slab: copy.slab_idx, first: u32::try_from(i).ok()?, count: 1,
            #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
            extent: packed::Extent::new(words),
        });
    }
    Some(runs)
}

/// The table for `copies` in `list`'s scratch memory, or `None` if they are
/// to be copied. At submission, once a batch.
pub(super) fn table(list: &HostList, batch: &FedSnapshots) -> Option<Table> {
    if !on() {
        return None;
    }
    let table = make(list, batch);
    #[cfg(all(feature = "compiler-trials", not(feature = "continuation"), feature = "diagnostics"))]
    {
        let requested = packed::requested();
        if requested != packed::Mode::Original && table.as_ref().is_none_or(|t| t.shader.mode != requested) {
            crate::trial_counts::SS_FALLBACK.add(1);
        }
    }
    count(table.is_some());
    table
}

/// Says now and then how many batches took the dispatch: that the shader was
/// made does not tell.
fn count(dispatched: bool) {
    static BATCHES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    BATCHES[usize::from(dispatched)].fetch_add(1, Ordering::Relaxed);
    let [copied, dispatched] = BATCHES.each_ref().map(|n| n.load(Ordering::Relaxed));
    if (copied + dispatched).is_power_of_two() {
        tracing::info!(dispatched, copied, "fed snapshots: batches so far");
    }
}

fn make(list: &HostList, batch: &FedSnapshots) -> Option<Table> {
    let copies = &batch.copies;
    #[cfg(any(not(feature = "compiler-trials"), feature = "continuation"))]
    let runs = plan(copies)?;
    #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
    let (runs, repairs, compact) = match packed::requested() {
        packed::Mode::Chunks => chunks::plan(batch)?,
        mode => match plan(copies) {
            Some(runs) => (runs, mixed::Repairs::default(), None),
            None if mode == packed::Mode::Mixed => {
                let (runs, repairs) = mixed::plan(batch)?;
                (runs, repairs, None)
            }
            None => return None,
        },
    };
    let device = host()?;
    let shader = shader(device)?;
    #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
    if repairs.active() && shader.mode != packed::Mode::Mixed {
        return None;
    }
    #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
    if let Some(short) = compact
        && shader.mode == packed::Mode::Mixed
        && let Some(program) = chunks::shader(device)
        && let Some(gpu) = chunks::upload(list, batch, &repairs, &short)
    {
        let mut runs = runs;
        #[cfg(feature = "diagnostics")]
        let previous = packed::mixed_groups(&runs[0]);
        runs[0] = short;
        return Some(Table {
            gpu, runs, shader: program, repairs,
            #[cfg(feature = "diagnostics")]
            previous,
        });
    }
    let (gpu, data) = list.scratch(copies.len() as u64 * 16)?;
    let data = data.cast::<[u32; 4]>();
    for (i, copy) in copies.iter().enumerate() {
        let item = entry(copy);
        #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
        let item = item.or_else(|| repairs.zero(i, copy));
        let entry = item.expect("planned snapshot");
        // SAFETY: the scratch range has 16 bytes a snapshot, on 256 bytes,
        // is this caller's alone, and is only written.
        unsafe { data.add(i).write(entry) };
    }
    Some(Table {
        gpu, runs, shader,
        #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
        repairs,
        #[cfg(all(feature = "compiler-trials", not(feature = "continuation"), feature = "diagnostics"))]
        previous: 0,
    })
}

impl Table {
    #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
    pub(super) fn record_repaired(&self, list: &ID3D12GraphicsCommandList7, batch: &FedSnapshots) -> bool {
        if !self.repairs.active() {
            return false;
        }
        mixed::record(&self.repairs, list, batch, || self.record(list, batch));
        true
    }

    /// Records the dispatches. The barriers around them are the caller's
    /// ([`crate::barriers::fed_snapshots`]). The slots are disjoint, so there
    /// is none between them. Leaves its own compute root and pipeline, as the
    /// end of a title list and a prelude may: nothing behind it draws.
    pub(super) fn record(&self, list: &ID3D12GraphicsCommandList7, batch: &FedSnapshots) {
        // SAFETY: an open list. The title list holds the table's scratch,
        // the slabs and the sources until the flight lands, and
        // prelude_card_snapshot checked every range of the last two.
        unsafe {
            list.SetComputeRootSignature(&self.shader.root);
            list.SetPipelineState(&self.shader.pso);
            list.SetComputeRootShaderResourceView(1, self.gpu);
            for run in &self.runs {
                // A run of zeros reads no source. The table stands in for it.
                let src = run.src.map_or(self.gpu, |i| batch.sources[i as usize].buffer.GetGPUVirtualAddress());
                list.SetComputeRootShaderResourceView(2, src);
                list.SetComputeRootUnorderedAccessView(3, batch.destinations[run.slab as usize].GetGPUVirtualAddress());
                self.shader.dispatch(list, run);
            }
        }
        #[cfg(all(feature = "compiler-trials", not(feature = "continuation"), feature = "diagnostics"))]
        {
            mixed::recorded(self.shader.mode, &self.repairs, self.runs.len(), &batch.copies);
            if self.shader.mode == packed::Mode::Chunks {
                use crate::trial_counts as c;
                let pieces = self.runs[0].count;
                c::SS_CHUNK_SLOTS.add(batch.copies.len() as u64);
                c::SS_CHUNK_ENTRIES.add(u64::from(pieces));
                c::SS_CHUNK_GROUPS.add(u64::from(pieces.div_ceil(4)));
                c::SS_PREVIOUS_GROUPS.add(u64::from(self.previous));
            }
        }
        #[cfg(all(test, feature = "compiler-trials", not(feature = "continuation")))]
        if self.shader.mode == packed::Mode::Chunks {
            chunks::DISPATCHES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(src_idx: u32, slab_idx: u32, src_offset: u64, copy_len: u32, pad_len: u32) -> FedSnapshot {
        FedSnapshot { src_offset, slab_idx, dst_offset: 256, src_idx, copy_len, pad_len }
    }

    #[test]
    fn only_whole_dwords_at_32_bit_offsets_go_to_the_shader() {
        assert_eq!(entry(&slot(0, 0, 20, 12, 244)), Some([20, 256, 3, 64]));
        // Zeros only: the source offset means nothing.
        assert_eq!(entry(&slot(0, 0, u64::MAX, 0, 256)), Some([0, 256, 0, 64]));
        for odd in [slot(0, 0, 21, 12, 244), slot(0, 0, 20, 13, 243), slot(0, 0, 1 << 32, 12, 244), slot(0, 0, u64::from(u32::MAX) - 3, 12, 244)] {
            assert_eq!(entry(&odd), None);
            let mut copies = [slot(0, 0, 20, 12, 244); LEAST];
            assert!(plan(&copies).is_some());
            // One such snapshot leaves the whole batch to the copies.
            copies[3] = odd;
            assert_eq!(plan(&copies), None);
        }
        assert_eq!(plan(&[slot(0, 0, 20, 12, 244); LEAST - 1]), None);
    }

    #[test]
    fn a_run_has_one_source_and_one_slab_and_every_snapshot_is_in_one() {
        let zeros = |slab| slot(0, slab, 0, 0, 256);
        let read = |src, slab| slot(src, slab, 20, 12, 244);
        // Zeros join any source, and take that of the run behind them.
        let copies = [zeros(0), read(1, 0), zeros(0), read(1, 0), read(2, 0), read(2, 1), zeros(1), read(2, 1)];
        let runs = plan(&copies).unwrap();
        let run = |src, slab, first, count| Run {
            src: Some(src), slab, first, count,
            #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
            extent: packed::Extent::new(64),
        };
        assert_eq!(runs.as_slice(), [run(1, 0, 0, 4), run(2, 0, 4, 1), run(2, 1, 5, 3)]);
        assert_eq!(plan(&[zeros(0); LEAST]).unwrap()[0].src, None);
        let mixed: Vec<_> = (0..=MOST_RUNS as u32).map(|i| read(i, 0)).collect();
        assert_eq!(plan(&mixed), None);
        let long = plan(&vec![read(0, 0); MOST_GROUPS as usize + 1]).unwrap();
        assert_eq!(long.as_slice(), [run(0, 0, 0, MOST_GROUPS), run(0, 0, MOST_GROUPS, 1)]);
    }
}

#[cfg(all(test, feature = "compiler-trials", not(feature = "continuation")))]
pub(super) fn repaired_payloads() -> u64 {
    mixed::COPIED.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(all(test, feature = "compiler-trials", not(feature = "continuation")))]
pub(super) fn chunk_dispatches() -> u64 {
    chunks::DISPATCHES.load(std::sync::atomic::Ordering::Relaxed)
}
