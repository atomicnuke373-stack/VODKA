//! Diagnostic only. Inspect the normal emitter's *finished* host DXIL in memory.
//! This is a positive recognizer for one read-only path, not a list of every
//! shader resource. An unrecognized address or handle contributes no site.
//! No descriptor contents, resource data or addresses enter the reports.
use super::{Block, Record, name, parse};
use larp_shader::{
    Container, FourCC, HwStage, RootType,
    emit::{self, HostShader, UserData},
};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

const MAX_SLOTS: usize = 96;
const MESH: [&str; 6] = [
    "fd08d25a8c755b78",
    "18bbb989c875c8fb",
    "b68376181e9c8b2f",
    "da22b2adfd4f76d3",
    "ba9865c71b8d1947",
    "ff2afa5e9a460ff0",
];
const COMPUTE: [&str; 2] = ["be6ce5d849d51127", "5cf00dc39042edaf"];

fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("VODKA_TEST_CLASS_SLOTS").as_deref() == Ok("observe")
            && [
                ("LARP_NO_MODS", "1"),
                ("LARP_EVIDENCE_TELEMETRY", "1"),
                ("LARP_WINDOW_MEMORY", "0"),
                ("LARP_RT", "hardware"),
                ("LARP_RESOLUTION", "3440x1440"),
            ]
            .into_iter()
            .all(|(k, v)| std::env::var(k).as_deref() == Ok(v))
            && [
                "VODKA_TEST_MESH_PAIR",
                "VODKA_TEST_MESH_IDLE",
                "VODKA_TEST_DRAW_ARMS",
                "VODKA_TEST_COMBINED",
                "VODKA_TEST_INSTANCE_TIMES",
                "VODKA_TEST_NATIVE_BANDS",
                "VODKA_TEST_OBJECT_UPLOADS",
                "VODKA_TEST_MESH_WORDS",
                "LARP_SHADER_PROFILES",
                "VODKA_TEST_RT_DECODE_PACK",
                "VODKA_TEST_RT_DECODE_COUNTS",
                "VODKA_TEST_DISPATCH_UAV",
            ]
            .iter()
            .all(|k| std::env::var_os(k).is_none())
            && !crate::gamedisplay::memory_enabled()
            && !crate::rrraw::configured()
            && !crate::rrraw::armed()
            && !crate::cardzones::times()
            && crate::vendor::supports_band_trial()
            && emit::supports_mesh_timing()
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    slot: u8,   // root table ordinal
    entry: u32, // zero-based descriptor ordinal in that table
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Site {
    key: Key,
    end: u32, // exclusive end of the entire t252 load, even if only one lane was used
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Use {
    site: Site,
    reads: u32, // matching static rawBufferLoad instructions, not dynamic invocations
}
#[derive(Default)]
struct Found {
    raw: u32,
    uses: BTreeMap<Key, Use>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Value {
    Unknown,
    Undef,
    Literal(u32),
    Pair(u32, u32),
    Binding(u32, u32, u32, u32),
    UserBinding,
    UserBuffer,
    UserRow(u32),
    Zero,
    Row(u32),
    Base { slot: u8, right: u8, plus: u32 },
    ListBinding,
    List,
    Words { first: Key, mask: u32 },
    Entry(Site),
    High(Site, bool), // true means the comparison is true on a heap-tagged word
    Clean(Site),
    Index(Site),
    Limited(Site),
    Heap(Site),
    Raw(Site),
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Function {
    Bind,
    Annotate,
    Load,
    Heap,
    Raw,
    Binary,
    Other,
}
fn function(s: &[u64]) -> Function {
    use Function::*;
    if name(s, "dx.op.createHandleFromBinding") {
        Bind
    } else if name(s, "dx.op.annotateHandle") {
        Annotate
    } else if name(s, "dx.op.cbufferLoadLegacy.i32") {
        Load
    } else if name(s, "dx.op.createHandleFromHeap") {
        Heap
    } else if name(s, "dx.op.rawBufferLoad.i32") || name(s, "dx.op.rawBufferLoad.f32") {
        Raw
    } else if name(s, "dx.op.binary.i32") {
        Binary
    } else {
        Other
    }
}

fn extract(v: Value, field: u32, user: &[UserData]) -> Value {
    use Value::*;
    match v {
        UserRow(n) if field < 4 => {
            let Some(index) = n.checked_mul(4).and_then(|i| i.checked_add(field)) else {
                return Unknown;
            };
            let mut found = user.iter().filter(|u| u.index == index);
            let Some(u) = found.next() else {
                return Unknown;
            };
            if found.next().is_some() || u.dword != 0 {
                return Unknown;
            }
            match u.root {
                RootType::Table => Base {
                    slot: u.slot,
                    right: 0,
                    plus: 0,
                },
                RootType::Other(emit::USER_ZERO) if u.slot == 0 => Zero,
                _ => Unknown,
            }
        }
        Words { first, mask } if field < 4 && mask & (1 << field) != 0 => {
            let Some(end) = first.entry.checked_add(mask.count_ones()) else {
                return Unknown;
            };
            Entry(Site {
                key: Key {
                    slot: first.slot,
                    entry: first.entry + field,
                },
                end,
            })
        }
        _ => Unknown,
    }
}

// The only base accepted is b0's exact table parameter. At final placement
// require offset%4 == 0 and offset*8 to fit. Thus the bottom five bits of b0
// are zero and ((b0 >> 5) << 2) == (b0 >> 3) == placement byte offset.
fn binary(op: u64, x: Value, y: Value) -> Value {
    use Value::*;
    let (v, k) = match (x, y) {
        (v, Literal(k)) => (v, k),
        (Literal(k), v) if op == 0 || op == 10 => (v, k),
        _ => return Unknown,
    };
    match (op, v) {
        (0, Zero) => Row(k),
        (
            8,
            Base {
                slot,
                right: 0,
                plus: 0,
            },
        ) if k == 3 || k == 5 => Base {
            slot,
            right: k as u8,
            plus: 0,
        },
        (
            7,
            Base {
                slot,
                right: 5,
                plus: 0,
            },
        ) if k == 2 => Base {
            slot,
            right: 3,
            plus: 0,
        },
        (10, Base { right, plus: 0, .. }) if ((u32::MAX << 5) >> right) & !k == 0 => v,
        (
            0,
            Base {
                slot,
                right: 3,
                plus: 0,
            },
        ) if k % 4 == 0 && k < 0x0200_0000 => Base {
            slot,
            right: 3,
            plus: k,
        },
        (10, Entry(s)) if k == emit::TABLE_SLOT_MASK => Clean(s),
        _ => Unknown,
    }
}
fn compare(op: u64, x: Value, y: Value) -> Value {
    use Value::*;
    match (op, x, y) {
        (40, Entry(s), Literal(0)) | (38, Literal(0), Entry(s)) => High(s, true),
        (38, Entry(s), Literal(u32::MAX)) | (40, Literal(u32::MAX), Entry(s)) => High(s, false),
        _ => Unknown,
    }
}
fn select(t: Value, f: Value, cond: Value, packed: bool, heap_slot: u32) -> Value {
    use Value::*;
    let High(s, when) = cond else { return Unknown };
    let (h, d) = if when { (t, f) } else { (f, t) };
    let direct = if packed { Clean(s) } else { Entry(s) };
    if h == Literal(heap_slot) && d == direct {
        Index(s)
    } else {
        Unknown
    }
}

impl Found {
    fn call(&mut self, func: Function, args: &[Value]) -> Value {
        use Value::*;
        if func == Function::Raw {
            self.raw += 1;
        }
        let table = u32::from(emit::SLOT_TABLES);
        match (func, args) {
            (
                Function::Bind,
                [
                    Literal(217),
                    Binding(0, 0, emit::USER_DATA_SPACE, 2),
                    Literal(0),
                    Literal(0),
                ],
            ) => UserBinding,
            (
                Function::Bind,
                [
                    Literal(217),
                    Binding(lo, hi, emit::ROOT_CBV_SPACE, 0),
                    Literal(reg),
                    Literal(0),
                ],
            ) if (*lo, *hi, *reg) == (table, table, table) => ListBinding,
            (Function::Annotate, [Literal(216), UserBinding, Pair(13, size)]) if *size > 0 => {
                UserBuffer
            }
            (Function::Annotate, [Literal(216), ListBinding, Pair(11, 0)]) => List,
            (Function::Load, [Literal(59), UserBuffer, Literal(row) | Row(row)]) => UserRow(*row),
            (Function::Load, [Literal(59), UserBuffer, Zero]) => UserRow(0),
            (
                Function::Raw,
                [
                    Literal(139),
                    List,
                    Base {
                        slot,
                        right: 3,
                        plus,
                    },
                    Undef,
                    Literal(mask),
                    Literal(4),
                ],
            ) if matches!(*mask, 1 | 3 | 7 | 15) => Words {
                first: Key {
                    slot: *slot,
                    entry: *plus / 4,
                },
                mask: *mask,
            },
            // Shader::op may retain UMin(byte, 0x7fff_ffc0). With offset*8 fitting
            // u32 and plus below 2^25, this particular clamp is an identity.
            (
                Function::Binary,
                [
                    Literal(40),
                    addr @ Base { right: 3, .. },
                    Literal(0x7fff_ffc0),
                ]
                | [
                    Literal(40),
                    Literal(0x7fff_ffc0),
                    addr @ Base { right: 3, .. },
                ],
            ) => *addr,
            (
                Function::Binary,
                [Literal(40), Index(s), Literal(_)] | [Literal(40), Literal(_), Index(s)],
            ) => Limited(*s),
            (Function::Heap, [Literal(218), Index(s) | Limited(s), Literal(0), Literal(0)]) => {
                Heap(*s)
            }
            (Function::Annotate, [Literal(216), Heap(s), Pair(11, 0)]) => Raw(*s),
            (Function::Raw, [Literal(139), Raw(site), _, _, Literal(mask), _])
                if *mask != 0 && *mask < 16 =>
            {
                let u = self.uses.entry(site.key).or_insert(Use {
                    site: *site,
                    reads: 0,
                });
                u.site.end = u.site.end.max(site.end);
                u.reads += 1;
                Unknown
            }
            _ => Unknown,
        }
    }
}

fn constant(record: &Record, values: &[Value]) -> Value {
    use Value::*;
    let get = |id: u64| {
        usize::try_from(id)
            .ok()
            .and_then(|i| values.get(i))
            .copied()
            .unwrap_or(Unknown)
    };
    match (record.0, record.1.as_slice()) {
        (3, []) => Undef,
        (4, &[v]) if v & 1 == 0 && v >> 1 <= i32::MAX as u64 => Literal((v >> 1) as u32),
        (4, &[v]) if v & 1 != 0 && v > 1 && v >> 1 <= 1 << 31 => {
            Literal(((v >> 1) as u32).wrapping_neg())
        }
        (7, &[a, b]) => match (get(a), get(b)) {
            (Literal(x), Literal(y)) => Pair(x, y),
            _ => Unknown,
        },
        (7, &[a, b, c, d]) => match (get(a), get(b), get(c), get(d)) {
            (Literal(x), Literal(y), Literal(z), Literal(w)) => Binding(x, y, z, w),
            _ => Unknown,
        },
        _ => Unknown,
    }
}

// Exactly the native emitter's single function layout. Number LLVM values in
// serialization order, accounting for void calls, globals and phi results.
// Unknown instruction layouts invalidate the whole observation. Known but
// unrelated instructions produce Unknown and cannot prove a table operand.
fn inspect(blocks: &[Block], user: &[UserData], packed: bool, heap_slot: u32) -> Option<Found> {
    use Value::*;
    let [_, _, _, types, decl, constants, _, _, symbols, body] = blocks else {
        return None;
    };
    if [
        types.kind,
        decl.kind,
        constants.kind,
        symbols.kind,
        body.kind,
    ] != [17, 8, 11, 14, 12]
    {
        return None;
    }
    let ty: Vec<_> = types
        .records
        .iter()
        .filter(|r| !matches!(r.0, 1 | 19))
        .collect();
    let types_at = |n: u64| ty.get(usize::try_from(n).ok()?).copied();
    let signatures: Vec<_> = decl
        .records
        .iter()
        .filter(|r| matches!(r.0, 7 | 8))
        .collect();
    if signatures.len() != symbols.records.len() {
        return None;
    }
    let mut ops = Vec::with_capacity(signatures.len());
    for (i, (code, fields)) in symbols.records.iter().enumerate() {
        let (&id, s) = fields.split_first()?;
        if *code != 1 || i as u64 != id {
            return None;
        }
        ops.push(function(s));
    }
    let mut values = vec![Unknown; signatures.len()];
    for r in &constants.records {
        match r.0 {
            1 => continue,
            3 | 4 | 6 | 7 => values.push(constant(r, &values)),
            _ => return None,
        }
    }
    let mut found = Found::default();
    for (i, (code, args)) in body.records.iter().enumerate() {
        let cursor = values.len();
        let id = |d: u64| {
            if d == 0 {
                None
            } else {
                cursor.checked_sub(usize::try_from(d).ok()?)
            }
        };
        let get = |d: u64| values.get(id(d)?).copied();
        let value = match (*code, args.as_slice()) {
            (1, [_]) if i == 0 => continue,
            (10, []) | (11, [_] | [_, _, _]) | (44, [_, _, _, _]) => continue,
            (2, &[a, b, op]) => binary(op, get(a)?, get(b)?),
            (2, [_, _, _, _]) => Unknown, // fast floating point
            (3, &[a, _, 11]) => match get(a)? {
                v @ Entry(_) => v,
                _ => Unknown,
            },
            (3, [_, _, _])
            | (16, [_, _, _, ..])
            | (20, [_, _, _, _])
            | (38, [_, _, _, _, _, _])
            | (43, [_, _, _, ..])
            | (46, [_, _, _, _, _, _, _, _]) => Unknown,
            (26, &[v, field]) => extract(get(v)?, u32::try_from(field).ok()?, user),
            (28, &[a, b, op]) => compare(op, get(a)?, get(b)?),
            (29, &[t, f, c]) => select(get(t)?, get(f)?, get(c)?, packed, heap_slot),
            (34, [0, 32768, signature, callee, rest @ ..]) => {
                let f = id(*callee)?;
                let def = signatures.get(f)?;
                if def.0 != 8 || def.1.first()? != signature {
                    return None;
                }
                let (21, sig) = types_at(*signature)? else {
                    return None;
                };
                if sig.len() != rest.len() + 2 || sig[0] != 0 {
                    return None;
                }
                if types_at(sig[1])?.0 == 2 {
                    continue;
                }
                if ops[f] == Function::Other || rest.len() > 6 {
                    Unknown
                } else {
                    let mut input = [Unknown; 6];
                    for (arg, dst) in rest.iter().zip(&mut input) {
                        *dst = get(*arg)?;
                    }
                    found.call(ops[f], &input[..rest.len()])
                }
            }
            _ => return None,
        };
        values.push(value);
    }
    Some(found)
}

fn scan(code: &[u8], host: &HostShader) -> Option<Found> {
    let c = Container::parse(code).ok()?;
    let bytes = c.part(FourCC::DXIL)?.data.get(24..)?;
    if bytes.get(..4)? != b"BC\xc0\xde" || bytes.len() % 4 != 0 {
        return None;
    }
    let blocks = parse(bytes)?;
    inspect(
        &blocks,
        &host.user_data,
        host.packed_shifts,
        emit::heap_view_slot(),
    )
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Class {
    #[default]
    Unknown,
    Heap,
    Direct,
    Shifted,
    Unpacked,
}
fn classify(word: u32, packed: bool) -> Class {
    if word & emit::BYTES_IN_HEAP != 0 {
        Class::Heap
    } else if !packed {
        Class::Unpacked
    } else if word & !emit::TABLE_SLOT_MASK == 0 {
        Class::Direct
    } else if word & (1 << 30) == 0 {
        Class::Shifted
    } else {
        Class::Unknown
    }
}

#[derive(Default)]
struct Totals {
    binds: u64,
    cached: u64,
    covered: u64,
    last_report: u64,
    counts: Vec<[u64; 5]>,
}
pub(crate) struct Profile {
    program: &'static str,
    index: usize,
    parsed: bool,
    packed: bool,
    raw: u32,
    uses: Vec<Use>,
    totals: Mutex<Totals>,
}

static PROFILES: Mutex<Vec<Arc<Profile>>> = Mutex::new(Vec::new());

pub(crate) fn plan(hash: &str, host: &HostShader, code: &[u8]) -> Option<Arc<Profile>> {
    if !enabled() || !host.root_srvs.contains(&emit::SLOT_TABLES) {
        return None;
    }
    let targets: &[&'static str] = match host.stage {
        HwStage::Ms => &MESH,
        HwStage::Cs => &COMPUTE,
        _ => return None,
    };
    let program = targets.iter().copied().find(|h| *h == hash)?;
    register(program, host, code)
}

fn register(program: &'static str, host: &HostShader, code: &[u8]) -> Option<Arc<Profile>> {
    // The native pass may run on a linked stage. Analyze the selected code
    // passed to PSO creation, never a pre-link disk entry or guest container.
    let found = scan(code, host);
    let parsed = found.is_some();
    let found = found.unwrap_or_default();
    let raw = found.raw;
    let packed = host.packed_shifts;
    let uses = found.uses.into_values().collect::<Vec<_>>();
    if uses.len() > MAX_SLOTS {
        return None;
    }
    let mut all = PROFILES.lock().ok()?;
    if let Some(p) = all.iter().find(|p| {
        p.program == program
            && p.parsed == parsed
            && p.raw == raw
            && p.uses == uses
            && p.packed == packed
    }) {
        return Some(p.clone());
    }
    if all.len() >= 64 {
        return None;
    }
    let p = Arc::new(Profile {
        program,
        index: all.len(),
        packed,
        parsed,
        raw,
        totals: Mutex::new(Totals {
            counts: vec![[0; 5]; uses.len()],
            ..Default::default()
        }),
        uses,
    });
    all.push(p.clone());
    Some(p)
}

// One sample is owned by one bind on its recording worker. A failed bind
// drops it. Successful binds are counts, never estimates of GPU invocations.
pub(crate) struct Sample<'a> {
    profile: &'a Profile,
    classes: [Class; MAX_SLOTS],
    cached: bool,
    seen: [u64; 4],
}
impl<'a> Sample<'a> {
    pub(crate) fn new(profile: &'a Profile) -> Self {
        Self {
            profile,
            classes: [Class::Unknown; MAX_SLOTS],
            cached: false,
            seen: [0; 4],
        }
    }

    // OwnPlacement caches a rewritten scratch list but represents it as
    // Source::Table. The original CPU words are *not* proof of that list.
    // Cached own placements only occur for single-table stages.
    pub(crate) fn cached(&mut self) {
        self.cached = true;
    }

    pub(crate) fn placed(
        &mut self,
        slot: u8,
        offset: u64,
        base: Option<u32>,
        words: Option<&[u32]>,
    ) {
        let group = &mut self.seen[usize::from(slot / 64)];
        let bit = 1u64 << (slot % 64);
        let duplicate = *group & bit != 0;
        *group |= bit;
        let valid = !self.cached
            && !duplicate
            && offset % 4 == 0
            && u32::try_from(offset)
                .ok()
                .and_then(|o| o.checked_mul(8))
                .is_some_and(|o| Some(o) == base);
        for (dest, u) in self.classes.iter_mut().zip(&self.profile.uses) {
            if slot != u.site.key.slot {
                continue;
            }
            *dest = Class::Unknown;
            if valid
                && let Some(words) = words
                && u.site.end as usize <= words.len()
                && let Some(&word) = words.get(u.site.key.entry as usize)
            {
                *dest = classify(word, self.profile.packed);
            }
        }
    }
    pub(crate) fn finish(self) {
        let p = self.profile;
        let Ok(mut t) = p.totals.lock() else { return };
        t.binds += 1;
        t.cached += u64::from(self.cached);
        let mut covered = !p.uses.is_empty();
        let mut newly_observed = false;
        for (counts, class) in t.counts.iter_mut().zip(self.classes) {
            let seen = if self.cached { Class::Unknown } else { class };
            newly_observed |= counts[seen as usize] == 0;
            counts[seen as usize] += 1;
            covered &= matches!(seen, Class::Heap | Class::Direct);
        }
        t.covered += u64::from(covered);
        let show = newly_observed || matches!(t.binds, 1 | 64 | 512) || t.binds % 4096 == 0;
        drop(t);
        if show {
            p.report()
        }
    }
}

impl Profile {
    fn report(&self) {
        let Ok(mut t) = self.totals.lock() else {
            return;
        };
        if t.binds == t.last_report {
            return;
        }
        t.last_report = t.binds;
        let (binds, cached, covered) = (t.binds, t.cached, t.covered);
        let rows: Vec<_> = self
            .uses
            .iter()
            .zip(&t.counts)
            .map(|(u, &counts)| {
                let [unknown, heap, direct, shifted, unpacked] = counts;
                (
                    u.site.key.slot,
                    u.site.key.entry,
                    u.reads,
                    heap,
                    direct,
                    shifted,
                    unpacked,
                    unknown,
                )
            })
            .collect();
        drop(t);
        tracing::info!(
            program = self.program,
            profile = self.index,
            parsed = self.parsed,
            packed = self.packed,
            raw_sites = self.raw,
            binds,
            cached,
            covered,
            ?rows,
            "class slots diagnostic"
        );
    }
}

// Optional periodic or end-of-run snapshot. Reporting never runs under
// the registry or per-profile lock. All numbers are cumulative.
#[allow(dead_code)]
pub(crate) fn report() {
    if !enabled() {
        return;
    }
    let Ok(all) = PROFILES.lock().map(|v| v.clone()) else {
        return;
    };
    for profile in all {
        profile.report()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Value::*;
    fn table() -> [UserData; 2] {
        [
            UserData {
                index: 4,
                slot: 3,
                root: RootType::Table,
                dword: 0,
            },
            UserData {
                index: 2,
                slot: 0,
                root: RootType::Other(emit::USER_ZERO),
                dword: 0,
            },
        ]
    }

    // Synthetic emitter records. Deliberately include a void call, a phi,
    // +USER_ZERO, constant table displacement, a four-dword load and lane
    // extraction so the positive check depends on value numbering.
    fn fixture(nonuniform: bool, include_use: bool) -> Vec<Block> {
        let mut blocks: Vec<_> = [8, 10, 9, 17, 8, 11, 15, 15, 14, 12]
            .into_iter()
            .map(|kind| Block {
                kind,
                width: 4,
                records: Vec::new(),
            })
            .collect();
        let functions = [
            ("createHandleFromBinding", 4),
            ("annotateHandle", 3),
            ("cbufferLoadLegacy.i32", 3),
            ("binary.i32", 3),
            ("rawBufferLoad.i32", 6),
            ("createHandleFromHeap", 4),
            ("barrier", 2),
        ];
        blocks[3].records = vec![(2, vec![]), (7, vec![32])];
        for (i, &(name, argc)) in functions.iter().enumerate() {
            let mut signature = vec![1u64; argc + 2];
            signature[0] = 0;
            if name == "barrier" {
                signature[1] = 0
            }
            blocks[3].records.push((21, signature));
            blocks[4].records.push((8, vec![i as u64 + 2]));
            let mut symbol = vec![i as u64];
            symbol.extend(format!("dx.op.{name}").bytes().map(u64::from));
            blocks[8].records.push((1, symbol));
        }
        let mut next = functions.len() as u64;
        let mut int = |v: u64| {
            blocks[5].records.push((4, vec![2 * v]));
            next += 1;
            next - 1
        };
        let [
            z,
            one,
            two,
            three,
            four,
            five,
            n,
            sz,
            raw,
            cb,
            list,
            mask,
            clean,
            heap,
            limit,
            bind,
            ann,
            cbl,
            umin,
            load,
            create,
            barrier,
            bias,
        ] = [
            0,
            1,
            2,
            3,
            4,
            5,
            u64::from(nonuniform),
            32,
            11,
            13,
            252,
            15,
            0x0fff_ffff,
            42,
            1000,
            217,
            216,
            59,
            40,
            139,
            218,
            80,
            8,
        ]
        .map(&mut int);
        let undef = next;
        blocks[5].records.push((3, vec![]));
        next += 1;
        let mut agg = |v: Vec<u64>| {
            blocks[5].records.push((7, v));
            next += 1;
            next - 1
        };
        let cbv = agg(vec![z, z, z, two]);
        let t252 = agg(vec![list, list, one, z]);
        let props = agg(vec![cb, sz]);
        let raw_props = agg(vec![raw, z]);
        let mut push = |code: u64, a: &[u64], tail: &[u64]| {
            let id = next;
            let mut r = Vec::new();
            if code == 34 {
                r.extend([0, 32768, a[0] + 2])
            }
            r.extend(a.iter().map(|v| id - *v));
            r.extend_from_slice(tail);
            blocks[9].records.push((code, r));
            if !(matches!(code, 1 | 10) || code == 34 && a[0] == 6) {
                next += 1
            }
            id
        };
        push(1, &[], &[1]);
        push(16, &[], &[1, 2, 0]);
        push(46, &[undef, z, one], &[0, 6, 1, 6, 0]);
        push(34, &[6, barrier, one], &[]);
        let root = push(34, &[0, bind, cbv, z, z], &[]);
        let user = push(34, &[1, ann, root, props], &[]);
        let row0 = push(34, &[2, cbl, user, z], &[]);
        let zero = push(26, &[row0], &[2]);
        let row = push(2, &[zero, one], &[0]);
        let row1 = push(34, &[2, cbl, user, row], &[]);
        let base = push(26, &[row1], &[0]);
        let at = push(2, &[base, five], &[8]);
        let at = push(2, &[at, two], &[7]);
        let at = push(2, &[at, bias], &[0]);
        let list_handle = push(34, &[0, bind, t252, list, z], &[]);
        let list_view = push(34, &[1, ann, list_handle, raw_props], &[]);
        let words = push(34, &[4, load, list_view, at, undef, mask, four], &[]);
        let entry = push(26, &[words], &[3]);
        let pred = push(28, &[entry, z], &[40]);
        let direct = push(2, &[entry, clean], &[10]);
        let index = push(29, &[heap, direct, pred], &[]);
        let clamped = push(34, &[3, umin, index, limit], &[]);
        let h = push(34, &[5, create, clamped, z, n], &[]);
        let h = push(34, &[1, ann, h, raw_props], &[]);
        if include_use {
            push(34, &[4, load, h, three, undef, one, four], &[]);
        }
        push(10, &[], &[]);
        blocks
    }

    #[test]
    fn class_slots_only_counts_an_actual_raw_read_in_final_code() {
        let a = inspect(&fixture(false, true), &table(), true, 42).unwrap();
        let key = Key { slot: 3, entry: 5 };
        assert_eq!(a.raw, 2);
        assert_eq!(
            a.uses.get(&key),
            Some(&Use {
                site: Site { key, end: 6 },
                reads: 1
            })
        );
        let mut malformed = fixture(false, true);
        let cmp = malformed[9]
            .records
            .iter_mut()
            .find(|(op, _)| *op == 46)
            .unwrap();
        cmp.1.push(0);
        assert!(inspect(&malformed, &table(), true, 42).is_none());
        let unused = inspect(&fixture(false, false), &table(), true, 42).unwrap();
        assert!(unused.uses.is_empty());
    }

    #[test]
    fn class_slots_abandons_unknown_layouts_or_unproved_sources() {
        let mut blocks = fixture(false, true);
        assert!(
            inspect(&fixture(true, true), &table(), true, 42)
                .unwrap()
                .uses
                .is_empty()
        );
        assert!(
            inspect(&blocks, &table(), true, 43)
                .unwrap()
                .uses
                .is_empty()
        );
        assert!(
            inspect(&blocks, &table(), false, 42)
                .unwrap()
                .uses
                .is_empty()
        );
        let mut t = table();
        t[0].root = RootType::Constants;
        assert!(inspect(&blocks, &t, true, 42).unwrap().uses.is_empty());
        assert!(
            inspect(&blocks, &[table()[0], table()[0], table()[1]], true, 42)
                .unwrap()
                .uses
                .is_empty()
        );
        blocks[9].records.insert(1, (55, vec![]));
        assert!(inspect(&blocks, &table(), true, 42).is_none());
    }

    #[test]
    fn class_slots_rejects_mixed_indices_masks_uavs_and_dynamic_addresses() {
        let first = Key { slot: 1, entry: 2 };
        let a = Site { key: first, end: 3 };
        let b = Site {
            key: Key { slot: 2, ..first },
            end: 3,
        };
        assert_eq!(
            select(Literal(42), Clean(b), High(a, true), true, 42),
            Unknown
        );
        assert_eq!(
            select(Literal(42), Clean(a), High(a, false), true, 42),
            Unknown
        );
        assert_eq!(
            select(Entry(a), Literal(42), High(a, false), false, 42),
            Index(a)
        );
        assert_eq!(extract(Words { first, mask: 1 }, 1, &[]), Unknown);
        let mut found = Found::default();
        assert_eq!(
            found.call(
                Function::Annotate,
                &[Literal(216), Heap(a), Pair(0x100b, 0)]
            ),
            Unknown
        );
        let base = Base {
            slot: 1,
            right: 3,
            plus: 0,
        };
        assert_eq!(
            found.call(
                Function::Raw,
                &[Literal(139), List, base, Unknown, Literal(1), Literal(4)]
            ),
            Unknown
        );
        assert_eq!(binary(0, base, Entry(a)), Unknown);
        assert_eq!(binary(0, base, Literal(2)), Unknown);
        assert_eq!(binary(10, base, Literal(0x0fff_fffc)), Unknown);
        assert_eq!(binary(10, base, Literal(0x1fff_fffc)), base);
        assert_eq!(binary(0, base, Literal(0x200_0000)), Unknown);
    }

    fn profile() -> Profile {
        let uses = vec![Use {
            site: Site {
                key: Key { slot: 3, entry: 1 },
                end: 4,
            },
            reads: 2,
        }];
        Profile {
            program: "synthetic",
            index: 0,
            parsed: true,
            packed: true,
            raw: 3,
            uses,
            totals: Mutex::new(Totals {
                counts: vec![[0; 5]],
                ..Default::default()
            }),
        }
    }
    #[test]
    fn class_slots_reports_exact_classes_without_counting_failed_binds() {
        let p = profile();
        for word in [
            0,
            109,
            0x1000_0001,
            0x3000_0000,
            0x4000_0000,
            0x8000_0007,
            u32::MAX,
        ] {
            let mut s = Sample::new(&p);
            s.placed(3, 64, Some(512), Some(&[0, word, 3, 4]));
            s.finish();
        }
        let mut failed = Sample::new(&p);
        failed.placed(3, 64, Some(512), Some(&[0, 15, 3, 4]));
        let t = p.totals.lock().unwrap();
        assert_eq!((t.binds, t.covered, t.cached), (7, 4, 0));
        assert_eq!(t.counts, [[1, 2, 2, 2, 0]]);
        assert_eq!(classify(0, false), Class::Unpacked);
        assert_eq!(classify(emit::BYTES_IN_HEAP, false), Class::Heap);
    }

    #[test]
    fn class_slots_reports_a_new_class_even_between_periodic_samples() {
        let p = profile();
        for step in 1..=550 {
            let mut sample = Sample::new(&p);
            let word = if step == 550 { emit::BYTES_IN_HEAP } else { 17 };
            sample.placed(3, 64, Some(512), Some(&[0, word, 3, 4]));
            sample.finish();
        }
        let t = p.totals.lock().unwrap();
        assert_eq!(t.last_report, 550);
        assert_eq!(t.counts, [[0, 1, 549, 0, 0]]);
    }

    #[test]
    fn class_slots_cached_missing_ambiguous_and_out_of_range_lists_fail_closed() {
        let p = profile();
        let words = [0, 25, 2, 3];
        for case in 0..9 {
            let mut s = Sample::new(&p);
            match case {
                0 => {
                    s.placed(3, 0, Some(0), Some(&words));
                    s.cached();
                }
                1 => s.placed(3, 0, Some(0), Some(&words[..2])),
                2 => s.placed(3, 0, None, Some(&words)),
                3 => s.placed(3, 1 << 29, Some(0), Some(&words)),
                4 => s.placed(3, 1, Some(8), Some(&words)),
                5 => s.placed(3, 0, Some(8), Some(&words)),
                6 => s.placed(3, 0, Some(0), None),
                7 => s.placed(4, 0, Some(0), Some(&words)),
                _ => {
                    s.placed(3, 0, Some(0), Some(&words));
                    s.placed(3, 0, Some(0), Some(&words));
                }
            }
            s.finish();
        }
        let t = p.totals.lock().unwrap();
        assert_eq!((t.binds, t.covered, t.cached), (9, 0, 1));
        assert_eq!(t.counts, [[9, 0, 0, 0, 0]]);
    }
}
