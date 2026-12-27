//! Screen scalar user constants of busy direct compute programs. Count only
//! fixed public literals. No table handles, descriptors, GPU memory reads or
//! guest data are sampled or printed. Evidence is never a specialization key.
use super::{Arg, HostList, HostPipeline, State};
use crate::pipeline::host::Stage;
use larp_shader::{RootType, emit};
use std::sync::{
    Mutex,
    atomic::{AtomicU64, Ordering::Relaxed},
};
use windows::core::Interface;

const PROGRAMS: &[(u64, &str)] = &[
    (
        0x03e3e26783a5799b,
        "b11880d07c930186a79632143f267f2d8941f2a17c2287517a8808ccf7a26fb9",
    ),
    (
        0x0c028454b58543f0,
        "abcb6ba652627f7b157a17f031d5dce703c3bb3b0b1fdd3dce5375ca49280165",
    ),
    (
        0x0e90505eff274aa4,
        "2dce4a8d45cabe22385e886cff34e479f5dc97ce545256166a148e248e6540bb",
    ),
    (
        0x17e736204a05a105,
        "f467d7aabd95ec0cda900f0ee3396a4f858445d17fe5db4cb4ed9a14fc126cd8",
    ),
    (
        0x2666062bd7f4c95d,
        "13458148e4cdc27cd688bb55cdc53c89cc3f5e626fce13b2c09f507cd68430ca",
    ),
    (
        0x2809db6c31de483d,
        "79d2a67f307990c9c8a44f6045547d181005673f9b9e7ae9d9b5349496856b37",
    ),
    (
        0x2bf91065944bcff4,
        "e55b63a0c75d886ee29f193731d6fd3ec400e123c935dca6dceb084bc9e6f38a",
    ),
    (
        0x2cc4c197ee29e291,
        "658476c0a78d749c18be5c90aaab76132a2e728573f924d52af9360c35c6ac25",
    ),
    (
        0x2da4beb386509b77,
        "12af9c78cea183c6c4ca5630965cbaa929681b07eac06274b2a80a831491d1f5",
    ),
    (
        0x2f03a2df10503cef,
        "15d33da3570450a0b57d76ac979ecefe4de4927cfaf2a940f6f38b3904c010c5",
    ),
    (
        0x2fe078146e7045ff,
        "bde9c80bcdf8e509e1387bdba245665078df1dd933ce92304278ab17fef671c2",
    ),
    (
        0x34992f2b65a789a5,
        "2913778fb116a991ed6a32bc629c720c4ba3d1e67dc860c4ca5929e607adba07",
    ),
    (
        0x34d88edf583f3778,
        "d1d4340120d427c5e554e2d0436ac0d4e40cf54a79cab5ff7bda9110be810085",
    ),
    (
        0x39f0e9aeb156a61c,
        "22359a72af2d9446daaed606e71f68413f739f0135f64b207742652868946a61",
    ),
    (
        0x3a6594961b9247e7,
        "d01bb90ff1399a0c10e2512364dc6743411dd14db27185ee16f6c3947dd6e0d8",
    ),
    (
        0x3b471c122be79b3e,
        "e0b0f490411a9221806d255662f6a237982212cd6ea66ae8b811ea0b5c41d951",
    ),
    (
        0x3d002bca51069e01,
        "7e1878cc0d9f44e468380a18efa327d12a898c849074c97aefb68ad588db57fa",
    ),
    (
        0x488b12f581b37bfc,
        "7d4c6e7d34c72e81698a1b48d8e9191b21c174be641d7001ff63434e9b904a3f",
    ),
    (
        0x4e65e4280be47b4b,
        "12e9f3a7f3949f4e2f96a356061bed585b7245cd9d621912407120753dc11bd3",
    ),
    (
        0x5002dc855d7c1bdd,
        "efa9cf08759ca9f83d7ffed3669fdb0feee756361aadead9795cf22f867f8180",
    ),
    (
        0x5a51983c7d66607b,
        "c1aa7fd70417bda2351a353cce80a5d991afd8074f8100131c7cccffe7338798",
    ),
    (
        0x5c6224a6bc3a4066,
        "4e6d8d11d1ba6d58a7efe70aa1cb1843c888b89a2cb8caa5760eca5d0430f4c1",
    ),
    (
        0x660814153af43185,
        "b0b3e28d481d25b614dd3e3a881f256cb0a32629ce13ed67e06a036789b4e612",
    ),
    (
        0x66d8f8f6a74feddb,
        "a084d7b6ae0290c03aa0c8717d569e8838c46c9c359443f203a974962614e7c6",
    ),
    (
        0x68029c67dca01425,
        "74dcc33f41f62a9b2f5b2b04956cb3d09239b54a614137f647ba06c5bee2f6f6",
    ),
    (
        0x7168dd781ca7efb9,
        "67d46e92d4380dcb7943049de099a868a42d13dc4ba34c0fd037c925bfa8c988",
    ),
    (
        0x731a39171b568298,
        "94cada6809b1140c95ccf14f18dabf290b4cd757b4c36d58d81b47168b92d36e",
    ),
    (
        0x764ca63daec9c616,
        "54ec9ae9f5c59cb84920062501b1cb4b8472d53a5f05960fb6cc960a2e2a5aa5",
    ),
    (
        0x82a2ad6d07417d36,
        "189d716c511618ddda864694645d62fd56f64458cbd063cb1c1770b296a14fb9",
    ),
    (
        0x84cab312955c0693,
        "22307ddc9ed93ca0d0f18ce72bbf97acc9f0797e399688442b75ef65b1be9470",
    ),
    (
        0x87bf9e3f2bf2f052,
        "5a103f3f0b1b7f8250f13a41683e8567a5c7a3cb575da774d57f28bdc5023981",
    ),
    (
        0x87df99711607dd60,
        "71f228eccbbf604f5da5fd5ab1c6ed08fb641b8649cd7cef84ffbd680877a1da",
    ),
    (
        0x8bbcbda6008eaa37,
        "4980b87b7f9e59fad583be3a58c3c13a2b692efa0d50e9a1af98bbbc73e802d3",
    ),
    (
        0x8cb27ccf2d50c606,
        "8b0c23b59028383261ef97189ada70bd71230c7d260bd5c08e1ae01567bea1fa",
    ),
    (
        0x8dd8d739047fe557,
        "099271a2697a72562139d946838505c184292e7c8f6b264cdb3a407fb4561526",
    ),
    (
        0x8f9eb68d0c6dd5cf,
        "5d352cbfba8b2843ecc4705e358100ed02c2e0d1f8334c2393591092a64b9899",
    ),
    (
        0x922e1d0ee1e19a85,
        "1e47956b3615f5db8173a9124f5e1d41c8fa400ac969d11946b0a830884738b0",
    ),
    (
        0x93cbd0fbe56c13e3,
        "b3cbe94dc87feb6833a00e3907a5a70a8f9eab9a468655e331219f5b777bf5cc",
    ),
    (
        0x982f3cccd5c04294,
        "237ffe5096574649f6588ac353e1e0e6623f062ddcfc6a7fb061d407b5de6f82",
    ),
    (
        0x9938c251a313fe28,
        "4be81f6cc66b1e7434097207a7ff4746b81761f2781b705b37a015414fdcacce",
    ),
    (
        0x9a6eb0b35e956927,
        "362eafae986476520afa017c9a50b285e194f842e5141826b4746b1b9269818e",
    ),
    (
        0x9d1d228b02e56a96,
        "1aa89be322bfbe01ce2577214beaab772900ae46f0b1041cdc2aa9ce46344904",
    ),
    (
        0x9f017d9011377efa,
        "64ec8288036b1b096cafd428a4725af12f47d4d4971b792c66958c62ba055310",
    ),
    (
        0xa14c1da4be7b9837,
        "b30b04261f4ddf3312de940e20b06020e123967531871b83359725c99a3c4467",
    ),
    (
        0xa47d0bb7c7e1e8ca,
        "54a57d7f38166dec32bb06f8992a1beee14991dcfe962948c3957a6f2d8ae7fa",
    ),
    (
        0xa5399b214713f180,
        "0b97c4d0d9863628585fe6d75fc64e9ba853e7144122c183dcc8bb2d16e3f2e4",
    ),
    (
        0xa53a7977fe762268,
        "6aaaa64f0a009f5bc721b30ea20793fb34ad0281797e108f76243bd92f7d9264",
    ),
    (
        0xa5dcdb5ab74beaeb,
        "81b0d0796ebd68ee8a65f05fc00c0cef255ee860da592ee0836dd66995a4a8f4",
    ),
    (
        0xa64f464c720ebaed,
        "335d2cfb70d1c1cf12351c58abed99df58e0475f63349794327fa4459dba3da4",
    ),
    (
        0xa73284b60aa303ed,
        "da90ff62c8e6b184e806a999e8e77fcb19ac2bc79fc0cf8bdea9f86f87de0479",
    ),
    (
        0xaa107f09071811ca,
        "e4f86fbefa97fd1d590fe960f60904c5f1e1afce347bf5a03213ee0d73e4bb49",
    ),
    (
        0xaaf7da7a94dc72a9,
        "2cf74b35d6deefc1750dc4773c58d1aac472dd08e3675815c5d7ae747c30fbcb",
    ),
    (
        0xb2b1ea29bc3987db,
        "c96ecab766baea602d1e813b89b29f9ed88610806fdd68a86176729746faeb4d",
    ),
    (
        0xb80cd30e37e3fa05,
        "4001cd32fac61a74f2986d300e94bfd0f9c5241db49c6e4e75c6297f6afeff47",
    ),
    (
        0xba8d7e9186d13c60,
        "263e4476f8461233401bf07b852d302908413fa3a6a6342c2a9ec6b83974a952",
    ),
    (
        0xbad01f53f53248e5,
        "6477038972a4d875f595cc80fa1a22a6bce637eaef7b955f7d784035ef5af2de",
    ),
    (
        0xbfad8c6743ac5977,
        "761f8c920c68dce053631073cd91a1e03f063ee1573204af2121505f29a86b0e",
    ),
    (
        0xc47e03e0e3946741,
        "92f602c66b71ccfd6528887d72e23ab4bbfb4089a9de7a00adcb2647900721e6",
    ),
    (
        0xc7feccae4e01e454,
        "779b08d99ce513e72c6fabf188e94d0623af00200567f2262a6e57eb72fb3d7e",
    ),
    (
        0xcb6adcc6da2613ff,
        "a0225743590414fd67e8dbc075900a119b612024215b666a8db87c6d96a4db0a",
    ),
    (
        0xcf7a9d328289d2a8,
        "b081e645db4e6dd6beaa9d299882daa57629a546121367893fe2bf4e75d354fa",
    ),
    (
        0xd0130073bb6f7a7d,
        "29152e67818bf15c6ded5dbf45836ebb1e8229d1d1c40dbcce3cac790ca30eea",
    ),
    (
        0xd9978c76c746d809,
        "904011c510442b010478c3fbdb05ecb93a937ba8d7dccfb4ba69f36882feee86",
    ),
    (
        0xdd411d22d78b3625,
        "135321caabf405146f65486ae232c06452da042300446b87e169634139f85f39",
    ),
    (
        0xdf11dcd012cd7382,
        "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb",
    ),
    (
        0xe535cfd7baac93b8,
        "f37add2381cc22cc88021ab0e891574923c077f2e985875b7cf8c3cc78c82f0d",
    ),
    (
        0xe82463dae16a79ee,
        "1c15dd605f70aa977dfe1aa9cd68eb32c827aa0253503965282f6dcccf3e2736",
    ),
    (
        0xf1eff11f31566a6e,
        "0be55936747f5f8c273d8d8429bc7d680bf43cef7b3ceed7edef9e128df40a99",
    ),
    (
        0xf753697c1c03772b,
        "f75ca5495f82b6fa1822f8a3a6a336027ab8466d7053d28742c39e17fd9db051",
    ),
    (
        0xf802d53d26885280,
        "56a68e0fddcb96f2c5e62f3e193c5a98b50f83d115113a20e4914b790f1287d4",
    ),
    (
        0xf8425d3c03df62a0,
        "4afa52d61482594558cf7fbc4857ec73299c37947554b4314bbd8193329d0faf",
    ),
    (
        0xffdb43445541c981,
        "d7f73ce96fe3d77f5140bf8c4d563ad443ce2b031a61bf014836dce29246728f",
    ),
];

