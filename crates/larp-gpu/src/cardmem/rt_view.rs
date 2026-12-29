//! Narrow RT read of the immutable portion of an existing sample.
//! A hit never extends the time, reserves placement, or changes pressure.

use std::{cell::Cell, time::Instant};

use super::{Figures, HELD};

#[derive(Clone, Copy)]
struct View {
    frame: u64,
    id: u64,
    at: Instant,
    figures: Figures,
}

impl View {
    fn get(self, frame: u64, id: u64, now: Instant) -> Option<Figures> {
        if self.frame != frame || self.id != id || self.figures.budget == 0 {
            return None;
        }
        (now.checked_duration_since(self.at)? < HELD).then_some(self.figures)
    }
}

thread_local! {
    static LOCAL: Cell<Option<View>> = const { Cell::new(None) };
}

pub(crate) fn figures(enabled: bool) -> Option<Figures> {
    if enabled {
        let local = LOCAL.try_with(Cell::get).ok().flatten();
        if let Some(view) = local {
            let frame = crate::frame::current();
            if let Some(f) = view.get(frame, super::sample_id(), Instant::now()) {
                #[cfg(feature = "diagnostics")]
                crate::trial_counts::RTP_LOCAL.add(1);
                return Some(f);
            }
        }
    }
    #[cfg(feature = "diagnostics")]
    crate::trial_counts::RTP_SHARED.add(1);
    if !enabled {
        return super::figures();
    }
    // Pair id, timestamp and values under the same lock. Never hold
    // a borrow of the thread-local across a lock or a driver call.
    let (view, figures) = {
        let l = super::locked_look();
        let view = l.at.zip(super::pressure_figures(l.figures)).map(|(at, figures)| View {
            frame: l.frame, id: super::sample_id(), at, figures,
        });
        (view, l.figures)
    };
    let _ = LOCAL.try_with(|cell| cell.set(view));
    figures
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn only_the_original_frame_sample_and_lease_are_valid() {
        let at = Instant::now() + Duration::from_secs(1);
        let f = Figures { budget: 64, system: 80, used: 40 };
        let v = View { frame: 9, id: 12, at, figures: f };
        let tick = Duration::from_millis(1);
        for i in 0..100 {
            let copy = v.get(9, 12, at + HELD * i / 100).unwrap();
            assert_eq!((copy.budget, copy.system, copy.used), (64, 80, 40));
        }
        assert!(v.get(9, 12, at + HELD - tick).is_some());
        assert!(v.get(9, 12, at + HELD).is_none());
        assert!(v.get(9, 12, at - tick).is_none());
        assert!(v.get(10, 12, at).is_none());
        assert!(v.get(9, 13, at).is_none());
        let zero = View { figures: Figures { budget: 0, ..f }, ..v };
        assert!(zero.get(9, 12, at).is_none());
    }

    #[test]
    fn different_workers_cannot_seed_one_another() {
        let f = Figures { budget: 1, system: 2, used: 3 };
        let v = View { frame: 4, id: 5, at: Instant::now(), figures: f };
        let before = LOCAL.with(|cell| cell.replace(Some(v)));
        std::thread::spawn(|| {
            assert!(LOCAL.with(Cell::get).is_none());
        }).join().unwrap();
        let after = LOCAL.with(|cell| cell.replace(before)).unwrap();
        assert_eq!((after.frame, after.id, after.at), (4, 5, v.at));
    }
}
