//! Two independent frozen compute siblings. The checked translator keeps the
//! same guard and product. sat(select(q,+0,p)) and select(q,+0,sat(p)) both
//! return +0 when q is true and the very same sat(p) otherwise.
use super::*;

pub(super) struct Pin {
    key: u64,
    sites: u32,
    stock: &'static str,
    candidate: &'static str,
    entry: OnceLock<Option<Entry>>,
}

static PINS: [Pin; 2] = [
    Pin {
        key: GATHER_0,
        sites: 7,
        stock: "779b08d99ce513e72c6fabf188e94d0623af00200567f2262a6e57eb72fb3d7e",
        candidate: "e2de5e2a877a7db8843820fdcf775f69a6dc78bbf54d3a773b2d03eba1868b7e",
        entry: OnceLock::new(),
    },
    Pin {
        key: GATHER_19,
        sites: 9,
        stock: "71f228eccbbf604f5da5fd5ab1c6ed08fb641b8649cd7cef84ffbd680877a1da",
        candidate: "b099468f8596aaaba163c1749c47f903e1f2b3c472297777dbfec47e6efc17b6",
        entry: OnceLock::new(),
    },
];

pub(super) fn pin(key: u64) -> Option<&'static Pin> {
    PINS.iter().find(|p| p.key == key)
}

impl Pin {
    fn line(&self) -> String {
        format!("saturate {} {:016x} {} {}", self.sites, self.key, self.stock, self.candidate)
    }

    fn checked(
        &self, plan: &Plan, approved: bool, device: u32, driver: Option<u64>, line: &str,
    ) -> Option<Entry> {
        if !approved || device != DIRECT_DEVICE || driver != Some(DIRECT_DRIVER)
            || !release_rows(plan) || plan.programs.contains_key(&self.key)
        {
            return None;
        }
        let header = RELEASE_COMPUTE.lines().next()?;
        let mut extra = parse_inner(&format!("{header}\n{line}\n"), device, driver?, false, None)?;
        let row = extra.programs.remove(&self.key)?;
        // The general trial parser also accepts other saturate profiles and
        // digest pairs. Only these two exact pairs belong in the local plan.
        let a = *blake3::Hash::from_hex(self.stock).ok()?.as_bytes();
        let b = *blake3::Hash::from_hex(self.candidate).ok()?.as_bytes();
        (extra.programs.is_empty() && extra.primitive.is_none() && extra.exports.is_none()
            && extra.direct.is_empty() && extra.pixels.is_empty() && !extra.measure
            && row.method == Method::GuardSat && row.sites == self.sites
            && row.ledger.is_none() && row.authored.is_none()
            && row.exact == [a, b, b, b, a, a]
            && selection::owners(&row.exact) == [0, 0, 2, 2, 2, 0, 0])
            .then_some(row)
    }

    pub(super) fn lookup(&'static self, plan: &Plan) -> Option<&'static Entry> {
        let approved = crate::local_performance::combined::approved();
        if !approved {
            return None;
        }
        self.entry.get_or_init(|| {
            let host = crate::vendor::policy();
            self.checked(plan, approved, host.device_id, host.driver_version, &self.line())
        }).as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_guard_sat_requires_the_exact_pair_and_each_frozen_site_count() {
        let selected = (DIRECT_DEVICE, Some(DIRECT_DRIVER));
        let base = release_plan(RELEASE_COMPUTE, selected.0, selected.1, selected).unwrap();
        assert!(pin(RAY_MASKS).is_none());
        assert!(pin(0x5772_4872_8544_d74b).is_none());
        assert!(pin(0).is_none());
        for (key, sites, other) in [(GATHER_0, 7, GATHER_19), (GATHER_19, 9, GATHER_0)] {
            let p = pin(key).unwrap();
            let other = pin(other).unwrap();
            let line = p.line();
            let read = |s: &str| p.checked(&base, true, selected.0, selected.1, s);
            let entry = read(&line).unwrap();
            assert_eq!((entry.method, entry.sites), (Method::GuardSat, sites));
            assert!(entry.ledger.is_none() && entry.authored.is_none());
            let [a, b] = selection::parse_digests::<2>(line.splitn(3, ' ').nth(2).unwrap(), 1)
                .unwrap()[&key];
            assert_eq!(entry.exact, [a, b, b, b, a, a]);
            for bad in [
                line.replace(p.stock, other.stock), line.replace(p.candidate, other.candidate),
                line.replace(p.candidate, p.stock), line.replace("saturate", "predicate"),
                line.replace(&format!("saturate {sites}"), &format!("saturate {}", other.sites)),
                line.replace(&format!("{key:016x}"), &format!("{:016x}", key ^ 1)),
                other.line(), format!("{line}\n{}", other.line()),
            ] {
                assert!(read(&bad).is_none());
            }
        }
        assert!(release_rows(&base));
        assert_eq!(base.programs.len(), 8);
        assert_eq!(blake3::hash(RELEASE_COMPUTE.as_bytes()).to_hex().as_str(), FROZEN_COMPUTE);
    }

    #[test]
    fn local_guard_sat_rejects_foreign_device_driver_measurement_or_damaged_release_plan() {
        let selected = (DIRECT_DEVICE, Some(DIRECT_DRIVER));
        for p in &PINS {
            let mut base = release_plan(RELEASE_COMPUTE, selected.0, selected.1, selected).unwrap();
            let line = p.line();
            assert!(p.checked(&base, false, selected.0, selected.1, &line).is_none());
            assert!(p.checked(&base, true, selected.0 ^ 1, selected.1, &line).is_none());
            assert!(p.checked(&base, true, selected.0, None, &line).is_none());
            assert!(p.checked(&base, true, selected.0, Some(DIRECT_DRIVER ^ 1), &line).is_none());
            let read = |plan: &Plan| p.checked(plan, true, selected.0, selected.1, &line);
            base.measure = true;
            assert!(read(&base).is_none());
            base.measure = false;
            base.programs.get_mut(&RELEASE_ROWS[0].0).unwrap().exact[2][0] ^= 1;
            assert!(read(&base).is_none());
            base.programs.remove(&RELEASE_ROWS[0].0);
            assert!(read(&base).is_none());
        }
    }
}