#[derive(Clone, Copy)]
pub(crate) struct Tag {
    index: usize,
    param: u32,
    len: u32,
    fields: u64,
    shifts: u64,
}

fn classify(len: u32, source: impl Iterator<Item = (u32, RootType)>) -> Option<(u64, u64)> {
    if !(1..=64).contains(&len) || !len.is_multiple_of(4) {
        return None;
    }
    let (mut all, mut fields, mut shifts) = (0u64, 0u64, 0u64);
    for (i, root) in source {
        if i >= len || all & (1 << i) != 0 {
            return None;
        }
        let mask = 1 << i;
        all |= mask;
        match root {
            RootType::Constants => fields |= mask,
            RootType::Other(emit::USER_PROMOTED_SRV_SHIFTS) if shifts == 0 => shifts = mask,
            RootType::Other(emit::USER_PROMOTED_SRV_SHIFTS) => return None,
            _ => {}
        }
    }
    Some((fields, shifts))
}

pub(crate) fn plan(stages: &[Stage], cs: &[u8], ordinary: bool) -> Option<Tag> {
    if !crate::joint::auditing() || !ordinary {
        return None;
    }
    let [stage] = stages else { return None };
    if stage.shader.stage != "compute"
        || stage.quad
        || stage.lean
        || stage.fallback
        || stage.plan.inline.is_some()
        || stage.plan.needs_inline_v2
        || stage.translated().replaced
    {
        return None;
    }
    let key = u64::from_str_radix(&stage.shader.hash, 16).ok()?;
    let index = PROGRAMS.binary_search_by_key(&key, |p| p.0).ok()?;
    if !stage.matches_source_program(key)
        || super::root_observer::fingerprint(cs)?.to_hex().as_str() != PROGRAMS[index].1
    {
        return None;
    }
    let (param, len) = stage.user_data?;
    if param >= 64 {
        return None;
    }
    let (fields, shifts) = classify(
        len,
        stage
            .translated()
            .host
            .user_data
            .iter()
            .map(|u| (u.index, u.root)),
    )?;
    Some(Tag {
        index,
        param,
        len,
        fields,
        shifts,
    })
}

