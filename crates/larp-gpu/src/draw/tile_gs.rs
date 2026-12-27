//! G44. Structural eligibility at creation, actual command counts at flight
//! completion. No GPU commands, timings, shader variants or raw argument reads.
use super::{HostList, HostPipeline, RECTANGLES, RectMode, State, This};
use crate::pipeline::host::Stage;
use std::sync::{Arc, Mutex, OnceLock};
use windows::core::Interface;

mod screen;
pub(crate) const SCREEN_LIMIT: usize = 16;

#[derive(Clone, Copy, Default)]
pub(crate) struct Profile(Option<Result<Family, Reject>>, u8);

impl Profile {
    pub(super) fn watches_screen(self) -> bool {
        self.1 != 0
    }

    pub(crate) fn with_screen(mut self, register: impl FnOnce() -> u8) -> Self {
        // A G44 NoGeometry result can still be a real zero-GS G53 route.
        if self.0.is_some() && crate::joint::auditing() {
            self.1 = register();
        }
        self
    }
}

#[derive(Clone, Copy)]
enum Family {
    Main60aa,
    Main48e7,
    Main1cd9,
    MainOther,
    Sibling1d7b,
    Sibling23f7,
    Sibling72c7,
}

#[derive(Clone, Copy)]
enum Reject {
    NoGeometry,
    Variant,
    Signature,
    Binding,
    Changed,
    Empty,
}

fn family(vertex: &str, pixel: &str) -> Option<Family> {
    Some(match vertex {
        "25ebc92075b62822" => match pixel {
            "60aa3af524b8e3d4" => Family::Main60aa,
            "48e74d16cbfa45e3" => Family::Main48e7,
            "1cd9bc634417a981" => Family::Main1cd9,
            _ => Family::MainOther,
        },
        "1d7b30217b395cd8" => Family::Sibling1d7b,
        "23f70fe3863757dc" => Family::Sibling23f7,
        "72c739b61097456d" => Family::Sibling72c7,
        _ => return None,
    })
}

pub(crate) fn profile(
    stages: &[Stage],
    dxils: &[Option<Arc<[u8]>>],
    gs: Option<&[u8]>,
    ordinary: impl FnOnce() -> bool,
) -> Profile {
    if !crate::joint::auditing() {
        return Profile::default();
    }
    let Some(v) = stages.first() else {
        return Profile::default();
    };
    let Some(group) = family(
        &v.shader.hash,
        stages.get(1).map_or("", |p| p.shader.hash.as_str()),
    ) else {
        return Profile::default();
    };
    let checked = || {
        let gs = gs.ok_or(Reject::NoGeometry)?;
        let [vs, ps] = stages else {
            return Err(Reject::Variant);
        };
        if vs.shader.stage != "vertex" || ps.shader.stage != "pixel" || !ordinary() {
            return Err(Reject::Variant);
        }
        let [Some(a), Some(b)] = dxils else {
            return Err(Reject::Signature);
        };
        let id = u64::from_str_radix(&vs.shader.hash, 16).map_err(|_| Reject::Signature)?;
        larp_shader::emit::tile_strip_eligible(id, a, b, gs)
            .then_some(group)
            .ok_or(Reject::Signature)
    };
    Profile(Some(checked()), 0)
}

#[derive(Clone, Copy)]
enum Command {
    Direct {
        indexed: bool,
        count: u32,
        instances: u32,
    },
    Indirect {
        indexed: bool,
        max: u32,
        counted: bool,
    },
}

#[derive(Clone, Copy, Default)]
struct Counts {
    screen: screen::Summary,
    // Direct, direct indexed, ExecuteIndirect draw, ExecuteIndirect indexed.
    routes: [u64; 4],
    families: [u64; 7],
    rejected: [u64; 6],
    // Missing direct lookups concern every rectangle, including other VSs.
    missing: u64,
    triangles: u64,
    capacity: u64,
    counted: u64,
    overflow: bool,
}

fn add(dst: &mut u64, amount: u64, overflow: &mut bool) {
    if let Some(sum) = dst.checked_add(amount) {
        *dst = sum;
    } else {
        *dst = u64::MAX;
        *overflow = true;
    }
}

