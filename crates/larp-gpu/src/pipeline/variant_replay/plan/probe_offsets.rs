//! For b in {0,4,8,12}, M = 2^31 - 64 and x an already wrapped uint:
//! if x <= M-b, both forms return x+b. Above M-b the original returns
//! min(x+b,M) or, if the addition wrapped, min(x,M). Both return M.
//! Keep every field offset inside x, including the final 32-bit wrap.
//!
//! No plan file can add these entries. The original eight programs must
//! still be selected and the existing replacement identity, root, PSO,
//! fallback and activation rules apply. No choice is made in a scored run
//! that differs from the corresponding private Play profile.

use super::*;

pub(super) struct Row {
    key: u64,
    calls: u32,
    stock: &'static str,
    candidate: &'static [u8],
    // Covers the entire signed DXBC, including the validator signature.
    digest: &'static str,
    selected: OnceLock<Option<Entry>>,
}

static ROWS: [Row; 2] = [
    Row {
        key: 0x2dc3_64df_5d32_78b8,
        calls: 6,
        stock: "b15b9a5dcffe0e57ab55643cb2267a6f1a0d5dfe916308d0968ea99ebf354aa5",
        candidate: include_bytes!(concat!(env!("OUT_DIR"), "/2dc364df5d3278b8.probe.dxil")),
        digest: "d598c670d16d1a865bfa670067b3ed2f0f4c3f503e96c782580dea002113ff35",
        selected: OnceLock::new(),
    },
    Row {
        key: 0x940c_2635_dc13_12f4,
        calls: 8,
        stock: "a90b8793ce2e081896f0e449b69681eb5cb472d6686fcd310e4702123e511c55",
        candidate: include_bytes!(concat!(env!("OUT_DIR"), "/940c2635dc1312f4.probe.dxil")),
        digest: "63790942d9c9ea27ec9e24dcf99e08c2e84e8ceebbdff6498d720fd9428bf170",
        selected: OnceLock::new(),
    },
];

pub(super) fn row(key: u64) -> Option<&'static Row> {
    ROWS.iter().find(|r| r.key == key)
}

impl Row {
    fn checked(
        &self, plan: &Plan, approved: bool, device: u32, driver: Option<u64>, bytes: &[u8],
    ) -> Option<Entry> {
        if !approved || device != DIRECT_DEVICE || driver != Some(DIRECT_DRIVER)
            || !release_rows(plan) || plan.programs.contains_key(&self.key)
            || blake3::hash(bytes) != blake3::Hash::from_hex(self.digest).ok()?
        {
            return None;
        }
        let a = *blake3::Hash::from_hex(self.stock).ok()?.as_bytes();
        let b = super::super::fingerprint(bytes)?;
        (a != b).then(|| Entry {
            ledger: None,
            method: Method::Authored,
            exact: [a, b, b, b, a, a],
            sites: self.calls,
            authored: Some(bytes.to_vec()),
        })
    }

    pub(super) fn lookup(&'static self, plan: &Plan) -> Option<&'static Entry> {
        self.selected.get_or_init(|| {
            let host = crate::vendor::policy();
            let approved = crate::local_performance::combined::approved();
            self.checked(plan, approved, host.device_id, host.driver_version, self.candidate)
        }).as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_offsets_exactly_match_at_each_piece_and_field_boundary() {
        const M: u32 = (1 << 31) - 64;
        for b in [0u32, 4, 8, 12] {
            for boundary in [0, M - b, M, u32::MAX - b, u32::MAX] {
                for delta in -64i32..=64 {
                    for field in [0, 16, 32, 36, 48] {
                        let x = boundary.wrapping_add_signed(delta).wrapping_add(field);
                        let sum = x.wrapping_add(b);
                        let old = if sum < b { x } else { sum }.min(M);
                        assert_eq!(b + x.min(M - b), old);
                    }
                }
            }
        }
    }

    #[test]
    fn probe_offsets_reject_foreign_code_modified_signature_and_partial_plan() {
        let selected = (DIRECT_DEVICE, Some(DIRECT_DRIVER));
        let mut base = release_plan(RELEASE_COMPUTE, selected.0, selected.1, selected).unwrap();
        assert!(row(0).is_none());
        for (i, r) in ROWS.iter().enumerate() {
            let attempt = |p: &Plan, code: &[u8]| r.checked(p, true, selected.0, selected.1, code);
            let entry = attempt(&base, r.candidate).unwrap();
            assert_eq!(entry.method, Method::Authored);
            assert_eq!(entry.sites, [6, 8][i]);
            assert_eq!(selection::owners(&entry.exact), [0, 0, 2, 2, 2, 0, 0]);
            assert!(entry.ledger.is_none());
            assert_eq!(entry.authored.as_deref(), Some(r.candidate));
            assert!(attempt(&base, ROWS[1-i].candidate).is_none());
            assert!(r.checked(&base, false, selected.0, selected.1, r.candidate).is_none());
            assert!(r.checked(&base, true, 0, selected.1, r.candidate).is_none());
            assert!(r.checked(&base, true, selected.0, None, r.candidate).is_none());
            for pos in [0, 4, 19, 20, r.candidate.len()-1] {
                let mut bytes = r.candidate.to_vec();
                bytes[pos] ^= 1;
                assert!(attempt(&base, &bytes).is_none());
            }
        }
        base.programs.clear();
        assert!(ROWS[0].checked(&base, true, selected.0, selected.1, ROWS[0].candidate).is_none());
    }
}
