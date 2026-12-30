//! Private compiler portfolio. The file selects exact built-in translators
//! and byte fingerprints only. An alternate can never replace a regular
//! cached entry. Retiming uses all available programs in the same process.
use super::{
    combined,
    selection::{self, Digests, Method},
};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

// Measurement plans request at most one of these pinned alternatives per program.
// Candidate selection comes from a separate complete output inventory.
const SCHEDULED: &[(u64, u32, &str, &str)] = &[
    (0x0a5ecfee6b79e13b, 2, "45e82a95b822575ae1fc16d1cd404bc801baaeab220406c60bbb93b09b5fb5af", "a98b77432f6c1360fbce26c30a0e471e58e6fb492d821ba5fd17c6ebd06b28d3"),
    (0x0c028454b58543f0, 1, "abcb6ba652627f7b157a17f031d5dce703c3bb3b0b1fdd3dce5375ca49280165", "fb463d01f9c6bc1eddea1503e17c2c19e91ef8fb15e345e53c73733b996b25a1"),
    (0x0c028454b58543f0, 2, "abcb6ba652627f7b157a17f031d5dce703c3bb3b0b1fdd3dce5375ca49280165", "8182e71e5c4090b3c7c102894d82154ce36a2a8511d1c1ced7544cd971df902f"),
    (0x0c028454b58543f0, 4, "abcb6ba652627f7b157a17f031d5dce703c3bb3b0b1fdd3dce5375ca49280165", "4a928d68a427d5e051d097a4070c49fe5337e1ea42051b6846ef22b0cf02eae4"),
    (0x0c028454b58543f0, 7, "abcb6ba652627f7b157a17f031d5dce703c3bb3b0b1fdd3dce5375ca49280165", "c3d6ce398652659791fac143b348c1ac0d97e2a49fed2776c1771ee5d62fb1c1"),
    (0x0c028454b58543f0, 11, "abcb6ba652627f7b157a17f031d5dce703c3bb3b0b1fdd3dce5375ca49280165", "b1f3fd2729e686afcce3ed6bb717c3e65a2c5bbead0014e0cf202e5d09750509"),
    (0x0e90505eff274aa4, 4, "2dce4a8d45cabe22385e886cff34e479f5dc97ce545256166a148e248e6540bb", "da219aae464dce360e3c5cae44058f5dae4def6457a671020094187f143c8e2f"),
    (0x117143a278e9a631, 1, "28b2bb0d4facf07d364709451ba5393d261b3348bb9c232d06a92ef0fce491d8", "2ae214d19b0e0e3fc1e065d7f5f2c4133b06047de338001befcc69c29febd676"),
    (0x117143a278e9a631, 2, "28b2bb0d4facf07d364709451ba5393d261b3348bb9c232d06a92ef0fce491d8", "4638e556a3067da84fa754df88c227e8f50a14adec5c29ca340dda0c44c41e66"),
    (0x117143a278e9a631, 8, "28b2bb0d4facf07d364709451ba5393d261b3348bb9c232d06a92ef0fce491d8", "e2bbe76404b00476cc371f8d9c350e7e82fae6e47cb22cf93a79f76c56e5805a"),
    (0x117143a278e9a631, 15, "28b2bb0d4facf07d364709451ba5393d261b3348bb9c232d06a92ef0fce491d8", "76018c58942f282f3840df688fa8b80cea77df19c6f7db14d06e801e06ef620f"),
    (0x11bbed94ee7a3243, 4, "fb36d117bd58ab2f6345cfeae864ca3ba485c2935069b06142e671157a138610", "ac8f2a7286567d35bdf2650c725565bf5494625d8de81bfc38652b684fdc844c"),
    (0x17e736204a05a105, 2, "f467d7aabd95ec0cda900f0ee3396a4f858445d17fe5db4cb4ed9a14fc126cd8", "2dc610f5f91379e1187ad6629c39c09a1298ddbc1ce8c286ec241d33e0599406"),
    (0x17e736204a05a105, 4, "f467d7aabd95ec0cda900f0ee3396a4f858445d17fe5db4cb4ed9a14fc126cd8", "25e79ef3cc7ca2b16c11c9e3e991115b83f370b6ffb77c169491d8c09e072f89"),
    (0x17e736204a05a105, 7, "f467d7aabd95ec0cda900f0ee3396a4f858445d17fe5db4cb4ed9a14fc126cd8", "5ce8ce89486ea4960d08e71ed6c6b661e0423fc7989d0cf054e70f8566ba3237"),
    (0x17e736204a05a105, 11, "f467d7aabd95ec0cda900f0ee3396a4f858445d17fe5db4cb4ed9a14fc126cd8", "e9fcc4b9cd0ae6cc09ac90209f8871e26b4284180a9378a228e8c44708e405a4"),
    (0x230256e20bfd61ab, 13, "8437a943867abc25a2300a0d2e15a7b26486a2693fc2ba169f516a5ff23ebbb7", "64b1629bc1c985a9a0c87696f8d43cf753fae491ced046a830f25b5109e437d0"),
    (0x231d2daa66789312, 2, "a57255590ae838b2a3383733535be7de1a2d7689d134facef66efde4121b2073", "477b3ed668d93594b8cf9bc65982ab6cc49ec3f408bf51d64d2fd5696e8ab03e"),
    (0x231d2daa66789312, 3, "a57255590ae838b2a3383733535be7de1a2d7689d134facef66efde4121b2073", "0e2e09c21ac275092bb28bc46c36713667c96dad4720a77de80b29d476d8ddf4"),
    (0x231d2daa66789312, 13, "a57255590ae838b2a3383733535be7de1a2d7689d134facef66efde4121b2073", "bcb8029114fb356c4774eb64f444f432ec00999493e73e4879d586de057b41ea"),
    (0x2809db6c31de483d, 4, "79d2a67f307990c9c8a44f6045547d181005673f9b9e7ae9d9b5349496856b37", "bbd706f2b19e921ebfe1be2aed8144637ef35db6b7baec4731bc5902d8e7baed"),
    (0x2bf91065944bcff4, 5, "e55b63a0c75d886ee29f193731d6fd3ec400e123c935dca6dceb084bc9e6f38a", "d260982899860caee7602e43f830ceece835baf4dbf7113c38114550b9d8bece"),
    (0x2bf91065944bcff4, 6, "e55b63a0c75d886ee29f193731d6fd3ec400e123c935dca6dceb084bc9e6f38a", "96de34488eb55c9808f20d55ba7adca1da43a2140a350fc8c0421f7b60c81c6b"),
    (0x2bf91065944bcff4, 8, "e55b63a0c75d886ee29f193731d6fd3ec400e123c935dca6dceb084bc9e6f38a", "71ea0944e1b71551beee898e7e6d5662d537d3739060905a67d7fda5e8a8049b"),
    (0x2bf91065944bcff4, 9, "e55b63a0c75d886ee29f193731d6fd3ec400e123c935dca6dceb084bc9e6f38a", "c41e990343c13fc9d5dff5a040808bc6b7c7655c105f8d49b6aa3ff13fffb2e4"),
    (0x2bf91065944bcff4, 10, "e55b63a0c75d886ee29f193731d6fd3ec400e123c935dca6dceb084bc9e6f38a", "17d01ccd97b5d71ee6f09adff44b4dc25991125d217642f037155d1456926a7b"),
    (0x2bf91065944bcff4, 12, "e55b63a0c75d886ee29f193731d6fd3ec400e123c935dca6dceb084bc9e6f38a", "f6e3c3116177bbdeafd406b0fdce1b6c288e447d5a16e43d9662c1e29df97c0f"),
    (0x2f03a2df10503cef, 2, "15d33da3570450a0b57d76ac979ecefe4de4927cfaf2a940f6f38b3904c010c5", "2f9cf66e54c99e6536777caafd8c23fe0b58e068b4dc6fbe33078b0e30e41ea8"),
    (0x34992f2b65a789a5, 8, "2913778fb116a991ed6a32bc629c720c4ba3d1e67dc860c4ca5929e607adba07", "574285886d818f2d9803227f17d8e0b53496fd3b283ba7d0251e9c28de9024b9"),
    (0x34992f2b65a789a5, 15, "2913778fb116a991ed6a32bc629c720c4ba3d1e67dc860c4ca5929e607adba07", "7305d2aa1eb22201ff76e448a7df440287b9b9321d25c5e2f95a4f0b9c83db12"),
    (0x39f0e9aeb156a61c, 2, "22359a72af2d9446daaed606e71f68413f739f0135f64b207742652868946a61", "79bbe1a925fe1c2943094be42cb14da9b6917e91a77c8d6d0a38e8e149579883"),
    (0x3a6594961b9247e7, 2, "d01bb90ff1399a0c10e2512364dc6743411dd14db27185ee16f6c3947dd6e0d8", "8aa6a9c00a4a0dea6d7945663a7cdbe00183617e8563402d762c7aa995ee8284"),
    (0x3a6594961b9247e7, 3, "d01bb90ff1399a0c10e2512364dc6743411dd14db27185ee16f6c3947dd6e0d8", "6526946661f68ea3c690a9391362350f05effbfd5f7443968d71763cbcfedb47"),
    (0x3a6594961b9247e7, 13, "d01bb90ff1399a0c10e2512364dc6743411dd14db27185ee16f6c3947dd6e0d8", "b410af9193f2c7c924be25e44bde6b6ef03f2084ee566e6fea09b1186a765551"),
    (0x3b471c122be79b3e, 8, "e0b0f490411a9221806d255662f6a237982212cd6ea66ae8b811ea0b5c41d951", "86dde199e3017c855ca92317905a0cc9199930843369901c67e4041d28d96329"),
    (0x3b9d6c2ddaae83d8, 2, "0c1d23b1c8c9d78ed4dd734c8174e40256fad16335a16412e0969fd57d58b241", "176405c8b329ebaa9d74e26f0d57c91a395a39a46e5641149a2ee9fff6d2c3d5"),
    (0x3b9d6c2ddaae83d8, 3, "0c1d23b1c8c9d78ed4dd734c8174e40256fad16335a16412e0969fd57d58b241", "be9ec5e14bb811beb5596bb24b4c8e08371568f60af5b994165e1d83203a937e"),
    (0x488b12f581b37bfc, 4, "7d4c6e7d34c72e81698a1b48d8e9191b21c174be641d7001ff63434e9b904a3f", "3bdd04dd4c63a2a988403e668b8d591279a347ff07c1b219ce8878a09263f345"),
    (0x4a05640ec16718ad, 5, "129e36077711a98eeff4a96a8f39654d14f6b502f0c15d52fea59187fe8749c5", "ddc5e2e1e56433884b4d60002d2f73528aacac4a010dc35de635c2efd56aaeeb"),
    (0x4a05640ec16718ad, 8, "129e36077711a98eeff4a96a8f39654d14f6b502f0c15d52fea59187fe8749c5", "c8de0f33bda987d76ad1679fc196707d1eef4dc149ac782926a7818d02e5e197"),
    (0x4e65e4280be47b4b, 4, "12e9f3a7f3949f4e2f96a356061bed585b7245cd9d621912407120753dc11bd3", "2f9e0e9e397dc6467b9cc2253e5184519cf31e344cbed47b46eea32c3a8af1c0"),
    (0x5002dc855d7c1bdd, 9, "efa9cf08759ca9f83d7ffed3669fdb0feee756361aadead9795cf22f867f8180", "44268b9b4cb9f2d63c84f623c18ae3ea9a99116f78bcde494e265bf7fc020831"),
    (0x5002dc855d7c1bdd, 12, "efa9cf08759ca9f83d7ffed3669fdb0feee756361aadead9795cf22f867f8180", "67aea7aa420ac6f3b7c3aa294acc44f2b3cba230337d137af78f499c66f9b94b"),
    (0x577248728544d74b, 4, "b6c42d25c21d63946a46c3bb1c2171f498c16621c3dbbc6e5a494d5ac39c1810", "4cc717a661973df861bc0dd6c2f3f42647d090d414d03cf2a12c4e507148f190"),
    (0x577248728544d74b, 5, "b6c42d25c21d63946a46c3bb1c2171f498c16621c3dbbc6e5a494d5ac39c1810", "e09a9bbcc4ac10dcc3ca99cfa3233eb02141cf0da1d46141ea6f3a8605940503"),
    (0x5b6eed17c131f881, 5, "4d7dbf6e0b82efc28426cf8555f5353c28ca28ac6c74d026493f427d040b4085", "fac3829db403eeb89d95abfd6644100dd1e7b118e319b53600292afb26648004"),
    (0x5b6eed17c131f881, 6, "4d7dbf6e0b82efc28426cf8555f5353c28ca28ac6c74d026493f427d040b4085", "b73e07bc1346af60d800fb98ba9c0ddac6147c2e0f941b85f808a6e29262bfd2"),
    (0x5b6eed17c131f881, 8, "4d7dbf6e0b82efc28426cf8555f5353c28ca28ac6c74d026493f427d040b4085", "5e1f69d9a15cffe37a91a7b39a2f305ab7e5dd20b0b93c5b8e274a59fa710c88"),
    (0x5b6eed17c131f881, 9, "4d7dbf6e0b82efc28426cf8555f5353c28ca28ac6c74d026493f427d040b4085", "9c5f2205fde3e49362f2e570451309d45702b416dc8b2b1588b2d87c12bff61f"),
    (0x5b6eed17c131f881, 10, "4d7dbf6e0b82efc28426cf8555f5353c28ca28ac6c74d026493f427d040b4085", "43ce260f55c823e40ac0301b5ee57496e856d0539dac338a10ed51e2aafdaeea"),
    (0x5b6eed17c131f881, 15, "4d7dbf6e0b82efc28426cf8555f5353c28ca28ac6c74d026493f427d040b4085", "3d102b893026dea90fcaef984781ebe97a4d4a8ab63cd7525c50461298e2015e"),
    (0x5c6224a6bc3a4066, 4, "4e6d8d11d1ba6d58a7efe70aa1cb1843c888b89a2cb8caa5760eca5d0430f4c1", "9ad53fdc89762f000adadb68d268036968f0adfd49e28256b621dfa0b83f9f34"),
    (0x660814153af43185, 5, "b0b3e28d481d25b614dd3e3a881f256cb0a32629ce13ed67e06a036789b4e612", "b18143addc20068864843e3ad37d4fecdd664fe6780e4797edb849a01124523e"),
    (0x660814153af43185, 7, "b0b3e28d481d25b614dd3e3a881f256cb0a32629ce13ed67e06a036789b4e612", "576a817bdef8af759a1781026c3301fd7c4e1b92c849a3416bd4ae0df0aa5ef6"),
    (0x660814153af43185, 9, "b0b3e28d481d25b614dd3e3a881f256cb0a32629ce13ed67e06a036789b4e612", "85654d640756154cde0b4f6387e1827dd9ba9f985528dac0e504c0b15788a2b2"),
    (0x660814153af43185, 12, "b0b3e28d481d25b614dd3e3a881f256cb0a32629ce13ed67e06a036789b4e612", "dca17414adc6c82e3e7bc12e2f34f338cdae9ddc8ccdc89d6b8c557c2fa276e2"),
    (0x66d8f8f6a74feddb, 4, "a084d7b6ae0290c03aa0c8717d569e8838c46c9c359443f203a974962614e7c6", "f5687cd55bcab0540977bca4cca744ff2a456d7088883a2aa31acd43926b5215"),
    (0x6bb493a39685ddcc, 7, "11da35d0e99a8875828f5758d0591187c5b0b3f298fa40871dc887c35f2dd282", "6dd47536b5fc6d434e1f9fc4e75904757f8952e39a16d628f4fd96b96f477b93"),
    (0x6bb493a39685ddcc, 8, "11da35d0e99a8875828f5758d0591187c5b0b3f298fa40871dc887c35f2dd282", "83d7ba6d8753451e88274428db8378ba6db997e5dc4fd4de24a915d648aea9b1"),
    (0x6bb493a39685ddcc, 11, "11da35d0e99a8875828f5758d0591187c5b0b3f298fa40871dc887c35f2dd282", "6f0a75fe6149071d34d4f8deb3771b2980c8e4dbda2d992e2ceb9361ce4e1b90"),
    (0x6bb493a39685ddcc, 15, "11da35d0e99a8875828f5758d0591187c5b0b3f298fa40871dc887c35f2dd282", "cb5ee924b7b96636629c65c526d5caf13e511a509399cb26b63e3048c58ede96"),
    (0x731a39171b568298, 4, "94cada6809b1140c95ccf14f18dabf290b4cd757b4c36d58d81b47168b92d36e", "f3bef2e287b8952d54bf5f09b296d88e3a04a5d9704e540d132be2f4d157505b"),
    (0x764ca63daec9c616, 8, "54ec9ae9f5c59cb84920062501b1cb4b8472d53a5f05960fb6cc960a2e2a5aa5", "7e5c40479e0cee5b12e4a697e2168d14dfe6dfbf45b1954a4ce3903d896019c6"),
    (0x82a2ad6d07417d36, 5, "189d716c511618ddda864694645d62fd56f64458cbd063cb1c1770b296a14fb9", "6caf5e7905e0ad7faee9f5649e103bb5a84f9386cb48d44a4ecf06df91b35c29"),
    (0x82a2ad6d07417d36, 6, "189d716c511618ddda864694645d62fd56f64458cbd063cb1c1770b296a14fb9", "865f148e5a1b3bf40b0b44cbdcf2900226fcf1d97479e0f01d61e8935f8b8cd5"),
    (0x82a2ad6d07417d36, 8, "189d716c511618ddda864694645d62fd56f64458cbd063cb1c1770b296a14fb9", "9d28bc490c63b5961343685bcbdefa64aa951a31183569fcbc528131d80485dc"),
    (0x82a2ad6d07417d36, 9, "189d716c511618ddda864694645d62fd56f64458cbd063cb1c1770b296a14fb9", "549f954b91ca98fd756e3c1286f31933f6a448250166cd45759920d6b46183c8"),
    (0x82a2ad6d07417d36, 10, "189d716c511618ddda864694645d62fd56f64458cbd063cb1c1770b296a14fb9", "d99998f20e5737bf5c8a4b866727ae19f90dcab38b92595c021f745f9763990e"),
    (0x82a2ad6d07417d36, 12, "189d716c511618ddda864694645d62fd56f64458cbd063cb1c1770b296a14fb9", "e7fce2383828899821f803d72306fcf68eeed2e86fde1d3e14ee393a1b298312"),
    (0x84cab312955c0693, 2, "22307ddc9ed93ca0d0f18ce72bbf97acc9f0797e399688442b75ef65b1be9470", "b8f7f7eb34d1807e46a216b955525d442451561a61a8ad1254f3bacca92bbd8c"),
    (0x87bf9e3f2bf2f052, 1, "5a103f3f0b1b7f8250f13a41683e8567a5c7a3cb575da774d57f28bdc5023981", "be531ea9b7fd7f8c7e66961459a323a1aafbf5300a752d1d0eaded42142b994e"),
    (0x87bf9e3f2bf2f052, 2, "5a103f3f0b1b7f8250f13a41683e8567a5c7a3cb575da774d57f28bdc5023981", "c50868818b2fcfb7beae6ea5a1328271be4dd840d5d6307cddcdfb1053ea66c2"),
    (0x87bf9e3f2bf2f052, 4, "5a103f3f0b1b7f8250f13a41683e8567a5c7a3cb575da774d57f28bdc5023981", "f72ff4db7c071ce03a961d8e452e441b00b7215390026a8c9db70f3c60129380"),
    (0x87bf9e3f2bf2f052, 7, "5a103f3f0b1b7f8250f13a41683e8567a5c7a3cb575da774d57f28bdc5023981", "da901e41310eca8344a9eb00f71ffdfc56d53f0f54f9f43fbb703b0196436012"),
    (0x87bf9e3f2bf2f052, 8, "5a103f3f0b1b7f8250f13a41683e8567a5c7a3cb575da774d57f28bdc5023981", "2e7ad43c7f3c6aaee99ddfe48eb9557ff7d3c7c455a47435c9d8d184ef955800"),
    (0x87bf9e3f2bf2f052, 11, "5a103f3f0b1b7f8250f13a41683e8567a5c7a3cb575da774d57f28bdc5023981", "8d9e8e6e26ac82d8951bddcca70c9f6eabbb29a77d85b3f827f7067a7f11c127"),
    (0x87bf9e3f2bf2f052, 15, "5a103f3f0b1b7f8250f13a41683e8567a5c7a3cb575da774d57f28bdc5023981", "b22c81a8cd4a6cbae219261eb51554a4bc89c60fd1b0387670eca231222625d1"),
    (0x8f9eb68d0c6dd5cf, 12, "5d352cbfba8b2843ecc4705e358100ed02c2e0d1f8334c2393591092a64b9899", "7cacb0ad04814c5944e17836335358e7a1bb505ad8e14653a5d5e0d553c06f60"),
    (0x9938c251a313fe28, 1, "4be81f6cc66b1e7434097207a7ff4746b81761f2781b705b37a015414fdcacce", "7a720f0dec2221576bc81bb3c8148846cc72288f5e22f40e47842a92b9c0307d"),
    (0x9938c251a313fe28, 2, "4be81f6cc66b1e7434097207a7ff4746b81761f2781b705b37a015414fdcacce", "15d2102cebc29e3555ab45a75495649a6b42124a1b3ce4d7bf7d3976fcae2ce8"),
    (0x9a6eb0b35e956927, 6, "362eafae986476520afa017c9a50b285e194f842e5141826b4746b1b9269818e", "5e7ecde00c26b04afc9f9838a96421045d068f82daad474bcb5330e8f089cd6a"),
    (0x9a6eb0b35e956927, 8, "362eafae986476520afa017c9a50b285e194f842e5141826b4746b1b9269818e", "a66fdcff680b7fdc7a2fac460c69bd7af931689819378ea3464d36740dab6e3b"),
    (0x9a6eb0b35e956927, 10, "362eafae986476520afa017c9a50b285e194f842e5141826b4746b1b9269818e", "368b06ae594964c68e604c35135981f8490c1579ce908ee7d2bde9317e365270"),
    (0x9d1d228b02e56a96, 4, "1aa89be322bfbe01ce2577214beaab772900ae46f0b1041cdc2aa9ce46344904", "c5ae5d9b2f7cf4763ab6293b1147ab236d6b5691f72215e4fc66775119a84b74"),
    (0x9f017d9011377efa, 1, "64ec8288036b1b096cafd428a4725af12f47d4d4971b792c66958c62ba055310", "6a174bfda25b33e36397237623efca347b52596a17604c6b66be2c0bff7f7227"),
    (0x9f017d9011377efa, 2, "64ec8288036b1b096cafd428a4725af12f47d4d4971b792c66958c62ba055310", "416bcb2c54e2fdb5ac1d06fcf66a0acd2024c1539006e20434392ea21fb7ab8f"),
    (0x9f017d9011377efa, 4, "64ec8288036b1b096cafd428a4725af12f47d4d4971b792c66958c62ba055310", "a7e9c6beac161591629e2b0cc5269022f27362f9229e8ce2e46a59aef8a9348a"),
    (0x9f017d9011377efa, 7, "64ec8288036b1b096cafd428a4725af12f47d4d4971b792c66958c62ba055310", "26f015aca3f6449dddc70222b918d66e9a3745531b37b9fd56cfdfa2961f2510"),
    (0x9f017d9011377efa, 8, "64ec8288036b1b096cafd428a4725af12f47d4d4971b792c66958c62ba055310", "22366c53f9ff9622e7ad74a9808bc42b60761b8f69cf426f22422c52a339501d"),
    (0x9f017d9011377efa, 11, "64ec8288036b1b096cafd428a4725af12f47d4d4971b792c66958c62ba055310", "1934eb29ff2477f1388e63b30e8e981527d0bfb1a2f5937635e8eab1d2c620ba"),
    (0x9f017d9011377efa, 15, "64ec8288036b1b096cafd428a4725af12f47d4d4971b792c66958c62ba055310", "2f0458cce1b0b83d4aa1d9fb1cd23c3a38067f9170d0c9792f4c435b60309be4"),
    (0xa14c1da4be7b9837, 4, "b30b04261f4ddf3312de940e20b06020e123967531871b83359725c99a3c4467", "08c6925123863d4377c7201a5fcf68b7d9d5f4a9e929e052c1576fd7011f9107"),
    (0xa3d1a26ad0c8c2cd, 1, "8661d4cec96b1631b28458508f70ffd30dbe1e83724be3f2a45ba9b07091bb37", "22ffedd3f74c95ce7860a9b673c2121608557808f46d5b0b0ba91c1d8cd8be42"),
    (0xa47d0bb7c7e1e8ca, 12, "54a57d7f38166dec32bb06f8992a1beee14991dcfe962948c3957a6f2d8ae7fa", "41556590e615676c9b8c1ef91296f2ae46c67428dcbef5afce491856fb5cc141"),
    (0xa5399b214713f180, 2, "0b97c4d0d9863628585fe6d75fc64e9ba853e7144122c183dcc8bb2d16e3f2e4", "ab4265f60c0d74b938b79b3240f8acf4f6318fd86f7bde83063cc02580f6bb26"),
    (0xa5399b214713f180, 3, "0b97c4d0d9863628585fe6d75fc64e9ba853e7144122c183dcc8bb2d16e3f2e4", "b7bdcc6a74ace1866ea7c69505b41a44a76e04db35645d0d95464b73463a804a"),
    (0xa53a7977fe762268, 15, "6aaaa64f0a009f5bc721b30ea20793fb34ad0281797e108f76243bd92f7d9264", "e1a9b174ba54db76f2f9ecd689d4c5f6068b2a1e2572b0556b45dc8f3f4cb9a2"),
    (0xa5dcdb5ab74beaeb, 2, "81b0d0796ebd68ee8a65f05fc00c0cef255ee860da592ee0836dd66995a4a8f4", "30821260080ccfee6a444117f6b20bb71e73c9109cdb21d913e4ec36f21314ff"),
    (0xa5dcdb5ab74beaeb, 3, "81b0d0796ebd68ee8a65f05fc00c0cef255ee860da592ee0836dd66995a4a8f4", "4d93ff3d92d7a72bbbbcd864d511f830470a79a97f8a4eb4d8ef5329a381fdf4"),
    (0xa5dcdb5ab74beaeb, 15, "81b0d0796ebd68ee8a65f05fc00c0cef255ee860da592ee0836dd66995a4a8f4", "f08882d348e4286547afdbf710edf3dfbdbc773b25dde5203605b63db54cbac2"),
    (0xa64f464c720ebaed, 2, "335d2cfb70d1c1cf12351c58abed99df58e0475f63349794327fa4459dba3da4", "25bde2e4754a0f3ef6af9aa88203d5e0e9d08cf5b6633e3c417990d7f72c7092"),
    (0xa73284b60aa303ed, 12, "da90ff62c8e6b184e806a999e8e77fcb19ac2bc79fc0cf8bdea9f86f87de0479", "09a438cd8fa189794b2cb40e33978b0eb1faf2bc891f82190abb349664d81797"),
    (0xaa107f09071811ca, 9, "e4f86fbefa97fd1d590fe960f60904c5f1e1afce347bf5a03213ee0d73e4bb49", "f3f0a7b522b6c24be3fe04674c280302ad7885069bd84021bbc2eac8978c5721"),
    (0xaa107f09071811ca, 12, "e4f86fbefa97fd1d590fe960f60904c5f1e1afce347bf5a03213ee0d73e4bb49", "6ca622337bdee877e48dff4b333f39e2fc7cbc9652ba7f42bcdf395fd8891857"),
    (0xaaf7da7a94dc72a9, 4, "2cf74b35d6deefc1750dc4773c58d1aac472dd08e3675815c5d7ae747c30fbcb", "d292d95d6792a2f0ac625454543470a516f5f43dfce0e6bcb032473b2ee78f7a"),
    (0xaaf7da7a94dc72a9, 5, "2cf74b35d6deefc1750dc4773c58d1aac472dd08e3675815c5d7ae747c30fbcb", "4b4789a8fa3475da25338386997ab08f3445ffc14230bdd660e27af1abdbab29"),
    (0xb2b1ea29bc3987db, 1, "c96ecab766baea602d1e813b89b29f9ed88610806fdd68a86176729746faeb4d", "e04e8ebe6e874f167f0d7af6fddf6181ec70f2fa620891f7c09c1d052f5ca077"),
    (0xb2b1ea29bc3987db, 2, "c96ecab766baea602d1e813b89b29f9ed88610806fdd68a86176729746faeb4d", "689fea3c2f8ace8cff6f5187f068e7b0919609863f1500033e20ab2ed87755a8"),
    (0xb2b1ea29bc3987db, 4, "c96ecab766baea602d1e813b89b29f9ed88610806fdd68a86176729746faeb4d", "614842a6f287d8efde7abc674b41658ce14788afaa7df04d1801eed347836b3c"),
    (0xb2b1ea29bc3987db, 7, "c96ecab766baea602d1e813b89b29f9ed88610806fdd68a86176729746faeb4d", "e235072f728fdbaf0965cfd391ba8e37e8879aa4ca6c99a375780bff6fc38834"),
    (0xb2b1ea29bc3987db, 11, "c96ecab766baea602d1e813b89b29f9ed88610806fdd68a86176729746faeb4d", "cf038bce83f5562ca16ac581c7cc9d354c832b0002f5349e613506ae2afc11ff"),
    (0xb48d48f8304e5bd3, 5, "1c82d49cc9388d59e95b0c0afc029a43573416182dc3fdf8373db6ce616880eb", "4b1e5995ce8740377b723cc011895d04dcc85b34274ff981ea1ca615aecf0331"),
    (0xb48d48f8304e5bd3, 8, "1c82d49cc9388d59e95b0c0afc029a43573416182dc3fdf8373db6ce616880eb", "48836950eae43e6f4612f3fc3391cb94e5087841b1b20f630fcab1fe5ae85262"),
    (0xb48d48f8304e5bd3, 9, "1c82d49cc9388d59e95b0c0afc029a43573416182dc3fdf8373db6ce616880eb", "27acc0c866043e41bce6ee55713f1ce3f22c9cb608d3f812a58392f6128b6043"),
    (0xb48d48f8304e5bd3, 12, "1c82d49cc9388d59e95b0c0afc029a43573416182dc3fdf8373db6ce616880eb", "143a6606c0c7e43ac5350dabb7989288f133c5ef0601da68e6b68b90731c44c7"),
    (0xba8d7e9186d13c60, 15, "263e4476f8461233401bf07b852d302908413fa3a6a6342c2a9ec6b83974a952", "043b77ac2b1d153989cff9d0b0386db40b1caab05e0bb5279d990b16a23a177b"),
    (0xbfad8c6743ac5977, 4, "761f8c920c68dce053631073cd91a1e03f063ee1573204af2121505f29a86b0e", "9f523690decec5780a8fccc1dd4227481aff597eb23187b57e03260cc0945da5"),
    (0xcb6adcc6da2613ff, 1, "a0225743590414fd67e8dbc075900a119b612024215b666a8db87c6d96a4db0a", "57e6892520bd05d7e5a84ae2c88e020a64116339c5bdcbd5d6173157ca67bdcc"),
    (0xcb6adcc6da2613ff, 2, "a0225743590414fd67e8dbc075900a119b612024215b666a8db87c6d96a4db0a", "f0b25cc88a214ae71c8b781f9664584b76e604cd3b36ad3623d1576e239a9877"),
    (0xcf7a9d328289d2a8, 1, "b081e645db4e6dd6beaa9d299882daa57629a546121367893fe2bf4e75d354fa", "ca56e66087c0a807684812b02fcbae89cbe9dddf59b855fa39e8c2f23edffc0c"),
    (0xcf7a9d328289d2a8, 2, "b081e645db4e6dd6beaa9d299882daa57629a546121367893fe2bf4e75d354fa", "75d3d4c8d4fa28ecf0677bed57e9839f81eda8d9d72e448aa1c9613e9d3cf174"),
    (0xd0130073bb6f7a7d, 9, "29152e67818bf15c6ded5dbf45836ebb1e8229d1d1c40dbcce3cac790ca30eea", "60617d82ac216463412ec043d77be0454db22c68c6b6f4829ea6a4db96639002"),
    (0xd0130073bb6f7a7d, 12, "29152e67818bf15c6ded5dbf45836ebb1e8229d1d1c40dbcce3cac790ca30eea", "e482fc4d4ce45e31a90038ef0ad7b46ce357c663a53378b076f4225bd3f3760d"),
    (0xd2c52fcd936985b4, 5, "2adcfa36b8b1db3f3d12d10880f98dcaa44803e46263cd2adb03698b1ac1d546", "95ff0459cc94b2e4d39a47422c138ba5c4ce92fa4ec5f530c7944482b6c65922"),
    (0xd2c52fcd936985b4, 6, "2adcfa36b8b1db3f3d12d10880f98dcaa44803e46263cd2adb03698b1ac1d546", "0e88ba4f6a6fb8a625f2621814f2ae52d35771f5da82624ebe67160383e581ed"),
    (0xd2c52fcd936985b4, 10, "2adcfa36b8b1db3f3d12d10880f98dcaa44803e46263cd2adb03698b1ac1d546", "9f656bc4e1052b2186f9011530a63512926d7ad4be34a58528676f95ba2eec70"),
    (0xdf11dcd012cd7382, 1, "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb", "b16a09c8a95692075cf28afaa58ec6a49d327faf5efd07df8f0bf93d051ddf02"),
    (0xdf11dcd012cd7382, 2, "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb", "a3d02b4999af6efade623c8c9081cc2e019fa1658190479a87b02291740261a4"),
    (0xdf11dcd012cd7382, 4, "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb", "84f1122413908071378ac5cb09df7782d50c3cc2df84065c18ba69c90e95e3e3"),
    (0xdf11dcd012cd7382, 7, "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb", "6f3a51ba4dd674ea0f107d8d104055fafd4021880de329d85b21afde0b312eff"),
    (0xdf11dcd012cd7382, 11, "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb", "f51185cca6c9e086158122623bcb178e18655e1d4c79b00114367ff77df52abb"),
    (0xe535cfd7baac93b8, 4, "f37add2381cc22cc88021ab0e891574923c077f2e985875b7cf8c3cc78c82f0d", "3bfc89c082a23edcd6884a863eb0ff65b900c57ea4983809c76518491d7ba0c9"),
    (0xf802d53d26885280, 4, "56a68e0fddcb96f2c5e62f3e193c5a98b50f83d115113a20e4914b790f1287d4", "b010fe1a5575928aaa28a0acabaa110960c114b18d6eb7cbee0046faf4e65318"),
    (0xf8425d3c03df62a0, 1, "4afa52d61482594558cf7fbc4857ec73299c37947554b4314bbd8193329d0faf", "c170bd906af26d9cb9961a1eaa38f1612c1253340cb1858de82e06ce3c5a0269"),
    (0xf8425d3c03df62a0, 2, "4afa52d61482594558cf7fbc4857ec73299c37947554b4314bbd8193329d0faf", "e142e972458af1f2fa2f9b359b3ed96f91934b919b96c5de22ea64f5ff10ef33"),
    (0xf8425d3c03df62a0, 4, "4afa52d61482594558cf7fbc4857ec73299c37947554b4314bbd8193329d0faf", "4c5da17beb6276e80922df7e438707ef8f2a99bff779839da2b8693747550f5e"),
    (0xf8425d3c03df62a0, 5, "4afa52d61482594558cf7fbc4857ec73299c37947554b4314bbd8193329d0faf", "b6fff3533c088ed4aa0f1d5d762c2b57cb3d37e3dfc649a65518524f1b5e0266"),
    (0xf8425d3c03df62a0, 8, "4afa52d61482594558cf7fbc4857ec73299c37947554b4314bbd8193329d0faf", "e258ab362f320f8b5e292bbdf1bdfbceac4205cb476e6a5237a8141a82eaf82e"),
    (0xf8425d3c03df62a0, 15, "4afa52d61482594558cf7fbc4857ec73299c37947554b4314bbd8193329d0faf", "844e84aae1f455b5cf389ea0a01a9d99f9c62a247ea7d92f5aafc546e653c244"),
    (0xffdb43445541c981, 4, "d7f73ce96fe3d77f5140bf8c4d563ad443ce2b031a61bf014836dce29246728f", "4165b8fcea0439f1c9ef172442f2ee0d0edb2184ee766c6be7483b1ede916027"),
];