#[derive(Default, Clone, Copy)]
struct Row {
    observed: u64,
    rejected: u64,
    groups: u64,
    fields: u64,
    shifts: u64,
    zeros: u64,
    ones: u64,
    fp_ones: u64,
    other: u64,
    frequent_zero: u64,
}

static ROWS: [Mutex<Row>; PROGRAMS.len()] = [const { Mutex::new(Row::empty()) }; PROGRAMS.len()];
static LOST: [AtomicU64; PROGRAMS.len()] = [const { AtomicU64::new(0) }; PROGRAMS.len()];

impl Row {
    const fn empty() -> Self {
        Self {
            observed: 0,
            rejected: 0,
            groups: 0,
            fields: 0,
            shifts: 0,
            zeros: 0,
            ones: 0,
            fp_ones: 0,
            other: 0,
            frequent_zero: 0,
        }
    }
    fn add(&mut self, tag: Tag, words: &[u32], groups: u64) {
        if words.len() != tag.len as usize
            || groups == 0
            || (tag.fields & tag.shifts) != 0
            || (self.observed > 0 && (self.fields, self.shifts) != (tag.fields, tag.shifts))
        {
            self.rejected += 1;
            return;
        }
        let mut eligible = tag.fields | tag.shifts;
        let (mut zeros, mut ones, mut fp_ones, mut other) = (0, 0, 0, 0);
        while eligible != 0 {
            let index = eligible.trailing_zeros();
            let bit = 1u64 << index;
            eligible &= eligible - 1;
            match words[index as usize] {
                0 => zeros |= bit,
                1 => ones |= bit,
                0x3f800000 => fp_ones |= bit,
                _ => other |= bit,
            }
        }
        if self.observed == 0 {
            self.zeros = zeros;
            self.ones = ones;
            self.fp_ones = fp_ones;
            self.fields = tag.fields;
            self.shifts = tag.shifts;
        } else {
            self.zeros &= zeros;
            self.ones &= ones;
            self.fp_ones &= fp_ones;
        }
        self.other |= other;
        if zeros & tag.shifts != 0 {
            self.frequent_zero += 1;
        }
        self.observed += 1;
        self.groups = self.groups.saturating_add(groups);
    }
}

