//! Unscored wall-clock observer for the two Batch paths. The host's existing
//! counter is deliberately unchanged. Never wait for the diagnostic buffer.
use smallvec::SmallVec;
use std::fmt;
use std::sync::atomic::{
    AtomicU64,
    Ordering::{AcqRel, Acquire, Relaxed, SeqCst},
};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

const CAP: usize = 64;
const FLAG: &str = "VODKA_TEST_BATCH_WALL";
const REQUIRED: [(&str, &str); 10] = [
    ("VODKA_TEST_FOLLOW_PRIMARY", "1"),
    ("LARP_NO_MODS", "1"),
    ("LARP_WINDOW_MEMORY", "0"),
    ("LARP_RT", "hardware"),
    ("LARP_RESOLUTION", "3440x1440"),
    ("LARP_EVIDENCE_TELEMETRY", "1"),
    ("LARP_LOG_FRAME_INTERVALS", "1"),
    ("LARP_THIN_TRACE_MS", "8"),
    ("LARP_HITCH_MS", "27"),
    ("LARP_LOG_HITCH_DETAIL", "1"),
];
const EXCLUDED: &[&str] = &[
    "LARP_CARD_TIMES",
    "LARP_CAPTURE",
    "LARP_CAPTURE_FRAMES",
    "LARP_CAPTURE_SCENE",
    "LARP_SHADER_PROFILES",
    "LARP_CARD_CLOCK",
    "LARP_RECORD",
    "LARP_GPU_TIMING",
    "LARP_SUBMIT_AHEAD",
    "LARP_ONE_QUEUE",
    "LARP_ASYNC_COMPUTE",
    "VODKA_SCOPED_BARRIERS",
];

fn other_trial(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    name.starts_with("VODKA_TEST_") && name != FLAG && name != "VODKA_TEST_FOLLOW_PRIMARY"
}