impl Counts {
    fn issue(&mut self, classification: Result<Family, Reject>, cmd: Command) {
        let reject = |s: &mut Self, reason: Reject| {
            add(&mut s.rejected[reason as usize], 1, &mut s.overflow);
        };
        let group = match classification {
            Ok(group) => group,
            Err(reason) => return reject(self, reason),
        };
        let route = match cmd {
            Command::Direct {
                indexed,
                count,
                instances,
            } => {
                let triangles = u64::from(count / 3) * u64::from(instances);
                if triangles == 0 {
                    return reject(self, Reject::Empty);
                }
                add(&mut self.triangles, triangles, &mut self.overflow);
                usize::from(indexed)
            }
            Command::Indirect {
                indexed,
                max,
                counted,
            } => {
                if max == 0 {
                    return reject(self, Reject::Empty);
                }
                // These are upper bounds and count-buffer presence only.
                add(&mut self.capacity, u64::from(max), &mut self.overflow);
                add(&mut self.counted, u64::from(counted), &mut self.overflow);
                2 + usize::from(indexed)
            }
        };
        add(&mut self.routes[route], 1, &mut self.overflow);
        add(&mut self.families[group as usize], 1, &mut self.overflow);
    }

    fn merge(&mut self, other: Self) {
        self.screen.merge(other.screen);
        self.overflow |= other.overflow;
        for (dst, src) in self
            .routes
            .iter_mut()
            .zip(other.routes)
            .chain(self.families.iter_mut().zip(other.families))
            .chain(self.rejected.iter_mut().zip(other.rejected))
        {
            add(dst, src, &mut self.overflow);
        }
        add(&mut self.missing, other.missing, &mut self.overflow);
        add(&mut self.triangles, other.triangles, &mut self.overflow);
        add(&mut self.capacity, other.capacity, &mut self.overflow);
        add(&mut self.counted, other.counted, &mut self.overflow);
    }
}

static TOTAL: OnceLock<Mutex<Counts>> = OnceLock::new();

#[derive(Default)]
pub(crate) struct OnList(OnceLock<Box<Mutex<Counts>>>);

impl OnList {
    fn update(&self, write: impl FnOnce(&mut Counts)) {
        let counts = self.0.get_or_init(Default::default);
        write(&mut counts.lock().unwrap_or_else(|e| e.into_inner()));
    }

    pub(crate) fn reset(&self) {
        if let Some(counts) = self.0.get() {
            *counts.lock().unwrap_or_else(|e| e.into_inner()) = Counts::default();
        }
    }

    pub(crate) fn landed(&self) {
        let Some(counts) = self.0.get() else { return };
        // A repeated native recording is another command occurrence, with
        // the same static inputs. No GPU argument bytes are read here.
        let copy = *counts.lock().unwrap_or_else(|e| e.into_inner());
        TOTAL
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .merge(copy);
    }
}

fn bad_binding(s: &State, list: &HostList, p: &HostPipeline) -> bool {
        s.kept_list != list.id()
            || s.sent.epochs[0].0 != list.id()
            || s.host_pipeline == 0
            || s.host_pipeline != p.pso.as_raw() as usize
            || s.host_roots[0] == 0
            || s.host_roots[0] != p.root.as_raw() as usize
            || p.compute
            || p.mesh
            || p.quad_stage
            || p.samples != 1
            || p.bind_trace.is_some()
            || p.raw.is_some()
            || p.trial.is_some()
            || p.bias.is_some()
            || p.draw_trial.is_some()
            || p.pixel_trial.is_some()
            || s.quad_hidden
            || s.quad_mask
                .is_some_and(|mask| !matches!(State::quad_class_of(mask, p), super::Quad::Whole))
            || list.queries().open()
            || crate::rrraw::configured()
            || crate::rrraw::armed()
}

pub(super) struct BeforeTargets(screen::Snapshot);

pub(super) fn before_targets(s: &State, list: &HostList, p: &HostPipeline) -> BeforeTargets {
    BeforeTargets(screen::Snapshot::capture(s, list, p))
}

pub(super) fn prepared(s: &State, list: &HostList, p: &HostPipeline, before: BeforeTargets) {
    let post = screen::Snapshot::capture(s, list, p);
    let writes = s.targets.len() as u64 + u64::from(s.depth != 0 && s.depth_state & super::DEPTH_WRITE != 0);
    let uses = s.targets.len() as u64 + u64::from(s.depth != 0);
    list.tile_gs.update(|c| c.screen.prepare(before.0, post, p.indirect.writes_buffers, uses, writes));
}