impl Tag {
    fn current<'a>(self, s: &'a State, list: &HostList, p: &HostPipeline) -> Option<&'a [u32]> {
        let bit = 1u64.checked_shl(self.param)?;
        if !p.compute
            || s.kept_list != list.id()
            || s.sent.epochs[1].0 != list.id()
            || s.host_pipeline == 0
            || s.host_pipeline != p.pso.as_raw() as usize
            || s.host_roots[1] == 0
            || s.host_roots[1] != p.root.as_raw() as usize
            || p.bind_trace.is_some()
            || p.trial.is_some()
            || p.raw.is_some()
            || p.bias.is_some()
            || crate::rrraw::configured()
            || crate::rrraw::armed()
            || crate::vendor::policy().compute_run_limit != 0
            || s.sent.valid[1] & bit == 0
            || s.sent.dirty[1] & bit != 0
            || s.sent.slots[1][self.param as usize].kind != Some(Arg::Constants)
        {
            return None;
        }
        let mut matching = s.sent.const_params[1].iter().filter(|x| x.0 == self.param);
        let values = matching.next()?.1.words();
        if matching.next().is_some() || values.len() != self.len as usize {
            return None;
        }
        Some(values)
    }

    // After a successful direct dispatch. Split dispatches can mutate a
    // group-base constant and invalidate the remembered slot.
    pub(super) fn note(
        self,
        s: &State,
        list: &HostList,
        p: &HostPipeline,
        groups: [u32; 3],
        clamped: bool,
    ) {
        let known = if clamped || groups.contains(&0) || groups[0] > crate::indirect::PART {
            None
        } else {
            self.current(s, list, p)
        };
        let Ok(mut row) = ROWS[self.index].try_lock() else {
            LOST[self.index].fetch_add(1, Relaxed);
            return;
        };
        if let Some(values) = known {
            let count = groups
                .into_iter()
                .map(u64::from)
                .fold(1, u64::saturating_mul);
            row.add(self, values, count);
        } else {
            row.rejected += 1;
        }
    }
}