fn scheduled(key: u64, index: u32, pair: &str) -> bool {
    let Ok(i) = SCHEDULED.binary_search_by_key(&(key,index), |r| (r.0,r.1)) else { return false };
    let (_, id, stock, trial) = SCHEDULED[i];
    let Some((given, digests)) = pair.split_once(' ') else { return false };
    index == id && given == format!("{key:016x}") && digests.split_once(' ') == Some((stock, trial))
}

#[test]
fn paired_shadow_plan_accepts_only_the_two_reviewed_sites() {
    let head = format!("joint-plan-v1 measure {DIRECT_DEVICE:08x} {DIRECT_DRIVER:016x}\n");
    let approved = format!("{head}ladder 2 {LADDER}\n");
    let read=|s:&str|parse(s,DIRECT_DEVICE,DIRECT_DRIVER,true);
    let p=read(&approved).expect("exact ladder row");
    let key=0xbe6c_e5d8_49d5_1127;
    assert_eq!(p.programs[&key].method,Method::Ladder);
    assert!(read(&approved.replace("ladder 2","ladder 1")).is_none());
    assert!(read(&approved.replace("ladder 2","ladder 02")).is_none());
    assert!(read(&approved.replace("be6ce5","ae6ce5")).is_none());
    assert!(read(&approved.replace("4bc71904","abc71904")).is_none());
    assert!(read(&approved.replace("8f81716f","af81716f")).is_none());
    assert!(read(&approved.replace("ladder 2","schedule 2")).is_none());
    assert!(read(&format!("{approved}ladder 2 {LADDER}\n")).is_none());
    assert!(parse(&approved,DIRECT_DEVICE+1,DIRECT_DRIVER,true).is_none());
}