fn issued(s: &State, list: &HostList, p: &HostPipeline, original: bool, cmd: Command,
          receipt: screen::Receipt) {
    let Profile(Some(class), slot) = p.tile_gs else { return };
    let rectangle = s.topology == RECTANGLES;
    if slot == 0 && !rectangle { return; }
    let bad = (slot != 0 || (class.is_ok() && original && p.rects == RectMode::GeometryShader))
        && bad_binding(s, list, p);
    let class = class.and_then(|group| {
        if !original || !rectangle || p.rects != RectMode::GeometryShader {
            return Err(Reject::Changed);
        }
        if bad {
            return Err(Reject::Binding);
        }
        Ok(group)
    });
    let issue = (slot != 0).then(|| screen::Snapshot::capture(s, list, p));
    list.tile_gs.update(|counts| {
        if rectangle { counts.issue(class, cmd); }
        if let Some(now) = issue {
            let denied = counts.screen.consume(now);
            counts.screen.issue(slot, cmd, receipt, p.rects, rectangle, denied | u8::from(bad));
        }
    });
}

#[allow(clippy::too_many_arguments)]
pub(super) fn direct(
    s: &State,
    list: &HostList,
    source: (u32, u32, Option<i32>),
    physical: (u32, u32, Option<i32>),
    instances: u32,
    original: bool,
    expanded: bool,
) {
    let Some(p) = crate::pipeline::peek_host_pipeline(s.pipeline as This) else {
        list.tile_gs.update(|c| {
            if s.topology == RECTANGLES { add(&mut c.missing, 1, &mut c.overflow); }
            c.screen.missed();
        });
        return;
    };
    let indexed = source.2.is_some();
    issued(
        s,
        list,
        p,
        original,
        Command::Direct {
            indexed,
            count: if indexed { source.0 } else { physical.0 },
            instances,
        },
        screen::Receipt::direct(source, physical, original, expanded),
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn indirect(
    s: &State,
    list: &HostList,
    p: &HostPipeline,
    indexed: bool,
    max: u32,
    counted: bool,
    original: bool,
    physical_indexed: bool,
    expanded: bool,
    checked: impl FnOnce() -> bool,
) {
    if s.topology != RECTANGLES && p.tile_gs.1 == 0 { return; }
    issued(
        s,
        list,
        p,
        original,
        Command::Indirect {
            indexed,
            max,
            counted,
        },
        screen::Receipt {
            physical_indexed,
            expanded,
            checked: p.tile_gs.1 != 0 && (original != expanded) && checked(),
        },
    );
}

pub(crate) fn report(frame: u64) {
    let c = TOTAL
        .get()
        .map(|t| *t.lock().unwrap_or_else(|e| e.into_inner()))
        .unwrap_or_default();
    tracing::info!(
        frame, routes = ?c.routes, families = ?c.families, rejected = ?c.rejected,
        missing_rect = c.missing, direct_triangles = c.triangles, indirect_limit = c.capacity,
        counted = c.counted, overflow = c.overflow, "tile GS v1 completed commands cumulative"
    );
    c.screen.report(frame);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_gs_completed_work_keeps_capacity_separate() {
        let mut c = Counts::default();
        let id = family("25ebc92075b62822", "60aa3af524b8e3d4").unwrap();
        c.issue(
            Ok(id),
            Command::Direct {
                indexed: true,
                count: 11,
                instances: 4,
            },
        );
        c.issue(
            Ok(id),
            Command::Indirect {
                indexed: false,
                max: 999,
                counted: true,
            },
        );
        c.issue(
            Ok(id),
            Command::Indirect {
                indexed: true,
                max: 0,
                counted: false,
            },
        );
        c.issue(
            Err(Reject::Binding),
            Command::Direct {
                indexed: false,
                count: 6,
                instances: 1,
            },
        );
        assert_eq!(c.routes, [0, 1, 1, 0]);
        assert_eq!(c.families, [2, 0, 0, 0, 0, 0, 0]);
        assert_eq!(c.rejected, [0, 0, 0, 1, 0, 1]);
        assert_eq!((c.triangles, c.capacity, c.counted), (12, 999, 1));
        let mut total = Counts::default();
        total.merge(c);
        total.merge(c);
        assert_eq!((total.triangles, total.capacity), (24, 1998));
        total.triangles = u64::MAX;
        total.merge(c);
        assert!(total.overflow);
        assert_eq!(total.triangles, u64::MAX);
    }

    #[test]
    fn tile_gs_abandoned_recording_forgets_eligibility() {
        let data = OnList::default();
        data.update(|c| {
            c.issue(
                Ok(Family::MainOther),
                Command::Direct {
                    indexed: false,
                    count: 6,
                    instances: 1,
                },
            )
        });
        data.reset();
        data.update(|c| {
            assert_eq!(c.routes, [0; 4]);
            assert_eq!(c.triangles, 0);
        });
        assert!(family("e732a8b4bea4c0dd", "60aa3af524b8e3d4").is_none());
        assert!(
            family("25ebc92075b62822", "48e74d16cbfa45e3")
                .is_some_and(|x| matches!(x, Family::Main48e7))
        );
    }
}
