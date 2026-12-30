//! Command signatures: the record layout of indirect execution. Kept for
//! translating it later.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use crate::object::{
    self, COMMAND_SIGNATURE, E_INVALIDARG, HRESULT, Iid, Object, Table, This, guid,
};
use crate::resource::PAGEABLE_IIDS;

const SIGNATURE_IIDS: [Iid; 4] = [
    guid(
        0xc36a797c,
        0xec80,
        0x4f0a,
        [0x89, 0x85, 0xa7, 0xb2, 0x47, 0x50, 0x82, 0xd1],
    ),
    PAGEABLE_IIDS[0],
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

#[repr(C)]
pub(crate) struct Desc {
    stride: u32,
    count: u32,
    /// Each a type and up to three 32-bit fields.
    arguments: *const [u32; 4],
    nodes: u32,
}

#[repr(C)]
struct Signature {
    object: Object,
    stride: u32,
    #[cfg(feature = "compiler-trials")]
    plan: Option<crate::indirect::CommandPlan>,
    arguments: Vec<[u32; 4]>,
}

/// Device method.
pub(crate) extern "system" fn create(
    _: This,
    desc: *const Desc,
    _root: This,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title passes a description (null is tolerated).
    let Some(desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    if desc.arguments.is_null() && desc.count > 0 {
        return E_INVALIDARG;
    }
    let arguments = if desc.count == 0 {
        Vec::new()
    } else {
        // SAFETY: the title passes `count` argument descriptions.
        unsafe { std::slice::from_raw_parts(desc.arguments, desc.count as usize) }.to_vec()
    };
    tracing::debug!(stride = desc.stride, ?arguments, "command signature: created");
    let signature = Box::new(Signature {
        object: Object::new(&FUNCTIONS),
        stride: desc.stride,
        #[cfg(feature = "compiler-trials")]
        plan: crate::indirect::CommandPlan::new(&arguments, desc.stride),
        arguments,
    });
    object::hand_out(COMMAND_SIGNATURE, signature, iid, &SIGNATURE_IIDS, out)
}

pub(crate) struct Layout<'a> {
    pub(crate) stride: u32,
    pub(crate) args: &'a [[u32; 4]],
    #[cfg(feature = "compiler-trials")]
    pub(crate) plan: Option<crate::indirect::CommandPlan>,
}

/// A signature's record stride and arguments (type, then up to three
/// fields each).
#[inline]
pub(crate) fn layout<'a>(this: This) -> Option<Layout<'a>> {
    if this.is_null() {
        return None;
    }
    // SAFETY: the title passes one of our signatures.
    let s = unsafe { &*this.cast::<Signature>() };
    Some(Layout {
        stride: s.stride,
        args: &s.arguments,
        #[cfg(feature = "compiler-trials")]
        plan: s.plan,
    })
}

extern "system" fn query(this: This, iid: *const Iid, out: *mut This) -> HRESULT {
    let found = object::is(iid, &SIGNATURE_IIDS).then_some(this);
    object::answer(COMMAND_SIGNATURE, iid, found, out)
}
extern "system" fn release(this: This) -> u32 {
    object::release_boxed::<Signature>(this)
}

/// IUnknown 3, object 4, device child 1.
static FUNCTIONS: Table<24> = {
    let mut f = object::d3d12_object(object::missing_table::<COMMAND_SIGNATURE, 24>());
    f[0] = query as *const ();
    f[2] = release as *const ();
    f[7] = object::parent_device as *const (); // 0x38
    Table(f)
};

#[cfg(feature = "compiler-trials")]
pub(crate) mod pattern {
    use crate::indirect::{Buffer, CommandPlan, Records};
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    type Decoded = Option<(u32, Option<Records>)>;
    // Each completed audit increments exactly one bucket. Null signatures
    // returned before this site are outside the population.
    static TOTALS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

    #[inline]
    pub(crate) fn decode(
        plan: Option<CommandPlan>,
        max: u32,
        source: Option<Buffer>,
        count: Option<Buffer>,
        ordinary: impl FnOnce() -> Decoded,
    ) -> Decoded {
        // Reuse the validated immutable plan independently of the streaming
        // policy. The local profile uses a different decoded-peer strategy.
        let reuse = crate::joint::reuse();
        #[cfg(feature = "local-performance")]
        let reuse = reuse || crate::local_performance::descriptors();
        if !reuse {
            return ordinary();
        }
        let Some(plan) = plan else {
            if crate::joint::auditing() {
                TOTALS[0].fetch_add(1, Relaxed);
            }
            return ordinary();
        };
        let fast = Some(plan.resolve(max, source, count));
        if !crate::joint::auditing() {
            return fast;
        }
        // Compare the same copies. No resource is read twice. The ordinary
        // result controls the audited call even in case of disagreement.
        let expected = ordinary();
        let bucket = if fast != expected { 3 } else if matches!(fast, Some((_, Some(_)))) { 1 } else { 2 };
        TOTALS[bucket].fetch_add(1, Relaxed);
        expected
    }

    pub(crate) fn report(frame: u64) {
        if !crate::joint::auditing() {
            return;
        }
        let [legacy, valid, rejected, mismatch] = TOTALS.each_ref().map(|v| v.load(Relaxed));
        tracing::info!(frame, legacy, valid, rejected, mismatch, "indirect shape audit: cumulative");
    }
}

#[cfg(feature = "compiler-trials")]
pub(crate) use pattern::report;