#[test]
fn schedules_require_the_complete_pinned_record() {
    assert!(!SCHEDULED.is_empty());
    assert!(SCHEDULED.windows(2).all(|w| (w[0].0, w[0].1) < (w[1].0, w[1].1)));
    for &(key, id, old, new) in SCHEDULED {
        assert!((1..=15).contains(&id));
        assert_ne!(old, new);
        let row = format!("{key:016x} {old} {new}");
        assert!(scheduled(key, id, &row));
        assert!(!scheduled(key, id + 1, &row));
        assert!(!scheduled(0, id, &row));
        assert!(!scheduled(key, id, &format!("0000000000000000 {old} {new}")));
        assert!(!scheduled(key, id, &format!("{key:016x} {new} {old}")));
        assert!(!scheduled(key, id, &format!("{row} ")));
    }
}

const LADDER: &str = "be6ce5d849d51127 8f81716f6426f34634cfe5c1df5d1bbcd48050289a1d9907d86dc1af6e026bb8 4bc719049f3605df0d61640ea5e3f64a157459b4be602f9f393f5ae6397ab9a4";
// 77 concurrent exact programs, still below the per-session 112 limit.
// The identity checks for each program and both direct sections are unchanged.
const MAX: usize = 77;
const ORIGINAL_LIMIT: usize = MAX * 180 + 1200;
const DIRECT_HEADER: &str = "primitive-direct-v1\n";
const DIRECT_LIMIT: usize = 64;
const PIXEL_HEADER: &str = "pixel-shift-v1\n";
// Independent inventory, DXIL and device checks identify one direct candidate.
// The current draw must also pass the program, root and resource checks.
pub(super) const PIXEL_PIN: Option<&str> =
    Some("9f91c0ee30f5f650d8fa73b7bcba9fca95e2afecbcb3f268505b719bf2c67eaa");
const PIXEL_ORDINARY: &str = "6ee9892ee5aaf2e2f7631e8869101eee7ed3eb5b542c233377c87804269d6e09";

fn allowed_pin(pin: Option<&str>) -> bool {
    pin.is_some_and(|s| {
        s.len() == 64
            && s != PIXEL_ORDINARY
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            && s.bytes().any(|b| b != b'0')
    })
}

const PLAN_LIMIT: usize =
    ORIGINAL_LIMIT + DIRECT_HEADER.len() + PIXEL_HEADER.len() + 2 * DIRECT_LIMIT * 67;
// The final, independently checked four-program geometry inventory with LF.
const DIRECT_DIGEST: &str = "10efe3c28d9f30f8302aa12e055287bb57f5a06a02a02c79913dab8820ff88da";
const DIRECT_DEVICE: u32 = 0x2c05;
const DIRECT_DRIVER: u64 = 0x0020_0000_0010_0863;
type Triple = (u64, u64, u128);

fn size_limit(measure: bool) -> usize {
    if measure {
        ORIGINAL_LIMIT
    } else {
        ORIGINAL_LIMIT + DIRECT_HEADER.len() + DIRECT_LIMIT * 67
    }
}

// This token lives in the immutable process plan. No pointers to a
// pipeline or command list escape its lifetime.
pub(crate) struct Direct {
    key: Triple,
    announced: std::sync::atomic::AtomicBool,
    labels: OnceLock<[String; selection::ARMS]>,
}

