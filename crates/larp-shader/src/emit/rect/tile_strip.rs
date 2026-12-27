//! G44. An offline-only alternative for the position-only geometry adapter.
//! The normal renderer may ask about signatures, never build this variant.
use super::{Attr, Bin, Container, FourCC, Shader, SigElement, Term, V, build_form, rect_list_gs};
use crate::dxbc::u32_at;

const FAMILIES: [u64; 4] = [
    0x1d7b30217b395cd8,
    0x23f70fe3863757dc,
    0x25ebc92075b62822,
    0x72c739b61097456d,
];

pub(super) fn position_only(elements: &[SigElement]) -> bool {
    let [e] = elements else { return false };
    e.name.eq_ignore_ascii_case("SV_Position")
        && e.index == 0
        && e.kind == 3
        && e.comp == 9
        && !e.half
        && e.row == Some(0)
        && e.col == 0
        && e.cols == 4
}

fn stage(bytes: &[u8], kind: u32) -> Option<Container<'_>> {
    let c = Container::parse(bytes).ok()?;
    let parts = [
        FourCC::SFI0,
        FourCC::ISG1,
        FourCC::OSG1,
        FourCC::PSV0,
        FourCC::HASH,
        FourCC::DXIL,
    ];
    if c.size != bytes.len() || !c.parts.iter().map(|p| p.fourcc).eq(parts) {
        return None;
    }
    let dx = c.part(FourCC::DXIL)?.data;
    let psv = c.part(FourCC::PSV0)?.data;
    if dx.len() < 28
        || dx.len() % 4 != 0
        || u32_at(dx, 0).ok()? != (kind << 16 | 0x66)
        || u32_at(dx, 4).ok()? as usize != dx.len() / 4
        || &dx[8..12] != b"DXIL"
        || u32_at(dx, 12).ok()? != 0x106
        || u32_at(dx, 16).ok()? != 16
        || u32_at(dx, 20).ok()? as usize != dx.len() - 24
        || psv.len() < 40
        || !(36..=psv.len() - 4).contains(&(u32_at(psv, 0).ok()? as usize))
        || c.part(FourCC::SFI0)?.data.len() != 8
    {
        return None;
    }
    Some(c)
}

fn position(c: &Container<'_>, io: FourCC) -> Option<Vec<SigElement>> {
    let b = c.part(io)?.data;
    let input = io == FourCC::ISG1;
    let psv = c.part(FourCC::PSV0)?.data;
    // Bound count and header before calling the shared signature parser.
    if psv[if input { 32 } else { 33 }] != 1
        || u32_at(b, 0).ok()? != 1
        || u32_at(b, 4).ok()? != 8
        || b.len() < 40
        || b[32] != 15
        || (!input && b[33] != 0)
        || b[33] & !15 != 0
        || u32_at(b, 12).ok()? != 40
        || !b.get(40..)?.starts_with(b"SV_Position\0")
    {
        return None;
    }
    let elements = crate::emit::signature(b).ok()?;
    position_only(&elements).then_some(elements)
}

fn checked(
    vertex: u64,
    vs: &[u8],
    ps: &[u8],
    gs: &[u8],
) -> Option<(Vec<SigElement>, Vec<SigElement>)> {
    if !FAMILIES.contains(&vertex) {
        return None;
    }
    let vs = stage(vs, 1)?;
    let ps = stage(ps, 0)?;
    let gs = stage(gs, 2)?;
    let flags = u32_at(ps.part(FourCC::SFI0)?.data, 0).ok()?;
    let psv = gs.part(FourCC::PSV0)?.data;
    if flags & 0x2_0000 != 0 || psv[30..32] != 4u16.to_le_bytes() {
        return None;
    }
    let outputs = position(&vs, FourCC::OSG1)?;
    position(&gs, FourCC::ISG1)?;
    position(&gs, FourCC::OSG1)?;
    let mut inputs = position(&ps, FourCC::ISG1)?;
    let modes = crate::emit::psv_interps(ps.part(FourCC::PSV0)?.data, true)?;
    if modes.len() != 1 || modes.get(&(true, 0, 0, 0)) != Some(&4) {
        return None;
    }
    inputs[0].interp = 4;
    Some((outputs, inputs))
}

/// Static signature eligibility for the private observer. Does not prove
/// the program ran or that an alternate is fit for use by a driver.
pub fn tile_strip_eligible(vertex: u64, vs: &[u8], ps: &[u8], gs: &[u8]) -> bool {
    checked(vertex, vs, ps, gs).is_some()
}

