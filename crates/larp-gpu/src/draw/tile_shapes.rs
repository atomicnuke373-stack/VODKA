//! Unscored recording-side dimensions only. No alternate dispatch or shader.
//! A spatial shape cannot establish alias freedom or group independence.
use crate::pipeline::host::Stage;
use larp_shader::{HwStage, emit};
use std::sync::{Mutex, OnceLock};

const SWITCH: &str = "VODKA_TEST_TILE_SHAPES";
const REQUIRED: [(&str, &str); 7] = [
    ("VODKA_TEST_FOLLOW_PRIMARY", "1"),
    ("LARP_NO_MODS", "1"),
    ("LARP_EVIDENCE_TELEMETRY", "1"),
    ("LARP_INFLATE_STATS", "1"),
    ("LARP_RT", "hardware"),
    ("LARP_RESOLUTION", "3440x1440"),
    ("LARP_WINDOW_MEMORY", "0"),
];
const EXCLUDE: &[&str] = &[
    "LARP_CARD_TIMES",
    "LARP_LOG_FRAME_INTERVALS",
    "LARP_GPU_TIMING",
    "LARP_HITCH_MS",
    "LARP_LOG_HITCH_DETAIL",
    "LARP_THIN_TRACE_MS",
    "LARP_CAPTURE",
    "LARP_CAPTURE_SCENE",
    "LARP_CAPTURE_FRAMES",
    "LARP_RECORD",
    "LARP_SHADER_PROFILES",
    "LARP_CARD_CLOCK",
    "LARP_SUBMIT_AHEAD",
    "LARP_ONE_QUEUE",
    "LARP_ASYNC_COMPUTE",
    "VODKA_SCOPED_BARRIERS",
    "LARP_INLINE_COMPUTE_V2",
    "LARP_INLINE_COMPUTE",
    "LARP_INLINE_GRAPHICS_BIND",
    "LARP_REFLEX_OVERLAP",
    "LARP_BARRIER_MERGE",
    "LARP_GPU_CLOCK",
    "LARP_ALIAS_OWN",
];
fn unrelated(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    name.starts_with("VODKA_TEST_") && name != SWITCH && name != "VODKA_TEST_FOLLOW_PRIMARY"
}
fn accept(value: impl Fn(&str) -> Option<std::ffi::OsString>, mixed: bool, host: bool) -> bool {
    host && !mixed
        && value(SWITCH).is_some_and(|v| v == "observe")
        && REQUIRED
            .iter()
            .all(|&(k, v)| value(k).is_some_and(|x| x == v))
        && EXCLUDE.iter().all(|k| value(k).is_none())
}
static ACTIVE: OnceLock<bool> = OnceLock::new();
fn enabled() -> bool {
    if cfg!(feature = "native-profile") {
        return false;
    }
    *ACTIVE.get_or_init(|| {
        let joint = crate::joint::auditing();
        if !joint && std::env::var_os(SWITCH).is_none() {
            return false;
        }
        let mixed = std::env::vars_os().any(|(k, _)| unrelated(&k.to_string_lossy()));
        let host = !cfg!(feature = "diagnostics")
            && !larp_tracy::ON
            && !crate::cardzones::times()
            && crate::vendor::selected()
            && crate::vendor::supports_band_trial()
            && emit::supports_mesh_timing()
            && crate::vendor::policy().compute_run_limit == 0
            && !crate::gamedisplay::memory_enabled()
            && !crate::rrraw::configured()
            && !crate::rrraw::armed();
        (joint && host) || accept(|k| std::env::var_os(k), mixed, host)
    })
}

