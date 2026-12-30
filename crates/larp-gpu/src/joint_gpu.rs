//! Private joint trial. No persistent resource handles or addresses in reports.
use std::cell::Cell;
use std::sync::{Mutex, Once};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

#[derive(Default, Clone, Copy)]
struct Totals {
    present: [u64; 12],
    copies: [u64; 8],
    clears: [u64; 12],
    adjacent: [u64; 8],
    rt: [u64; 16],
}

static TOTALS: Mutex<Totals> = Mutex::new(Totals {
    present: [0; 12],
    copies: [0; 8],
    clears: [0; 12],
    adjacent: [0; 8],
    rt: [0; 16],
});
static MARK: [Once; 4] = [const { Once::new() }; 4];

// Only reached after the corresponding command or substitution actually ran.
pub(crate) fn hit(id: usize) {
    MARK[id].call_once(|| tracing::info!("joint gpu activation v1 id={id}"));
}

fn count<const N: usize>(to: &mut [u64; N], delta: [u64; N]) {
    for (a, b) in to.iter_mut().zip(delta) {
        *a = a.saturating_add(b);
    }
}

fn audit(f: impl FnOnce(&mut Totals)) {
    if crate::joint::auditing()
        && let Ok(mut t) = TOTALS.lock()
    {
        f(&mut t);
    }
}

pub(crate) fn report(frame: u64) {
    if !crate::joint::auditing() {
        return;
    }
    let Ok(t) = TOTALS.lock().map(|t| *t) else {
        tracing::info!("joint gpu unavailable frame={frame}");
        return;
    };
    tracing::info!(
        "joint gpu totals v1 frame={frame} present={:?} copies={:?} clears={:?} adjacent={:?} rt={:?}",
        t.present,
        t.copies,
        t.clears,
        t.adjacent,
        t.rt
    );
}

fn flat(d: &D3D12_RESOURCE_DESC) -> bool {
    d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && (1..=16384).contains(&d.Width)
        && (1..=16384).contains(&d.Height)
        && d.MipLevels == 1
        && d.DepthOrArraySize == 1
        && d.SampleDesc.Count == 1
        && d.SampleDesc.Quality == 0
        && d.Format.0 != 0
}

fn native(d: &D3D12_RESOURCE_DESC) -> bool {
    flat(d) && d.Width == 3440 && d.Height == 1440
}

fn equal_flat(a: &D3D12_RESOURCE_DESC, b: &D3D12_RESOURCE_DESC) -> bool {
    // Restrict whole-copy candidates to single-plane, typed, uncompressed surfaces.
    flat(a)
        && flat(b)
        && a.Format == b.Format
        && a.Width == b.Width
        && a.Height == b.Height
        && matches!(
            a.Format.0,
            2 | 10 | 16 | 24 | 26 | 28 | 34 | 40 | 41 | 49 | 54 | 55 | 61 | 87
        )
}

fn descriptions(
    a: &ID3D12Resource,
    b: &ID3D12Resource,
) -> (D3D12_RESOURCE_DESC, D3D12_RESOURCE_DESC) {
    // SAFETY: references to the two live owners passed to the recording command.
    unsafe { (a.GetDesc(), b.GetDesc()) }
}

pub(crate) fn present(
    from: &ID3D12Resource,
    to: &ID3D12Resource,
    [warped, transformed, tagging, planes, readback, barriers]: [bool; 6],
) {
    let (a, b) = descriptions(from, to);
    let same = equal_flat(&a, &b);
    let distinct = from.as_raw() != to.as_raw();
    let full = native(&a) && native(&b);
    let simple = full
        && same
        && distinct
        && !(warped || transformed || tagging || planes || readback || barriers);
    audit(|t| {
        count(
            &mut t.present,
            [
                1,
                full as u64,
                same as u64,
                distinct as u64,
                warped as u64,
                transformed as u64,
                tagging as u64,
                planes as u64,
                readback as u64,
                barriers as u64,
                simple as u64,
                u64::from(simple && matches!(a.Format.0, 10 | 24)),
            ],
        )
    });
}