impl Direct {
    pub(crate) fn pixel_labels(&'static self) -> &'static [String; selection::ARMS] {
        let (mesh, pixel, pso) = self.key;
        self.labels.get_or_init(|| {
            std::array::from_fn(|i| {
                format!(
                    "draws: mesh {mesh:016x} + pixel {pixel:016x} pso {pso:032x} direct trial {i}"
                )
            })
        })
    }

    pub(crate) fn pixel_issued(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        if !self.announced.load(Relaxed) && !self.announced.swap(true, Relaxed) {
            let (mesh, pixel, pso) = self.key;
            tracing::info!(
                mesh = format_args!("{mesh:016x}"),
                pixel = format_args!("{pixel:016x}"),
                pso = format_args!("{pso:032x}"),
                "pixel shift issued"
            );
        }
    }

    pub(crate) fn issued(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        if !self.announced.load(Relaxed) && !self.announced.swap(true, Relaxed) {
            let (mesh, pixel, pso) = self.key;
            tracing::info!(
                mesh = format_args!("{mesh:016x}"),
                pixel = format_args!("{pixel:016x}"),
                pso = format_args!("{pso:032x}"),
                "primitive direct issued"
            );
        }
    }
}

fn triple(mesh: &str, pixel: &str, pso: &str) -> Option<Triple> {
    let canonical = |s: &str, n| {
        s.len() == n
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    if !canonical(mesh, 16) || !canonical(pixel, 16) || !canonical(pso, 32) {
        return None;
    }
    let mesh = u64::from_str_radix(mesh, 16).ok()?;
    let pixel = u64::from_str_radix(pixel, 16).ok()?;
    let pso = u128::from_str_radix(pso, 16).ok()?;
    (selection::primitive_pixel(mesh)? == pixel && pso != 0).then_some((mesh, pixel, pso))
}

fn direct_rows(
    keys: &str,
    table: &str,
    device: u32,
    driver: u64,
) -> Option<BTreeMap<Triple, Direct>> {
    if device != DIRECT_DEVICE
        || driver != DIRECT_DRIVER
        || !keys.ends_with('\n')
        || blake3::hash(table.as_bytes()).to_hex().as_str() != DIRECT_DIGEST
    {
        return None;
    }
    let mut entries = BTreeMap::new();
    for row in keys.lines() {
        let (mesh, rest) = row.split_once(' ')?;
        let (pixel, pso) = rest.split_once(' ')?;
        let key = triple(mesh, pixel, pso)?;
        if entries.len() == DIRECT_LIMIT
            || entries
                .last_key_value()
                .is_some_and(|(prev, _)| *prev >= key)
        {
            return None;
        }
        entries.insert(
            key,
            Direct {
                key,
                announced: std::sync::atomic::AtomicBool::new(false),
                labels: OnceLock::new(),
            },
        );
    }
    (!entries.is_empty()).then_some(entries)
}

pub(super) struct Entry {
    pub(super) ledger: Option<Box<super::issued::Ledger>>,
    pub(super) method: Method,
    pub(super) exact: Digests,
    pub(super) sites: u32,
    pub(super) authored: Option<Vec<u8>>,
}
struct Plan {
    programs: BTreeMap<u64, Entry>,
    primitive: Option<String>,
    direct: BTreeMap<Triple, Direct>,
    pixels: BTreeMap<Triple, Direct>,
    exports: Option<super::mesh_exports::Request>,
    measure: bool,
}
static PLAN: OnceLock<Plan> = OnceLock::new();

fn parse(text: &str, device: u32, driver: u64, measure: bool) -> Option<Plan> {
    parse_inner(text, device, driver, measure, PIXEL_PIN)
}

fn parse_inner(
    text: &str,
    device: u32,
    driver: u64,
    measure: bool,
    pin: Option<&str>,
) -> Option<Plan> {
    if device == 0
        || driver == 0
        || !text.is_ascii()
        || text.len() > PLAN_LIMIT
        || text.contains('\r')
        || !text.ends_with('\n')
    {
        return None;
    }
    let (header, rest) = text.split_once('\n')?;
    let role = if measure { "measure" } else { "frozen" };
    if header != format!("joint-plan-v1 {role} {device:08x} {driver:016x}") {
        return None;
    }
    let mut direct = BTreeMap::new();
    let mut pixels = BTreeMap::new();
    let (rows, primitive) = if let Some((rows, table)) = rest.split_once("primitive-v1\n") {
        if !rows.ends_with('\n') {
            return None;
        }
        let table = format!("primitive-v1\n{table}");
        selection::primitive_table(&table)?;
        let rows = if let Some((before, keys)) = rows.split_once(PIXEL_HEADER) {
            if !allowed_pin(pin) || !before.ends_with('\n') {
                return None;
            }
            pixels = direct_rows(keys, &table, device, driver)?;
            if !pixels.keys().all(|&(m, p, _)| {
                p == 0x2af1_5279_e972_b948
                    && matches!(m, 0xfd08_d25a_8c75_5b78 | 0x18bb_b989_c875_c8fb)
            }) {
                return None;
            }
            before
        } else {
            if text.len() > size_limit(measure) {
                return None;
            }
            rows
        };
        let rows = if let Some((programs, keys)) = rows.split_once(DIRECT_HEADER) {
            // A measurement without a pixel section is always the old
            // geometry sampler. Never mix geometry and PS rotations.
            if (measure && pixels.is_empty()) || !programs.ends_with('\n') {
                return None;
            }
            direct = direct_rows(keys, &table, device, driver)?;
            programs
        } else {
            if !measure && pixels.is_empty() {
                return None;
            }
            rows
        };
        if rows.len() + header.len() + 1 + table.len() > ORIGINAL_LIMIT {
            return None;
        }
        (rows, Some(table))
    } else {
        if text.len() > ORIGINAL_LIMIT {
            return None;
        }
        (rest, None)
    };
    let mut programs = BTreeMap::new();
    for line in rows.lines() {
        if programs.len() >= MAX {
            return None;
        }
        let (method, tail) = line.split_once(' ')?;
        let (count, pair) = tail.split_once(' ')?;
        let sites = count.parse::<u32>().ok()?;
        // One pinned aligned program has 68 sites. No generic limit change.
        if (!(1..=64).contains(&sites) && !(method == "aligned" && sites == 68))
            || count != sites.to_string()
        {
            return None;
        }
        let (&key, &[stock, next]) = selection::parse_digests::<2>(pair, 1)?.first_key_value()?;
        if stock == [0; 32] || next == [0; 32] || stock == next {
            return None;
        }
        let exact = [stock, next, next, next, stock, stock];
        let method = match method {
            "aligned"
                if pair.len() == 146
                    && pair
                        .bytes()
                        .all(|b| b == b' ' || b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    && super::alignment::allowed(device, driver, key, sites, &exact) =>
            {
                Method::Aligned
            }
            "flags"
                if matches!(
                    (key, sites),
                    (
                        0x5cf00dc39042edaf
                            | 0x7168dd781ca7efb9
                            | 0x0a5ecfee6b79e13b
                            | 0x2cc4c197ee29e291,
                        1
                    ) | (0xbad01f53f53248e5, 4)
                ) =>
            {
                Method::Flags
            }
            "ladder"
                if device == DIRECT_DEVICE && driver == DIRECT_DRIVER
                    && sites == 2 && pair == LADDER =>
            {
                Method::Ladder
            }
            "schedule"
                if device == DIRECT_DEVICE
                    && driver == DIRECT_DRIVER
                    && scheduled(key, sites, pair) =>
            {
                Method::Schedule
            }
            "gi6"
                if sites == 6
                    && device == DIRECT_DEVICE
                    && driver == DIRECT_DRIVER
                    && super::authored::admits_six(key, &exact) =>
            {
                Method::Authored
            }
            "predicate" if sites <= 8 && predicate(key) => Method::Predicate,
            "saturate"
                if matches!(
                    (key, sites),
                    (0x87df99711607dd60, 9)
                        | (0xc7feccae4e01e454, 7)
                        | (0x577248728544d74b, 2)
                        | (0x5cf00dc39042edaf, 8)
                        | (0x7168dd781ca7efb9, 1)
                ) =>
            {
                Method::GuardSat
            }
            extra if extra.starts_with("mix") || matches!(extra, "raymerge" | "raymasks" | "rayboth" | "planes") => {
                super::series::admit(extra, device, driver, key, sites, &exact, pair)?
            }
            // Recheck previously selected methods on this driver as well.
            "retained" if sites == 1 => {
                let (m, known) = combined::entry(key)?;
                if *known != exact {
                    return None;
                }
                m
            }
            _ => return None,
        };
        if programs
            .insert(
                key,
                Entry {
                    ledger: (measure && !matches!(method, Method::Aligned | Method::OffsetBlend)).then(Box::default),
                    method,
                    exact,
                    sites,
                    authored: None,
                },
            )
            .is_some()
        {
            return None;
        }
    }
    if programs.is_empty() {
        return None;
    }
    Some(Plan {
        programs,
        primitive,
        direct,
        pixels,
        exports: None,
        measure,
    })
}

fn predicate(key: u64) -> bool {
    matches!(
        key,
        0x0a5ecfee6b79e13b
            | 0x230256e20bfd61ab
            | 0x231d2daa66789312
            | 0x2bf91065944bcff4
            | 0x2da4beb386509b77
            | 0x2fe078146e7045ff
            | 0x34992f2b65a789a5
            | 0x39f0e9aeb156a61c
            | 0x3a6594961b9247e7
            | 0x3b9d6c2ddaae83d8
            | 0x5002dc855d7c1bdd
            | 0x5a51983c7d66607b
            | 0x63381c3250b287fa
            | 0x6bb493a39685ddcc
            | 0x7168dd781ca7efb9
            | 0x71883e40620a567a
            | 0x764ca63daec9c616
            | 0x87df99711607dd60
            | 0x8cb27ccf2d50c606
            | 0x982f3cccd5c04294
            | 0x9a6eb0b35e956927
            | 0xa3d1a26ad0c8c2cd
            | 0xa47d0bb7c7e1e8ca
            | 0xa5399b214713f180
            | 0xa53a7977fe762268
            | 0xa5dcdb5ab74beaeb
            | 0xa73284b60aa303ed
            | 0xaa107f09071811ca
            | 0xb80cd30e37e3fa05
            | 0xba8d7e9186d13c60
            | 0xbe6ce5d849d51127
            | 0xd0130073bb6f7a7d
            | 0xd2c52fcd936985b4
            | 0xd9978c76c746d809
            | 0xe82463dae16a79ee
    )
}

// The one optional row is a suffix outside the verified legacy portfolio.
// Reject the entire request on drift. Never silently strip a malformed row.
fn with_exports(
    text: &str, device: u32, driver: u64, measure: bool,
    authorize: impl FnOnce(&str) -> Option<super::mesh_exports::Request>,
) -> Option<Plan> {
    let Some((_, tail)) = text.split_once("\nmesh-exports-v1 ") else {
        return parse(text, device, driver, measure);
    };
    if !measure || device != DIRECT_DEVICE || driver != DIRECT_DRIVER || text.len() > PLAN_LIMIT {
        return None;
    }
    let body = text.strip_suffix(tail)?.strip_suffix("mesh-exports-v1 ")?;
    let mut plan = parse(body, device, driver, true)?;
    if plan.primitive.is_none() || plan.pixels.is_empty() {
        return None;
    }
    let row = tail.strip_suffix('\n')?;
    if row.is_empty() || row.contains(['\n', '\r']) {
        return None;
    }
    plan.exports = Some(authorize(row)?);
    Some(plan)
}

// Only a dedicated static request can select the sibling outside of
// measurement. The ordinary renderer and every rotating plan stay distinct.
const FROZEN_COMPUTE: &str = "d45f7caf5be7a3c2e2483f9dba2f1744e733ba60809946b27a24d3442537cf2d";

// The approved compute-only inventory. Explicit LF bytes keep the digest
// independent of source checkout line endings. No path or bytecode fields.
#[cfg(feature = "native-profile")]
const RELEASE_COMPUTE: &str = concat!(
    "joint-plan-v1 frozen 00002c05 0020000000100863\n",
    "aligned 9 0c028454b58543f0 abcb6ba652627f7b157a17f031d5dce703c3bb3b0b1fdd3dce5375ca49280165 a204844473e206a616b0fbd8b62e8641f1b8690eeec5a8e0f905eb8c28406c97\n",
    "retained 1 0e90505eff274aa4 2dce4a8d45cabe22385e886cff34e479f5dc97ce545256166a148e248e6540bb 1dc266639f1744ee12d50bf2b6803b46b3b4cec3ef2f9d389267bbf1cfeaa378\n",
    "retained 1 2cc4c197ee29e291 658476c0a78d749c18be5c90aaab76132a2e728573f924d52af9360c35c6ac25 f0749d85ad99a6510666be3126758a809bef55382b1343630fa5a039298bfae2\n",
    "aligned 4 488b12f581b37bfc 7d4c6e7d34c72e81698a1b48d8e9191b21c174be641d7001ff63434e9b904a3f 439c59e4ccad081be12a53c2377254faf5f207a0a4a20f81d52e467410f4d849\n",
    "aligned 5 68029c67dca01425 74dcc33f41f62a9b2f5b2b04956cb3d09239b54a614137f647ba06c5bee2f6f6 87983425362615a46388b1b4d3f0c18fc665d36f66fc5417089c2d76c945fe6c\n",
    "retained 1 bad01f53f53248e5 6477038972a4d875f595cc80fa1a22a6bce637eaef7b955f7d784035ef5af2de f2a32b9cbca48aebf002883709c249885114a96e0d6e214a2b4003468f8f4736\n",
    "aligned 6 df11dcd012cd7382 e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb a15d527aa6161d5f667da86d3a8fa035bb36d8ab8d5a3c11632937d29ddaf66a\n",
    "aligned 7 f802d53d26885280 56a68e0fddcb96f2c5e62f3e193c5a98b50f83d115113a20e4914b790f1287d4 53f7c09b40a035f1779e0e862ada28684f175e6815fed27864a8b63d38e0b075\n",
);

// IDs, admitting methods and exact transformation counts are part of the
// contract in addition to the complete byte fingerprint above.
#[cfg(feature = "native-profile")]
const RELEASE_ROWS: [(u64, Method, u32); 8] = [
    (0x0c02_8454_b585_43f0, Method::Aligned, 9),
    (0x0e90_505e_ff27_4aa4, Method::Vote, 1),
    (0x2cc4_c197_ee29_e291, Method::Vote, 1),
    (0x488b_12f5_81b3_7bfc, Method::Aligned, 4),
    (0x6802_9c67_dca0_1425, Method::Aligned, 5),
    (0xbad0_1f53_f532_48e5, Method::PairFirst, 1),
    (0xdf11_dcd0_12cd_7382, Method::Aligned, 6),
    (0xf802_d53d_2688_5280, Method::Aligned, 7),
];

#[cfg(feature = "native-profile")]
fn release_rows(p: &Plan) -> bool {
    !p.measure && p.primitive.is_none() && p.exports.is_none()
        && p.direct.is_empty() && p.pixels.is_empty()
        && p.programs.len() == RELEASE_ROWS.len()
        && RELEASE_ROWS.iter().all(|&(id, method, sites)| {
            let Some(row) = p.programs.get(&id) else { return false };
            row.method == method && row.sites == sites
                && row.ledger.is_none() && row.authored.is_none()
                && selection::owners(&row.exact) == [0, 0, 2, 2, 2, 0, 0]
                && match method {
                    Method::Aligned => super::alignment::allowed(
                        DIRECT_DEVICE, DIRECT_DRIVER, id, sites, &row.exact,
                    ),
                    Method::Vote | Method::PairFirst => {
                        combined::entry(id) == Some((method, &row.exact))
                    }
                    _ => false,
                }
        })
}

#[cfg(feature = "native-profile")]
fn release_plan(
    text: &str, device: u32, driver: Option<u64>, selected: (u32, Option<u64>),
) -> Option<Plan> {
    if device != DIRECT_DEVICE || driver != Some(DIRECT_DRIVER)
        || selected != (device, driver) || text.len() != 1306
        || blake3::hash(text.as_bytes()).to_hex().as_str() != FROZEN_COMPUTE
    {
        return None;
    }
    // Only the pure parser. No sidecar authorization or external plan input.
    let p = parse_inner(text, device, driver?, false, None)?;
    release_rows(&p).then_some(p)
}

/// Called once by the guarded gameplay profile after device selection and
/// before publishing an active mode. A refusal must leave that mode off.
/// Ordinary PSO identity, ABI, driver creation and live alignment checks
/// remain the responsibility of the existing build and dispatch paths.
#[cfg(feature = "native-profile")]
pub(crate) fn load_release(device: u32, driver: Option<u64>) -> bool {
    if PLAN.get().is_some() || crate::joint::rendering()
        || cfg!(feature = "diagnostics") || larp_tracy::ON
        || !crate::vendor::selected() || !crate::vendor::supports_band_trial()
        || !larp_shader::emit::supports_mesh_timing()
    {
        return false;
    }
    let host = crate::vendor::policy();
    if !host.translation_supported || host.compute_run_limit != 0 {
        return false;
    }
    let Some(plan) = release_plan(
        RELEASE_COMPUTE, device, driver, (host.device_id, host.driver_version),
    ) else {
        return false;
    };
    PLAN.set(plan).is_ok()
}

fn fixed_row<'a>(digest: &str, tail: &'a str) -> Option<&'a str> {
    let row = tail.strip_suffix('\n')?;
    let signed = row.strip_prefix("rows ")?;
    (digest == FROZEN_COMPUTE && signed.len() == 64
        && signed.bytes().all(|v| v.is_ascii_digit() || matches!(v, b'a'..=b'f'))).then_some(row)
}

fn planned(
    text: &str, device: u32, driver: u64, measure: bool,
    authorize: impl FnOnce(&str) -> Option<super::mesh_exports::Request>,
) -> Option<Plan> {
    let Some((_, tail)) = text.split_once("\nmesh-exports-fixed-v1 ") else {
        return with_exports(text, device, driver, measure, authorize);
    };
    if measure || device != DIRECT_DEVICE || driver != DIRECT_DRIVER || text.len() > PLAN_LIMIT {
        return None;
    }
    let body = text.strip_suffix(tail)?.strip_suffix("mesh-exports-fixed-v1 ")?;
    let row = fixed_row(blake3::hash(body.as_bytes()).to_hex().as_str(), tail)?;
    let mut plan = parse(body, device, driver, false)?;
    if plan.measure || plan.programs.len() != 8 || plan.primitive.is_some() || !plan.pixels.is_empty() {
        return None;
    }
    plan.exports = Some(authorize(row)?);
    Some(plan)
}

pub(crate) fn fixed_exports() -> Option<&'static super::mesh_exports::Request> {
    if !crate::joint::fixed_geometry() {
        return None;
    }
    let p = PLAN.get()?;
    if p.measure || !p.pixels.is_empty() || p.primitive.is_some() {
        return None;
    }
    p.exports.as_ref()
}