fn only_code_changed(stock: &[u8], candidate: &[u8]) -> bool {
    let (Some(a), Some(b)) = (stage(stock, 2), stage(candidate, 2)) else {
        return false;
    };
    a.version == b.version
        && a.parts.iter().zip(&b.parts).all(|(l, r)| {
            l.fourcc == r.fourcc
                && if l.fourcc == FourCC::DXIL {
                    l.data != r.data
                } else {
                    l.data == r.data
                }
        })
}

/// Offline validation only. Require a byte-for-byte regenerated ordinary
/// geometry shader, ignoring only the validator's 16-byte DXBC checksum.
pub fn trial_tile_strip(vertex: u64, vs: &[u8], ps: &[u8], stock: &[u8]) -> Option<Vec<u8>> {
    let (outputs, wanted) = checked(vertex, vs, ps, stock)?;
    let ordinary = rect_list_gs(vs, Some(ps)).ok()?;
    if ordinary.get(..4)? != stock.get(..4)? || ordinary.get(20..)? != stock.get(20..)? {
        return None;
    }
    let candidate = build_form(outputs, &wanted, false, true).ok()?;
    only_code_changed(stock, &candidate).then_some(candidate)
}

// For each possible corner, order the two operands of Add and the
// right operand of Sub exactly as in rect::build_form. The fourth element
// of the corresponding input vector is that computed opposite.
const OPERANDS: [[usize; 3]; 3] = [[1, 2, 0], [2, 0, 1], [0, 1, 2]];
const ORDER: [[usize; 4]; 3] = [[1, 3, 0, 2], [1, 2, 0, 3], [2, 0, 1, 3]];

