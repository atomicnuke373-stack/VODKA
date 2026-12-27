use super::*;

#[test]
fn cell_bound_exact_root_and_live_non_overlapping_copy() {
    let mut s = Sent::default();
    assert_eq!(root(&s, 2, 800, 32), Err(Miss::Root));
    assert!(s.update(true, 2, Arg::Table, 864));
    assert_eq!(root(&s, 2, 800, 32), Ok(2));
    s.visited = 0;
    assert_eq!(root(&s, 2, 800, 32), Err(Miss::Root));
    assert!(!s.update(true, 2, Arg::Table, 864));
    assert_eq!(root(&s, 2, 800, 32), Ok(2));
    s.dirty[1] = 4;
    assert_eq!(root(&s, 2, 800, 32), Err(Miss::Root));
    assert_eq!(root(&s, 64, 800, 32), Err(Miss::Root));
    let mut c = FlatBundleCache::default();
    let resolve = |cache: &FlatBundleCache, held: &[(usize, u32, u32)], n| {
        sources(cache, held, 3, (90, 31), 32, n, [6], false)
    };
    c.insert(
        1,
        3,
        false,
        &[93, 94, 95, 96, 97, 98, 99, 100, 101, 102, 103],
        30,
    );
    assert_eq!(resolve(&c, &[(3, 30, 12)], 9), Ok([(101, 38)]));
    assert_eq!(resolve(&c, &[(3, 30, 12)], 10), Err(Miss::Copy));
    assert_eq!(resolve(&c, &[(3, 30, 12)], 6), Err(Miss::Copy));
    assert_eq!(resolve(&c, &[(3, 30, 12), (3, 40, 1)], 9), Err(Miss::Copy));
    assert_eq!(resolve(&c, &[(3, 32, 8)], 9), Err(Miss::Copy));
    assert_eq!(
        sources(&c, &[], 3, (90, 31), 100, 8, [6], true),
        Ok([(106, 106)])
    );
    assert_eq!(
        sources(&c, &[], 3, (90, 31), 119, 8, [6], true),
        Err(Miss::Copy)
    );
    assert_eq!(
        sources(&c, &[(3, 30, 12)], 3, (90, 31), 32, 9, [6], true),
        Err(Miss::Copy)
    );
    c.clear();
    assert_eq!(resolve(&c, &[(3, 30, 12)], 9), Err(Miss::Copy));
}

#[test]
fn cell_bound_rejects_stale_memo_carried_or_encoded_generation() {
    let mut m = StagedMemo::default();
    m.enabled = true;
    let mut r = descriptor::Record {
        i: 15,
        generation: 7,
        carried: [0; 5],
    };
    m.insert(&r, 120, false, UAV_SHAPE | 4, 0);
    let words = reverse(&m, 120, UAV_SHAPE | 4).unwrap();
    let Some(DecodedRecord::Staged(got)) = descriptor::record_from_words(words) else {
        panic!()
    };
    assert_eq!(StagedMemo::key(&r), StagedMemo::key(&got));
    assert_eq!(reverse(&m, 120, UAV_SHAPE | 2), Err(Miss::Record));
    m.advance(false);
    assert_eq!(reverse(&m, 120, UAV_SHAPE | 4), Err(Miss::Record));
    r.generation = 2 << 30;
    m.insert(&r, 120, true, 2, 0);
    assert!(reverse(&m, 120, 2).is_err());
    r.generation = 9;
    r.carried[2] = 1;
    m.insert(&r, 125, true, 2, 0);
    assert!(reverse(&m, 125, 2).is_err());
}

#[test]
fn cell_bound_heap_pair_needs_both_slots_inside_the_real_view() {
    assert_eq!(range(128, 16, 18, 88, 18), Ok(()));
    for (base, offset, words, bytes, count) in [
        (129, 16, 18, 88, 18),
        (128, 12, 18, 88, 18),
        (128, 16, 17, 88, 18),
        (128, 16, 18, 84, 18),
        (128, 16, 19, 88, 18),
        (128, 16, 18, 88, 17),
        (128, 16, 18, 87, 18),
        (128, 16, usize::MAX, 88, 18),
        (128, 16, 18, u64::MAX - 3, 18),
    ] {
        assert_eq!(range(base, offset, words, bytes, count), Err(Miss::Range));
    }
}

#[test]
fn cell_bound_only_base_mip_and_valid_volume_views() {
    let mut d = D3D12_RESOURCE_DESC::default();
    d.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    d.Width = 64;
    d.Height = 35;
    d.Format.0 = 41;
    d.DepthOrArraySize = 1;
    d.SampleDesc.Count = 1;
    d.MipLevels = 2;
    let input = [
        41,
        D3D12_SRV_DIMENSION_TEXTURE2D.0 as u32,
        D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        0,
        0,
        2,
        0,
        0,
        0,
        0,
    ];
    assert_eq!(valid_view(&d, &View::Shader(8, Some(input)), 2), Ok(8));
    for (i, value) in [(2, 0), (4, 1), (5, 3), (5, 0), (6, 1), (7, 1)] {
        let mut bad = input;
        bad[i] = value;
        assert_eq!(
            valid_view(&d, &View::Shader(8, Some(bad)), 2),
            Err(Miss::View)
        );
    }
    d.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE3D;
    d.DepthOrArraySize = 8;
    d.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    let mut dst = [
        41,
        D3D12_UAV_DIMENSION_TEXTURE3D.0 as u32,
        1,
        1,
        3,
        0,
        0,
        0,
        0,
        0,
    ];
    assert_eq!(
        valid_view(&d, &View::Unordered(2, 0, Some(dst)), UAV_SHAPE | 4),
        Ok(2)
    );
    dst[4] = 4;
    assert_eq!(
        valid_view(&d, &View::Unordered(2, 0, Some(dst)), UAV_SHAPE | 4),
        Err(Miss::View)
    );
    assert_eq!(
        valid_view(&d, &View::Unordered(2, 0, None), UAV_SHAPE | 2),
        Err(Miss::View)
    );
}

#[test]
fn cell_bound_never_counts_an_incomplete_same_or_shared_pair_as_separate() {
    let mut t = Totals::default();
    let grid = [11, 9, 1];
    let mut row: Sample = std::array::from_fn(|i| {
        Ok(Image {
            guest: i + 2,
            resource: i + 100,
            committed: i == 0,
            shape: [63, 35, 41, 41, 2, 1],
        })
    });
    t.add(0, grid, Ok(row));
    assert_eq!(t.separate, [1, 0, 0]);
    row[10] = row[0];
    t.add(0, grid, Ok(row));
    row[10] = Err(Miss::List);
    t.add(1, grid, Ok(row));
    row[10] = row[1];
    row[0].as_mut().unwrap().committed = false;
    t.add(2, [0; 3], Ok(row));
    t.add(0, grid, Err(Stop::Crossed));
    assert_eq!(t.separate, [1, 0, 0]);
    assert_eq!((t.alias, t.partial, t.pooled), (1, 1, 1));
    assert_eq!(t.stops[Stop::Crossed as usize], 1);
    assert_eq!(t.known[10], 3);
    assert_eq!(t.calls, [3, 1, 1]);
}