pub(crate) fn exports() -> Option<&'static super::mesh_exports::Request> {
    if !crate::joint::rendering() {
        return None;
    }
    let p = PLAN.get()?;
    (p.measure && !p.pixels.is_empty()).then_some(p.exports.as_ref()?)
}

fn exact_compute(text: &str, device: u32, driver: u64, measure: bool, fixed: bool) -> bool {
    !measure && !fixed && device == DIRECT_DEVICE && driver == DIRECT_DRIVER
        && blake3::hash(text.as_bytes()).to_hex().as_str() == FROZEN_COMPUTE
}

pub(crate) fn load(
    path: &Path,
    device: u32,
    driver: Option<u64>,
    measure: bool,
    allow_fixed: bool,
    promoted: bool,
) -> bool {
    if cfg!(feature = "native-profile") {
        return false;
    }
    let Some(driver) = driver else { return false };
    let Some(text) = super::read_bounded(path, PLAN_LIMIT) else {
        return false;
    };
    // The promoted-root probe observes only the reviewed eight-program
    // compute plan. Check the same bytes that will be parsed.
    if promoted && !exact_compute(&text, device, driver, measure, allow_fixed) {
        return false;
    }
    // Fail before reading a sidecar or publishing a digest. No other
    // role may acknowledge this plan while running the stock mesh.
    if !allow_fixed && text.contains("\nmesh-exports-fixed-v1 ") {
        return false;
    }
    let Some(mut plan) = planned(&text, device, driver, measure, |row| {
        super::mesh_exports::read(path, row)
    }) else {
        return false;
    };
    // A rejected sidecar invalidates the entire request before activation.
    // Pin the checked bytes now. Never reopen a mutable file during a draw.
    for (&program, row) in &mut plan.programs {
        if row.method == Method::Authored {
            let Some(bytes) = super::authored::six(path, program, &row.exact) else {
                return false;
            };
            row.authored = Some(bytes);
        }
    }
    let count = plan.programs.len();
    let primitive = plan.primitive.is_some();
    let fingerprint = blake3::hash(text.as_bytes());
    if PLAN.set(plan).is_err() {
        return false;
    }
    tracing::info!(count,measure,primitive,device,driver,plan=%fingerprint,"joint shader choices: loaded");
    true
}

// This private comparison must never expand the authenticated eight-row
// inventory or make another plan file eligible. The ordinary plan is
// installed *before* continuation publishes rendering. Resolve the separate
// pinned row only after publication, using the same parser as the trial.
#[cfg(all(feature = "local-performance", not(feature = "continuation")))]
mod local_ladder {
    use super::*;

    pub(super) const KEY: u64 = 0xbe6c_e5d8_49d5_1127;

    fn checked(plan: &Plan, approved: bool, device: u32, driver: Option<u64>) -> Option<Entry> {
        if !approved || device != DIRECT_DEVICE || driver != Some(DIRECT_DRIVER)
            || !release_rows(plan)
        {
            return None;
        }
        let header = RELEASE_COMPUTE.lines().next()?;
        let text = format!("{header}\nladder 2 {LADDER}\n");
        let mut extra = parse_inner(&text, device, driver?, false, None)?;
        let row = extra.programs.remove(&KEY)?;
        (extra.programs.is_empty() && row.method == Method::Ladder && row.sites == 2
            && row.ledger.is_none() && row.authored.is_none()
            && selection::owners(&row.exact) == [0, 0, 2, 2, 2, 0, 0])
            .then_some(row)
    }

    pub(super) fn lookup(plan: &Plan) -> Option<&'static Entry> {
        static ROW: OnceLock<Option<Entry>> = OnceLock::new();
        ROW.get_or_init(|| {
            let host = crate::vendor::policy();
            checked(plan, crate::local_performance::combined::approved(), host.device_id, host.driver_version)
        }).as_ref()
    }

    #[test]
    fn local_ladder_retains_the_exact_eight_and_adds_only_the_pinned_pair() {
        let selected = (DIRECT_DEVICE, Some(DIRECT_DRIVER));
        let base = release_plan(RELEASE_COMPUTE, selected.0, selected.1, selected).unwrap();
        let row = checked(&base, true, selected.0, selected.1).unwrap();
        assert_eq!((row.method, row.sites), (Method::Ladder, 2));
        assert!(row.authored.is_none() && row.ledger.is_none());
        let pins = selection::parse_digests::<2>(LADDER, 1).unwrap();
        let [stock, trial] = pins[&KEY];
        assert_eq!(row.exact, [stock, trial, trial, trial, stock, stock]);
        assert_eq!(selection::owners(&row.exact), [0, 0, 2, 2, 2, 0, 0]);
        assert_eq!(base.programs.len(), 8);
        assert!(!base.programs.contains_key(&KEY));
        assert!(release_rows(&base));
        assert_eq!(blake3::hash(RELEASE_COMPUTE.as_bytes()).to_hex().as_str(), FROZEN_COMPUTE);
    }

    #[test]
    fn local_ladder_rejects_other_profiles_devices_and_incomplete_release_rows() {
        let selected = (DIRECT_DEVICE, Some(DIRECT_DRIVER));
        let mut base = release_plan(RELEASE_COMPUTE, selected.0, selected.1, selected).unwrap();
        assert!(checked(&base, false, selected.0, selected.1).is_none());
        assert!(checked(&base, true, selected.0 ^ 1, selected.1).is_none());
        assert!(checked(&base, true, selected.0, None).is_none());
        assert!(checked(&base, true, selected.0, Some(DIRECT_DRIVER ^ 1)).is_none());
        base.measure = true;
        assert!(checked(&base, true, selected.0, selected.1).is_none());
        base.measure = false;
        base.programs.remove(&RELEASE_ROWS[0].0);
        assert!(checked(&base, true, selected.0, selected.1).is_none());
    }
}

#[cfg(all(feature = "local-performance", vodka_probe_offsets))]
#[path = "plan/probe_offsets.rs"]
mod probe_offsets;

#[cfg(all(feature = "local-performance", not(feature = "continuation")))]
#[path = "plan/ray_masks.rs"]
mod ray_masks;
#[cfg(all(feature = "local-performance", not(feature = "continuation")))]
pub(super) const RAY_MASKS: u64 = 0x982f_3ccc_d5c0_4294;
#[cfg(all(feature = "local-performance", not(feature = "continuation")))]
#[path = "plan/guard_sat.rs"]
mod guard_sat;
#[cfg(all(feature = "local-performance", not(feature = "continuation")))]
pub(super) const GATHER_0: u64 = 0xc7fe_ccae_4e01_e454;
#[cfg(all(feature = "local-performance", not(feature = "continuation")))]
pub(super) const GATHER_19: u64 = 0x87df_9971_1607_dd60;

pub(super) fn entry(key: u64) -> Option<&'static Entry> {
    if !crate::joint::rendering() {
        return None;
    }
    let plan = PLAN.get()?;
    #[cfg(all(feature = "local-performance", not(feature = "continuation")))]
    if key == local_ladder::KEY {
        return local_ladder::lookup(plan);
    }
    #[cfg(all(feature = "local-performance", not(feature = "continuation")))]
    if key == RAY_MASKS {
        return ray_masks::lookup(plan);
    }
    #[cfg(all(feature = "local-performance", not(feature = "continuation")))]
    if let Some(pin) = guard_sat::pin(key) {
        return pin.lookup(plan);
    }
    #[cfg(all(feature = "local-performance", vodka_probe_offsets))]
    if let Some(row) = probe_offsets::row(key) {
        return row.lookup(plan);
    }
    plan.programs.get(&key)
}
pub(super) fn mesh() -> Option<&'static str> {
    if !crate::joint::rendering() {
        return None;
    }
    PLAN.get()?.primitive.as_deref()
}
pub(super) fn direct(mesh: &str, pixel: &str, pso: &str) -> Option<&'static Direct> {
    if !crate::joint::rendering() {
        return None;
    }
    let plan = PLAN.get()?;
    if plan.measure && plan.pixels.is_empty() {
        return None;
    }
    plan.direct.get(&triple(mesh, pixel, pso)?)
}

pub(super) fn pixels() -> bool {
    crate::joint::rendering() && PLAN.get().is_some_and(|p| !p.pixels.is_empty())
}

pub(super) fn pixel(mesh: &str, pixel: &str, pso: &str) -> Option<&'static Direct> {
    if !pixels() || !allowed_pin(PIXEL_PIN) {
        return None;
    }
    PLAN.get()?.pixels.get(&triple(mesh, pixel, pso)?)
}

pub(super) fn installed() -> bool {
    PLAN.get().is_some()
}

pub(super) fn measuring() -> bool {
    PLAN.get().is_some_and(|p| p.measure)
}

// Computation labels in this mode are closed, per-Dispatch spans.
pub(crate) fn recording_commands() -> bool {
    crate::joint::rendering() && measuring()
}

pub(crate) fn tracked_program(hash: &str) -> bool {
    u64::from_str_radix(hash, 16).ok().and_then(entry).is_some()
}

pub(crate) fn report_issued() {
    let Some(plan) = PLAN.get().filter(|p| p.measure && crate::joint::rendering()) else {
        return;
    };
    for (&program, row) in &plan.programs {
        if let Some(ledger) = row.ledger.as_deref() {
            ledger.report(program);
        }
    }
}