#[derive(Clone, Copy)]
pub(crate) enum Transfer {
    Resource,
    Region { zero: bool },
}

pub(crate) fn transferred(
    list: &crate::host::HostList,
    to: &ID3D12Resource,
    from: Option<&ID3D12Resource>,
    kind: Transfer,
) {
    let region = matches!(kind, Transfer::Region { .. });
    let whole = !matches!(kind, Transfer::Region { zero: false });
    let mut comparable = false;
    let mut exact = false;
    let mut distinct = false;
    if let Some(src) = from {
        let (a, b) = descriptions(src, to);
        distinct = src.as_raw() != to.as_raw();
        comparable = whole && distinct && equal_flat(&a, &b);
        exact = comparable && native(&a);
    }
    audit(|t| {
        count(
            &mut t.copies,
            [
                u64::from(!region),
                region as u64,
                u64::from(from.is_none()),
                distinct as u64,
                whole as u64,
                comparable as u64,
                exact as u64,
                u64::from(exact && region),
            ],
        )
    });
    if comparable && !list.compute {
        receipt(list, to, Action::Copy, 0, exact);
    }
}

// A whole-view clear and a single rectangle spanning that exact one-plane
// typed mip have identical destinations. Other views retain the original slice.
fn full(d: &D3D12_RESOURCE_DESC, rects: Option<&[RECT]>) -> bool {
    match rects {
        None => true,
        Some([r]) => {
            r.left == 0
                && r.top == 0
                && i64::from(r.right) == d.Width as i64
                && i64::from(r.bottom) == i64::from(d.Height)
        }
        _ => false,
    }
}

