//! G49 private observation of a named texture on the current list.
//! There is deliberately no slow path, touch, cache fill or returned Taken.
use super::{
    Acquire, BUFFER, ENTRY, Entry, Found, KIND_SHIFT, Kept, Live, MIP, PLACED, PLACED_TABLE,
    Record, Shows, TEXTURE, Taken, View, carried_entry, kept_answering, kept_answers, live_ref,
};
use windows::core::Interface;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Reject {
    Lifetime,
    NoEntry,
    BadCarry,
    NoPage,
    Generation,
    NotAnswering,
    Slot,
    Texture,
    Null,
    Copy,
    Changed,
}
pub(crate) const REASONS: usize = Reject::Changed as usize + 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Claim {
    entry: u32,
    generation: u32,
    words: u64,
    index: u32,
    slot: usize,
}

fn claim(r: &Record, index: u32, slot: usize) -> Result<Claim, Reject> {
    if !matches!(r.generation >> KIND_SHIFT, PLACED | MIP) || r.carried[3] != ENTRY {
        return Err(Reject::NoEntry);
    }
    let (entry, generation) = carried_entry(r).ok_or(Reject::BadCarry)?;
    if generation == 0 || generation > super::super::GENERATIONS {
        return Err(Reject::Generation);
    }
    let words = u64::from(r.generation) << 32 | u64::from(r.i);
    Ok(Claim { entry, generation, words, index, slot })
}

// Independently verify both the encoded entry generation and the submitted
// visible slot. A never-published, revoked or repurposed answer fails closed.
fn stamp(e: &Entry, c: Claim) -> Result<(u64, u64), Reject> {
    let version = e.version.load(Acquire);
    if version & 1 != 0 { return Err(Reject::Changed); }
    let key = e.key.load(Acquire);
    if e.generation.load(Acquire) != c.generation { return Err(Reject::Generation); }
    if !super::answers(key, c.generation) { return Err(Reject::NotAnswering); }
    if key as u32 != c.index { return Err(Reject::Slot); }
    if (key >> 32) as u32 & TEXTURE == 0 { return Err(Reject::Texture); }
    Ok((key, version))
}

// Only called inside inspect while the caller's nonzero Live is borrowed.
// The key acquire above also follows put_kept's quick-meta initialization.
fn answer(e: &Entry, c: Claim) -> Result<(*const Kept, u64), Reject> {
    let before = stamp(e, c)?;
    let ptr = kept_answering(e, c.generation, Some(c.words)).ok_or(Reject::NotAnswering)?;
    let k = live_ref(ptr);
    if !kept_answers(k, before.0, c.generation, Some(c.words))
        || k.met.load(Acquire) || stamp(e, c)? != before
    {
        return Err(Reject::Changed);
    }
    if k.staged.slot as usize != c.slot { return Err(Reject::Slot); }
    Ok((ptr, before.1))
}

fn texture(view: &View, is_texture: bool, is_buffer: bool) -> bool {
    is_texture && !is_buffer && matches!(view, View::Placed(false, resource, _) if resource[0] != BUFFER)
}

fn backing(k: &Kept) -> Result<(), Reject> {
    if !texture(&k.view, k.is_texture, k.resolved.is_some()) { return Err(Reject::Texture); }
    let actual = k.staged.resource.as_ref().ok_or(Reject::Null)?.as_raw();
    if actual.is_null() { return Err(Reject::Null); }
    if let Some(copy) = k.texture.as_ref().and_then(|t| t.side.copy.as_ref())
        && copy.texture.as_raw() != actual
    {
        return Err(Reject::Copy);
    }
    Ok(())
}