pub(super) fn choose(measure: bool, counting: bool, pick: impl FnOnce() -> usize) -> Option<usize> {
    if measure {
        counting.then(pick)
    } else {
        Some(2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "native-profile")]
    #[test]
    fn release093_is_the_exact_frozen_compute_inventory() {
        let expected = (0x2c05, Some(0x0020_0000_0010_0863));
        assert_eq!((DIRECT_DEVICE, Some(DIRECT_DRIVER)), expected);
        assert_eq!(RELEASE_COMPUTE.len(), 1306);
        assert_eq!(blake3::hash(RELEASE_COMPUTE.as_bytes()).to_hex().as_str(), FROZEN_COMPUTE);
        assert!(RELEASE_COMPUTE.bytes().all(|v| {
            v.is_ascii_lowercase() || v.is_ascii_digit() || matches!(v, b' ' | b'-' | b'\n')
        }));
        let p = release_plan(RELEASE_COMPUTE, expected.0, expected.1, expected).unwrap();
        assert_eq!(p.programs.len(), 8);
        assert!(release_rows(&p));
        assert_eq!(choose(p.measure, false, || panic!("rotation")), Some(2));
        let lab = planned(RELEASE_COMPUTE, DIRECT_DEVICE, DIRECT_DRIVER, false, |_| {
            panic!("unexpected sidecar lookup")
        }).unwrap();
        assert!(release_rows(&lab));
        for (id, row) in &p.programs {
            assert_eq!(row.exact, lab.programs[id].exact);
        }
    }

    #[cfg(feature = "native-profile")]
    #[test]
    fn release093_rejects_unknown_or_conflicting_adapter_information() {
        let approved = (DIRECT_DEVICE, Some(DIRECT_DRIVER));
        for other in [
            (0, Some(DIRECT_DRIVER)), (DIRECT_DEVICE ^ 1, Some(DIRECT_DRIVER)),
            (DIRECT_DEVICE, None), (DIRECT_DEVICE, Some(0)),
            (DIRECT_DEVICE, Some(DIRECT_DRIVER ^ 1)),
        ] {
            for (asked, actual) in [(other, approved), (approved, other), (other, other)] {
                assert!(release_plan(RELEASE_COMPUTE, asked.0, asked.1, actual).is_none());
            }
        }
    }

    #[cfg(feature = "native-profile")]
    #[test]
    fn release093_rejects_external_names_and_every_inventory_edit() {
        let device = (DIRECT_DEVICE, Some(DIRECT_DRIVER));
        let read = |s: &str| release_plan(s, device.0, device.1, device);
        for bad in [
            RELEASE_COMPUTE.replace("frozen", "measure"),
            RELEASE_COMPUTE.replace("aligned 9", "aligned 8"),
            RELEASE_COMPUTE.replace("retained 1", "authored 1"),
            RELEASE_COMPUTE.replace("0c028454b58543f0", "0e90505eff274aa4"),
            RELEASE_COMPUTE.replace("aligned 9", "other.bin"),
            RELEASE_COMPUTE.replace('\n', "\r\n"),
            RELEASE_COMPUTE.trim_end().to_string(),
            format!("{RELEASE_COMPUTE}mesh-exports-fixed-v1 rows {}\n", "a".repeat(64)),
            format!("{RELEASE_COMPUTE}primitive-v1\n"),
            format!("{RELEASE_COMPUTE}pixel-shift-v1\n"),
            format!("{RELEASE_COMPUTE}external.dxil\n"),
        ] {
            assert_ne!(bad, RELEASE_COMPUTE);
            assert!(read(&bad).is_none());
        }
        let mut bytes = RELEASE_COMPUTE.as_bytes().to_vec();
        for n in 0..bytes.len() {
            bytes[n] ^= 1;
            assert!(read(std::str::from_utf8(&bytes).unwrap()).is_none());
            bytes[n] ^= 1;
        }
    }

    #[cfg(feature = "native-profile")]
    #[test]
    fn release093_requires_exact_methods_fingerprints_and_no_foreign_sections() {
        let read = || release_plan(
            RELEASE_COMPUTE, DIRECT_DEVICE, Some(DIRECT_DRIVER),
            (DIRECT_DEVICE, Some(DIRECT_DRIVER)),
        ).unwrap();
        for &(id, _, _) in &RELEASE_ROWS {
            let mut p = read();
            p.programs.get_mut(&id).unwrap().exact[1][0] ^= 1;
            assert!(!release_rows(&p));
            let mut p = read();
            p.programs.get_mut(&id).unwrap().sites += 1;
            assert!(!release_rows(&p));
            let mut p = read();
            p.programs.get_mut(&id).unwrap().method = Method::Authored;
            assert!(!release_rows(&p));
            let mut p = read();
            p.programs.get_mut(&id).unwrap().authored = Some(Vec::new());
            assert!(!release_rows(&p));
            let mut p = read();
            p.programs.remove(&id);
            assert!(!release_rows(&p));
        }
        let mut p = read();
        p.measure = true;
        assert!(!release_rows(&p));
        let mut p = read();
        p.exports = Some(super::super::mesh_exports::test_request());
        assert!(!release_rows(&p));
        let mut p = read();
        p.primitive = Some(String::new());
        assert!(!release_rows(&p));
    }

    #[test]
    fn only_pinned_aligned_programs_can_use_their_exact_site_counts() {
        let h = "joint-plan-v1 measure 00002c05 0020000000100863\n";
        let short = "aligned 5 68029c67dca01425 74dcc33f41f62a9b2f5b2b04956cb3d09239b54a614137f647ba06c5bee2f6f6 87983425362615a46388b1b4d3f0c18fc665d36f66fc5417089c2d76c945fe6c\n";
        let long = "aligned 68 b80cd30e37e3fa05 4001cd32fac61a74f2986d300e94bfd0f9c5241db49c6e4e75c6297f6afeff47 b6d3d29f89bd3ff64e69b62999d83a635bdc894261dfba0bf718d0ab94c87a26\n";
        let text = format!("{h}{long}{short}{}", row());
        let read = |s: &str, measure| parse(s, DIRECT_DEVICE, DIRECT_DRIVER, measure);
        let p = read(&text, true).unwrap();
        assert_eq!(p.programs.len(), 3);
        assert_eq!(p.programs[&0xb80cd30e37e3fa05].method, Method::Aligned);
        assert_eq!(
            p.programs.values().filter(|e| e.ledger.is_some()).count(),
            1
        );
        let fixed = read(&text.replace("measure", "frozen"), false).unwrap();
        assert!(fixed.programs.values().all(|e| e.ledger.is_none()));
        for bad in [
            format!("{text}{short}"),
            text.replace(" 68 ", " 64 "),
            text.replace(" 68 ", " 69 "),
            text.replace(" 5 ", " 68 "),
            text.replace(" 5 ", " 05 "),
            text.replace(" 5 ", " 5  "),
            text.replace("dca01425", "DCA01425"),
            text.replace(" 8798", " 8799"),
            text.replace(" 74dc", " 74dd"),
            text.replace("aligned 68", "saturate 68"),
            text.replace("measure", "frozen"),
        ] {
            assert!(read(&bad, true).is_none());
        }
        assert!(
            parse(
                &text.replace("00002c05", "00002c06"),
                DIRECT_DEVICE + 1,
                DIRECT_DRIVER,
                true
            )
            .is_none()
        );
        assert!(
            parse(
                &text.replace("00100863", "00100864"),
                DIRECT_DEVICE,
                DIRECT_DRIVER + 1,
                true
            )
            .is_none()
        );
    }
    fn header() -> &'static str {
        "joint-plan-v1 measure 00000007 000000000000000d\n"
    }
    fn row() -> String {
        format!(
            "saturate 9 87df99711607dd60 {} {}\n",
            "aa".repeat(32),
            "bb".repeat(32)
        )
    }

    #[test]
    fn joint_plan_lighting_exact_methods_and_roles() {
        let h = "joint-plan-v1 measure 00002c05 0020000000100863\n";
        let unknown = format!(
            "{h}gi6 6 2dc364df5d3278b8 {} {}\n",
            "ab".repeat(32),
            "cd".repeat(32)
        );
        assert!(parse(&unknown, DIRECT_DEVICE, DIRECT_DRIVER, true).is_none());
        for (key, stock, next) in super::super::authored::gi_rows() {
            let body = format!("gi6 6 {key:016x} {stock} {next}\n");
            let text = format!("{h}{body}");
            let p = parse(&text, DIRECT_DEVICE, DIRECT_DRIVER, true).expect("approved GI6");
            let r = &p.programs[&key];
            assert!(r.method == Method::Authored && r.authored.is_none() && r.sites == 6);
            for bad in [
                text.replace("gi6 6 ", "gi6 5 "),
                text.replace("gi6 6 ", "retained 1 "),
                text.replace(&stock, &next),
                text.replace(&next, &"01".repeat(32)),
                format!("{text}{body}"),
            ] {
                assert!(parse(&bad, DIRECT_DEVICE, DIRECT_DRIVER, true).is_none());
            }
            let fixed = text.replace("measure", "frozen");
            assert!(parse(&fixed, DIRECT_DEVICE, DIRECT_DRIVER, false).is_some());
            for (role, measured) in [(&text, true), (&fixed, false)] {
                let adapter = role.replace("00002c05", "00002c06");
                let driver = role.replace("0020000000100863", "0020000000100864");
                assert!(parse(&adapter, DIRECT_DEVICE + 1, DIRECT_DRIVER, measured).is_none());
                assert!(parse(&driver, DIRECT_DEVICE, DIRECT_DRIVER + 1, measured).is_none());
            }
        }
    }
    #[test]
    fn joint_plan_rejects_device_driver_role_and_roster_drift() {
        let h = header();
        let row = row();
        let text = format!("{h}{row}");
        let ok = parse(&text, 7, 13, true).unwrap();
        assert_eq!(ok.programs.len(), 1);
        assert!(parse(&text, 8, 13, true).is_none());
        assert!(parse(&text, 7, 14, true).is_none());
        assert!(parse(&text, 7, 13, false).is_none());
        let fixed = text.replace("measure", "frozen");
        assert!(parse(&fixed, 7, 13, false).is_some());
        assert!(parse(&fixed, 7, 13, true).is_none());
        let a = "aa".repeat(32);
        for bad in [
            h.to_string(),
            format!("{text}{row}"),
            text.replace("saturate", "other"),
            text.replace("saturate", "flags"),
            text.replace(" 9 ", " 8 "),
            text.replace(" 9 ", " +9 "),
            text.replace("87df", "88df"),
            text.replace(&a, &"bb".repeat(32)),
            text.replace(&a, &"00".repeat(32)),
            text.replace(&a, "a"),
            text.trim_end().to_owned(),
            format!("{text}primitive-v1\n"),
            format!("{text}unexpected\n"),
        ] {
            assert!(parse(&bad, 7, 13, true).is_none(), "{bad}");
        }
    }
    #[test]
    fn joint_plan_uses_only_known_methods_and_exact_sites() {
        for (method, sites, key) in [
            ("flags", 1, "7168dd781ca7efb9"),
            ("flags", 4, "bad01f53f53248e5"),
            ("predicate", 1, "87df99711607dd60"),
            ("saturate", 2, "577248728544d74b"),
        ] {
            let text = format!(
                "{}{method} {sites} {key} {} {}\n",
                header(),
                "11".repeat(32),
                "22".repeat(32)
            );
            let p = parse(&text, 7, 13, true).unwrap();
            let v = p.programs.first_key_value().unwrap().1;
            assert_eq!(selection::owners(&v.exact), [0, 0, 2, 2, 2, 0, 0]);
            assert_eq!(v.sites, sites);
        }
        assert!(
            parse(
                &format!(
                    "{}retained 1 2cc4c197ee29e291 {} {}\n",
                    header(),
                    "11".repeat(32),
                    "22".repeat(32)
                ),
                7,
                13,
                true
            )
            .is_none()
        );
    }

    #[test]
    fn joint_selector_never_rotates_work_on_elapsed_or_capture_runs() {
        for i in 0..7 {
            assert_eq!(choose(true, true, || i), Some(i));
        }
        assert_eq!(choose(true, false, || panic!()), None);
        for counting in [true, false] {
            assert_eq!(choose(false, counting, || panic!()), Some(2));
        }
    }
}

#[cfg(test)]
mod frozen_tests {
    use super::*;

    const APPROVED: &str = "primitive-v1
fd08d25a8c755b78 43da33b3683fab6f2618cac8a081471a84fb93a81e956e78dc3a53c21fc13ced 6ee9892ee5aaf2e2f7631e8869101eee7ed3eb5b542c233377c87804269d6e09 efb75c946a9d092bf638557c930e0c777ebec4556bf68f9d0cb2c604cef8384a
18bbb989c875c8fb b1cb12c1f69972a782fb232cb56faa908672f33f31dc248b9a8939d95519329e 6ee9892ee5aaf2e2f7631e8869101eee7ed3eb5b542c233377c87804269d6e09 943a0dc98b6f08770fade3ca7d320121559cc5302661b55bbe0a77ab8ed59006
b68376181e9c8b2f 73c4248bc35e09c26cda24faa0d2ade1295cb8e64093d484308b0928804e0342 025983b5edd07489d0d9345ecac80d0205142ae3b73f911754d696a769ed0746 2300ce5a98c6dc144337d30d9ae9dd2d6302280a6ed3b781063f1f1d9940060f
ba9865c71b8d1947 6e81cd82f7c9afac0d2603666bcd059131544f32fca39c181660eb974afa2bdf ec19750b76bd910577cb48ff151ba44bdabefeebdaa9b4918b6d5f0fc25ae60d da05122f53c14d08d862a8af10b46403895753c8117ba26258f1774c1fc24cd7
";
    const MS: &str = "fd08d25a8c755b78";
    const PS: &str = "2af15279e972b948";
    const KEY: &str = "0123456789abcdef0123456789abcdef";

    fn base() -> String {
        format!(
            "joint-plan-v1 frozen {DIRECT_DEVICE:08x} {DIRECT_DRIVER:016x}\nsaturate 9 87df99711607dd60 {} {}\n",
            "aa".repeat(32),
            "bb".repeat(32)
        )
    }

    fn manifest(keys: &str) -> String {
        format!("{}{DIRECT_HEADER}{keys}{APPROVED}", base())
    }

    fn frozen(text: &str) -> Option<Plan> {
        parse(text, DIRECT_DEVICE, DIRECT_DRIVER, false)
    }

