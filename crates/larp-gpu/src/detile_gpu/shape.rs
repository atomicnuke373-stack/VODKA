//! Thread coordinates for the internal texture upload helper. The selected
//! shape belongs to the compiled pass. A fallback must also dispatch as Rows.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shape {
    Rows,
    Tile,
    Format,
}

fn select(request: Option<&str>, unmodified: bool, joint: bool, native: bool) -> Shape {
    match (request, unmodified, joint, native) {
        (Some("tile"), true, false, true) => Shape::Tile,
        (Some("format"), true, false, true) => Shape::Format,
        _ => Shape::Rows,
    }
}

pub(super) fn requested() -> Shape {
    if !cfg!(feature = "compiler-trials") || cfg!(feature = "continuation") {
        return Shape::Rows;
    }
    let Ok(value) = crate::trial_env::var("LARP_DETILE_GROUP") else { return Shape::Rows };
    #[cfg(all(feature = "compiler-trials", not(feature = "continuation")))]
    if value == "combined" && super::commands::requested() == super::commands::Mode::Combined {
        return Shape::Format;
    }
    select(
        Some(&value),
        std::env::var("LARP_NO_MODS").as_deref() == Ok("1"),
        std::env::var_os("VODKA_TEST_JOINT").is_some(),
        cfg!(target_os = "windows") && !crate::vendor::runs_under_wine(),
    )
}

const ROWS: &str = r#"[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint x = id.x, y = id.y;
"#;

const TILE: &str = r#"[numthreads(16, 4, 1)]
void main(uint3 id : SV_DispatchThreadID, uint3 tileGroup : SV_GroupID, uint tileLane : SV_GroupIndex) {
    uint x = id.x, y = id.y;
    if ((height & 3u) != 0u) {
        x = tileGroup.x * 64u + tileLane;
        y = tileGroup.y;
    }
"#;

const FORMAT: &str = r#"    if (bpe == 16u && (height & 7u) == 0u) {
        x = tileGroup.x * 8u + (tileLane & 7u);
        y = tileGroup.y * 8u + (tileLane >> 3u);
    }
"#;

impl Shape {
    // Only replace the declaration and coordinate calculation. A changed
    // control template disables this comparison instead of guessing.
    pub(super) fn source(self, shader: &str) -> Option<String> {
        if self == Self::Rows || shader.matches(ROWS).count() != 1 {
            return None;
        }
        let (before, after) = shader.split_once(ROWS)?;
        let extra = if self == Self::Format { FORMAT } else { "" };
        Some([before, TILE, extra, after].concat())
    }

    #[inline]
    pub(super) fn groups(self, width: u32, height: u32, bytes: u32) -> (u32, u32) {
        // Each arm launches exactly 64 lanes per group. Only tile complete
        // rows, so rounding cannot increase the number of groups.
        if self == Self::Rows || !height.is_multiple_of(4) {
            (width.div_ceil(64), height)
        } else if self == Self::Format && bytes == 16 && height.is_multiple_of(8) {
            (width.div_ceil(8), height / 8)
        } else {
            (width.div_ceil(16), height / 4)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detile_gpu::SHADER;

    #[test]
    fn explicit_native_and_unmodified_only() {
        for (key, shape) in [("tile", Shape::Tile), ("format", Shape::Format)] {
            assert_eq!(select(Some(key), true, false, true), shape);
            assert_eq!(select(Some(key), true, true, true), Shape::Rows);
            assert_eq!(select(Some(key), true, false, false), Shape::Rows);
            assert_eq!(select(Some(key), false, false, true), Shape::Rows);
        }
        for name in [None, Some("1"), Some("Tile"), Some("tile ")] {
            assert_eq!(select(name, true, false, true), Shape::Rows);
        }
    }

    #[test]
    fn variants_keep_the_exact_guard_addressing_and_memory_operations() {
        let (prefix, body) = SHADER.split_once(ROWS).unwrap();
        assert!(body.starts_with("    if (x >= width || y >= height) return;"));
        assert!(Shape::Rows.source(SHADER).is_none());
        for shape in [Shape::Tile, Shape::Format] {
            let code = shape.source(SHADER).unwrap();
            assert!(code.starts_with(prefix));
            assert!(code.ends_with(body));
            assert_eq!(code.matches("numthreads(").count(), 1);
            assert!(shape.source(&code).is_none());
            assert!(shape.source(&SHADER.repeat(2)).is_none());
            assert!(shape.source("").is_none());
        }
    }

    #[test]
    fn groups_never_increase_and_each_active_block_is_written_once() {
        for shape in [Shape::Tile, Shape::Format] {
            for bytes in [8, 16] {
                for width in [1, 7, 8, 9, 15, 16, 17, 31, 32, 63, 64, 65, 129, 4095, 4096] {
                    for height in [1, 2, 3, 4, 7, 8, 9, 12, 15, 16, 24, 33, 64] {
                        let (gx, gy) = shape.groups(width, height, bytes);
                        assert!(gx * gy <= width.div_ceil(64) * height);
                        let mut writes = vec![false; (width * height) as usize];
                        for j in 0..gy {
                            for i in 0..gx {
                                for lane in 0..64 {
                                    let mut x = i * 16 + lane % 16;
                                    let mut y = j * 4 + lane / 16;
                                    if height & 3 != 0 {
                                        x = i * 64 + lane;
                                        y = j;
                                    }
                                    if shape == Shape::Format && bytes == 16 && height & 7 == 0 {
                                        x = i * 8 + lane % 8;
                                        y = j * 8 + lane / 8;
                                    }
                                    if x < width && y < height {
                                        let slot = &mut writes[(y * width + x) as usize];
                                        assert!(!std::mem::replace(slot, true));
                                    }
                                }
                            }
                        }
                        assert!(writes.into_iter().all(|w| w));
                    }
                }
            }
        }
    }
}
