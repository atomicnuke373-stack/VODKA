//! Private frozen sibling. Keep the release inventory byte-identical and let
//! the existing series parser verify both digests, device, driver and method.
use super::*;
use super::super::series;

const ROW: &str = concat!(
    "raymasks 24 982f3cccd5c04294 ",
    "237ffe5096574649f6588ac353e1e0e6623f062ddcfc6a7fb061d407b5de6f82 ",
    "971f77e64e1d658be18e947ed1587bbbf213c59d72786d2f2d393a508305fbeb",
);

fn checked(
    plan: &Plan, approved: bool, device: u32, driver: Option<u64>, line: &str,
) -> Option<Entry> {
    if !approved || device != DIRECT_DEVICE || driver != Some(DIRECT_DRIVER)
        || !release_rows(plan) || plan.programs.contains_key(&RAY_MASKS)
    {
        return None;
    }
    let header = RELEASE_COMPUTE.lines().next()?;
    let mut extra = parse_inner(&format!("{header}\n{line}\n"), device, driver?, false, None)?;
    let row = extra.programs.remove(&RAY_MASKS)?;
    (extra.programs.is_empty() && row.method == Method::March && row.sites == 24
        && row.authored.is_none() && row.ledger.is_none()
        && selection::owners(&row.exact) == [0, 0, 2, 2, 2, 0, 0]
        && series::profile(RAY_MASKS, row.method, row.sites, &row.exact) == Some(1))
        .then_some(row)
}

pub(super) fn lookup(plan: &Plan) -> Option<&'static Entry> {
    static ENTRY: OnceLock<Option<Entry>> = OnceLock::new();
    // The plan is installed before the combined profile is published. A
    // premature lookup cannot either approve the entry or poison the lock.
    let approved = crate::local_performance::combined::approved();
    if !approved {
        return None;
    }
    ENTRY.get_or_init(|| {
        let host = crate::vendor::policy();
        checked(plan, approved, host.device_id, host.driver_version, ROW)
    }).as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_ray_masks_exact_pair_and_complete_unmodified_inventory() {
        let selected = (DIRECT_DEVICE, Some(DIRECT_DRIVER));
        let mut base = release_plan(RELEASE_COMPUTE, selected.0, selected.1, selected).unwrap();
        let read = |p: &Plan, line: &str| checked(p, true, selected.0, selected.1, line);
        let row = read(&base, ROW).unwrap();
        assert_eq!((row.method, row.sites), (Method::March, 24));
        let [a, b] = selection::parse_digests::<2>(ROW.strip_prefix("raymasks 24 ").unwrap(), 1)
            .unwrap()[&RAY_MASKS];
        assert_eq!(row.exact, [a, b, b, b, a, a]);
        assert_eq!(series::profile(RAY_MASKS, row.method, row.sites, &row.exact), Some(1));
        assert!(row.authored.is_none() && row.ledger.is_none());
        assert_eq!(base.programs.len(), 8);
        assert!(!base.programs.contains_key(&RAY_MASKS));
        assert_eq!(blake3::hash(RELEASE_COMPUTE.as_bytes()).to_hex().as_str(), FROZEN_COMPUTE);
        for bad in [
            ROW.replace("982f", "982e"), ROW.replace("237ffe50", "137ffe50"),
            ROW.replace("971f77e6", "871f77e6"), ROW.replace("24 ", "024 "),
            ROW.replace("raymasks 24", "raymerge 2"), ROW.replace("raymasks 24", "rayboth 26"),
            format!("{ROW}\n{ROW}"),
        ] {
            assert!(read(&base, &bad).is_none());
        }
        assert!(checked(&base, false, selected.0, selected.1, ROW).is_none());
        assert!(checked(&base, true, selected.0 ^ 1, selected.1, ROW).is_none());
        assert!(checked(&base, true, selected.0, None, ROW).is_none());
        assert!(checked(&base, true, selected.0, Some(DIRECT_DRIVER ^ 1), ROW).is_none());
        base.measure = true;
        assert!(read(&base, ROW).is_none());
        base.measure = false;
        let existing = base.programs.get_mut(&RELEASE_ROWS[0].0).unwrap();
        existing.exact[2][0] ^= 1;
        assert!(read(&base, ROW).is_none());
        base.programs.remove(&RELEASE_ROWS[0].0);
        assert!(read(&base, ROW).is_none());
    }

    #[test]
    fn local_ray_masks_only_exchange_the_two_existing_bit_patterns() {
        // ray_merge::Mask::apply leaves all four comparisons unchanged.
        // Exhaust their outcomes independently, including combinations a
        // particular weight could never generate. No float operation here.
        for flags in 0u32..16 {
            let [a, b, c, d] = [1, 2, 4, 8].map(|mask| flags & mask != 0);
            let sign = 0u32.wrapping_sub(u32::from(a & b));
            let old = u32::from(d) & 0u32.wrapping_sub(u32::from(c) & sign);
            let new = d & (c & (a & b));
            assert_eq!(old, u32::from(new));
            for weight in [0u32, 0x80000000, 1, 0x807fffff, 0x3f800000, 0x7f800000,
                           0xff800000, 0x7fc00001, 0xff812345, u32::MAX] {
                let one = 0x3f800000;
                assert_eq!(if old == 0 { weight } else { one }, if new { one } else { weight });
            }
        }
    }
}