fn allowed(
    asked: Option<&str>,
    us: u64,
    host: bool,
    mixed: bool,
    get: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> bool {
    asked == Some("1")
        && us == 8_000
        && host
        && !mixed
        && REQUIRED
            .into_iter()
            .all(|(k, v)| get(k).is_some_and(|s| s == v))
        && EXCLUDED.iter().all(|k| get(k).is_none())
}

type Rows = SmallVec<[Row; CAP]>;
struct Sink {
    epoch: Instant,
    issued: AtomicU64,
    lost: AtomicU64,
    lost_id: AtomicU64,
    lost_end: AtomicU64,
    serial: AtomicU64,
    rows: Mutex<Rows>,
}
static SINK: OnceLock<Sink> = OnceLock::new();

pub(super) fn arm(us: u64) {
    let joint = crate::joint::auditing();
    let asked = std::env::var(FLAG).ok();
    if !joint && asked.is_none() {
        return;
    }
    let host = !cfg!(feature = "diagnostics")
        && !larp_tracy::ON
        && crate::vendor::selected()
        && crate::vendor::supports_band_trial()
        && !crate::gamedisplay::memory_enabled()
        && !crate::rrraw::configured()
        && !crate::rrraw::armed();
    let mixed = std::env::vars_os().any(|(k, _)| other_trial(&k.to_string_lossy()));
    if joint {
        if us != 8_000 || !host || asked.is_some() {
            return;
        }
    } else if !allowed(asked.as_deref(), us, host, mixed, |k| std::env::var_os(k)) {
        return;
    }
    let sink = Sink {
        epoch: Instant::now(),
        issued: AtomicU64::new(0),
        serial: AtomicU64::new(0),
        lost: AtomicU64::new(0),
        lost_id: AtomicU64::new(0),
        lost_end: AtomicU64::new(0),
        rows: Mutex::new(Rows::new()),
    };
    if SINK.set(sink).is_ok() {
        tracing::info!(cap = CAP, "batch wall v1 unscored observer active");
    }
}

#[derive(Clone, Copy)]
pub(super) struct Ticket {
    sink: &'static Sink,
    id: u64,
    tid: u32,
}
#[derive(Clone, Copy)]
pub(super) struct Closed {
    ticket: Ticket,
    end: Instant,
}

// Issue before the measured close starts. An abandoned batch leaves a hole
// in the ID sequence, so an incomplete stream cannot pass reconstruction.
pub(super) fn ticket() -> Option<Ticket> {
    SINK.get().map(|sink| Ticket {
        sink,
        id: sink.issued.fetch_add(1, SeqCst) + 1,
        tid: crate::host::thread_id(),
    })
}
impl Ticket {
    pub(super) fn id(self) -> u64 {
        self.id
    }

    pub(super) fn closed(self, end: Instant) -> Closed {
        Closed { ticket: self, end }
    }
}

#[derive(Default)]
pub(super) struct Parts {
    pub(super) inline_ns: u64,
    pub(super) sleep_ns: u64,
    pub(super) settle_ns: u64,
    pub(super) send: Option<(Instant, Instant)>,
}

#[derive(Clone, Copy)]
struct Row {
    id: u64,
    deferred: bool,
    close_tid: u32,
    finish_tid: u32,
    begin: u64,
    closed: u64,
    entered: u64,
    sent: Option<(u64, u64)>,
    end: u64,
    charged: u64,
    inline: u64,
    sleep: u64,
    settle: u64,
    legacy_us: u64,
}

#[derive(Debug, PartialEq, Eq)]
struct Account {
    gross: u64,
    net: u64,
    close: u64,
    gap: u64,
    other: u64,
}

impl Row {
    // Every interval is half open. A deferred batch's close and handoff gap
    // are earlier work and never belong to the calling thread's finish cost.
    fn account(&self) -> Option<Account> {
        let close = self.closed.checked_sub(self.begin)?;
        let gap = self.entered.checked_sub(self.closed)?;
        let finish = self.end.checked_sub(self.entered)?;
        let send = match self.sent {
            None => 0,
            Some((a, b)) if a >= self.entered && b <= self.end => b.checked_sub(a)?,
            _ => return None,
        };
        if self.charged < self.end
            || (!self.deferred && self.close_tid != self.finish_tid)
            || self.finish_tid == 0
            || self.close_tid == 0
            || self.id == 0
        {
            return None;
        }
        let gross = self.end
            - if self.deferred {
                self.entered
            } else {
                self.begin
            };
        if self.legacy_us != gross / 1000 - send / 1000 {
            return None;
        }
        let other = finish
            .checked_sub(send)?
            .checked_sub(self.inline)?
            .checked_sub(self.sleep)?
            .checked_sub(self.settle)?;
        Some(Account {
            gross,
            net: gross - send,
            close: if self.deferred { 0 } else { close },
            gap: if self.deferred { 0 } else { gap },
            other,
        })
    }
}

impl Sink {
    fn ns(&self, at: Instant) -> u64 {
        at.saturating_duration_since(self.epoch).as_nanos() as u64
    }
    fn push(&self, row: Row) {
        let valid = row.account().is_some();
        if valid
            && let Ok(mut rows) = self.rows.try_lock()
            && rows.len() < CAP
        {
            rows.push(row);
        } else {
            // A completed lost row can only affect windows through its charge.
            // Invalid timestamps poison the rest of the capture instead.
            self.lost_id.fetch_max(row.id, Relaxed);
            self.lost_end
                .fetch_max(if valid { row.charged } else { u64::MAX }, Relaxed);
            self.lost.fetch_add(1, AcqRel);
        }
    }
}

impl Closed {
    pub(super) fn id(self) -> u64 {
        self.ticket.id
    }

    #[inline(never)]
    pub(super) fn complete(
        self,
        deferred: bool,
        began: Instant,
        entered: Instant,
        end: Instant,
        charged: Instant,
        legacy_us: u64,
        parts: Parts,
    ) {
        let Ticket { sink, id, tid } = self.ticket;
        sink.push(Row {
            id,
            deferred,
            close_tid: tid,
            finish_tid: crate::host::thread_id(),
            begin: sink.ns(began),
            closed: sink.ns(self.end),
            entered: sink.ns(entered),
            sent: parts.send.map(|(a, b)| (sink.ns(a), sink.ns(b))),
            end: sink.ns(end),
            charged: sink.ns(charged),
            inline: parts.inline_ns,
            sleep: parts.sleep_ns,
            settle: parts.settle_ns,
            legacy_us,
        });
    }
}

// The host passes its actual presentation boundary separately from the two
// brackets around the existing array of atomic counter swaps.
pub(crate) struct Frame {
    sink: &'static Sink,
    before: Instant,
    after: Instant,
    issued: u64,
    serial: u64,
}
pub(crate) fn before_swap() -> Option<Instant> {
    SINK.get().map(|_| Instant::now())
}
pub(crate) fn after_swap(before: Instant) -> Option<Frame> {
    let after = Instant::now();
    let sink = SINK.get()?;
    Some(Frame {
        sink,
        before,
        after,
        issued: sink.issued.load(SeqCst),
        serial: sink.serial.fetch_add(1, Relaxed) + 1,
    })
}
impl Frame {
    #[inline(never)]
    pub(crate) fn emit(self, presented: Instant, thin_us: u64) {
        let s = self.sink;
        // Never log while holding even the diagnostic lock. A busy flush leaves
        // the buffer intact. Rows can arrive in any frame after their charge.
        let (rows, busy) = match s.rows.try_lock() {
            Ok(mut buf) => (std::mem::take(&mut *buf), false),
            Err(_) => (Rows::new(), true),
        };
        let lost = s.lost.load(Acquire);
        tracing::info!(
            serial = self.serial, tid = crate::host::thread_id(), present_ns = s.ns(presented),
            pre_ns = s.ns(self.before), post_ns = s.ns(self.after), thin_us,
            issued = self.issued, lost, lost_id = s.lost_id.load(Relaxed),
            lost_end_ns = s.lost_end.load(Relaxed), busy,
            count = rows.len(), spans = %Encoded(&rows), "batch wall v1 frame"
        );
    }
}

struct Encoded<'a>(&'a [Row]);
impl fmt::Display for Encoded<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[")?;
        for r in self.0 {
            let (a, b) = r.sent.unwrap_or((0, 0));
            write!(
                f,
                "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{};",
                r.id,
                u8::from(r.deferred),
                r.close_tid,
                r.finish_tid,
                r.begin,
                r.closed,
                r.entered,
                a,
                b,
                r.end,
                r.charged,
                r.inline,
                r.sleep,
                r.settle,
                r.legacy_us
            )?;
        }
        f.write_str("]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn fixture() -> Row {
        Row {
            id: 1,
            deferred: true,
            close_tid: 23,
            finish_tid: 47,
            begin: 0,
            closed: 12_000_000,
            entered: 40_000_000,
            sent: Some((41_000_000, 44_000_000)),
            end: 55_000_000,
            charged: 55_000_120,
            inline: 0,
            sleep: 8_000_000,
            settle: 1_000_000,
            legacy_us: 12_000,
        }
    }

    #[test]
    fn batch_wall_rejects_ambiguous_profile_combinations() {
        let good = |k: &str| {
            REQUIRED
                .into_iter()
                .find(|&(name, _)| name == k)
                .map(|(_, v)| OsString::from(v))
        };
        assert!(allowed(Some("1"), 8_000, true, false, good));
        for raw in [None, Some(""), Some("yes"), Some("1 ")] {
            assert!(!allowed(raw, 8_000, true, false, good));
        }
        assert!(!allowed(Some("1"), 0, true, false, good));
        assert!(!allowed(Some("1"), 8_000, false, false, good));
        assert!(!allowed(Some("1"), 8_000, true, true, good));
        for (missing, _) in REQUIRED {
            assert!(!allowed(Some("1"), 8_000, true, false, |k| {
                if k == missing { None } else { good(k) }
            }));
        }
        for &extra in EXCLUDED {
            assert!(!allowed(Some("1"), 8_000, true, false, |k| if k == extra {
                Some(OsString::from("0"))
            } else {
                good(k)
            }));
        }
        assert!(!other_trial(FLAG));
        assert!(!other_trial("vodka_test_follow_primary"));
        for key in [
            "VODKA_TEST_THIN_CLOCK",
            "Vodka_Test_Upload_Search",
            "VODKA_TEST_ROOT_ROWS",
        ] {
            assert!(other_trial(key));
        }
    }

    #[test]
    fn batch_wall_deferred_setup_and_send_have_distinct_ownership() {
        let r = fixture();
        assert_eq!(
            r.account(),
            Some(Account {
                gross: 15_000_000,
                net: 12_000_000,
                close: 0,
                gap: 0,
                other: 3_000_000,
            })
        );
        let inline = Row {
            deferred: false,
            close_tid: 47,
            inline: 1_000_000,
            legacy_us: 52_000,
            ..r
        };
        let a = inline.account().unwrap();
        assert_eq!(
            (a.close, a.gap, a.other),
            (12_000_000, 28_000_000, 2_000_000)
        );
        assert_eq!(
            a.net,
            a.close + a.gap + inline.inline + inline.sleep + inline.settle + a.other
        );
        let no_send = Row {
            sent: None,
            legacy_us: 15_000,
            ..r
        };
        assert_eq!(no_send.account().unwrap().other, 6_000_000);
        let preempted = Row {
            deferred: true,
            close_tid: 47,
            ..r
        };
        assert_eq!(preempted.account(), r.account());
    }

    #[test]
    fn batch_wall_rejects_reversal_and_preserves_independent_rounding() {
        let r = fixture();
        let fractional = Row {
            sent: Some((41_000_000, 44_000_900)),
            ..r
        };
        assert_eq!(fractional.legacy_us, 12_000);
        assert_eq!(fractional.account().unwrap().net, 11_999_100);
        for row in [
            Row {
                begin: r.closed + 1,
                ..r
            },
            Row {
                closed: r.entered + 1,
                ..r
            },
            Row {
                entered: r.end + 1,
                ..r
            },
            Row {
                charged: r.end - 1,
                ..r
            },
            Row {
                sent: Some((r.entered - 1, r.entered)),
                ..r
            },
            Row {
                sent: Some((r.end, r.end + 1)),
                ..r
            },
            Row {
                sent: Some((r.end, r.entered)),
                ..r
            },
            Row {
                inline: 3_000_001,
                ..r
            },
            Row {
                legacy_us: 12_001,
                ..r
            },
            Row { close_tid: 0, ..r },
            Row {
                deferred: false,
                legacy_us: 52_000,
                ..r
            },
        ] {
            assert_eq!(row.account(), None);
        }
    }

    #[test]
    fn batch_wall_encoding_has_no_pointer_or_opaque_time() {
        let r = fixture();
        assert_eq!(
            Encoded(&[r]).to_string(),
            "[1,1,23,47,0,12000000,40000000,41000000,44000000,55000000,55000120,0,8000000,1000000,12000;]"
        );
        assert_eq!(Encoded(&[]).to_string(), "[]");
    }
}
