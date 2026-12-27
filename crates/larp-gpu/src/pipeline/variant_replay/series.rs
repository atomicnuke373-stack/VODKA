//! Additional private, compiler-trial-only paths. The stock and alternative
//! are a pair, tied to one translator method, one GPU and one driver.
//! No bytes, profiles or shader text are read from the plan.
use super::selection::{Digests, Method};

struct Pin {
    key: u64,
    label: &'static str,
    sites: u32,
    profile: u32,
    method: Method,
    source: &'static str,
    alternate: &'static str,
}

const ROWS: &[Pin] = &[
    Pin { key: 0x0a5ecfee6b79e13b, label: "mix02", sites: 1, profile: 2, method: Method::Blend, source: "45e82a95b822575ae1fc16d1cd404bc801baaeab220406c60bbb93b09b5fb5af", alternate: "6ce895b31e35f20877957b30ed72a4b392efd085c01f4e9e923db6208ec6a47f" },
    Pin { key: 0x0c028454b58543f0, label: "mix01", sites: 9, profile: 1, method: Method::OffsetBlend, source: "abcb6ba652627f7b157a17f031d5dce703c3bb3b0b1fdd3dce5375ca49280165", alternate: "422adf2e921a02801f0b04dd80d40759923776215383be5bf5b965ccb350935f" },
    Pin { key: 0x0c028454b58543f0, label: "mix02", sites: 9, profile: 2, method: Method::OffsetBlend, source: "abcb6ba652627f7b157a17f031d5dce703c3bb3b0b1fdd3dce5375ca49280165", alternate: "357816431acfdbdbe8de2175c0deeea57ed1c80a8940936a0ad0d0acf503e681" },
    Pin { key: 0x0c028454b58543f0, label: "mix04", sites: 9, profile: 4, method: Method::OffsetBlend, source: "abcb6ba652627f7b157a17f031d5dce703c3bb3b0b1fdd3dce5375ca49280165", alternate: "0c84b2c3f1c483946f1c1f8cc1573ec7f17b76950d888b1863435c8a62f7c2f5" },
    Pin { key: 0x0c028454b58543f0, label: "mix07", sites: 9, profile: 7, method: Method::OffsetBlend, source: "abcb6ba652627f7b157a17f031d5dce703c3bb3b0b1fdd3dce5375ca49280165", alternate: "b1dd846cebd860890f40f0ed1e4a9cf472a4a3dc885f266f04378c088080c35a" },
    Pin { key: 0x0c028454b58543f0, label: "mix11", sites: 9, profile: 11, method: Method::OffsetBlend, source: "abcb6ba652627f7b157a17f031d5dce703c3bb3b0b1fdd3dce5375ca49280165", alternate: "b5345ab9e87172b41de81bb9c0841139ded95bc93fc1d4554d1996cbc3dde3f6" },
    Pin { key: 0x0e90505eff274aa4, label: "mix04", sites: 1, profile: 4, method: Method::Blend, source: "2dce4a8d45cabe22385e886cff34e479f5dc97ce545256166a148e248e6540bb", alternate: "af4614a5d313ba3adefab71a4f979780bb01d565e9c4a96688d72e195c83e9f8" },
    Pin { key: 0x17e736204a05a105, label: "mix02", sites: 3, profile: 2, method: Method::OffsetBlend, source: "f467d7aabd95ec0cda900f0ee3396a4f858445d17fe5db4cb4ed9a14fc126cd8", alternate: "22a4f2a3abf435265ddf2e2a17b6e3693a29319211e50e0612726ab6a9c519c7" },
    Pin { key: 0x17e736204a05a105, label: "mix04", sites: 3, profile: 4, method: Method::OffsetBlend, source: "f467d7aabd95ec0cda900f0ee3396a4f858445d17fe5db4cb4ed9a14fc126cd8", alternate: "2048d8be10c961cf0a5c4c3fed20a730d679bf05cd90903bf476a16cc652beb8" },
    Pin { key: 0x17e736204a05a105, label: "mix07", sites: 3, profile: 7, method: Method::OffsetBlend, source: "f467d7aabd95ec0cda900f0ee3396a4f858445d17fe5db4cb4ed9a14fc126cd8", alternate: "e831371d4c1e4d935b313f6f42872e8eb29f9d1e6659b2c9f0c73ec07ee285a9" },
    Pin { key: 0x17e736204a05a105, label: "mix11", sites: 3, profile: 11, method: Method::OffsetBlend, source: "f467d7aabd95ec0cda900f0ee3396a4f858445d17fe5db4cb4ed9a14fc126cd8", alternate: "3b5d5a5deb70818b18b2f304cf548c21eacc8a14f1bdb909091ae00c10e3b14b" },
    Pin { key: 0x2cc4c197ee29e291, label: "mix00", sites: 1, profile: 0, method: Method::Blend, source: "658476c0a78d749c18be5c90aaab76132a2e728573f924d52af9360c35c6ac25", alternate: "89be058e6186ffd90edb6249812be8b24870e76b8e91e358305641aaddf714c4" },
    Pin { key: 0x39f0e9aeb156a61c, label: "mix02", sites: 18, profile: 2, method: Method::OffsetBlend, source: "22359a72af2d9446daaed606e71f68413f739f0135f64b207742652868946a61", alternate: "be11e0a0caa590a2f42bd8beb9bdf05d92349984578385afa5f37d969a834c73" },
    Pin { key: 0x488b12f581b37bfc, label: "mix04", sites: 4, profile: 4, method: Method::OffsetBlend, source: "7d4c6e7d34c72e81698a1b48d8e9191b21c174be641d7001ff63434e9b904a3f", alternate: "5e1b2e5ba5fb8e34e4f16d692639bb76f03a427101682e1cdd7a52a6fdb44b8b" },
    Pin { key: 0x4e65e4280be47b4b, label: "mix04", sites: 5, profile: 4, method: Method::OffsetBlend, source: "12e9f3a7f3949f4e2f96a356061bed585b7245cd9d621912407120753dc11bd3", alternate: "e42968d4706a40cf6cafb3fb521d64ca8522124e362b43f79e83b36d51319c44" },
    Pin { key: 0x577248728544d74b, label: "mix04", sites: 2, profile: 4, method: Method::Blend, source: "b6c42d25c21d63946a46c3bb1c2171f498c16621c3dbbc6e5a494d5ac39c1810", alternate: "cf37ea25cb02d5a52e127ef28725f4cf02f72ce6fc943604dd846caa7dae4b1e" },
    Pin { key: 0x577248728544d74b, label: "mix05", sites: 2, profile: 5, method: Method::Blend, source: "b6c42d25c21d63946a46c3bb1c2171f498c16621c3dbbc6e5a494d5ac39c1810", alternate: "ea26ab73dcbe8beda5adbfa82414d612dbe08d80511fea4ea777032b060e72e7" },
    Pin { key: 0x5cf00dc39042edaf, label: "mix00", sites: 9, profile: 0, method: Method::Blend, source: "f0c1d2a1c750832569a702cefb41d5a4757d8596da605ef8bd87d5d6013885e1", alternate: "2bb357a7e407e43b5531e254f944a6e27d2bac467a6e3a90d9b73dbdb3ae1a69" },
    Pin { key: 0x7168dd781ca7efb9, label: "mix00", sites: 2, profile: 0, method: Method::Blend, source: "67d46e92d4380dcb7943049de099a868a42d13dc4ba34c0fd037c925bfa8c988", alternate: "b929166139579542fdae3399e66a582498074e0defc2ba072f621be83641eeba" },
    Pin { key: 0x84cab312955c0693, label: "mix02", sites: 1, profile: 2, method: Method::OffsetBlend, source: "22307ddc9ed93ca0d0f18ce72bbf97acc9f0797e399688442b75ef65b1be9470", alternate: "e4204dd8fbfc51f888e51e0dd73233b2dc24eb4242ad06e32241981616de06af" },
    Pin { key: 0x982f3cccd5c04294, label: "rayboth", sites: 26, profile: 2, method: Method::March, source: "237ffe5096574649f6588ac353e1e0e6623f062ddcfc6a7fb061d407b5de6f82", alternate: "700acdc519286b0f2916408411d32c3d6cc55c6357e132705ace708e464621e9" },
    Pin { key: 0x982f3cccd5c04294, label: "raymasks", sites: 24, profile: 1, method: Method::March, source: "237ffe5096574649f6588ac353e1e0e6623f062ddcfc6a7fb061d407b5de6f82", alternate: "971f77e64e1d658be18e947ed1587bbbf213c59d72786d2f2d393a508305fbeb" },
    Pin { key: 0x982f3cccd5c04294, label: "raymerge", sites: 2, profile: 0, method: Method::March, source: "237ffe5096574649f6588ac353e1e0e6623f062ddcfc6a7fb061d407b5de6f82", alternate: "3654eeb1fb00cddaaed12b239f08225c66e6f7299912dc59d20da17c66d47d79" },
    Pin { key: 0x9938c251a313fe28, label: "mix01", sites: 8, profile: 1, method: Method::OffsetBlend, source: "4be81f6cc66b1e7434097207a7ff4746b81761f2781b705b37a015414fdcacce", alternate: "f1a3fe71aed679137391b91464aeb498b3f49397031af94419eeeddf47b4519c" },
    Pin { key: 0x9938c251a313fe28, label: "mix02", sites: 8, profile: 2, method: Method::OffsetBlend, source: "4be81f6cc66b1e7434097207a7ff4746b81761f2781b705b37a015414fdcacce", alternate: "7d955a0ed3c347808eea8fa99fed8549585a1d28bb08338275a3f0efb360dd72" },
    Pin { key: 0xa47d0bb7c7e1e8ca, label: "mix12", sites: 1, profile: 12, method: Method::Blend, source: "54a57d7f38166dec32bb06f8992a1beee14991dcfe962948c3957a6f2d8ae7fa", alternate: "7a5fb7359532c393d1c4b842c89148b2569fd673af93f35d02b928a8e9d1ed38" },
    Pin { key: 0xa64f464c720ebaed, label: "mix02", sites: 13, profile: 2, method: Method::OffsetBlend, source: "335d2cfb70d1c1cf12351c58abed99df58e0475f63349794327fa4459dba3da4", alternate: "4a05b152cf461554139f8d3d1051f0f80d24578d21a766fc6a9cafbce9352339" },
    Pin { key: 0xb2b1ea29bc3987db, label: "mix01", sites: 6, profile: 1, method: Method::OffsetBlend, source: "c96ecab766baea602d1e813b89b29f9ed88610806fdd68a86176729746faeb4d", alternate: "cad5b9bfa710a2ba60502374012ffc9ef87b98eb742ce9204548d6bc57cff8fa" },
    Pin { key: 0xb2b1ea29bc3987db, label: "mix02", sites: 6, profile: 2, method: Method::OffsetBlend, source: "c96ecab766baea602d1e813b89b29f9ed88610806fdd68a86176729746faeb4d", alternate: "4c36be06d6cd6fe6ef43899af8519b5f25736d0527b07e7171704a576b9fa28a" },
    Pin { key: 0xb2b1ea29bc3987db, label: "mix04", sites: 6, profile: 4, method: Method::OffsetBlend, source: "c96ecab766baea602d1e813b89b29f9ed88610806fdd68a86176729746faeb4d", alternate: "ba7e0e8cf108b9bebcd4153610ab2cb0ff20269f9f9948a19369b47f76bd8c13" },
    Pin { key: 0xb2b1ea29bc3987db, label: "mix07", sites: 6, profile: 7, method: Method::OffsetBlend, source: "c96ecab766baea602d1e813b89b29f9ed88610806fdd68a86176729746faeb4d", alternate: "f7361403bf14980563bafadbc2f93339f9e8fc4a99077446048ff1c56c0b2459" },
    Pin { key: 0xb2b1ea29bc3987db, label: "mix11", sites: 6, profile: 11, method: Method::OffsetBlend, source: "c96ecab766baea602d1e813b89b29f9ed88610806fdd68a86176729746faeb4d", alternate: "8403ff327d7a851bd05568b827270156fc948fbe8857943211b0189d29ec3950" },
    Pin { key: 0xbad01f53f53248e5, label: "mix00", sites: 4, profile: 0, method: Method::Blend, source: "6477038972a4d875f595cc80fa1a22a6bce637eaef7b955f7d784035ef5af2de", alternate: "fea6f8a2ed6d8ded2074ea7dc1063862eac823442a0774997390c2a3d45e0c3b" },
    Pin { key: 0xcf7a9d328289d2a8, label: "mix01", sites: 7, profile: 1, method: Method::OffsetBlend, source: "b081e645db4e6dd6beaa9d299882daa57629a546121367893fe2bf4e75d354fa", alternate: "a3c1ad2ab64eed3fe33eb5648233f307ad1eb86d53fdfc8f9063a7c4fb2bd2a5" },
    Pin { key: 0xcf7a9d328289d2a8, label: "mix02", sites: 7, profile: 2, method: Method::OffsetBlend, source: "b081e645db4e6dd6beaa9d299882daa57629a546121367893fe2bf4e75d354fa", alternate: "c78a4fad7e0896150927b6b85ef9bb0f06b55df67a8bd04d02c1d6656902199a" },
    Pin { key: 0xdf11dcd012cd7382, label: "mix01", sites: 6, profile: 1, method: Method::OffsetBlend, source: "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb", alternate: "f0cc021330bd1b004dfa5323e7f13653f44fa30009dcc25ab2ed5ba2470a330f" },
    Pin { key: 0xdf11dcd012cd7382, label: "mix02", sites: 6, profile: 2, method: Method::OffsetBlend, source: "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb", alternate: "56107e4cff82da27cfe05d5f49ce9773ed9c32f207724491b412ee747fcaea10" },
    Pin { key: 0xdf11dcd012cd7382, label: "mix04", sites: 6, profile: 4, method: Method::OffsetBlend, source: "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb", alternate: "82aab63e3ccc4fa3b07bc182727d09f676d48801e161e80ac4d49d12c042f59e" },
    Pin { key: 0xdf11dcd012cd7382, label: "mix07", sites: 6, profile: 7, method: Method::OffsetBlend, source: "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb", alternate: "60258a852282b2e4f8380843adb85d705ad97445b9c7addacdbdb484571ef815" },
    Pin { key: 0xdf11dcd012cd7382, label: "mix11", sites: 6, profile: 11, method: Method::OffsetBlend, source: "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb", alternate: "76473dd8f65aa03a82cb8c3b9c5cde16e36f884cb2607ed5b0f7cd234458a387" },
    Pin { key: 0xdf11dcd012cd7382, label: "planes", sites: 61, profile: 0, method: Method::Planes, source: "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb", alternate: "6cbb02c355d43d76045eab1b2386957bb1180bae324a79012cce61e5bfa2742a" },
    Pin { key: 0xf802d53d26885280, label: "mix04", sites: 7, profile: 4, method: Method::OffsetBlend, source: "56a68e0fddcb96f2c5e62f3e193c5a98b50f83d115113a20e4914b790f1287d4", alternate: "a0f4bdca7a782578cee45a99a7f5f07a7f13b9d3af71f02abade2a9ce039476f" },
];

