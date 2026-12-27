//! Private offline compute compiler comparison. A result is never a permission
//! to bind it or populate a regular compiler cache. In particular, an aligned
//! form still needs the zero final promoted-offset word at *every* dispatch.
use super::{Module, guard_sat, material_flags, srv_bias, wave_pred};
use crate::emit::{self, HostShader, HwStage, UserData, by_hash::{self, OptProfile}};
use std::cell::Cell;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Late {
    FlagsAndSat,
    Flags,
    Saturate,
    Vote,
    Aligned,
    VoteFlags,
    PairFlags,
    VoteSchedule,
}

#[derive(Debug, Clone, Copy)]
struct Rule {
    late: Late,
    sites: u32,
    stock: &'static str,
    basis: &'static str,
    components: &'static [&'static str],
}

fn rule(id: u64, index: u32) -> Option<Rule> {
    let (late, sites, stock, basis, components): (Late,u32,&'static str,&'static str,&'static [&'static str]) = match (id, index) {
        (0x0a5ecfee6b79e13b, 2) => (Late::Flags, 1,
            "45e82a95b822575ae1fc16d1cd404bc801baaeab220406c60bbb93b09b5fb5af",
            "a98b77432f6c1360fbce26c30a0e471e58e6fb492d821ba5fd17c6ebd06b28d3", &["255fee1e2f28ddb718f1c4170b5532e6cbf480e83c6aa8bc28a39ead5447394d"]),
        (0x0c028454b58543f0, 1) => (Late::Aligned, 9,
            "abcb6ba652627f7b157a17f031d5dce703c3bb3b0b1fdd3dce5375ca49280165",
            "fb463d01f9c6bc1eddea1503e17c2c19e91ef8fb15e345e53c73733b996b25a1", &["a204844473e206a616b0fbd8b62e8641f1b8690eeec5a8e0f905eb8c28406c97"]),
        (0x0c028454b58543f0, 2) => (Late::Aligned, 9,
            "abcb6ba652627f7b157a17f031d5dce703c3bb3b0b1fdd3dce5375ca49280165",
            "8182e71e5c4090b3c7c102894d82154ce36a2a8511d1c1ced7544cd971df902f", &["a204844473e206a616b0fbd8b62e8641f1b8690eeec5a8e0f905eb8c28406c97"]),
        (0x0c028454b58543f0, 4) => (Late::Aligned, 9,
            "abcb6ba652627f7b157a17f031d5dce703c3bb3b0b1fdd3dce5375ca49280165",
            "4a928d68a427d5e051d097a4070c49fe5337e1ea42051b6846ef22b0cf02eae4", &["a204844473e206a616b0fbd8b62e8641f1b8690eeec5a8e0f905eb8c28406c97"]),
        (0x0c028454b58543f0, 7) => (Late::Aligned, 9,
            "abcb6ba652627f7b157a17f031d5dce703c3bb3b0b1fdd3dce5375ca49280165",
            "c3d6ce398652659791fac143b348c1ac0d97e2a49fed2776c1771ee5d62fb1c1", &["a204844473e206a616b0fbd8b62e8641f1b8690eeec5a8e0f905eb8c28406c97"]),
        (0x0c028454b58543f0, 11) => (Late::Aligned, 9,
            "abcb6ba652627f7b157a17f031d5dce703c3bb3b0b1fdd3dce5375ca49280165",
            "b1f3fd2729e686afcce3ed6bb717c3e65a2c5bbead0014e0cf202e5d09750509", &["a204844473e206a616b0fbd8b62e8641f1b8690eeec5a8e0f905eb8c28406c97"]),
        (0x17e736204a05a105, 2) => (Late::Aligned, 3,
            "f467d7aabd95ec0cda900f0ee3396a4f858445d17fe5db4cb4ed9a14fc126cd8",
            "2dc610f5f91379e1187ad6629c39c09a1298ddbc1ce8c286ec241d33e0599406", &["b38a102c6e2a0ac90b9926632e92a9685af3aa98446d90eec5e50af2fb532dac"]),
        (0x17e736204a05a105, 4) => (Late::Aligned, 3,
            "f467d7aabd95ec0cda900f0ee3396a4f858445d17fe5db4cb4ed9a14fc126cd8",
            "25e79ef3cc7ca2b16c11c9e3e991115b83f370b6ffb77c169491d8c09e072f89", &["b38a102c6e2a0ac90b9926632e92a9685af3aa98446d90eec5e50af2fb532dac"]),
        (0x17e736204a05a105, 7) => (Late::Aligned, 3,
            "f467d7aabd95ec0cda900f0ee3396a4f858445d17fe5db4cb4ed9a14fc126cd8",
            "5ce8ce89486ea4960d08e71ed6c6b661e0423fc7989d0cf054e70f8566ba3237", &["b38a102c6e2a0ac90b9926632e92a9685af3aa98446d90eec5e50af2fb532dac"]),
        (0x17e736204a05a105, 11) => (Late::Aligned, 3,
            "f467d7aabd95ec0cda900f0ee3396a4f858445d17fe5db4cb4ed9a14fc126cd8",
            "e9fcc4b9cd0ae6cc09ac90209f8871e26b4284180a9378a228e8c44708e405a4", &["b38a102c6e2a0ac90b9926632e92a9685af3aa98446d90eec5e50af2fb532dac"]),
        (0x39f0e9aeb156a61c, 2) => (Late::Aligned, 18,
            "22359a72af2d9446daaed606e71f68413f739f0135f64b207742652868946a61",
            "79bbe1a925fe1c2943094be42cb14da9b6917e91a77c8d6d0a38e8e149579883", &["a753ee2308022c36f215f3f82166fddd299c4ee336ef2e79f6e2ac32e7872bcc"]),
        (0x488b12f581b37bfc, 4) => (Late::Aligned, 4,
            "7d4c6e7d34c72e81698a1b48d8e9191b21c174be641d7001ff63434e9b904a3f",
            "3bdd04dd4c63a2a988403e668b8d591279a347ff07c1b219ce8878a09263f345", &["439c59e4ccad081be12a53c2377254faf5f207a0a4a20f81d52e467410f4d849"]),
        (0x4e65e4280be47b4b, 4) => (Late::Aligned, 5,
            "12e9f3a7f3949f4e2f96a356061bed585b7245cd9d621912407120753dc11bd3",
            "2f9e0e9e397dc6467b9cc2253e5184519cf31e344cbed47b46eea32c3a8af1c0", &["a694dd1a8a45c7d85c981f1f1acaa6727f94525a6fa12ae80e16a125ad9ecf54"]),
        (0x577248728544d74b, 4) => (Late::Saturate, 2,
            "b6c42d25c21d63946a46c3bb1c2171f498c16621c3dbbc6e5a494d5ac39c1810",
            "4cc717a661973df861bc0dd6c2f3f42647d090d414d03cf2a12c4e507148f190", &["91427dfd37e4235142c1a70c771a38074b0ba4a1bec97862734343c39b74398b"]),
        (0x577248728544d74b, 5) => (Late::Saturate, 2,
            "b6c42d25c21d63946a46c3bb1c2171f498c16621c3dbbc6e5a494d5ac39c1810",
            "e09a9bbcc4ac10dcc3ca99cfa3233eb02141cf0da1d46141ea6f3a8605940503", &["91427dfd37e4235142c1a70c771a38074b0ba4a1bec97862734343c39b74398b"]),
        (0x5cf00dc39042edaf, 0) => (Late::FlagsAndSat, 9,
            "f0c1d2a1c750832569a702cefb41d5a4757d8596da605ef8bd87d5d6013885e1",
            "f0c1d2a1c750832569a702cefb41d5a4757d8596da605ef8bd87d5d6013885e1", &["fca585a9ced1c217b096469932ec1d03ef30c1b97cf86cda511b9bbb9d0b54d4", "42c79839f861d9934a55098189ae07e39c469c07ef16cbaa9e8696945b99b30d"]),
        (0x7168dd781ca7efb9, 0) => (Late::FlagsAndSat, 2,
            "67d46e92d4380dcb7943049de099a868a42d13dc4ba34c0fd037c925bfa8c988",
            "67d46e92d4380dcb7943049de099a868a42d13dc4ba34c0fd037c925bfa8c988", &["6a66e2e21af5bc61da71e88fe41fc9fec91d48c1b7ed14342d50f1b8a3a4349d", "d591d4140a84be5643fac24b167a31a508c0366030d886c052e82c92cdbf223c"]),
        (0x84cab312955c0693, 2) => (Late::Aligned, 1,
            "22307ddc9ed93ca0d0f18ce72bbf97acc9f0797e399688442b75ef65b1be9470",
            "b8f7f7eb34d1807e46a216b955525d442451561a61a8ad1254f3bacca92bbd8c", &["8a3320278f1e5cb44a5e873dc25665a8ce29dca9618c91638753aa68facc459f"]),
        (0x9938c251a313fe28, 1) => (Late::Aligned, 8,
            "4be81f6cc66b1e7434097207a7ff4746b81761f2781b705b37a015414fdcacce",
            "7a720f0dec2221576bc81bb3c8148846cc72288f5e22f40e47842a92b9c0307d", &["738205c9f733d2cb7e44025c33781efc276ad50f419699651ee82af0b1947c87"]),
        (0x9938c251a313fe28, 2) => (Late::Aligned, 8,
            "4be81f6cc66b1e7434097207a7ff4746b81761f2781b705b37a015414fdcacce",
            "15d2102cebc29e3555ab45a75495649a6b42124a1b3ce4d7bf7d3976fcae2ce8", &["738205c9f733d2cb7e44025c33781efc276ad50f419699651ee82af0b1947c87"]),
        (0xa47d0bb7c7e1e8ca, 12) => (Late::Vote, 1,
            "54a57d7f38166dec32bb06f8992a1beee14991dcfe962948c3957a6f2d8ae7fa",
            "41556590e615676c9b8c1ef91296f2ae46c67428dcbef5afce491856fb5cc141", &["382e8f3b6ace43a4b3d2f1a0deea14882fc43af1348015abdaf50c49503f790d"]),
        (0xa64f464c720ebaed, 2) => (Late::Aligned, 13,
            "335d2cfb70d1c1cf12351c58abed99df58e0475f63349794327fa4459dba3da4",
            "25bde2e4754a0f3ef6af9aa88203d5e0e9d08cf5b6633e3c417990d7f72c7092", &["d535c22b92909a1bd3bd841ea0882e71bfcb5990275e9e15f9aeebde859222b0"]),
        (0xb2b1ea29bc3987db, 1) => (Late::Aligned, 6,
            "c96ecab766baea602d1e813b89b29f9ed88610806fdd68a86176729746faeb4d",
            "e04e8ebe6e874f167f0d7af6fddf6181ec70f2fa620891f7c09c1d052f5ca077", &["1930158222e737da4ac210701b67952871ad644766462a20e6a304ad833e544c"]),
        (0xb2b1ea29bc3987db, 2) => (Late::Aligned, 6,
            "c96ecab766baea602d1e813b89b29f9ed88610806fdd68a86176729746faeb4d",
            "689fea3c2f8ace8cff6f5187f068e7b0919609863f1500033e20ab2ed87755a8", &["1930158222e737da4ac210701b67952871ad644766462a20e6a304ad833e544c"]),
        (0xb2b1ea29bc3987db, 4) => (Late::Aligned, 6,
            "c96ecab766baea602d1e813b89b29f9ed88610806fdd68a86176729746faeb4d",
            "614842a6f287d8efde7abc674b41658ce14788afaa7df04d1801eed347836b3c", &["1930158222e737da4ac210701b67952871ad644766462a20e6a304ad833e544c"]),
        (0xb2b1ea29bc3987db, 7) => (Late::Aligned, 6,
            "c96ecab766baea602d1e813b89b29f9ed88610806fdd68a86176729746faeb4d",
            "e235072f728fdbaf0965cfd391ba8e37e8879aa4ca6c99a375780bff6fc38834", &["1930158222e737da4ac210701b67952871ad644766462a20e6a304ad833e544c"]),
        (0xb2b1ea29bc3987db, 11) => (Late::Aligned, 6,
            "c96ecab766baea602d1e813b89b29f9ed88610806fdd68a86176729746faeb4d",
            "cf038bce83f5562ca16ac581c7cc9d354c832b0002f5349e613506ae2afc11ff", &["1930158222e737da4ac210701b67952871ad644766462a20e6a304ad833e544c"]),
        (0xcf7a9d328289d2a8, 1) => (Late::Aligned, 7,
            "b081e645db4e6dd6beaa9d299882daa57629a546121367893fe2bf4e75d354fa",
            "ca56e66087c0a807684812b02fcbae89cbe9dddf59b855fa39e8c2f23edffc0c", &["0587ac7608d0a3bded1ed1523afd5d8eb0de5d443803c4b5610f01ff1dfd8081"]),
        (0xcf7a9d328289d2a8, 2) => (Late::Aligned, 7,
            "b081e645db4e6dd6beaa9d299882daa57629a546121367893fe2bf4e75d354fa",
            "75d3d4c8d4fa28ecf0677bed57e9839f81eda8d9d72e448aa1c9613e9d3cf174", &["0587ac7608d0a3bded1ed1523afd5d8eb0de5d443803c4b5610f01ff1dfd8081"]),
        (0xdf11dcd012cd7382, 1) => (Late::Aligned, 6,
            "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb",
            "b16a09c8a95692075cf28afaa58ec6a49d327faf5efd07df8f0bf93d051ddf02", &["a15d527aa6161d5f667da86d3a8fa035bb36d8ab8d5a3c11632937d29ddaf66a"]),
        (0xdf11dcd012cd7382, 2) => (Late::Aligned, 6,
            "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb",
            "a3d02b4999af6efade623c8c9081cc2e019fa1658190479a87b02291740261a4", &["a15d527aa6161d5f667da86d3a8fa035bb36d8ab8d5a3c11632937d29ddaf66a"]),
        (0xdf11dcd012cd7382, 4) => (Late::Aligned, 6,
            "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb",
            "84f1122413908071378ac5cb09df7782d50c3cc2df84065c18ba69c90e95e3e3", &["a15d527aa6161d5f667da86d3a8fa035bb36d8ab8d5a3c11632937d29ddaf66a"]),
        (0xdf11dcd012cd7382, 7) => (Late::Aligned, 6,
            "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb",
            "6f3a51ba4dd674ea0f107d8d104055fafd4021880de329d85b21afde0b312eff", &["a15d527aa6161d5f667da86d3a8fa035bb36d8ab8d5a3c11632937d29ddaf66a"]),
        (0xdf11dcd012cd7382, 11) => (Late::Aligned, 6,
            "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb",
            "f51185cca6c9e086158122623bcb178e18655e1d4c79b00114367ff77df52abb", &["a15d527aa6161d5f667da86d3a8fa035bb36d8ab8d5a3c11632937d29ddaf66a"]),
        (0xf802d53d26885280, 4) => (Late::Aligned, 7,
            "56a68e0fddcb96f2c5e62f3e193c5a98b50f83d115113a20e4914b790f1287d4",
            "b010fe1a5575928aaa28a0acabaa110960c114b18d6eb7cbee0046faf4e65318", &["53f7c09b40a035f1779e0e862ada28684f175e6815fed27864a8b63d38e0b075"]),
        (0x2cc4c197ee29e291, 0) => (Late::VoteFlags, 1,
            "658476c0a78d749c18be5c90aaab76132a2e728573f924d52af9360c35c6ac25",
            "f0749d85ad99a6510666be3126758a809bef55382b1343630fa5a039298bfae2", &["d1254f4fbdcb83694e4f09e4d013526678ffe3f541aa317b256b4a49799e70cd"]),
        (0xbad01f53f53248e5, 0) => (Late::PairFlags, 4,
            "6477038972a4d875f595cc80fa1a22a6bce637eaef7b955f7d784035ef5af2de",
            "f2a32b9cbca48aebf002883709c249885114a96e0d6e214a2b4003468f8f4736", &["b4434f20af0ac84c3aa262476e33462bc0877de94975f9d6d05faa10a4db9888"]),
        (0x0e90505eff274aa4, 4) => (Late::VoteSchedule, 1,
            "2dce4a8d45cabe22385e886cff34e479f5dc97ce545256166a148e248e6540bb",
            "da219aae464dce360e3c5cae44058f5dae4def6457a671020094187f143c8e2f", &["1dc266639f1744ee12d50bf2b6803b46b3b4cec3ef2f9d389267bbf1cfeaa378"]),
        _ => return None,
    };
    Some(Rule { late, sites, stock, basis, components })
}

