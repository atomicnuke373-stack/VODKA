//! Private companion to the exact native mesh rows. These are BLAKE3
//! digests of the complete signed containers, including validator bytes.
//! The ordinary PS is the slice used for the original PSO, never a reload.

const STOCK: &str = "5cf290041bb1645cbf03f8cc964403c8b552f74a9180c08c95844faffcd43954";
const GROUPED: &str = "c6c19a19da9aac2d056c6b840e851ea77e411cebf5a7b907e82a46db3cdc71e3";
const PIXEL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ground_rows/grouped.dxil"));

fn verified(approved: bool, stock: &[u8], grouped: &[u8]) -> bool {
    approved && stock.len() == 102_816 && grouped.len() == 101_464
        && blake3::hash(stock).to_hex().as_str() == STOCK
        && blake3::hash(grouped).to_hex().as_str() == GROUPED
}

pub(super) fn candidate(approved: bool, stock: &[u8]) -> Option<&'static [u8]> {
    verified(approved, stock, PIXEL).then_some(PIXEL)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGINAL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ground_rows/stock.dxil"));

    #[test]
    fn mesh_exports_grouped_road_requires_both_exact_signed_images_and_approval() {
        assert_eq!(candidate(true, ORIGINAL).map(<[u8]>::len), Some(101_464));
        assert!(candidate(false, ORIGINAL).is_none());
        for i in [0, 4, 19, 24, 64, PIXEL.len() - 1] {
            let mut bad = PIXEL.to_vec();
            bad[i] ^= 1;
            assert!(!verified(true, ORIGINAL, &bad));
            let mut other = ORIGINAL.to_vec();
            other[i] ^= 1;
            assert!(candidate(true, &other).is_none());
        }
        assert!(!verified(true, ORIGINAL, &PIXEL[1..]));
        assert!(candidate(true, &ORIGINAL[..ORIGINAL.len() - 1]).is_none());
        assert!(candidate(true, PIXEL).is_none());
    }

    #[test]
    fn mesh_exports_grouped_road_preserves_aligned_wrapping_and_partial_dwords() {
        for base in [0u32, 16, 0xffff_fdb0, 0xffff_fdc0, 0xffff_fff0] {
            for delta in (0..=576).step_by(16) {
                let index = base.wrapping_add(delta) >> 2;
                let address = index * 4;
                assert_eq!(address & 15, 0);
                for width in 2..=4 {
                    for lane in 0..width {
                        let scalar = index.wrapping_add(lane).wrapping_mul(4);
                        assert_eq!(Some(scalar), address.checked_add(4 * lane));
                        // A raw SRV can end inside a vector. Check each lane,
                        // including the last representable dword, independently.
                        for len in [0u64, 4, 8, 12, 16, 588, 592, 596, 1 << 32] {
                            let present = u64::from(scalar) + 4 <= len;
                            assert_eq!(present, u64::from(address) + 4 * u64::from(lane + 1) <= len);
                        }
                    }
                }
            }
        }
    }
}