struct Pin {
    key: &'static str,
    code: &'static str,
    xy: bool,
}
// Exact control column of the private V22 table. Only the DXBC checksum is skipped.
const PINS: [Pin; 4] = [
    Pin {
        key: "4e65e4280be47b4b",
        code: "12e9f3a7f3949f4e2f96a356061bed585b7245cd9d621912407120753dc11bd3",
        xy: true,
    },
    Pin {
        key: "68029c67dca01425",
        code: "74dcc33f41f62a9b2f5b2b04956cb3d09239b54a614137f647ba06c5bee2f6f6",
        xy: true,
    },
    Pin {
        key: "982f3cccd5c04294",
        code: "237ffe5096574649f6588ac353e1e0e6623f062ddcfc6a7fb061d407b5de6f82",
        xy: false,
    },
    Pin {
        key: "63381c3250b287fa",
        code: "94b1ed009a8350c1a64f65f27b2c9b9fad3185203a3b2e3169cd9613d9bfa4d6",
        xy: false,
    },
];
fn digest(bytes: &[u8]) -> Option<blake3::Hash> {
    if bytes.len() < 32
        || &bytes[..4] != b"DXBC"
        || u32::from_le_bytes(bytes[24..28].try_into().ok()?) as usize != bytes.len()
    {
        return None;
    }
    let mut h = blake3::Hasher::new();
    h.update(&bytes[..4]).update(&bytes[20..]);
    Some(h.finalize())
}
#[derive(Clone, Copy)]
pub(crate) struct Tag {
    slot: u8,
    exact: bool,
}

pub(crate) fn plan(stages: &[Stage], code: &[u8], input: &[u8], ordinary: bool) -> Option<Tag> {
    if !enabled() {
        return None;
    }
    let [s] = stages else { return None };
    let slot = PINS.iter().position(|p| p.key == s.shader.hash.as_str())?;
    let p = &PINS[slot];
    let exact = ordinary
        && s.shader.stage == "compute"
        && !s.quad
        && !s.lean
        && !s.fallback
        && s.plan.inline.is_none()
        && !s.plan.needs_inline_v2
        && !input.is_empty()
        && u64::from_str_radix(p.key, 16).ok() == Some(emit::key::program_id(input))
        && s.translated().host.stage == HwStage::Cs
        && !s.translated().replaced
        && digest(code).is_some_and(|h| h.to_hex().as_str() == p.code);
    // Make a recognized but mismatched program visible without using its shape.
    Some(Tag {
        slot: slot as u8,
        exact,
    })
}

