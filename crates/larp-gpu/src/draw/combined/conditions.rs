//! Pure first-stage checks only. Nothing here authorizes replacing a draw or an image pass.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Texture {
    pub(super) object: usize,
    pub(super) format: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Pass {
    pub(super) list: u64,
    pub(super) part: u64,
    pub(super) grid: [u32; 2],
    pub(super) input: Texture,
    pub(super) output: Texture,
}

pub(super) fn extent(groups: [u32; 3], threads: [u32; 3]) -> Option<[u32; 2]> {
    if groups[2] != 1 || threads[2] != 1 || groups.contains(&0) || threads.contains(&0) {
        return None;
    }
    Some([
        groups[0].checked_mul(threads[0])?,
        groups[1].checked_mul(threads[1])?,
    ])
}

pub(super) fn linked(a: Pass, b: Pass) -> bool {
    a.list == b.list
        && a.part == b.part
        && a.grid == b.grid
        && a.output == b.input
        && a.output.object != 0
        && a.output.format != 0
        && a.input.object != a.output.object
        && b.output.object != a.input.object
        && b.output.object != a.output.object
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Route {
    Draw,
    Indexed,
    Mesh,
    Indirect {
        kind: u32,
        buffer: usize,
        at: u64,
        stride: u32,
    },
}

pub(super) fn adjacent(a: Route, b: Route) -> bool {
    use Route::*;
    match (a, b) {
        (Draw, Draw) | (Indexed, Indexed) | (Mesh, Mesh) => true,
        (
            Indirect {
                kind,
                buffer,
                at,
                stride,
            },
            Indirect {
                kind: k,
                buffer: b,
                at: o,
                stride: s,
            },
        ) => {
            matches!(kind, 0 | 1 | 10)
                && buffer != 0
                && kind == k
                && buffer == b
                && stride == s
                && stride % 4 == 0
                && stride
                    >= match kind {
                        0 => 16,
                        1 => 20,
                        _ => 12,
                    }
                && at % 4 == 0
                && at.checked_add(u64::from(stride)) == Some(o)
                && o.checked_add(u64::from(s)).is_some()
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_shape_uses_all_axes_and_checked_products() {
        assert_eq!(extent([430, 180, 1], [8, 8, 1]), Some([3440, 1440]));
        assert_eq!(extent([430, 180, 1], [8, 8, 2]), None);
        assert_eq!(extent([430, 180, 2], [8, 8, 1]), None);
        assert_eq!(extent([430, 0, 1], [8, 8, 1]), None);
        assert_eq!(extent([430, 180, 1], [0, 8, 1]), None);
        assert_eq!(extent([u32::MAX, 180, 1], [8, 8, 1]), None);
    }

    #[test]
    fn image_shape_cannot_stand_in_for_resource_format_or_distinct_output() {
        let tex = |object| Texture { object, format: 10 };
        let a = Pass {
            list: 3,
            part: 2,
            grid: [3440, 1440],
            input: tex(1),
            output: tex(2),
        };
        let b = Pass {
            input: tex(2),
            output: tex(3),
            ..a
        };
        assert!(linked(a, b));
        for other in [
            Pass { list: 4, ..b },
            Pass { part: 9, ..b },
            Pass {
                grid: [3441, 1440],
                ..b
            },
            Pass { input: tex(4), ..b },
            Pass {
                output: tex(1),
                ..b
            },
            Pass {
                output: tex(2),
                ..b
            },
            Pass {
                input: Texture {
                    object: 2,
                    format: 28,
                },
                ..b
            },
        ] {
            assert!(!linked(a, other));
        }
    }

    #[test]
    fn indirect_requires_same_kind_buffer_and_exact_range() {
        use Route::*;
        let make = |kind, buffer, at, stride| Indirect {
            kind,
            buffer,
            at,
            stride,
        };
        let a = make(1, 10, 0, 20);
        assert!(adjacent(a, make(1, 10, 20, 20)));
        for b in [
            Draw,
            Indexed,
            Mesh,
            make(1, 10, 16, 20),
            make(1, 10, 40, 20),
            make(1, 11, 20, 20),
            make(0, 10, 20, 20),
            make(1, 10, 20, 24),
        ] {
            assert!(!adjacent(a, b));
        }
        for (k, width) in [(1, 16), (0, 12), (2, 12), (10, 13), (105, 12)] {
            assert!(!adjacent(
                make(k, 10, 0, width),
                make(k, 10, u64::from(width), width)
            ));
        }
        assert!(!adjacent(
            make(0, 10, u64::MAX - 15, 16),
            make(0, 10, 0, 16)
        ));
        assert!(!adjacent(
            make(0, 10, u64::MAX - 31, 16),
            make(0, 10, u64::MAX - 15, 16)
        ));
        assert!(adjacent(Mesh, Mesh));
        assert!(!adjacent(Draw, Indexed));
    }
}