/// The caller has already checked naming, metadata and both ends of the
/// root binding. Only a projection of immutable retained data may escape.
pub(crate) fn inspect<T: Copy>(
    r: &Record, live: &Live, serial: u64, index: u32, slot: usize, read: impl FnOnce(&Taken) -> T,
) -> Result<T, Reject> {
    if serial == 0 || live.serial() != serial { return Err(Reject::Lifetime); }
    let c = claim(r, index, slot)?;
    let (_, e) = PLACED_TABLE.made_with_page(c.entry).ok_or(Reject::NoPage)?;
    let first = answer(e, c)?;
    backing(live_ref(first.0))?;
    let projection = read(&Taken { shows: Shows::Kept(first.0), found: Found::Table, made: false });
    if live.serial() != serial || answer(e, c) != Ok(first) {
        return Err(Reject::Changed);
    }
    Ok(projection)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{Release, entry_words};

    fn record(tag: u32, generation: u32) -> Record {
        let mut r = Record { i: 29, generation: (tag << KIND_SHIFT) | 11, carried: [0; 5] };
        r.carried = entry_words(&r, 13, generation);
        r
    }

    #[test]
    fn encoded_temporal_requires_a_complete_entry_carry_for_the_exact_record() {
        for tag in [PLACED, MIP] {
            let r = record(tag, 7);
            let c = claim(&r, 109, 9).unwrap();
            assert_eq!((c.entry, c.generation, c.index, c.slot), (13, 7, 109, 9));
            assert_eq!(c.words, u64::from(r.generation) << 32 | 29);
            for i in 0..5 {
                let mut other = r;
                other.carried[i] ^= 1;
                assert!(claim(&other, 109, 9).is_err());
            }
            let mut other = r;
            other.i += 1;
            assert_eq!(claim(&other, 109, 9), Err(Reject::BadCarry));
            other = r;
            other.carried = [0; 5];
            assert_eq!(claim(&other, 109, 9), Err(Reject::NoEntry));
            assert_eq!(claim(&record(tag, 0), 109, 9), Err(Reject::Generation));
            assert_eq!(claim(&record(tag, TEXTURE), 109, 9), Err(Reject::Generation));
            assert_eq!(inspect(&r, &Live::default(), 1, 109, 9, |_| ()), Err(Reject::Lifetime));
        }
        for tag in [0, 1] {
            assert_eq!(claim(&record(tag, 7), 109, 9), Err(Reject::NoEntry));
        }
    }

    #[test]
    fn encoded_temporal_rejects_reuse_revocation_busy_writers_and_wrong_role() {
        let c = claim(&record(PLACED, 7), 109, 9).unwrap();
        let e = Entry::default();
        let key = u64::from(TEXTURE | 7) << 32 | 109;
        e.key.store(key, Release);
        assert_eq!(stamp(&e, c), Err(Reject::Generation));
        e.generation.store(7, Release);
        assert_eq!(stamp(&e, c), Ok((key, 0)));
        e.version.store(3, Release);
        assert_eq!(stamp(&e, c), Err(Reject::Changed));
        e.version.store(4, Release);
        assert_eq!(stamp(&e, c), Ok((key, 4)));
        e.generation.store(8, Release);
        assert_eq!(stamp(&e, c), Err(Reject::Generation));
        e.generation.store(7, Release);
        for (bad, reason) in [
            (0, Reject::NotAnswering), (key ^ (1u64 << 32), Reject::NotAnswering),
            (key + 1, Reject::Slot), (7u64 << 32 | 109, Reject::Texture),
        ] {
            e.key.store(bad, Release);
            assert_eq!(stamp(&e, c), Err(reason));
        }
        let mut resource = [0; 14];
        resource[0] = 3;
        let srv = View::Placed(false, resource, [0; 16]);
        assert!(texture(&srv, true, false));
        assert!(!texture(&srv, false, false));
        assert!(!texture(&srv, true, true));
        assert!(!texture(&View::Placed(true, resource, [0; 16]), true, false));
        resource[0] = BUFFER;
        assert!(!texture(&View::Placed(false, resource, [0; 16]), true, false));
    }

    #[test]
    #[ignore = "separate process, LARP_STAGE_QUICK_META=0"]
    fn encoded_temporal_quick_off_replacement_at_the_same_slot_and_generation() {
        assert!(!super::super::quick_meta_enabled());
        use super::super::{AtomicBool, AtomicU64, Staged};
        use std::mem::ManuallyDrop;
        let c = claim(&record(PLACED, 7), 109, 9).unwrap();
        let key = u64::from(TEXTURE | 7) << 32 | 109;
        let mut resource = [0; 14];
        resource[0] = 3;
        // Two separate live objects with no device, no heap and no real slot.
        let synthetic = || ManuallyDrop::new(Kept {
            staged: Staged {
                slot: 9, index: 109, resource: None,
                #[cfg(feature = "diagnostics")]
                why: 0,
            },
            view: View::Placed(false, resource, [0; 16]),
            key: c.words, range: None, stamp: 0, met: AtomicBool::new(false),
            resolved: None, _direct_lease: None, texture: None, is_texture: true, used: AtomicU64::new(19),
        });
        let (mut k, mut replacement) = (synthetic(), synthetic());
        let e = Entry::default();
        e.generation.store(7, Release);
        e.used.store(31, Release);
        let ptr = std::ptr::from_mut(&mut *k);
        let other = std::ptr::from_mut(&mut *replacement);
        assert_ne!(ptr, other);
        // The non-quick path in put_kept publishes the pointer then swaps
        // the key. It does not change version, so a stamp alone cannot prove
        // the same attachment. Both Kept objects stay alive for this scope.
        e.view.store(ptr, Release);
        e.key.swap(key, std::sync::atomic::Ordering::AcqRel);
        let first = answer(&e, c).unwrap();
        assert_eq!(first, (ptr.cast_const(), 0));
        e.view.store(other, Release);
        assert_eq!(e.key.swap(key, std::sync::atomic::Ordering::AcqRel), key);
        assert_eq!(stamp(&e, c), Ok((key, 0)));
        let second = answer(&e, c).unwrap();
        assert_eq!(second, (other.cast_const(), 0));
        assert_ne!(first, second);
        replacement.met.store(true, Release);
        assert_eq!(answer(&e, c), Err(Reject::Changed));
        e.key.store(0, Release);
        assert_eq!(answer(&e, c), Err(Reject::NotAnswering));
        assert_eq!(e.used.load(Acquire), 31);
    }

    #[test]
    fn encoded_temporal_existing_entry_rechecks_words_slot_and_publication_without_touch() {
        use super::super::{AtomicBool, AtomicU64, Staged};
        use std::mem::ManuallyDrop;
        let c = claim(&record(PLACED, 7), 109, 9).unwrap();
        let key = u64::from(TEXTURE | 7) << 32 | 109;
        let mut resource = [0; 14];
        resource[0] = 3;
        // No heap, allocation, live table or GPU in this fixture. It owns no
        // resource. Suppress Staged::drop, which returns slots to a real heap.
        let mut k = ManuallyDrop::new(Kept {
            staged: Staged {
                slot: 9, index: 109, resource: None,
                #[cfg(feature = "diagnostics")]
                why: 0,
            },
            view: View::Placed(false, resource, [0; 16]),
            key: c.words, range: None, stamp: 0, met: AtomicBool::new(false),
            resolved: None, _direct_lease: None, texture: None, is_texture: true, used: AtomicU64::new(19),
        });
        let e = Entry::default();
        e.generation.store(7, Release);
        e.used.store(31, Release);
        let ptr = std::ptr::from_mut(&mut *k);
        e.publish(ptr, c.words, 2, key);
        let first = answer(&e, c).unwrap();
        assert_eq!(first.0, ptr.cast_const());
        assert_eq!(answer(&e, c), Ok(first));
        assert!(answer(&e, Claim { words: c.words + 1, ..c }).is_err());
        assert_eq!(answer(&e, Claim { slot: 8, ..c }), Err(Reject::Slot));
        assert_eq!(backing(&k), Err(Reject::Null));
        e.publish(ptr, c.words, 2, key);
        assert_ne!(answer(&e, c).unwrap(), first);
        k.met.store(true, Release);
        assert_eq!(answer(&e, c), Err(Reject::Changed));
        assert_eq!(k.used.load(Acquire), 19);
        assert_eq!(e.used.load(Acquire), 31);
    }
}
