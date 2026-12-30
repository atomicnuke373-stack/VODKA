//! Conservative bounds of transient descriptor tables published into the
//! graphics and compute slots of one recording. Stale bits and high ends
//! only add checks. A table is never trusted by its presence here alone.
pub(super) struct Index {
    pub(super) active: bool,
    bound: [u64; 2],
    end: [u64; 2],
}

impl Default for Index {
    fn default() -> Self {
        Self::new(crate::local_performance::descriptors())
    }
}

impl Index {
    pub(super) fn new(active: bool) -> Self {
        Self { active, bound: [0; 2], end: [0; 2] }
    }

    #[inline]
    pub(super) fn placed(&mut self, bp: usize, slot: usize, end: u64) {
        self.end[bp] = self.end[bp].max(end);
        if slot < 64 {
            self.bound[bp] |= 1u64 << slot;
        }
    }

    #[inline]
    pub(super) fn beyond(&self, handle: u64) -> bool {
        handle >= self.end[0].max(self.end[1])
    }

    #[inline]
    pub(super) fn candidates(&self, bp: usize, len: usize, handle: u64, target: (usize, usize)) -> Option<u64> {
        // Contiguous scans avoid masking overhead on short and dense roots.
        // Large roots retain the full scan so no slot is ever truncated.
        if len <= 8 || len > 64 {
            return None;
        }
        if handle >= self.end[bp] {
            return Some(0);
        }
        let mut bits = self.bound[bp];
        if bits.trailing_ones() as usize >= len {
            return None;
        }
        if bp == target.0 && target.1 < 64 {
            bits &= !(1u64 << target.1);
        }
        Some(bits)
    }
}