#[derive(Clone, Copy)]
pub(crate) enum Event {
    BindFailed,
    IndirectAttempt,
    Direct {
        groups: [u32; 3],
        threads: bool,
        base: bool,
        clamped: bool,
        ordinary: bool,
    },
}

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
struct Shape {
    groups: [u32; 3],
    base: bool,
}
impl Shape {
    fn role(self, xy: bool) -> &'static str {
        let [x, y, z] = self.groups;
        if !xy {
            "control_x"
        } else if x == 0 || y == 0 || z == 0 {
            "empty"
        } else if self.base {
            "group_base"
        } else if z != 1 {
            "volume"
        } else if x == 1 || y == 1 {
            "line"
        } else if x < 16 || y < 4 {
            "small"
        } else {
            "shape_only"
        }
    }
}
#[derive(Clone, Copy, Default)]
struct Row {
    shape: Shape,
    calls: [u64; 2],
}
const ROW_LIMIT: usize = 16;
#[derive(Clone, Copy)]
struct Book {
    rows: [Row; ROW_LIMIT],
    len: usize,
    seen: u64,
    bad_code: u64,
    bad_host: u64,
    failed: u64,
    indirect: u64,
    clamp: u64,
    split: u64,
    invalid: bool,
}
impl Book {
    const fn new() -> Self {
        const EMPTY: Row = Row {
            shape: Shape {
                groups: [0; 3],
                base: false,
            },
            calls: [0; 2],
        };
        Self {
            rows: [EMPTY; ROW_LIMIT],
            len: 0,
            seen: 0,
            bad_code: 0,
            bad_host: 0,
            failed: 0,
            indirect: 0,
            clamp: 0,
            split: 0,
            invalid: false,
        }
    }
    fn add(&mut self, exact: bool, event: Event) {
        if self.invalid {
            return;
        }
        let Some(seen) = self.seen.checked_add(1) else {
            self.invalid = true;
            return;
        };
        self.seen = seen;
        // All category counters are bounded by the checked total above.
        if !exact {
            self.bad_code += 1;
            return;
        }
        let (groups, threads, base) = match event {
            Event::IndirectAttempt => {
                self.indirect += 1;
                return;
            }
            Event::BindFailed => {
                self.failed += 1;
                return;
            }
            Event::Direct {
                ordinary: false, ..
            } => {
                self.bad_host += 1;
                return;
            }
            Event::Direct { clamped: true, .. } => {
                self.clamp += 1;
                return;
            }
            Event::Direct {
                groups,
                threads,
                base,
                ..
            } => (groups, threads, base),
        };
        if groups.iter().any(|&x| x > crate::indirect::PART) {
            if base
                && groups[0] > crate::indirect::PART
                && groups[1] <= crate::indirect::PART
                && groups[2] <= crate::indirect::PART
            {
                self.split += 1;
            } else {
                self.invalid = true;
            }
            return;
        }
        let shape = Shape { groups, base };
        let i = match self.rows[..self.len].iter().position(|r| r.shape == shape) {
            Some(i) => i,
            None if self.len == ROW_LIMIT => {
                self.invalid = true;
                return;
            }
            None => {
                let i = self.len;
                self.rows[i].shape = shape;
                self.len += 1;
                i
            }
        };
        self.rows[i].calls[usize::from(threads)] += 1;
    }
    fn encoded(&self, xy: bool) -> String {
        use std::fmt::Write;
        let mut data = String::new();
        for (i, r) in self.rows[..self.len].iter().enumerate() {
            let Shape {
                groups: [x, y, z],
                base,
            } = r.shape;
            let [direct, threads] = r.calls;
            if i != 0 {
                data.push(';');
            }
            let _ = write!(
                data,
                "{x}/{y}/{z}/{}/{}/{direct}/{threads}",
                u8::from(base),
                r.shape.role(xy)
            );
        }
        data
    }
}
struct Ledger {
    serial: u64,
    books: [Book; PINS.len()],
}
static LEDGER: Mutex<Ledger> = Mutex::new(Ledger {
    serial: 0,
    books: [Book::new(); PINS.len()],
});
impl Tag {
    // Pure counter update. Never inspect resources, query another service,
    // allocate, log or call into the renderer with this mutex held.
    pub(crate) fn note(self, event: Event) {
        if let Ok(mut ledger) = LEDGER.lock() {
            ledger.books[usize::from(self.slot)].add(self.exact, event);
        }
    }
}
fn snapshot() -> Option<(u64, [Book; PINS.len()])> {
    let mut ledger = LEDGER.lock().ok()?;
    if ledger.books.iter().any(|b| b.invalid) {
        return None;
    }
    ledger.serial = ledger.serial.checked_add(1)?;
    Some((ledger.serial, ledger.books))
}
pub(crate) fn report() {
    if ACTIVE.get() != Some(&true) {
        return;
    }
    let Some((serial, books)) = snapshot() else {
        tracing::warn!("tile27 invalid census");
        return;
    };
    for (p, b) in PINS.iter().zip(books) {
        tracing::info!(
            "tile27 v1 seq={} program={} seen={} bad_code={} bad_host={} failed={} indirect={} clamp={} split={} rows=[{}]",
            serial,
            p.key,
            b.seen,
            b.bad_code,
            b.bad_host,
            b.failed,
            b.indirect,
            b.clamp,
            b.split,
            b.encoded(p.xy)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn direct(groups: [u32; 3], threads: bool, base: bool) -> Event {
        Event::Direct {
            groups,
            threads,
            base,
            clamped: false,
            ordinary: true,
        }
    }

    #[test]
    fn tile27_observation_requires_a_clean_untimed_probe() {
        let mut opts = BTreeMap::from(REQUIRED);
        let on = |opts: &BTreeMap<&str, &str>, mixed, host| {
            accept(
                |k| opts.get(k).map(|v| std::ffi::OsString::from(*v)),
                mixed,
                host,
            )
        };
        assert!(!on(&opts, false, true));
        for mode in ["1", "enable", "Observe", "observe ", "0"] {
            opts.insert(SWITCH, mode);
            assert!(!on(&opts, false, true));
        }
        opts.insert(SWITCH, "observe");
        assert!(on(&opts, false, true));
        assert!(!on(&opts, true, true));
        assert!(!on(&opts, false, false));
        for (key, _) in REQUIRED {
            let mut bad = opts.clone();
            bad.remove(key);
            assert!(!on(&bad, false, true));
        }
        for &key in EXCLUDE {
            let mut bad = opts.clone();
            bad.insert(key, "0");
            assert!(!on(&bad, false, true));
        }
        assert!(!unrelated(SWITCH));
        assert!(!unrelated("vodka_test_follow_primary"));
        for key in [
            "vodka_test_root_rows",
            "VODKA_TEST_THIN_CLOCK",
            "VODKA_TEST_UPLOAD_SEARCH",
            "VODKA_TEST_UNKNOWN",
        ] {
            assert!(unrelated(key));
        }
    }

    #[test]
    fn tile27_rejects_damaged_control_and_pins_the_entire_code_except_dxbc_checksum() {
        let mut b = [0u8; 64];
        b[..4].copy_from_slice(b"DXBC");
        b[24..28].copy_from_slice(&64u32.to_le_bytes());
        let before = digest(&b).unwrap();
        for i in 0..b.len() {
            b[i] ^= 1;
            assert_eq!(digest(&b) == Some(before), (4..20).contains(&i));
            b[i] ^= 1;
        }
        assert!(digest(&b[..31]).is_none());
        assert!(digest(&b[..63]).is_none());
        assert_eq!(PINS.iter().filter(|p| p.xy).count(), 2);
    }

    #[test]
    fn tile27_never_reconstructs_grid_from_equal_products_or_local_size() {
        let mut b = Book::new();
        for t in [false, true] {
            b.add(true, direct([16, 4, 1], t, false));
        }
        b.add(true, direct([64, 1, 1], false, false));
        b.add(true, direct([8, 8, 1], false, false));
        b.add(true, direct([16, 4, 1], false, true));
        b.add(true, direct([4, 8, 2], true, false));
        b.add(true, direct([0, 4, 1], true, false));
        assert_eq!(b.seen, 7);
        assert_eq!(b.len, 6);
        assert_eq!(
            b.encoded(true),
            concat!(
                "16/4/1/0/shape_only/1/1;64/1/1/0/line/1/0;8/8/1/0/small/1/0;",
                "16/4/1/1/group_base/1/0;4/8/2/0/volume/0/1;0/4/1/0/empty/0/1"
            )
        );
        assert_eq!(b.encoded(false).matches("/control_x/").count(), 6);
        assert!(!b.encoded(false).contains("shape_only"));
    }

    #[test]
    fn tile27_refuses_indirect_unknown_clamped_split_failed_and_changed() {
        let mut b = Book::new();
        b.add(true, Event::IndirectAttempt);
        b.add(true, Event::BindFailed);
        b.add(false, direct([16, 4, 1], false, false));
        b.add(
            true,
            Event::Direct {
                groups: [16, 4, 1],
                threads: false,
                base: false,
                clamped: true,
                ordinary: true,
            },
        );
        b.add(
            true,
            Event::Direct {
                groups: [16, 4, 1],
                threads: false,
                base: false,
                clamped: false,
                ordinary: false,
            },
        );
        b.add(true, direct([crate::indirect::PART + 1, 4, 1], false, true));
        assert_eq!(
            (
                b.seen, b.bad_code, b.bad_host, b.failed, b.indirect, b.clamp, b.split
            ),
            (6, 1, 1, 1, 1, 1, 1)
        );
        assert!(!b.invalid && b.encoded(true).is_empty());
        b.add(true, direct([1, crate::indirect::PART + 1, 1], false, true));
        assert!(b.invalid);
    }

    #[test]
    fn tile27_counter_exhaustion_invalidates_the_ledger() {
        let mut b = Book::new();
        for i in 0..ROW_LIMIT {
            b.add(true, direct([16 + i as u32, 4, 1], false, false));
        }
        b.add(true, direct([16, 4, 1], true, false));
        assert!(!b.invalid);
        b.add(true, direct([65200, 4, 1], false, false));
        assert!(b.invalid);
        let mut maxed = Book::new();
        maxed.seen = u64::MAX;
        maxed.add(true, Event::IndirectAttempt);
        assert!(maxed.invalid);
    }
}