fn matches(pin: &Pin, key: u64, sites: u32, expected: &Digests) -> bool {
    if pin.key != key || key == 0 || pin.sites != sites || sites == 0 {
        return false;
    }
    let [a, b, ..] = *expected;
    a != b && a != [0; 32] && b != [0; 32] && *expected == [a, b, b, b, a, a]
        && blake3::Hash::from_bytes(a).to_hex().as_str() == pin.source
        && blake3::Hash::from_bytes(b).to_hex().as_str() == pin.alternate
}

pub(super) fn admit(
    label: &str,
    device: u32,
    driver: u64,
    key: u64,
    sites: u32,
    expected: &Digests,
    pair: &str,
) -> Option<Method> {
    if device != 0x2c05 || driver != 0x0020_0000_0010_0863 || pair.len() != 146 {
        return None;
    }
    let mut rows = ROWS.iter().filter(|p| p.label == label && matches(p, key, sites, expected));
    let row = rows.next()?;
    if rows.next().is_some() || pair != format!("{key:016x} {} {}", row.source, row.alternate) {
        return None;
    }
    Some(row.method)
}

pub(super) fn profile(key: u64, method: Method, sites: u32, expected: &Digests) -> Option<u32> {
    let mut rows = ROWS.iter().filter(|p| p.method == method && matches(p, key, sites, expected));
    let i = rows.next()?.profile;
    rows.next().is_none().then_some(i)
}