pub(crate) fn report(frame: u64) {
    for (i, row) in ROWS.iter().enumerate() {
        let Ok(guard) = row.try_lock() else { continue };
        let r = *guard;
        drop(guard);
        let lost = LOST[i].load(Relaxed);
        if r.observed == 0 && r.rejected == 0 && lost == 0 {
            continue;
        }
        tracing::info!(
            frame,
            program = PROGRAMS[i].0,
            observed = r.observed,
            rejected = r.rejected,
            lost,
            groups = r.groups,
            fields = r.fields,
            shifts = r.shifts,
            zeros = r.zeros,
            ones = r.ones,
            fp_ones = r.fp_ones,
            other = r.other,
            shift_zero = r.frequent_zero,
            "joint root literals: cumulative"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tag() -> Tag {
        Tag {
            index: 0,
            param: 1,
            len: 4,
            fields: 3,
            shifts: 4,
        }
    }
    #[test]
    fn joint_literals_ignore_descriptors_and_handle_boundaries() {
        use RootType::*;
        assert_eq!(
            classify(
                64,
                [
                    (0, Table),
                    (1, Descriptor),
                    (2, ResourceHeap),
                    (3, SamplerHeap),
                    (63, Constants),
                    (12, Other(emit::USER_PROMOTED_SRV_SHIFTS))
                ]
                .into_iter()
            ),
            Some((1 << 63, 1 << 12))
        );
        for list in [
            [(0, Table), (0, Constants)],
            [(0, Constants), (4, Table)],
            [
                (0, Other(emit::USER_PROMOTED_SRV_SHIFTS)),
                (1, Other(emit::USER_PROMOTED_SRV_SHIFTS)),
            ],
        ] {
            assert!(classify(4, list.into_iter()).is_none());
        }
        assert!(classify(65, [(64, Constants)].into_iter()).is_none());
        assert!(classify(3, [(2, Constants)].into_iter()).is_none());
        assert!(PROGRAMS.windows(2).all(|p| p[0].0 < p[1].0));
    }
    #[test]
    fn joint_literals_preserve_variation_and_missing_data() {
        let mut r = Row::empty();
        r.add(tag(), &[0, 1, 0, 0], 10);
        assert_eq!((r.zeros, r.ones, r.fp_ones, r.other), (5, 2, 0, 0));
        r.add(tag(), &[0, 1, 4, 1], 11);
        r.add(tag(), &[0, 0x3f800000, 0, 0], 2);
        r.add(tag(), &[0, 1, 0, 0], 3);
        assert_eq!(
            (r.zeros, r.ones, r.fp_ones, r.other, r.frequent_zero),
            (1, 0, 0, 4, 3)
        );
        r.add(tag(), &[0, 0, 0], 22);
        r.add(Tag { shifts: 0, ..tag() }, &[0; 4], 27);
        r.add(tag(), &[0; 4], 0);
        assert_eq!((r.observed, r.groups, r.rejected), (4, 26, 3));
    }
}