#[derive(Clone, Copy)]
struct Request {
    id: u64,
    index: u32,
    rule: Rule,
    policy: OptProfile,
    layout: Option<srv_bias::Layout>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase { Idle, Pending, Emitting, Finishing, Nested }

thread_local! {
    static LOWERED: Cell<bool> = const { Cell::new(false) };
    static PHASE: Cell<Phase> = const { Cell::new(Phase::Idle) };
    static REQUEST: Cell<Option<Request>> = const { Cell::new(None) };
    static SITES: Cell<Option<u32>> = const { Cell::new(None) };
    static RESULT: Cell<Option<(blake3::Hash,u32)>> = const { Cell::new(None) };
}

pub(in crate::emit) struct Emission(Phase);
impl Drop for Emission {
    fn drop(&mut self) { PHASE.set(self.0); }
}

pub(in crate::emit) fn enter(id: u64, stage: HwStage) -> Option<Emission> {
    let saved = PHASE.get();
    if saved == Phase::Idle { return None }
    let mine = saved == Phase::Pending && stage == HwStage::Cs
        && REQUEST.get().is_some_and(|r| id == r.id && id != 0);
    PHASE.set(if mine { Phase::Emitting } else { Phase::Nested });
    Some(Emission(saved))
}

// A failed retry or a nested translator cannot witness an effective vote
// or a fixed-pair exchange for the form that is actually returned.
pub(in crate::emit) fn begin_attempt() {
    if PHASE.get()==Phase::Emitting {
        LOWERED.set(false);
        RESULT.set(None);
    }
}

pub(in crate::emit) fn lowering_used(pair: bool) {
    if PHASE.get()!=Phase::Emitting { return }
    if let Some(r) = REQUEST.get() && r.id==by_hash::current_hash()
        && matches!((pair,r.rule.late),
            (true,Late::PairFlags) | (false,Late::VoteFlags | Late::VoteSchedule))
        && emit::lower::compound_lowering(r.id,pair)
    {
        LOWERED.set(true);
    }
}

fn allowed(r: Request) -> bool {
    match r.rule.late {
        Late::VoteFlags | Late::PairFlags | Late::VoteSchedule => {
            LOWERED.get() && emit::supports_mesh_timing() && !super::mesh_idle::busy()
                && emit::lower::compound_lowering(r.id,r.rule.late==Late::PairFlags)
        }
        _ => clean(),
    }
}

fn clean() -> bool {
    emit::supports_mesh_timing()
        && emit::lower::srv_bias_context_clean()
        && !super::mesh_idle::busy()
}

fn active() -> Option<Request> {
    let r = REQUEST.get()?;
    (allowed(r) && by_hash::current_hash() == r.id
        && by_hash::current_opt_profile() == r.policy
        && by_hash::compound_emission(r.id, r.index, r.policy))
        .then_some(r)
}

pub(in crate::emit) fn requested(stage: HwStage, words: &[UserData], roots: &[(u8, u8, u32, u32)]) -> bool {
    if PHASE.get() != Phase::Emitting || stage != HwStage::Cs { return false }
    RESULT.set(None);
    active().is_some_and(|r| match r.rule.late {
        Late::Aligned => r.layout.is_some() && srv_bias::layout(words, roots) == r.layout,
        _ => r.layout.is_none(),
    })
}

pub(in crate::emit) fn finish_form(f: impl FnOnce() -> Vec<u8>) -> Vec<u8> {
    crate::with_translation_setting(&PHASE, Phase::Finishing, || {
        crate::with_translation_setting(&SITES, None, || {
            let bytes = f();
            RESULT.set(SITES.get().map(|n| (blake3::hash(&bytes), n)));
            bytes
        })
    })
}

// Never manufacture a partial result if either late pass does not match.
// If the second pass rejects the tentative module there is no receipt and
// the entire uncached result is discarded.
fn rewrite(m: &mut Module, r: Request) -> Option<u32> {
    let expected = r.rule.sites;
    let n = match r.rule.late {
        Late::Aligned => srv_bias::rewrite(m, r.layout?)?,
        Late::Flags | Late::VoteFlags | Late::PairFlags => material_flags::rewrite(m, r.id)?,
        // No late edit here. Both actual transforms already ran in lowering
        // and the optimizer. Distinct byte and ABI checks still apply.
        Late::VoteSchedule if LOWERED.get() => 1,
        Late::VoteSchedule => return None,
        Late::Vote => wave_pred::rewrite(m, r.id)?,
        Late::Saturate => guard_sat::rewrite(m, expected)?,
        Late::FlagsAndSat => {
            let n = expected.checked_sub(1)?;
            if guard_sat::rewrite(m, n)? != n || material_flags::rewrite(m, r.id)? != 1 { return None }
            expected
        }
    };
    (n == expected && n != 0).then_some(n)
}

pub(in crate::emit) fn apply(m: &mut Module) {
    if PHASE.get() != Phase::Finishing || m.pixel_stage || m.idle_mesh_program != 0 { return }
    SITES.set(active().and_then(|r| rewrite(m, r)));
}

fn same_interface(before: &HostShader, after: &HostShader) -> Option<()> {
    use emit::FourCC;
    if !emit::trial_mesh::same_abi(before, after) { return None }
    let (a,b) = (emit::Container::parse(&before.dxil).ok()?, emit::Container::parse(&after.dxil).ok()?);
    (a.version == b.version && a.size == before.dxil.len() && b.size == after.dxil.len()
        && a.parts.len() == b.parts.len()
        && a.parts.iter().filter(|p| p.fourcc == FourCC::DXIL).count() == 1
        && a.part(FourCC::DXIL)?.data != b.part(FourCC::DXIL)?.data
        && a.parts.iter().zip(&b.parts).all(|(x,y)| x.fourcc == y.fourcc &&
            (matches!(x.fourcc,FourCC::DXIL | FourCC::HASH) || x.data == y.data))).then_some(())
}

fn translate(container: &[u8], reference: &HostShader, index: u32) -> Option<HostShader> {
    if index == 0 { emit::translate(container).ok() } else { by_hash::schedule(container, index, reference) }
}

fn scoped<T>(req: Request, f: impl FnOnce() -> T) -> Option<T> {
    if PHASE.get() != Phase::Idle || REQUEST.get().is_some() { return None }
    Some(crate::with_translation_setting(&REQUEST, Some(req), || {
        crate::with_translation_setting(&PHASE, Phase::Pending, || {
            crate::with_translation_setting(&LOWERED, false, || {
                crate::with_translation_setting(&RESULT, None, f)
            })
        })
    }))
}

pub(in crate::emit) fn candidate(
    container: &[u8], original: &HostShader, index: u32,
) -> Option<(HostShader,u32,Option<u32>)> {
    if PHASE.get() != Phase::Idle || by_hash::current_hash() != 0 || !clean()
        || original.stage != HwStage::Cs || emit::translation_stage(container).ok()? != HwStage::Cs
    { return None }
    let id = emit::key::program_id(container);
    let rule = rule(id,index)?;
    let policy = by_hash::compound_policy(id,index)?;
    if guard_sat::normalized(&original.dxil)?.to_hex().as_str() != rule.stock { return None }
    let layout = if rule.late == Late::Aligned {
        if !emit::promote_bindings_enabled() || srv_bias::TARGETS.binary_search(&id).is_err()
            || original.promoted_srvs.iter().any(|&(reg,_,_,_)| original.root_srvs.iter().filter(|&&v| v == reg).count() != 1)
        { return None }
        Some(srv_bias::layout(&original.user_data,&original.promoted_srvs)?)
    } else { None };
    if matches!(rule.late,Late::FlagsAndSat | Late::Saturate) {
        let n = rule.sites.checked_sub(u32::from(rule.late == Late::FlagsAndSat))?;
        if guard_sat::approved(id,n)? != rule.stock { return None }
    }
    let r = Request { id, index, rule, policy, layout };
    emit::with_postfx_strips(Default::default(), || {
        if !emit::trial_mesh::same_original(original,emit::translate(container).ok()?) { return None }
        let basis = match rule.late {
            Late::VoteFlags => by_hash::translate_wave_for_timing(container)?,
            Late::PairFlags => by_hash::translate_pair_for_timing(container)?,
            Late::VoteSchedule => {
                let retained=by_hash::translate_wave_for_timing(container)?;
                same_interface(original,&retained)?;
                if guard_sat::normalized(&retained.dxil)?.to_hex().as_str()!=rule.components.first().copied()? { return None }
                translate(container,original,index)?
            }
            _ => translate(container, original,index)?,
        };
        if !clean() { return None }
        if guard_sat::normalized(&basis.dxil)?.to_hex().as_str() != rule.basis { return None }
        if rule.basis != rule.stock { same_interface(original,&basis)? }
        let (host,n) = scoped(r, || {
            let host = match rule.late {
                Late::VoteFlags => by_hash::translate_wave_for_timing(container)?,
                Late::PairFlags => by_hash::translate_pair_for_timing(container)?,
                Late::VoteSchedule => by_hash::compound_vote_schedule(container)?,
                _ => translate(container,original,index)?,
            };
            let (proof,n) = RESULT.get()?;
            (n == rule.sites && proof == blake3::hash(&host.dxil)).then_some((host,n))
        })??;
        same_interface(original,&host)?;
        let digest = guard_sat::normalized(&host.dxil)?.to_hex();
        if digest.as_str() == rule.stock || digest.as_str() == rule.basis || rule.components.contains(&digest.as_str()) {
            return None;
        }
        if rule.basis != rule.stock { same_interface(&basis,&host)? }
        if !clean() || by_hash::compound_policy(id,index)? != policy { return None }
        Some((host,n,layout.map(|l| l.word)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn combined_retained_lowering_needs_a_positive_current_attempt() {
        for (id, index, expected) in [
            (0x2cc4_c197_ee29_e291,0,Late::VoteFlags),
            (0xbad0_1f53_f532_48e5,0,Late::PairFlags),
            (0x0e90_505e_ff27_4aa4,4,Late::VoteSchedule)
        ] {
            let rule=rule(id,index).unwrap();
            assert_eq!(rule.late,expected);
            assert_ne!(rule.basis,rule.stock);
            assert!(!rule.components.contains(&rule.stock));
            let req=Request {id,index,rule,policy:OptProfile::Balanced,layout:None};
            scoped(req,||{
                let _own=enter(id,HwStage::Cs).unwrap();
                begin_attempt();
                lowering_used(expected == Late::PairFlags);
                assert!(!LOWERED.get());
                LOWERED.set(true);
                begin_attempt();
                assert!(!LOWERED.get());
                assert!(!allowed(req));
            }).unwrap();
        }
    }
    #[test]
    fn combined_pair_must_match_both_original_counts() {
        for (key,sites) in [(0x5cf0_0dc3_9042_edaf,9),(0x7168_dd78_1ca7_efb9,2)] {
            let r=rule(key,0).unwrap();
            assert_eq!((r.late,r.sites),(Late::FlagsAndSat,sites));
            assert_eq!(guard_sat::approved(key,sites-1),Some(r.stock));
            assert!(rule(key^1,0).is_none());
            assert!(rule(key,1).is_none());
            assert!(rule(key,u32::MAX).is_none());
        }
    }
    #[test]
    fn combined_failure_leaves_no_ordinary_request() {
        let id=0x7168_dd78_1ca7_efb9;
        let req=Request {id,index:0,rule:rule(id,0).unwrap(),policy:OptProfile::Balanced,layout:None};
        assert!(REQUEST.get().is_none());
        assert!(enter(id,HwStage::Cs).is_none());
        scoped(req,||{
            assert!(scoped(req,||()).is_none());
            let _ours=enter(id,HwStage::Cs).unwrap();
            assert_eq!(PHASE.get(),Phase::Emitting);
            {
                let _inner=enter(id,HwStage::Cs).unwrap();
                assert_eq!(PHASE.get(), Phase::Nested);
                assert!(!requested(HwStage::Cs,&[],&[]));
            }
            assert_eq!(PHASE.get(),Phase::Emitting);
        }).unwrap();
        assert!(REQUEST.get().is_none() && RESULT.get().is_none() && PHASE.get()==Phase::Idle);
    }
}
