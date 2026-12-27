//! GateWatch8. Observe only the existing two waits on the original blocking
//! flip. A FINISHED publication is a CPU acknowledgement of completed work.
//! These samples make no assertion about GPU idleness or a missing publish.
use super::{Gate, GateStats, Plan, Split};
use std::time::{Duration, Instant};

type Watermark = (u64, u64);
pub(super) type Edges = (Watermark, Watermark);
type Wait = (Duration, Duration);
type Sample = [u64; 16];
const MAX_ROWS: usize = 8192;
const CHUNK: usize = 12;

#[derive(Default)]
pub(in crate::frame) struct Witness {
    decision: [u64; 3],
    before: Option<Watermark>,
    after: Option<Watermark>,
    wait: Wait,
    coarse: [u64; 3],
    copy: u64,
    earlier: bool,
}

impl Split {
    pub(in crate::frame) fn observe_flip(
        &self,
        sample: Option<&crate::frame::framepace::Pacer>,
        now: Instant,
        title_us: u32,
        plan: &Plan,
    ) -> Witness {
        let decision = sample.map_or([0; 3], |p| {
            p.gate_reason(now, title_us, self.deadline, plan.planned, plan.extra, !self.reserve.is_zero())
        });
        Witness { decision, ..Witness::default() }
    }
}

impl Witness {
    pub(in crate::frame) fn before_flip(&mut self) {
        self.before = Some(crate::host::submissions());
    }

    pub(in crate::frame) fn after_flip(&mut self, wait: Wait) {
        self.after = Some(crate::host::submissions());
        self.wait = wait;
    }
}

impl Gate {
    pub(in crate::frame) fn observe_release(mut self, witness: Option<Witness>, flip: &Plan) -> Self {
        // Split::released has just assigned each stage its own adaptive
        // portion. Keep the same partition as report_cap_wait, including
        // the unusual case of a late first stage with zero adaptive share.
        self.watch = witness.map(|mut w| {
            let edges = w.before.zip(w.after);
            w.coarse = stage(flip, w.wait, edges, None, false);
            w
        });
        self
    }

    pub(crate) fn observe_copy(mut self, copy: u64, air: u64) -> Self {
        if let Some(w) = &mut self.watch {
            w.copy = copy;
            w.earlier = air != 0;
        }
        self
    }
}

fn micros(d: Duration) -> u64 {
    d.as_micros().min(u128::from(u64::MAX)) as u64
}

// 1 published before, 2 first observed by end, 3 still unconfirmed,
// 4 absent or inconsistent identity. On the coarse edge track the last
// submission already published at the first sample. On the final edge
// insist on this precise copy, even if a later submission has started.
fn progress(edges: Option<Edges>, copy: Option<u64>, earlier: bool) -> u64 {
    let Some(((a, b), (c, d))) = edges else { return 4 };
    let target = copy.unwrap_or(a);
    if target == 0 || target > a || b > a || d > c || c < a || d < b {
        return 4;
    }
    let state = if b >= target { 1 } else if d >= target { 2 } else { 3 };
    state | (u64::from(c > a) << 3) | (u64::from(a > target) << 4) | (u64::from(earlier) << 5)
}

fn stage(plan: &Plan, (blocked, late): Wait, edges: Option<Edges>, copy: Option<u64>, earlier: bool) -> [u64; 3] {
    let (_, measured) = plan.wait_parts_us(blocked, late);
    // Only measured pre-deadline time within the assigned extension.
    // Do duration arithmetic before truncation. Oversleep is never room.
    let net = micros(blocked.saturating_sub(late).min(plan.extra)).min(measured);
    let progress = if net == 0 { 0 } else { progress(edges, copy, earlier) };
    [measured, net, progress]
}

#[derive(Default)]
pub(super) struct Rows {
    pending: Option<(Instant, Sample)>,
    rows: Vec<Sample>,
    overflow: bool,
}

impl Rows {
    pub(super) fn arrived(
        &mut self,
        gate: &Gate,
        ready: Instant,
        entry: Instant,
        status: u64,
        wait: Wait,
        edges: Option<Edges>,
    ) {
        let Some(w) = &gate.watch else { return };
        let mut row = [0; 16];
        row[4] = status;
        row[5..8].copy_from_slice(&w.decision);
        row[8..11].copy_from_slice(&w.coarse);
        row[11..14].copy_from_slice(&stage(&gate.plan, wait, edges, Some(w.copy), w.earlier));
        row[14] = micros(ready.saturating_duration_since(gate.released));
        row[15] = micros(entry.saturating_duration_since(gate.deadline));
        if self.pending.replace((entry, row)).is_some() {
            self.overflow = true;
        }
    }

    fn frame(&mut self, previous: Option<Instant>, now: Instant, meter: [u64; 3]) {
        // The first present has no interval. Consume its evidence regardless.
        let pending = self.pending.take();
        let Some(prev) = previous else { return };
        if self.rows.len() >= MAX_ROWS {
            self.overflow = true;
            return;
        }
        let mut row = match pending {
            Some((entry, row)) if entry == now => row,
            None => [0; 16],
            _ => {
                self.overflow = true;
                [0; 16]
            }
        };
        row[0] = micros(now.saturating_duration_since(prev)).min(u64::from(u32::MAX));
        row[1..4].copy_from_slice(&meter);
        self.rows.push(row);
    }