pub(super) fn emit(mut s: Shader, columns: &[[V; 3]], corner: [V; 3], is_rect: V) -> Vec<u8> {
    let entry = s.entry;
    let first = s.m.new_block();
    let second = s.m.new_block();
    let arms = [s.m.new_block(), s.m.new_block(), s.m.new_block()];
    let join = s.m.new_block();
    let fourth = s.m.new_block();
    let end = s.m.new_block();
    // Use the ordinary predicates verbatim. When all three are false
    // (including rejected tiles) emit the three original vertices.
    s.m.terminate(entry, Term::CondBr(is_rect, first, join));
    s.m.terminate(first, Term::CondBr(corner[0], arms[0], second));
    s.m.terminate(second, Term::CondBr(corner[1], arms[1], arms[2]));
    let mut out = Vec::with_capacity(4);
    for &p in columns {
        let mut ordered = [[p[0]; 4]; 3];
        for k in 0..3 {
            let [a, b, c] = OPERANDS[k];
            let sum = s.m.bin(arms[k], Bin::Add, p[a], p[b]);
            let opposite = s.m.bin(arms[k], Bin::Sub, sum, p[c]);
            let values = [p[0], p[1], p[2], opposite];
            ordered[k] = ORDER[k].map(|i| values[i]);
        }
        let fallback = [p[0], p[1], p[2], p[0]];
        let mut emitted = fallback;
        for i in 0..4 {
            let phi = s.m.phi(join, s.t.f32);
            let mut incoming = vec![(fallback[i], entry)];
            incoming.extend((0..3).map(|k| (ordered[k][i], arms[k])));
            s.m.set_phi(phi, incoming);
            emitted[i] = phi;
        }
        out.push(emitted);
    }
    for arm in arms {
        s.m.terminate(arm, Term::Br(join));
    }
    let stream = s.m.i8(0);
    for i in 0..4 {
        let block = if i == 3 { fourth } else { join };
        for (col, values) in out.iter().enumerate() {
            let args = [s.m.i32(0), s.m.i32(0), s.m.i8(col as u8), values[i]];
            s.op(block, "storeOutput.f32", Attr::NoUnwind, s.t.void, 5, &args);
        }
        s.op(block, "emitStream", Attr::NoUnwind, s.t.void, 97, &[stream]);
    }
    s.m.terminate(join, Term::CondBr(is_rect, fourth, end));
    s.m.terminate(fourth, Term::Br(end));
    s.m.terminate(end, Term::Ret);
    s.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn position_input() -> SigElement {
        SigElement {
            name: "SV_Position".into(),
            index: 0,
            kind: 3,
            comp: 9,
            interp: 4,
            row: Some(0),
            col: 0,
            cols: 4,
            usage: 15,
            half: false,
        }
    }

    #[test]
    fn tile_strip_preserves_original_operand_order_and_stream() {
        let original: [[usize; 3]; 3] = [[1, 2, 0], [2, 0, 1], [0, 1, 2]];
        for k in 0..3 {
            let corners = [k == 0, k == 1, k == 2];
            let old = crate::emit::rect::strip_vertices(
                [0, 1, 2, 3],
                corners,
                k < 2,
                |predicate, yes, no| if predicate { yes } else { no },
            );
            assert_eq!(ORDER[k], old);
            assert_eq!(OPERANDS[k], original[k]);
        }
        let old = crate::emit::rect::strip_vertices(
            [0, 1, 2, 0],
            [false; 3],
            false,
            |predicate, yes, no| if predicate { yes } else { no },
        );
        assert_eq!(old, [0, 1, 2, 0]);
    }

    // Synthetic ordinary VS and PS. Exercise the actual DXBC/PSV checks
    // and the regenerated control check without needing captured shaders.
    fn synthetic(pixel: bool) -> Vec<u8> {
        let mut s = Shader::new(pixel);
        let b = s.entry;
        if pixel {
            s.inputs.push(position_input());
            s.outputs.push(SigElement {
                name: "SV_Target".into(),
                kind: 16,
                interp: 0,
                ..position_input()
            });
        } else {
            s.outputs.push(SigElement {
                interp: 0,
                ..position_input()
            });
        }
        for col in 0..4 {
            let value = if pixel {
                let args = [s.m.i32(0), s.m.i32(0), s.m.i8(col), s.m.undef(s.t.i32)];
                s.op(b, "loadInput.f32", Attr::ReadNone, s.t.f32, 4, &args)
            } else {
                s.m.f32(if col == 3 { 1.0f32.to_bits() } else { 0 })
            };
            let args = [s.m.i32(0), s.m.i32(0), s.m.i8(col), value];
            s.op(b, "storeOutput.f32", Attr::NoUnwind, s.t.void, 5, &args);
        }
        s.m.terminate(b, Term::Ret);
        s.finish()
    }

    #[test]
    fn tile_strip_admits_an_ordinary_pair_and_refuses_a_substituted_gs() {
        let (vs, ps) = (synthetic(false), synthetic(true));
        let id = FAMILIES[2];
        let gs = rect_list_gs(&vs, Some(&ps)).unwrap();
        assert!(tile_strip_eligible(id, &vs, &ps, &gs));
        let trial = trial_tile_strip(id, &vs, &ps, &gs).unwrap();
        assert!(only_code_changed(&gs, &trial));
        assert!(trial_tile_strip(id, &vs, &ps, &trial).is_none());
        assert!(!tile_strip_eligible(0, &vs, &ps, &gs));
        assert!(!tile_strip_eligible(id, &ps, &vs, &gs));
        assert!(!tile_strip_eligible(id, &vs, &ps[..ps.len() - 1], &gs));
        let mut damaged = gs;
        *damaged.last_mut().unwrap() ^= 1;
        assert!(trial_tile_strip(id, &vs, &ps, &damaged).is_none());
    }

    #[test]
    fn tile_strip_offline_form_changes_only_code_and_keeps_validator_contract() {
        let p = position_input();
        let mut control =
            build_form(vec![p.clone()], std::slice::from_ref(&p), false, false).unwrap();
        let mut trial = build_form(vec![p.clone()], std::slice::from_ref(&p), false, true).unwrap();
        assert!(only_code_changed(&control, &trial));
        assert!(!only_code_changed(&control, &control));
        let gs = stage(&trial, 2).unwrap();
        assert!(position(&gs, FourCC::ISG1).is_some());
        assert!(position(&gs, FourCC::OSG1).is_some());
        assert_eq!(
            &gs.part(FourCC::PSV0).unwrap().data[30..32],
            &4u16.to_le_bytes()
        );
        if let Some(path) = crate::emit::validator::Validator::default_path() {
            let mut validator = crate::emit::validator::Validator::load(Some(&path)).unwrap();
            validator.validate(&mut control).unwrap();
            validator.validate(&mut trial).unwrap();
            assert!(only_code_changed(&control, &trial));
        }
    }

    #[test]
    fn tile_strip_rejects_wrong_stage_and_sensitive_interfaces() {
        let p = position_input();
        let stock = build_form(vec![p.clone()], std::slice::from_ref(&p), false, false).unwrap();
        assert!(!tile_strip_eligible(FAMILIES[2], &stock, &stock, &stock));
        assert!(trial_tile_strip(FAMILIES[2], &stock, &stock, &stock).is_none());
        assert!(trial_tile_strip(0, &[], &[], &[]).is_none());
        assert!(build_form(vec![p.clone()], std::slice::from_ref(&p), true, true).is_err());
        for input in [
            SigElement {
                interp: 1,
                ..p.clone()
            },
            SigElement {
                kind: 10,
                ..p.clone()
            },
            SigElement {
                row: Some(1),
                ..p.clone()
            },
            SigElement {
                half: true,
                ..p.clone()
            },
            SigElement {
                kind: 28,
                ..p.clone()
            },
            SigElement {
                cols: 3,
                ..p.clone()
            },
        ] {
            assert!(build_form(vec![p.clone()], &[input], false, true).is_err());
        }
    }
}
