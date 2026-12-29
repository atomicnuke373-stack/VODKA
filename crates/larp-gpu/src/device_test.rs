//! Small synchronous checks for isolated D3D12 test devices.

use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D12::*;

pub(crate) fn warp_heap_buffer(device: &ID3D12Device, size: u64, heap: D3D12_HEAP_TYPE) -> Option<ID3D12Resource> {
    use windows::Win32::Graphics::Dxgi::Common::*;
    let (state, flags) = match heap {
        D3D12_HEAP_TYPE_UPLOAD => (D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_RESOURCE_FLAG_NONE),
        D3D12_HEAP_TYPE_READBACK => (D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_NONE),
        _ => (D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
    };
    let mut r: Option<ID3D12Resource> = None;
    // SAFETY: a committed buffer on a live device.
    unsafe {
        device
            .CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: size,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: DXGI_FORMAT_UNKNOWN,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    Flags: flags,
                    ..Default::default()
                },
                state,
                None,
                &mut r,
            )
            .ok()?;
    }
    r
}

/// Always select the software adapter. Explicit WARP checks must require Some.
pub(crate) fn warp() -> Option<ID3D12Device> {
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4};
    // SAFETY: the adapter is held through device creation.
    unsafe {
        let factory = CreateDXGIFactory1::<IDXGIFactory4>().ok()?;
        let adapter = factory.EnumWarpAdapter::<IDXGIAdapter>().ok()?;
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device).ok()?;
        device
    }
}

// A private fence starts at zero and is only ever signalled with one.
// Device removal reports u64::MAX. Never interpret it as completed work.
fn wait(
    mut completed: impl FnMut() -> u64,
    mut pause: impl FnMut() -> bool,
) -> Result<(), &'static str> {
    loop {
        match completed() {
            1 => return Ok(()),
            u64::MAX => return Err("device removed"),
            0 if pause() => {}
            0 => return Err("readback fence timeout"),
            _ => return Err("unexpected readback fence value"),
        }
    }
}

/// Submit a closed list on its own queue and recover its resources after completion.
///
/// # Safety
///
/// Use a matching device, queue, list and allocator. The caller must include
/// owned references to every external object used by the list in `pins`.
/// Do not reset or reuse the list or allocator before this returns.
pub(crate) unsafe fn submit<T: 'static>(
    device: &ID3D12Device,
    queue: &ID3D12CommandQueue,
    alloc: &ID3D12CommandAllocator,
    list: &ID3D12GraphicsCommandList,
    pins: T,
) -> T {
    // SAFETY: the caller owns a compatible closed list. Establish the fence
    // and every resource hold before enqueueing any work.
    unsafe {
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("fence");
        let commands = [Some(list.cast::<ID3D12CommandList>().expect("command list"))];
        // On failed signal, timeout or removal retain the references until
        // test process exit. Unwinding may otherwise free live GPU storage.
        let submitted = ManuallyDrop::new((
            pins, alloc.clone(), list.clone(), queue.clone(), fence.clone(), device.clone(),
        ));
        let start = Instant::now();
        queue.ExecuteCommandLists(&commands);
        queue.Signal(&fence, 1).expect("signal readback");
        wait(
            || fence.GetCompletedValue(),
            || {
                if start.elapsed() >= Duration::from_secs(60) {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(1));
                true
            },
        ).expect("readback completion");
        device.GetDeviceRemovedReason().expect("device status after readback");
        ManuallyDrop::into_inner(submitted).0
    }
}

#[test]
fn fresh_fence_requires_exact_success_before_readback() {
    assert_eq!(wait(|| 1, || panic!("already done")), Ok(()));
    for value in [2, 123, u64::MAX - 1, u64::MAX] {
        assert!(wait(|| value, || panic!("unexpected pause")).is_err());
    }
    for value in [1, u64::MAX] {
        let mut polls = [0, 0, value].into_iter();
        let mut pauses = 0;
        let result = wait(|| polls.next().unwrap(), || {
            pauses += 1;
            true
        });
        assert_eq!(pauses, 2);
        assert_eq!(result.is_ok(), value == 1);
    }
    assert_eq!(wait(|| 0, || false), Err("readback fence timeout"));
}