    fn report(&mut self, end_us: u128, count: usize) {
        if self.overflow || self.rows.len() != count {
            tracing::warn!("gate witness v1 invalid end_us={end_us} count={count}");
        } else {
            for (part, samples) in self.rows.chunks(CHUNK).enumerate() {
                tracing::info!(
                    "gate witness v1 end_us={end_us} count={count} offset={} samples={samples:?}",
                    part * CHUNK,
                );
            }
        }
        self.rows.clear();
        self.overflow = false;
    }
}

impl GateStats {
    pub(crate) fn watch_frame(&mut self, previous: Option<Instant>, now: Instant, meter: [u64; 3]) {
        if crate::joint::gate_watch() {
            self.watch.frame(previous, now, meter);
        }
    }

    pub(crate) fn watch_report(&mut self, end_us: u128, count: usize) {
        if crate::joint::gate_watch() {
            self.watch.report(end_us, count);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::S_OK;

    fn us(v: u64) -> Duration { Duration::from_micros(v) }

    fn plan(planned: u64, extra: u64) -> Plan {
        Plan { tick: 7, hr: S_OK, poll: false, target: us(planned), planned: us(planned), extra: us(extra) }
    }

    #[test]
    fn gate_watch_copy_identity_delayed_publish_and_newer_work() {
        assert_eq!(progress(Some(((8, 8), (8, 8))), Some(8), false), 1);
        assert_eq!(progress(Some(((8, 6), (8, 8))), Some(8), false), 2);
        assert_eq!(progress(Some(((8, 6), (8, 7))), Some(8), false), 3);
        assert_eq!(progress(Some(((8, 7), (10, 9))), Some(7), true), 1 | 8 | 16 | 32);
        assert_eq!(progress(Some(((8, 7), (10, 9))), None, false), 2 | 8);
        for pair in [((8, 6), (7, 6)), ((8, 6), (8, 5)), ((8, 9), (9, 9)), ((8, 6), (8, 10))] {
            assert_eq!(progress(Some(pair), Some(8), false), 4);
        }
        for copy in [0, 9] {
            assert_eq!(progress(Some(((8, 8), (9, 9))), Some(copy), false), 4);
        }
        assert_eq!(progress(None, Some(1), false), 4);
    }

    #[test]
    fn gate_watch_preserves_native_credit_and_excludes_late_time() {
        let edges = Some(((9, 9), (9, 9)));
        assert_eq!(stage(&plan(500, 0), (us(600), us(100)), edges, None, false), [0, 0, 0]);
        assert_eq!(stage(&plan(500, 250), (us(600), us(100)), edges, None, false), [350, 250, 1]);
        assert_eq!(stage(&plan(500, 500), (us(200), us(80)), edges, Some(9), false), [200, 120, 1]);
        assert_eq!(stage(&plan(500, 500), (us(100), us(150)), edges, Some(9), false), [100, 0, 0]);
    }

    #[test]
    fn gate_watch_partitions_once_keeps_release_order_and_preserves_missing_rows() {
        let t = Instant::now();
        let mut p = plan(2000, 2000);
        let split = Split::new(t, &p, Some(us(800))).unwrap();
        let mut watch = split.observe_flip(None, t, 8333, &p);
        watch.decision = [1024, 24000, 0];
        watch.before = Some((17, 14));
        watch.after = Some((17, 17));
        watch.wait = (us(1250), us(50));
        let gate = split.released(2, &mut p).observe_release(Some(watch), &p).observe_copy(18, 0);
        assert_eq!((p.extra, gate.plan.extra, gate.deadline, gate.released), (us(1200), us(800), t + us(2000), t + us(1200)));
        let mut rows = Rows::default();
        rows.frame(None, t, [0; 3]);
        let entry = t + us(2020);
        let ready = t + us(1500);
        rows.arrived(&gate, ready, entry, 3, (us(520), us(20)), Some(((18, 18), (18, 18))));
        rows.frame(Some(t), entry, [1770, 77, 43]);
        rows.frame(Some(entry), entry + us(23456), [42, 31, 0]);
        assert_eq!(rows.rows[0], [2020,1770,77,43,3,1024,24000,0,1250,1200,2,520,500,1,300,20]);
        assert_eq!(rows.rows[1], [23456,42,31,0,0,0,0,0,0,0,0,0,0,0,0,0]);
        assert!(!rows.overflow);
        rows.arrived(&gate, ready, entry, 2, (us(0), us(0)), None);
        rows.frame(Some(t), entry + us(1), [0; 3]);
        assert!(rows.overflow);
    }

    #[test]
    fn gate_watch_no_false_first_interval_or_silent_overflow() {
        let t = Instant::now();
        let mut rows = Rows { pending: Some((t, [5; 16])), ..Default::default() };
        rows.frame(None, t, [0; 3]);
        assert!(rows.pending.is_none() && rows.rows.is_empty());
        rows.rows.resize(MAX_ROWS, [0; 16]);
        rows.frame(Some(t), t + us(1), [0; 3]);
        assert_eq!(rows.rows.len(), MAX_ROWS);
        assert!(rows.overflow);
    }
}