    #[test]
    fn only_selected_mesh_pixel_and_complete_pso_match() {
        let text = manifest(&format!("{MS} {PS} {KEY}\n"));
        let ok = frozen(&text).unwrap();
        assert_eq!(ok.programs.len(), 1);
        assert_eq!(ok.programs[&0x87df99711607dd60].sites, 9);
        assert!(!ok.measure);
        assert_eq!(ok.primitive.as_deref(), Some(APPROVED));
        assert_eq!(ok.direct.len(), 1);
        let selected =
            |ms, ps, k| triple(ms, ps, k).is_some_and(|key| ok.direct.contains_key(&key));
        assert!(selected(MS, PS, KEY));
        assert!(!selected("18bbb989c875c8fb", PS, KEY));
        assert!(!selected(MS, "b3d05023ed08e15e", KEY));
        assert!(!selected(MS, PS, "0123456789abcdef0123456789abcdee"));
        assert!(!selected(MS, PS, &KEY[..16]));
        assert!(frozen(&base()).unwrap().direct.is_empty());
    }

    #[test]
    fn direct_list_is_bounded_strictly_sorted_and_canonical() {
        let rows = |n: u32| {
            (1..=n)
                .map(|i| format!("{MS} {PS} {i:032x}\n"))
                .collect::<String>()
        };
        let full = manifest(&rows(64));
        assert_eq!(frozen(&full).unwrap().direct.len(), 64);
        let row = rows(1);
        let zero = "0".repeat(32);
        for bad in [
            String::new(),
            rows(65),
            row.repeat(2),
            format!("{MS} {PS} {KEY}\n{row}"),
            format!("{MS} {PS} {zero}\n"),
            format!("{MS} {PS} {KEY} indirect\n"),
            format!("{MS} {PS} {KEY} \n"),
            format!("{MS} {PS} +{}\n", &KEY[1..]),
            format!("{MS} {PS} {}\n", KEY.to_ascii_uppercase()),
            format!("{MS} {PS} {}\n", &KEY[1..]),
            format!("{MS}  {PS} {KEY}\n"),
            format!("{MS}\t{PS} {KEY}\n"),
            format!("{MS} {PS} {KEY}\n\n"),
            format!("{MS} {PS} {KEY}"),
            format!("{MS} {PS} {KEY}\r\n"),
            format!("{} {PS} {KEY}\n", MS.to_ascii_uppercase()),
            format!("0000000000000001 {PS} {KEY}\n"),
            format!("{MS} b3d05023ed08e15e {KEY}\n"),
        ] {
            assert!(frozen(&manifest(&bad)).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn fixed_mesh_row_is_a_separate_closed_request() {
        let digest = "ab".repeat(32);
        let row = format!("rows {digest}\n");
        assert_eq!(fixed_row(FROZEN_COMPUTE, &row), Some(row.trim_end()));
        assert_eq!(fixed_row(&digest, &row), None);
        for invalid in [
            row.trim_end().to_string(), format!("{row}{row}"), row.replace("rows ", "count "),
            row.replace("rows ", "local "), row.replace("rows ", "rows  "),
            row.replace("ab", "AB"), row.replace('\n', "\r\n"), format!("rows {}\n", &digest[1..]),
        ] {
            assert_eq!(fixed_row(FROZEN_COMPUTE, &invalid), None);
        }
        let body = base();
        let altered = format!("{body}mesh-exports-fixed-v1 {row}");
        for measure in [false, true] {
            let request = planned(&altered, DIRECT_DEVICE, DIRECT_DRIVER, measure, |_| panic!("unapproved plan"));
            assert!(request.is_none());
        }
        let ordinary = planned(&body, DIRECT_DEVICE, DIRECT_DRIVER, false, |_| panic!("ordinary request"));
        assert!(ordinary.unwrap().exports.is_none());
    }

    #[test]
    fn mesh_exports_requires_explicit_measured_pixel_portfolio_and_owner_approval() {
        let base = base().replace("frozen", "measure");
        let pixel = format!("{PIXEL_HEADER}{MS} {PS} {KEY}\n");
        let old = format!("{base}{pixel}{APPROVED}");
        let tail = format!("rows {}", "ab".repeat(32));
        let suffix = format!("mesh-exports-v1 {tail}\n");
        let changed = format!("{old}{suffix}");
        let read = |text: &str, device, driver, measure| {
            with_exports(text, device, driver, measure, |row| {
                (row == tail).then(super::super::mesh_exports::test_request)
            })
        };
        let ok = |s: &str| read(s, DIRECT_DEVICE, DIRECT_DRIVER, true);
        let original = ok(&old).unwrap();
        assert!(original.exports.is_none());
        let active = ok(&changed).unwrap();
        assert!(active.exports.is_some());
        assert!(active.measure && active.primitive == original.primitive);
        assert_eq!(active.pixels.keys().collect::<Vec<_>>(), original.pixels.keys().collect::<Vec<_>>());
        assert_eq!(active.programs.keys().collect::<Vec<_>>(), original.programs.keys().collect::<Vec<_>>());
        assert!(with_exports(&changed, DIRECT_DEVICE, DIRECT_DRIVER, true, |_| None).is_none());
        for bad in [
            format!("{changed}{suffix}"), format!("{base}{APPROVED}{suffix}"),
            format!("{changed}\n"), changed.trim_end().to_owned(), changed.replace("rows ", "rows  "),
            changed.replace("rows ", "local "), changed.replace("\n", "\r\n"),
            changed.replace("mesh-exports-v1 ", "mesh-exports-v2 "),
            changed.replace(&pixel, ""), changed.replace(APPROVED, ""),
        ] {
            assert!(ok(&bad).is_none());
        }
        assert!(read(&changed.replace("measure", "frozen"), DIRECT_DEVICE, DIRECT_DRIVER, false).is_none());
        assert!(read(&changed.replace("00002c05", "00002c06"), DIRECT_DEVICE+1, DIRECT_DRIVER, true).is_none());
        assert!(read(&changed.replace("0020000000100863", "0020000000100864"),
            DIRECT_DEVICE, DIRECT_DRIVER+1, true).is_none());
    }

    #[test]
    fn pixel_choices_are_orthogonal_to_verified_mesh_picks() {
        let first = format!("{MS} {PS} {KEY}\n");
        let other = format!("18bbb989c875c8fb {PS} {KEY}\n");
        let pin = "ab".repeat(32);
        for measure in [false, true] {
            let h = if measure {
                base().replace("frozen", "measure")
            } else {
                base()
            };
            for direct in [String::new(), format!("{DIRECT_HEADER}{first}")] {
                let text = format!("{h}{direct}{PIXEL_HEADER}{other}{first}{APPROVED}");
                let plan =
                    parse_inner(&text, DIRECT_DEVICE, DIRECT_DRIVER, measure, Some(&pin)).unwrap();
                assert_eq!(plan.measure, measure);
                assert_eq!(plan.pixels.len(), 2);
                assert_eq!(plan.direct.len(), usize::from(!direct.is_empty()));
                assert_eq!(plan.programs.len(), 1);
                assert_eq!(plan.programs[&0x87df99711607dd60].sites, 9);
                let chosen = triple(MS, PS, KEY).unwrap();
                assert_eq!(plan.direct.contains_key(&chosen), !direct.is_empty());
                assert!(plan.pixels.contains_key(&chosen));
                assert!(
                    !plan
                        .pixels
                        .contains_key(&triple(MS, PS, "00000000000000000000000000000001").unwrap())
                );
                for pin in [None, Some(""), Some("ab"), Some(PIXEL_ORDINARY)] {
                    assert!(
                        parse_inner(&text, DIRECT_DEVICE, DIRECT_DRIVER, measure, pin).is_none()
                    );
                }
                assert_eq!(
                    parse(&text, DIRECT_DEVICE, DIRECT_DRIVER, measure).is_some(),
                    allowed_pin(PIXEL_PIN)
                );
            }
        }
        assert!(!allowed_pin(Some(&"00".repeat(32))));
        assert!(!allowed_pin(Some(&"AB".repeat(32))));
        assert!(!allowed_pin(Some(&"xx".repeat(32))));
    }

    #[test]
    fn never_mix_rotations_or_leave_an_unbound_section() {
        let h = base().replace("frozen", "measure");
        let row = format!("{MS} {PS} {KEY}\n");
        let pin = "ab".repeat(32);
        let read = |s: &str| parse_inner(s, DIRECT_DEVICE, DIRECT_DRIVER, true, Some(&pin));
        for sections in [
            format!("{DIRECT_HEADER}{row}"),
            format!("{PIXEL_HEADER}{row}{DIRECT_HEADER}{row}"),
            format!("{PIXEL_HEADER}{row}{PIXEL_HEADER}{row}"),
            format!("{DIRECT_HEADER}{DIRECT_HEADER}{row}{PIXEL_HEADER}{row}"),
            format!("{PIXEL_HEADER}{row}{row}"),
            format!("{PIXEL_HEADER}{row}18bbb989c875c8fb {PS} {KEY}\n"),
            format!("{PIXEL_HEADER}ba9865c71b8d1947 a6e15c9b7799fbf5 {KEY}\n"),
            format!("{PIXEL_HEADER}b68376181e9c8b2f b3d05023ed08e15e {KEY}\n"),
            format!("{PIXEL_HEADER}{MS} {PS} {KEY} indirect\n"),
            format!("{PIXEL_HEADER}{MS} {PS} {KEY} {}\n", "ab".repeat(32)),
            PIXEL_HEADER.to_owned(),
        ] {
            assert!(read(&format!("{h}{sections}{APPROVED}")).is_none());
        }
        let valid = format!("{h}{PIXEL_HEADER}{row}{APPROVED}");
        assert!(read(&valid).is_some());
        assert!(read(&valid.replace(APPROVED, "")).is_none());
        assert!(read(&valid.replace("6ee9892e", "6ee9892d")).is_none());
        assert!(read(&valid.replace("00002c05", "00002c06")).is_none());
        assert!(read(&valid.replace("0020000000100863", "0020000000100864")).is_none());
        let rows = |n| {
            (1u32..=n)
                .map(|i| format!("{MS} {PS} {i:032x}\n"))
                .collect::<String>()
        };
        for n in [64, 65] {
            let keys = rows(n);
            let text = format!("{h}{DIRECT_HEADER}{keys}{PIXEL_HEADER}{keys}{APPROVED}");
            assert_eq!(read(&text).is_some(), n == 64);
        }
    }

    #[test]
    fn never_upgrade_an_unknown_geometry_inventory_or_measurement() {
        let fixed = manifest(&format!("{MS} {PS} {KEY}\n"));
        let sample = format!("{}{APPROVED}", base().replace("frozen", "measure"));
        let measured = parse(&sample, DIRECT_DEVICE, DIRECT_DRIVER, true).unwrap();
        assert!(measured.measure && measured.direct.is_empty());
        assert!(
            parse(
                &fixed.replace("frozen", "measure"),
                DIRECT_DEVICE,
                DIRECT_DRIVER,
                true
            )
            .is_none()
        );
        assert!(frozen(&sample.replace("measure", "frozen")).is_none());
        assert!(frozen(&fixed.replace(DIRECT_HEADER, "")).is_none());
        assert!(frozen(&fixed.replace(DIRECT_HEADER, &DIRECT_HEADER.repeat(2))).is_none());
        assert!(frozen(&fixed.replace(APPROVED, "")).is_none());
        assert!(frozen(&fixed.replace(APPROVED, &APPROVED.repeat(2))).is_none());
        assert!(frozen(&fixed.replace("efb75c94", "efb75c95")).is_none());
        assert!(frozen(&fixed.replace("ec19750b", "ec19750c")).is_none());
        assert!(frozen(&fixed.replace("b1cb12c1", "b1cb12c2")).is_none());
        assert!(frozen(&fixed.replace("2300ce5a", "2300ce5b")).is_none());
        assert!(frozen(&fixed.replace("primitive-v1\n", "primitive-v1\n\n")).is_none());
        assert!(frozen(&fixed.replace("primitive-v1\n", "primitive-v2\n")).is_none());
        assert!(frozen(&fixed.replace("saturate 9", "saturate 8")).is_none());
        assert!(parse(&fixed, DIRECT_DEVICE + 1, DIRECT_DRIVER, false).is_none());
        assert!(parse(&fixed, DIRECT_DEVICE, DIRECT_DRIVER + 1, false).is_none());
        let device = fixed.replace("00002c05", "00002c06");
        let driver = fixed.replace("0020000000100863", "0020000000100864");
        assert!(parse(&device, DIRECT_DEVICE + 1, DIRECT_DRIVER, false).is_none());
        assert!(parse(&driver, DIRECT_DEVICE, DIRECT_DRIVER + 1, false).is_none());
    }
}


#[test]
fn extra_plan_accepts_only_exact_translations_and_their_device() {
    use super::selection::Method;
    let head = format!("joint-plan-v1 measure {DIRECT_DEVICE:08x} {DIRECT_DRIVER:016x}\n");
    let read = |s: &str| parse(s, DIRECT_DEVICE, DIRECT_DRIVER, true);
    let cases: &[(u64, &str, u32, u32, Method, &str, &str)] = &[
        (0x0a5ecfee6b79e13b, "mix02", 1, 2, Method::Blend, "45e82a95b822575ae1fc16d1cd404bc801baaeab220406c60bbb93b09b5fb5af", "6ce895b31e35f20877957b30ed72a4b392efd085c01f4e9e923db6208ec6a47f"),
        (0x0c028454b58543f0, "mix01", 9, 1, Method::OffsetBlend, "abcb6ba652627f7b157a17f031d5dce703c3bb3b0b1fdd3dce5375ca49280165", "422adf2e921a02801f0b04dd80d40759923776215383be5bf5b965ccb350935f"),
        (0x0c028454b58543f0, "mix02", 9, 2, Method::OffsetBlend, "abcb6ba652627f7b157a17f031d5dce703c3bb3b0b1fdd3dce5375ca49280165", "357816431acfdbdbe8de2175c0deeea57ed1c80a8940936a0ad0d0acf503e681"),
        (0x0c028454b58543f0, "mix04", 9, 4, Method::OffsetBlend, "abcb6ba652627f7b157a17f031d5dce703c3bb3b0b1fdd3dce5375ca49280165", "0c84b2c3f1c483946f1c1f8cc1573ec7f17b76950d888b1863435c8a62f7c2f5"),
        (0x0c028454b58543f0, "mix07", 9, 7, Method::OffsetBlend, "abcb6ba652627f7b157a17f031d5dce703c3bb3b0b1fdd3dce5375ca49280165", "b1dd846cebd860890f40f0ed1e4a9cf472a4a3dc885f266f04378c088080c35a"),
        (0x0c028454b58543f0, "mix11", 9, 11, Method::OffsetBlend, "abcb6ba652627f7b157a17f031d5dce703c3bb3b0b1fdd3dce5375ca49280165", "b5345ab9e87172b41de81bb9c0841139ded95bc93fc1d4554d1996cbc3dde3f6"),
        (0x0e90505eff274aa4, "mix04", 1, 4, Method::Blend, "2dce4a8d45cabe22385e886cff34e479f5dc97ce545256166a148e248e6540bb", "af4614a5d313ba3adefab71a4f979780bb01d565e9c4a96688d72e195c83e9f8"),
        (0x17e736204a05a105, "mix02", 3, 2, Method::OffsetBlend, "f467d7aabd95ec0cda900f0ee3396a4f858445d17fe5db4cb4ed9a14fc126cd8", "22a4f2a3abf435265ddf2e2a17b6e3693a29319211e50e0612726ab6a9c519c7"),
        (0x17e736204a05a105, "mix04", 3, 4, Method::OffsetBlend, "f467d7aabd95ec0cda900f0ee3396a4f858445d17fe5db4cb4ed9a14fc126cd8", "2048d8be10c961cf0a5c4c3fed20a730d679bf05cd90903bf476a16cc652beb8"),
        (0x17e736204a05a105, "mix07", 3, 7, Method::OffsetBlend, "f467d7aabd95ec0cda900f0ee3396a4f858445d17fe5db4cb4ed9a14fc126cd8", "e831371d4c1e4d935b313f6f42872e8eb29f9d1e6659b2c9f0c73ec07ee285a9"),
        (0x17e736204a05a105, "mix11", 3, 11, Method::OffsetBlend, "f467d7aabd95ec0cda900f0ee3396a4f858445d17fe5db4cb4ed9a14fc126cd8", "3b5d5a5deb70818b18b2f304cf548c21eacc8a14f1bdb909091ae00c10e3b14b"),
        (0x2cc4c197ee29e291, "mix00", 1, 0, Method::Blend, "658476c0a78d749c18be5c90aaab76132a2e728573f924d52af9360c35c6ac25", "89be058e6186ffd90edb6249812be8b24870e76b8e91e358305641aaddf714c4"),
        (0x39f0e9aeb156a61c, "mix02", 18, 2, Method::OffsetBlend, "22359a72af2d9446daaed606e71f68413f739f0135f64b207742652868946a61", "be11e0a0caa590a2f42bd8beb9bdf05d92349984578385afa5f37d969a834c73"),
        (0x488b12f581b37bfc, "mix04", 4, 4, Method::OffsetBlend, "7d4c6e7d34c72e81698a1b48d8e9191b21c174be641d7001ff63434e9b904a3f", "5e1b2e5ba5fb8e34e4f16d692639bb76f03a427101682e1cdd7a52a6fdb44b8b"),
        (0x4e65e4280be47b4b, "mix04", 5, 4, Method::OffsetBlend, "12e9f3a7f3949f4e2f96a356061bed585b7245cd9d621912407120753dc11bd3", "e42968d4706a40cf6cafb3fb521d64ca8522124e362b43f79e83b36d51319c44"),
        (0x577248728544d74b, "mix04", 2, 4, Method::Blend, "b6c42d25c21d63946a46c3bb1c2171f498c16621c3dbbc6e5a494d5ac39c1810", "cf37ea25cb02d5a52e127ef28725f4cf02f72ce6fc943604dd846caa7dae4b1e"),
        (0x577248728544d74b, "mix05", 2, 5, Method::Blend, "b6c42d25c21d63946a46c3bb1c2171f498c16621c3dbbc6e5a494d5ac39c1810", "ea26ab73dcbe8beda5adbfa82414d612dbe08d80511fea4ea777032b060e72e7"),
        (0x5cf00dc39042edaf, "mix00", 9, 0, Method::Blend, "f0c1d2a1c750832569a702cefb41d5a4757d8596da605ef8bd87d5d6013885e1", "2bb357a7e407e43b5531e254f944a6e27d2bac467a6e3a90d9b73dbdb3ae1a69"),
        (0x7168dd781ca7efb9, "mix00", 2, 0, Method::Blend, "67d46e92d4380dcb7943049de099a868a42d13dc4ba34c0fd037c925bfa8c988", "b929166139579542fdae3399e66a582498074e0defc2ba072f621be83641eeba"),
        (0x84cab312955c0693, "mix02", 1, 2, Method::OffsetBlend, "22307ddc9ed93ca0d0f18ce72bbf97acc9f0797e399688442b75ef65b1be9470", "e4204dd8fbfc51f888e51e0dd73233b2dc24eb4242ad06e32241981616de06af"),
        (0x982f3cccd5c04294, "rayboth", 26, 2, Method::March, "237ffe5096574649f6588ac353e1e0e6623f062ddcfc6a7fb061d407b5de6f82", "700acdc519286b0f2916408411d32c3d6cc55c6357e132705ace708e464621e9"),
        (0x982f3cccd5c04294, "raymasks", 24, 1, Method::March, "237ffe5096574649f6588ac353e1e0e6623f062ddcfc6a7fb061d407b5de6f82", "971f77e64e1d658be18e947ed1587bbbf213c59d72786d2f2d393a508305fbeb"),
        (0x982f3cccd5c04294, "raymerge", 2, 0, Method::March, "237ffe5096574649f6588ac353e1e0e6623f062ddcfc6a7fb061d407b5de6f82", "3654eeb1fb00cddaaed12b239f08225c66e6f7299912dc59d20da17c66d47d79"),
        (0x9938c251a313fe28, "mix01", 8, 1, Method::OffsetBlend, "4be81f6cc66b1e7434097207a7ff4746b81761f2781b705b37a015414fdcacce", "f1a3fe71aed679137391b91464aeb498b3f49397031af94419eeeddf47b4519c"),
        (0x9938c251a313fe28, "mix02", 8, 2, Method::OffsetBlend, "4be81f6cc66b1e7434097207a7ff4746b81761f2781b705b37a015414fdcacce", "7d955a0ed3c347808eea8fa99fed8549585a1d28bb08338275a3f0efb360dd72"),
        (0xa47d0bb7c7e1e8ca, "mix12", 1, 12, Method::Blend, "54a57d7f38166dec32bb06f8992a1beee14991dcfe962948c3957a6f2d8ae7fa", "7a5fb7359532c393d1c4b842c89148b2569fd673af93f35d02b928a8e9d1ed38"),
        (0xa64f464c720ebaed, "mix02", 13, 2, Method::OffsetBlend, "335d2cfb70d1c1cf12351c58abed99df58e0475f63349794327fa4459dba3da4", "4a05b152cf461554139f8d3d1051f0f80d24578d21a766fc6a9cafbce9352339"),
        (0xb2b1ea29bc3987db, "mix01", 6, 1, Method::OffsetBlend, "c96ecab766baea602d1e813b89b29f9ed88610806fdd68a86176729746faeb4d", "cad5b9bfa710a2ba60502374012ffc9ef87b98eb742ce9204548d6bc57cff8fa"),
        (0xb2b1ea29bc3987db, "mix02", 6, 2, Method::OffsetBlend, "c96ecab766baea602d1e813b89b29f9ed88610806fdd68a86176729746faeb4d", "4c36be06d6cd6fe6ef43899af8519b5f25736d0527b07e7171704a576b9fa28a"),
        (0xb2b1ea29bc3987db, "mix04", 6, 4, Method::OffsetBlend, "c96ecab766baea602d1e813b89b29f9ed88610806fdd68a86176729746faeb4d", "ba7e0e8cf108b9bebcd4153610ab2cb0ff20269f9f9948a19369b47f76bd8c13"),
        (0xb2b1ea29bc3987db, "mix07", 6, 7, Method::OffsetBlend, "c96ecab766baea602d1e813b89b29f9ed88610806fdd68a86176729746faeb4d", "f7361403bf14980563bafadbc2f93339f9e8fc4a99077446048ff1c56c0b2459"),
        (0xb2b1ea29bc3987db, "mix11", 6, 11, Method::OffsetBlend, "c96ecab766baea602d1e813b89b29f9ed88610806fdd68a86176729746faeb4d", "8403ff327d7a851bd05568b827270156fc948fbe8857943211b0189d29ec3950"),
        (0xbad01f53f53248e5, "mix00", 4, 0, Method::Blend, "6477038972a4d875f595cc80fa1a22a6bce637eaef7b955f7d784035ef5af2de", "fea6f8a2ed6d8ded2074ea7dc1063862eac823442a0774997390c2a3d45e0c3b"),
        (0xcf7a9d328289d2a8, "mix01", 7, 1, Method::OffsetBlend, "b081e645db4e6dd6beaa9d299882daa57629a546121367893fe2bf4e75d354fa", "a3c1ad2ab64eed3fe33eb5648233f307ad1eb86d53fdfc8f9063a7c4fb2bd2a5"),
        (0xcf7a9d328289d2a8, "mix02", 7, 2, Method::OffsetBlend, "b081e645db4e6dd6beaa9d299882daa57629a546121367893fe2bf4e75d354fa", "c78a4fad7e0896150927b6b85ef9bb0f06b55df67a8bd04d02c1d6656902199a"),
        (0xdf11dcd012cd7382, "mix01", 6, 1, Method::OffsetBlend, "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb", "f0cc021330bd1b004dfa5323e7f13653f44fa30009dcc25ab2ed5ba2470a330f"),
        (0xdf11dcd012cd7382, "mix02", 6, 2, Method::OffsetBlend, "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb", "56107e4cff82da27cfe05d5f49ce9773ed9c32f207724491b412ee747fcaea10"),
        (0xdf11dcd012cd7382, "mix04", 6, 4, Method::OffsetBlend, "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb", "82aab63e3ccc4fa3b07bc182727d09f676d48801e161e80ac4d49d12c042f59e"),
        (0xdf11dcd012cd7382, "mix07", 6, 7, Method::OffsetBlend, "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb", "60258a852282b2e4f8380843adb85d705ad97445b9c7addacdbdb484571ef815"),
        (0xdf11dcd012cd7382, "mix11", 6, 11, Method::OffsetBlend, "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb", "76473dd8f65aa03a82cb8c3b9c5cde16e36f884cb2607ed5b0f7cd234458a387"),
        (0xdf11dcd012cd7382, "planes", 61, 0, Method::Planes, "e3c97d8f6eb7c94c5b088c55ed9a7f45b6d2480800bc284e0f21449c5bd8cccb", "6cbb02c355d43d76045eab1b2386957bb1180bae324a79012cce61e5bfa2742a"),
        (0xf802d53d26885280, "mix04", 7, 4, Method::OffsetBlend, "56a68e0fddcb96f2c5e62f3e193c5a98b50f83d115113a20e4914b790f1287d4", "a0f4bdca7a782578cee45a99a7f5f07a7f13b9d3af71f02abade2a9ce039476f"),
    ];
    let mut checked = std::collections::BTreeSet::new();
    for &(key, name, n, number, mode, old, new) in cases {
        assert!(checked.insert((key, name)));
        let text = format!("{head}{name} {n} {key:016x} {old} {new}\n");
        let plan = read(&text).expect("approved pair");
        let entry = &plan.programs[&key];
        assert_eq!(entry.method, mode);
        assert_eq!(entry.sites, n);
        assert_eq!(entry.ledger.is_none(), mode == Method::OffsetBlend);
        assert_eq!(super::series::profile(key, mode, n, &entry.exact), Some(number));
        let fixed = text.replacen("measure ", "frozen ", 1);
        let frozen = |s: &str| parse(s, DIRECT_DEVICE, DIRECT_DRIVER, false);
        let active = frozen(&fixed).expect("fixed program");
        assert!(active.programs[&key].ledger.is_none());
        assert_eq!(active.programs[&key].method, mode);
        assert_eq!(super::series::profile(key, mode, n, &active.programs[&key].exact), Some(number));
        let suffix = if new.starts_with('f') { "e" } else { "f" };
        let changed = format!("{}{}", suffix, &new[1..]);
        assert!(read(&text.replace(new, &changed)).is_none());
        assert!(frozen(&fixed.replace(new, &changed)).is_none());
        for &(other_key, other, count, _, _, _, alternative) in cases {
            if key == other_key && name != other && n == count {
                assert_ne!(new, alternative);
                let new_label = format!("{other} {count} ");
                let current_label = format!("{name} {n} ");
                assert!(read(&text.replace(&current_label, &new_label)).is_none());
                assert!(frozen(&fixed.replace(&current_label, &new_label)).is_none());
                assert!(read(&text.replace(new, alternative)).is_none());
                assert!(frozen(&fixed.replace(new, alternative)).is_none());
            }
        }
        let mut bad = entry.exact;
        bad[5][31] ^= 1;
        assert!(super::series::profile(key, mode, n, &bad).is_none());
        assert!(super::series::profile(key, mode, n+1, &entry.exact).is_none());
        assert!(read(&text.replace(old, new)).is_none());
        assert!(read(&text.replace(new, old)).is_none());
        assert!(read(&text.replace(name, "unknown")).is_none());
        assert!(read(&text.replace(&format!("{name} {n} "), &format!("{name} 0{n} "))).is_none());
        assert!(read(&text.replace(&format!("{name} {n} "), &format!("{name} {} ", n+1))).is_none());
        assert!(read(&text.replace(&format!("{key:016x} "), &format!("{:016x} ",key ^ 1))).is_none());
        let dev= DIRECT_DEVICE^1;
        let drv= DIRECT_DRIVER^1;
        let dev_key = text.replace(&format!("{DIRECT_DEVICE:08x} "), &format!("{dev:08x} "));
        let drv_key = text.replace(&format!("{DIRECT_DRIVER:016x}\n"), &format!("{drv:016x}\n"));
        assert!(parse(&dev_key, dev, DIRECT_DRIVER, true).is_none());
        assert!(parse(&drv_key, DIRECT_DEVICE, drv, true).is_none());
    }
}
