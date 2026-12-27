//! Private joint measurement only. Called with the detached report, never
//! from recording, list landing or the queue lock. The existing seven-arm
//! rows are the only source of per-arm numbers. Do not print them twice.
use super::{Sum, trial_plan};
use crate::pipeline::host::variant_replay::selection::parse_arm;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::atomic::{AtomicU64, Ordering};

const MAX: usize = 2048;
const PAGE: usize = 24;

#[derive(Default)]
pub(super) struct Window {
    queues: [Option<Queue>; 2],
    pub(super) dropped: Option<u64>,
    pub(super) missed: u64,
}

#[derive(Default)]
pub(super) struct Queue {
    hz: u64,
    total: Option<u64>,
    all: Sum,
    arms: Sum,
    labels: u64,
    invalid: bool,
    omitted: u64,
    rows: BTreeMap<(char, u64), Sum>,
}

fn merge(out: &mut Sum, s: Sum) -> bool {
    let Some(ticks) = out.ticks.checked_add(s.ticks) else { return false };
    let Some(n) = out.stretches.checked_add(s.stretches) else { return false };
    out.ticks = ticks;
    out.stretches = n;
    out.longest = out.longest.max(s.longest);
    s.stretches > 0 && s.longest <= s.ticks && s.ticks <= s.longest.saturating_mul(s.stretches)
}

// Only ever send a numeric program identity. A missing stage or an
// unrecognised label has its own explicit anonymous cohort.
fn ordinary(name: &str, tracked: impl Fn(&str) -> bool) -> (char, u64) {
    if name == "dispatches" {
        return ('g', 0);
    }
    let (kind, id) = if let Some((_, id)) = name.strip_suffix(']').and_then(|n| n.rsplit_once("[compute ")) {
        ('n', id)
    } else if let Some(id) = name.strip_prefix("compute ") {
        ('b', id)
    } else {
        return ('u', 0);
    };
    if id.len() != 16 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
        return ('u', 0);
    }
    match u64::from_str_radix(id, 16) {
        Ok(k) if k != 0 => (if tracked(id) { kind.to_ascii_uppercase() } else { kind }, k),
        _ => ('u', 0),
    }
}

impl Queue {
    pub(super) fn add(&mut self, name: &str, s: Sum) {
        self.accept(name, s, trial_plan::tracked_program);
    }

    fn accept(&mut self, name: &str, s: Sum, tracked: impl Fn(&str) -> bool) {
        self.invalid |= !merge(&mut self.all, s);
        if let Some((key, _)) = parse_arm(name) {
            self.labels = self.labels.saturating_add(1);
            self.invalid |= !tracked(key) || !merge(&mut self.arms, s);
            return;
        }
        let key = ordinary(name, tracked);
        if self.rows.len() >= MAX && !self.rows.contains_key(&key) {
            self.omitted = self.omitted.saturating_add(1);
            return;
        }
        self.invalid |= !merge(self.rows.entry(key).or_default(), s);
    }

    pub(super) fn check(&mut self, total: u64) {
        self.invalid |= self.total.replace(total).is_some() || total != self.all.ticks;
    }

    fn valid(&self) -> bool {
        !self.invalid && self.omitted == 0 && self.hz > 0 && self.total == Some(self.all.ticks)
    }

    fn publish(&self, id: u64, q: usize, frames: u64) {
        let rows = self.rows.len();
        let pages = rows.div_ceil(PAGE);
        tracing::info!(
            target: "larp_gpu::dispatchroll",
            "map1 {id} {q} {frames} {} {}:{}:{} {}:{}:{}:{} {rows} {pages} {} {}",
            self.hz, self.total.unwrap_or(0), self.all.stretches, self.all.longest,
            self.labels, self.arms.ticks, self.arms.stretches, self.arms.longest,
            self.omitted, u8::from(self.valid())
        );
        let mut line = String::new();
        for (i, (&(kind, key), s)) in self.rows.iter().enumerate() {
            let _ = write!(line, " {kind}{key:016x}:{}:{}:{}", s.ticks, s.stretches, s.longest);
            if (i + 1) % PAGE == 0 || i + 1 == rows {
                tracing::info!(target: "larp_gpu::dispatchroll", "page1 {id} {q} {}{line}", i / PAGE + 1);
                line.clear();
            }
        }
    }
}

impl Window {
    pub(super) fn queue(&mut self, q: usize, hz: Option<u64>) -> &mut Queue {
        self.queues[q].insert(Queue { hz: hz.unwrap_or(0), ..Queue::default() })
    }

    pub(super) fn publish(self, frames: u64) {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut mask = 0u8;
        for (q, report) in self.queues.iter().enumerate() {
            if let Some(report) = report {
                mask |= 1 << q;
                report.publish(id, q, frames);
            }
        }
        tracing::info!(
            target: "larp_gpu::dispatchroll",
            "end1 {id} {frames} {mask} {} {}", self.dropped.unwrap_or(u64::MAX), self.missed
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(n: u64) -> Sum {
        Sum { ticks: n, stretches: 1, longest: n }
    }

    #[test]
    fn dispatchroll_partition_uses_the_original_work_bucket() {
        let mut w = Window::default();
        let q = w.queue(0, Some(1000));
        let mut work = super::super::QueueWork::default();
        for (name, n) in [
            ("compute 0123456789abcdef", 11),
            ("not exported [compute 0123456789abcdef]", 7),
            ("compute 0123456789abcdef trial 0", 13),
            ("compute 0123456789abcdef trial 4", 17),
            ("compute 0123456789abcdef trial 6", 0),
            ("compute 123456789abcdef0", 19),
            ("dispatches", 3),
            ("compute malformed", 5),
            ("layer: helper [compute 0123456789abcdef]", 101),
            ("draws: mesh 1 + named [compute 0123456789abcdef]", 103),
        ] {
            if work.add(name, n) {
                q.accept(name, sample(n), |id| id == "0123456789abcdef");
            }
        }
        q.check(work.compute);
        assert!(q.valid());
        assert_eq!((q.all.ticks, q.all.stretches, q.all.longest), (75, 8, 19));
        assert_eq!((q.labels, q.arms.ticks, q.arms.stretches), (3, 30, 3));
        assert_eq!(q.rows[&('B', 0x0123456789abcdef)].ticks, 11);
        assert_eq!(q.rows[&('N', 0x0123456789abcdef)].ticks, 7);
        assert_eq!(q.rows[&('b', 0x123456789abcdef0)].ticks, 19);
        assert_eq!(q.rows[&('g', 0)].ticks, 3);
        assert_eq!(q.rows[&('u', 0)].ticks, 5);
    }

    #[test]
    fn dispatchroll_refuses_inconsistent_or_incomplete_reports() {
        let mut w = Window::default();
        let q = w.queue(0, Some(1));
        for i in 1..=MAX + 1 {
            q.accept(&format!("compute {i:016x}"), sample(1), |_| false);
        }
        q.check((MAX + 1) as u64);
        assert_eq!((q.rows.len(), q.omitted), (MAX, 1));
        assert!(!q.valid());
        let q = w.queue(1, None);
        q.check(0);
        assert!(!q.valid());
        let q = w.queue(1, Some(1));
        q.accept("compute 0123456789abcdef trial 2", sample(1), |_| false);
        q.check(1);
        assert!(!q.valid());
        let q = w.queue(1, Some(1));
        q.accept("dispatches", sample(2), |_| false);
        q.check(3);
        assert!(!q.valid());
    }
}