pub(crate) enum View<'a> {
    Color(Option<&'a D3D12_RENDER_TARGET_VIEW_DESC>),
    Depth(Option<&'a D3D12_DEPTH_STENCIL_VIEW_DESC>, u32),
}

fn supported(d: &D3D12_RESOURCE_DESC, view: &View<'_>) -> bool {
    if !flat(d) {
        return false;
    }
    match view {
        View::Color(v) => {
            if !d.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET)
                || !matches!(
                    d.Format.0,
                    2 | 10 | 16 | 24 | 26 | 28 | 34 | 41 | 49 | 54 | 61 | 87
                )
            {
                return false;
            }
            v.is_none_or(|v| {
                if v.ViewDimension != D3D12_RTV_DIMENSION_TEXTURE2D || v.Format != d.Format {
                    return false;
                }
                // SAFETY: the checked view is an ordinary Texture2D.
                let part = unsafe { v.Anonymous.Texture2D };
                part.MipSlice == 0 && part.PlaneSlice == 0
            })
        }
        View::Depth(v, flags) => {
            if *flags != 1
                || !d.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)
                || !matches!(d.Format.0, 40 | 55)
            {
                return false;
            }
            v.is_none_or(|v| {
                if v.ViewDimension != D3D12_DSV_DIMENSION_TEXTURE2D
                    || v.Format != d.Format
                    || v.Flags.0 != 0
                {
                    return false;
                }
                // SAFETY: checked the dimension above.
                unsafe { v.Anonymous.Texture2D.MipSlice == 0 }
            })
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Clear {
    depth: bool,
    explicit: bool,
    eligible: bool,
    full: bool,
    native: bool,
    pub(crate) simplified: bool,
}

impl Clear {
    pub(crate) fn plan(
        texture: &ID3D12Resource,
        view: View<'_>,
        rects: Option<&[RECT]>,
        count: u32,
        compute: bool,
    ) -> Self {
        if !crate::joint::rendering()
            || (!crate::joint::auditing()
                && !matches!(rects, Some([r]) if r.left == 0 && r.top == 0))
        {
            return Self::default();
        }
        // SAFETY: the texture is already held by the recording path.
        let d = unsafe { texture.GetDesc() };
        Self::inspect(&d, view, rects, count, compute)
    }

    fn inspect(
        d: &D3D12_RESOURCE_DESC,
        view: View<'_>,
        rects: Option<&[RECT]>,
        count: u32,
        compute: bool,
    ) -> Self {
        let depth = matches!(view, View::Depth(..));
        let explicit = rects.is_some();
        let eligible =
            !compute && supported(d, &view) && count as usize == rects.map_or(0, |rs| rs.len());
        let full = eligible && full(d, rects);
        Self {
            depth,
            explicit,
            eligible,
            full,
            native: native(d),
            simplified: full && explicit,
        }
    }

    pub(crate) fn issued(self, list: &crate::host::HostList, texture: &ID3D12Resource) {
        if self.simplified {
            hit(0);
        }
        if !crate::joint::auditing() {
            return;
        }
        let mut row = [0; 12];
        let at = if self.depth { 6 } else { 0 };
        row[at..at + 6].copy_from_slice(&[
            1,
            self.explicit as u64,
            self.eligible as u64,
            self.full as u64,
            self.simplified as u64,
            u64::from(self.full && self.native),
        ]);
        audit(|t| count(&mut t.clears, row));
        if self.full {
            receipt(
                list,
                texture,
                Action::Clear,
                u8::from(self.depth),
                self.native,
            );
        }
    }
}

// A receipt belongs to exactly one translated opcode. None of these facts
// prove allocation non-aliasing or permit eliminating a clear or copy.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Clear,
    Copy,
}

#[derive(Clone, Copy)]
struct Event {
    list: u64,
    epoch: u64,
    generation: u64,
    dest: usize,
    action: Action,
    depth: u8,
    native: bool,
}

#[derive(Clone, Copy)]
enum Pending {
    Idle,
    Armed,
    Done(Event),
    Invalid,
}

thread_local! {
    static RECEIPT: Cell<Pending> = const { Cell::new(Pending::Idle) };
}

pub(crate) fn interrupted() {
    if !matches!(RECEIPT.get(), Pending::Idle) {
        RECEIPT.set(Pending::Invalid);
    }
}

fn stamp(e: Event) {
    match RECEIPT.get() {
        Pending::Armed => RECEIPT.set(Pending::Done(e)),
        Pending::Idle => {}
        _ => RECEIPT.set(Pending::Invalid),
    }
}

fn receipt(
    list: &crate::host::HostList,
    texture: &ID3D12Resource,
    action: Action,
    depth: u8,
    native: bool,
) {
    stamp(Event {
        list: list.id(),
        epoch: list.indirect_epoch(),
        generation: crate::host::target_view_epoch(),
        dest: texture.as_raw() as usize,
        action,
        depth,
        native,
    });
}

struct Scope;
impl Drop for Scope {
    fn drop(&mut self) {
        RECEIPT.set(Pending::Idle);
    }
}

pub(crate) struct Pair {
    enabled: bool,
    last: Option<(u64, Event)>,
}

impl Pair {
    pub(crate) fn new() -> Self {
        let enabled = crate::joint::auditing();
        if enabled {
            // Any nested stream, even an empty or abandoned one, cuts the chain.
            interrupted();
        }
        Self {
            enabled,
            last: None,
        }
    }

    pub(crate) fn run(
        &mut self,
        call: u64,
        action: Option<Action>,
        execute: impl FnOnce() -> bool,
    ) -> bool {
        if !self.enabled {
            return execute();
        }
        if !matches!(RECEIPT.get(), Pending::Idle) {
            interrupted();
            self.last = None;
            return execute();
        }
        let Some(action) = action else {
            self.last = None;
            return execute();
        };
        RECEIPT.set(Pending::Armed);
        let guard = Scope;
        let closed = execute();
        let receipt = match RECEIPT.get() {
            Pending::Done(e) if !closed && e.action == action && e.list != 0 && e.dest != 0 => {
                Some(e)
            }
            _ => None,
        };
        drop(guard);
        let row = self.observe(call, receipt);
        audit(|t| count(&mut t.adjacent, row));
        closed
    }

    fn observe(&mut self, call: u64, receipt: Option<Event>) -> [u64; 8] {
        let mut row = [0; 8];
        let last = self.last.take();
        let Some(e) = receipt else {
            row[2] = 1;
            return row;
        };
        let clear = e.action == Action::Clear;
        row[usize::from(!clear)] = 1;
        if clear {
            self.last = Some((call, e));
        }
        if let Some((n, prev)) = last
            && n.checked_add(1) == Some(call)
            && e.list == prev.list
            && prev.epoch.checked_add(1) == Some(e.epoch)
            && e.generation == prev.generation
        {
            row[3] = 1;
            if e.dest == prev.dest && (!clear || prev.depth == e.depth) {
                row[4] = 1;
                row[if clear { 5 } else { 6 }] = 1;
                row[7] = u64::from(prev.native && e.native);
            }
        }
        row
    }
}

#[cfg(not(feature = "continuation"))]
pub(crate) mod retained;

// Secondary victims of the four hot entries. Ordinary and joint recordings
// use only the raw layout. The separate compact trial reserves its tables
// before prediction and resets them before this call records. Never retain
// results across calls. Only the full key can establish a hit.
pub(crate) struct Extra<const N: usize> {
    base: u64,
    end: u64,
    slots: [Option<(u64, [u32; N], u64)>; 16],
    #[cfg(not(feature = "continuation"))]
    table: Option<retained::Table<N>>,
    #[cfg(not(feature = "continuation"))]
    layout: retained::Layout,
    hits: u64,
    bytes: u64,
}

impl<const N: usize> Extra<N> {
    pub(crate) fn new(base: u64, decoded: u64, packed: bool) -> Option<Self> {
        if packed
            || !matches!(N, 4 | 5)
            || base == 0
            || base & 255 != 0
            || decoded == 0
            || decoded & 255 != 0
        {
            return None;
        }
        Some(Self {
            base,
            end: base.checked_add(decoded)?,
            slots: [None; 16],
            #[cfg(not(feature = "continuation"))]
            table: None,
            #[cfg(not(feature = "continuation"))]
            layout: retained::Layout::Raw,
            hits: 0,
            bytes: 0,
        })
    }

    fn slot(src: u64, words: [u32; N]) -> usize {
        ((src >> 4) ^ (src >> 12) ^ (src >> 20) ^ u64::from(words[0])) as usize & 15
    }

    fn extent(source: u64, words: [u32; N]) -> Option<u64> {
        if source == 0 || source & 15 != 0 || words[0] == 0 || words[2] >= 16 {
            return None;
        }
        let units = match N {
            5 if words[1] <= 1
                && words[2] % 4 == 0
                && words[3] != 0
                && (12..=u32::MAX - 16).contains(&words[4]) =>
            {
                source.checked_add(u64::from(words[2]) + u64::from(words[4]))?;
                words[0].div_ceil(2)
            }
            4 if words[1] >= 8 && (words[1] | words[2]) & 3 == 0 && words[3] == 0 => {
                let end = (words[0] - 1)
                    .checked_mul(words[1])?
                    .checked_add(40 + words[2])?;
                source.checked_add(u64::from(end))?;
                words[0]
            }
            _ => return None,
        };
        if units.div_ceil(64) > 65535 {
            return None;
        }
        Some((u64::from(units) * 12).next_multiple_of(256))
    }

    pub(crate) fn keep(&mut self, item: (u64, [u32; N], u64)) {
        let slot = Self::slot(item.0, item.1);
        #[cfg(not(feature = "continuation"))]
        if let (Some(table), Some(old)) = (&mut self.table, self.slots[slot])
            && (old.0, old.1) != (item.0, item.1)
        {
            table.keep(old);
        }
        self.slots[slot] = Some(item);
    }

    pub(crate) fn find(&mut self, source: u64, words: [u32; N], next: u64) -> Option<u64> {
        let primary = self.slots[Self::slot(source, words)];
        #[cfg(feature = "continuation")]
        let (old, params, output) = primary?;
        #[cfg(not(feature = "continuation"))]
        let ((old, params, output), recovered) = match primary {
            Some(item) if item.0 == source && item.1 == words => (item, false),
            _ => (self.table.as_mut()?.find(source, words)?, true),
        };
        if old != source || params != words || output < self.base || (output | next) & 255 != 0 {
            return None;
        }
        let len = Self::extent(source, words)?;
        // Raw hits leave a complete hole. A packed hit consumes no
        // reservation, even at the exact end of the logical allocation.
        #[cfg(feature = "continuation")]
        let raw = true;
        #[cfg(not(feature = "continuation"))]
        let raw = self.layout == retained::Layout::Raw;
        if output.checked_add(len)? > next || (if raw { next.checked_add(len)? } else { next }) > self.end {
            return None;
        }
        #[cfg(not(feature = "continuation"))]
        if recovered && !self.forecasting() {
            retained::recovered();
        } else if let Some(table) = &mut self.table {
            table.resume();
        }
        self.hits += 1;
        self.bytes += len;
        Some(output)
    }
}

// Local to one uninterrupted sequence of decoder dispatches. The cursor,
// output UAV, every barrier and the full original root key stay authoritative.
pub(crate) struct Roots<const N: usize> {
    last: Option<(u64, [u32; N])>,
    active: bool,
    issued: u64,
    saved_constants: u64,
    saved_src: u64,
}

impl<const N: usize> Roots<N> {
    pub(crate) fn new(active: bool) -> Self {
        Self {
            active,
            last: None,
            issued: 0,
            saved_constants: 0,
            saved_src: 0,
        }
    }

    pub(crate) fn changed(&mut self, source: u64, words: [u32; N]) -> (bool, bool) {
        if !self.active {
            return (true, true);
        }
        self.issued += 1;
        let Some((old, params)) = self.last.replace((source, words)) else {
            return (true, true);
        };
        let change = (words != params, source == 0 || source != old);
        self.saved_constants += u64::from(!change.0);
        self.saved_src += u64::from(!change.1);
        change
    }

    pub(crate) fn stats(&self, attempts: u64, extra: Option<&Extra<N>>) -> [u64; 6] {
        let (hits, bytes) = extra.map_or((0, 0), |x| (x.hits, x.bytes));
        [
            attempts,
            self.issued,
            hits,
            self.saved_constants,
            self.saved_src,
            bytes,
        ]
    }
}

pub(crate) fn decoders(index: [u64; 6], position: [u64; 6], packed: bool) {
    let mut row = [0; 16];
    row[..6].copy_from_slice(&index);
    row[6..12].copy_from_slice(&position);
    row[14] = 1;
    row[15] = u64::from(packed);
    audit(|t| count(&mut t.rt, row));
}

#[derive(Default)]
pub(crate) struct Transforms {
    previous: Option<(u64, [u32; 12])>,
    saved: u64,
}

impl Transforms {
    pub(crate) fn address(&mut self, at: u64, bytes: [u32; 12]) -> u64 {
        if at == 0 || at & 15 != 0 || at.checked_add(48).is_none() {
            self.previous = None;
            return at;
        }
        if let Some((address, old)) = self.previous
            && old == bytes
            && address.checked_add(48).is_some_and(|end| end <= at)
        {
            self.saved += 1;
            return address;
        }
        self.previous = Some((at, bytes));
        at
    }

    pub(crate) fn finish(self, count_transforms: u64) {
        if self.saved > 0 {
            hit(3);
        }
        if crate::joint::auditing() {
            let mut row = [0; 16];
            row[12] = count_transforms;
            row[13] = self.saved;
            audit(|t| count(&mut t.rt, row));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC};

    fn target() -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 3440,
            Height: 1440,
            MipLevels: 1,
            DepthOrArraySize: 1,
            Format: DXGI_FORMAT(10),
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            ..Default::default()
        }
    }

    #[test]
    fn joint_whole_only_single_typed_current_view() {
        let d = target();
        let r = RECT {
            left: 0,
            top: 0,
            right: 3440,
            bottom: 1440,
        };
        let ok = |d: &D3D12_RESOURCE_DESC, rs: &[RECT]| {
            Clear::inspect(d, View::Color(None), Some(rs), rs.len() as u32, false).simplified
        };
        assert!(ok(&d, &[r]));
        assert!(!ok(&d, &[]));
        assert!(!ok(&d, &[r, r]));
        assert!(!Clear::inspect(&d, View::Color(None), Some(&[r]), 1, true).simplified);
        assert!(!Clear::inspect(&d, View::Color(None), Some(&[r]), 0, false).eligible);
        assert!(!Clear::inspect(&d, View::Color(None), None, 1, false).eligible);
        let plain = Clear::inspect(&d, View::Color(None), None, 0, false);
        assert!(plain.full && !plain.simplified);
        for fail in [
            RECT { left: -1, ..r },
            RECT { top: 1, ..r },
            RECT { right: 3439, ..r },
            RECT { bottom: 1441, ..r },
            RECT {
                bottom: i32::MIN,
                ..r
            },
        ] {
            assert!(!ok(&d, &[fail]));
        }
        for fail in [
            D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE3D,
                ..d
            },
            D3D12_RESOURCE_DESC { MipLevels: 2, ..d },
            D3D12_RESOURCE_DESC {
                DepthOrArraySize: 2,
                ..d
            },
            D3D12_RESOURCE_DESC {
                Format: DXGI_FORMAT(9),
                ..d
            },
            D3D12_RESOURCE_DESC {
                Flags: D3D12_RESOURCE_FLAG_NONE,
                ..d
            },
            D3D12_RESOURCE_DESC {
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 4,
                    Quality: 0,
                },
                ..d
            },
            D3D12_RESOURCE_DESC {
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 1,
                },
                ..d
            },
        ] {
            assert!(!ok(&fail, &[r]));
        }
        let mut v = D3D12_RENDER_TARGET_VIEW_DESC {
            Format: d.Format,
            ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        let good = |v: &D3D12_RENDER_TARGET_VIEW_DESC| supported(&d, &View::Color(Some(v)));
        assert!(good(&v));
        v.Anonymous.Texture2D = D3D12_TEX2D_RTV {
            MipSlice: 1,
            PlaneSlice: 0,
        };
        assert!(!good(&v));
        v.Anonymous.Texture2D = D3D12_TEX2D_RTV {
            MipSlice: 0,
            PlaneSlice: 1,
        };
        assert!(!good(&v));
        v.Anonymous.Texture2D = D3D12_TEX2D_RTV::default();
        v.Format = DXGI_FORMAT(28);
        assert!(!good(&v));
        v.Format = d.Format;
        v.ViewDimension = D3D12_RTV_DIMENSION_TEXTURE2DARRAY;
        assert!(!good(&v));
    }

    #[test]
    fn joint_depth_requires_single_writable_depth_plane_only() {
        let d = D3D12_RESOURCE_DESC {
            Flags: D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
            Format: DXGI_FORMAT(40),
            ..target()
        };
        let mut v = D3D12_DEPTH_STENCIL_VIEW_DESC {
            Format: d.Format,
            ViewDimension: D3D12_DSV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        assert!(supported(&d, &View::Depth(Some(&v), 1)));
        for flags in [0, 2, 3, 5, u32::MAX] {
            assert!(!supported(&d, &View::Depth(Some(&v), flags)));
        }
        v.Anonymous.Texture2D = D3D12_TEX2D_DSV { MipSlice: 1 };
        assert!(!supported(&d, &View::Depth(Some(&v), 1)));
        v.Anonymous.Texture2D = D3D12_TEX2D_DSV::default();
        v.Flags = D3D12_DSV_FLAG_READ_ONLY_DEPTH;
        assert!(!supported(&d, &View::Depth(Some(&v), 1)));
        let stencil = D3D12_RESOURCE_DESC {
            Format: DXGI_FORMAT(45),
            ..d
        };
        assert!(!supported(&stencil, &View::Depth(None, 1)));
        assert!(!equal_flat(&stencil, &stencil));
        assert!(native(&d) && equal_flat(&d, &d));
        assert!(!equal_flat(&d, &target()));
        assert!(!equal_flat(&d, &D3D12_RESOURCE_DESC { Width: 3441, ..d }));
    }

    fn clear() -> Event {
        Event {
            list: 3,
            epoch: 1,
            generation: 4,
            action: Action::Clear,
            dest: 9,
            depth: 0,
            native: true,
        }
    }

    fn pair() -> Pair {
        Pair {
            enabled: true,
            last: None,
        }
    }

    #[test]
    fn joint_observation_requires_contiguous_ordinals_and_real_success() {
        let a = clear();
        let b = Event { epoch: 2, ..a };
        for bad in [
            Event { list: 2, ..b },
            Event { generation: 5, ..b },
            Event { epoch: 1, ..b },
            Event { epoch: 3, ..b },
            Event { dest: 10, ..b },
            Event { depth: 1, ..b },
        ] {
            let mut p = pair();
            p.observe(1, Some(a));
            assert_eq!(p.observe(2, Some(bad))[4], 0);
        }
        let mut p = pair();
        p.observe(1, Some(a));
        assert_eq!(p.observe(3, Some(b))[4], 0);
        p.observe(4, Some(a));
        p.observe(5, None);
        assert_eq!(p.observe(6, Some(b))[4], 0);
        p.observe(u64::MAX, Some(a));
        assert_eq!(p.observe(0, Some(b))[4], 0);
        p.observe(
            1,
            Some(Event {
                epoch: u64::MAX,
                ..a
            }),
        );
        assert_eq!(p.observe(2, Some(Event { epoch: 0, ..b }))[4], 0);
        p.observe(7, Some(a));
        assert_eq!(p.observe(8, Some(b)), [1, 0, 0, 1, 1, 1, 0, 1]);
        assert_eq!(
            p.observe(
                9,
                Some(Event {
                    action: Action::Copy,
                    epoch: 3,
                    ..b
                })
            ),
            [0, 1, 0, 1, 1, 0, 1, 1]
        );
        assert!(p.last.is_none());
    }

    #[test]
    fn joint_opaque_or_nested_calls_never_bridge_receipts_or_change_return_value() {
        let mut p = pair();
        let a = clear();
        let mut ran = 0;
        for i in 0..9 {
            p.last = Some((1, a));
            let expected = match i {
                0 => None,
                1 => Some(Action::Copy),
                _ => Some(Action::Clear),
            };
            let closed = p.run(2, expected, || {
                ran += 1;
                if i != 2 {
                    stamp(a);
                }
                match i {
                    3 => interrupted(),
                    4 => stamp(a),
                    5 => {
                        pair().run(1, None, || false);
                    }
                    6 => {
                        pair().run(1, Some(Action::Clear), || {
                            stamp(a);
                            false
                        });
                    }
                    7 => return true,
                    _ => {}
                }
                false
            });
            assert_eq!(closed, i == 7);
            assert_eq!(p.last.is_some(), i == 8);
            assert!(matches!(RECEIPT.get(), Pending::Idle));
        }
        assert_eq!(ran, 9);
    }

    #[test]
    fn joint_decoder_rejects_collisions_corrupt_ranges_and_stale_slots() {
        let words = [65, 16, 8, 0];
        let src = 0x1000;
        let mut x = Extra::<4>::new(256, 4096, false).unwrap();
        assert!(Extra::<5>::new(0, 512, false).is_none());
        assert!(Extra::<4>::new(256, 512, true).is_none());
        assert!(Extra::<4>::new(1, 512, false).is_none());
        assert!(Extra::<4>::new(256, 511, false).is_none());
        assert!(Extra::<4>::new(u64::MAX - 255, 512, false).is_none());
        assert!(Extra::<3>::new(256, 512, false).is_none());
        assert!(Extra::<5>::extent(src, [1, 2, 0, 3, 12]).is_none());
        assert!(Extra::<5>::extent(src, [1, 1, 0, 3, 8]).is_none());
        for bad in [
            [0, 16, 8, 0],
            [65, 7, 8, 0],
            [65, 16, 16, 0],
            [65, 16, 0, 1],
            [65, u32::MAX - 3, 0, 0],
            [4194241, 16, 0, 0],
        ] {
            assert!(Extra::<4>::extent(src, bad).is_none());
        }
        assert_eq!(Extra::<4>::extent(src, words), Some(1024));
        x.keep((src, words, 256));
        for next in [0, 256, 512, 1024, 1281, 4096, 4352] {
            assert!(x.find(src, words, next).is_none());
        }
        assert_eq!(x.find(src, words, 1280), Some(256));
        let other = src | (1 << 32);
        assert_eq!(Extra::<4>::slot(src, words), Extra::<4>::slot(other, words));
        x.keep((other, words, 256));
        assert!(x.find(src, words, 1280).is_none());
        assert_eq!(x.find(other, words, 1280), Some(256));
        x.keep((src, words, 0));
        assert!(x.find(src, words, 1280).is_none());
        assert_eq!((x.hits, x.bytes), (2, 2048));
    }

    #[test]
    fn joint_roots_never_inherit_or_omit_changed_payloads() {
        let mut r = Roots::<4>::new(true);
        let a = [4, 16, 0, 0];
        let b = [5, 16, 0, 0];
        assert_eq!(r.changed(16, a), (true, true));
        assert_eq!(r.changed(32, a), (false, true));
        assert_eq!(r.changed(32, b), (true, false));
        assert_eq!(r.changed(16, a), (true, true));
        assert_eq!(r.stats(4, None), [4, 4, 0, 1, 1, 0]);
        assert_eq!(Roots::new(true).changed(16, a), (true, true));
        let mut off = Roots::new(false);
        assert_eq!(off.changed(16, a), (true, true));
        assert_eq!(off.changed(16, a), (true, true));
    }

    #[test]
    fn joint_transform_reuse_is_bitwise_local_and_keeps_boundaries() {
        let mut t = Transforms::default();
        let mut a = [0; 12];
        a[0] = 0x7fc00001;
        assert_eq!(t.address(256, a), 256);
        assert_eq!(t.address(304, a), 256);
        assert_eq!(t.address(352, a), 256);
        a[11] = 0x80000000;
        assert_eq!(t.address(400, a), 400);
        a[0] = 0x7fc00002;
        assert_eq!(t.address(448, a), 448);
        assert_eq!(t.address(464, a), 464);
        assert_eq!(t.address(513, a), 513);
        assert_eq!(t.address(576, a), 576);
        assert_eq!(t.address(0, a), 0);
        assert_eq!(t.address(u64::MAX - 15, a), u64::MAX - 15);
        assert_eq!(Transforms::default().address(624, a), 624);
        assert_eq!(t.saved, 2);
    }
}
