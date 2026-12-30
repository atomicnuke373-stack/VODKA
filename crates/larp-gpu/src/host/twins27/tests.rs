use super::*;
use windows::Win32::Graphics::{
    Direct3D12::{
        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    },
    Dxgi::Common::{
        DXGI_FORMAT_D32_FLOAT, DXGI_FORMAT_R16_TYPELESS, DXGI_FORMAT_R24G8_TYPELESS,
        DXGI_SAMPLE_DESC,
    },
};

fn depth() -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 3440,
        Height: 1440,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_D32_FLOAT,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
        ..Default::default()
    }
}

fn sync() -> TwinSync {
    TwinSync::for_copy(7, 8, crate::barriers::WHOLE, [1, 1, 1], false).unwrap()
}

fn incoming(before: Option<Proof>, colour: bool) -> Attempt {
    Attempt {
        list: 15,
        into_colour: colour,
        before,
        result: ResultKind::Unsupported,
        end: End::NotEligible,
    }
}

fn ready() -> Proof {
    incoming(None, true)
        .finish(sync(), Payload::new(&depth(), true))
        .unwrap()
}

#[test]
fn depth_window_requires_private_non_rtv_whole_single_plane_geometry() {
    let payload = Payload::new(&depth(), true);
    assert_eq!(payload.bytes, 3440 * 1440 * 4);
    assert!(payload.native);
    let mut d = depth();
    d.Format = DXGI_FORMAT_R16_TYPELESS;
    d.Width = 123;
    assert_eq!(
        Payload::new(&d, true),
        Payload {
            bytes: 123 * 1440 * 2,
            native: false
        }
    );
    assert_eq!(Payload::new(&d, false), Payload::default());
    let deny = |d: D3D12_RESOURCE_DESC| assert_eq!(Payload::new(&d, true), Payload::default());
    deny(D3D12_RESOURCE_DESC {
        Width: 0,
        ..depth()
    });
    deny(D3D12_RESOURCE_DESC {
        Width: u64::MAX,
        ..depth()
    });
    deny(D3D12_RESOURCE_DESC {
        DepthOrArraySize: 2,
        ..depth()
    });
    deny(D3D12_RESOURCE_DESC {
        MipLevels: 2,
        ..depth()
    });
    deny(D3D12_RESOURCE_DESC {
        Format: DXGI_FORMAT_R24G8_TYPELESS,
        ..depth()
    });
    deny(D3D12_RESOURCE_DESC {
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 2,
            Quality: 0,
        },
        ..depth()
    });
    deny(D3D12_RESOURCE_DESC {
        Flags: d.Flags | D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        ..depth()
    });
    deny(D3D12_RESOURCE_DESC {
        Flags: d.Flags | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..depth()
    });
}

#[test]
fn depth_window_only_counts_issued_graphics_with_an_exact_otherwise_recorded_endpoint() {
    let mut row = EMPTY;
    for (from, to) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut a = incoming(None, from);
        let mut seed = a.finish(sync(), Payload::new(&depth(), true)).unwrap();
        a.commit(&mut row);
        let binding = Binding(42, 43);
        assert_eq!(seed.event(15, Event::Write(900)), None);
        for indirect in [false, true] {
            assert_eq!(seed.event(15, Event::Arm(binding)), None);
            assert_eq!(seed.event(15, Event::Issue(binding, indirect)), None);
        }
        let mut b = incoming(Some(seed), to);
        assert!(b.finish(sync(), seed.payload).is_none());
        assert_eq!(b.result, ResultKind::Match);
        b.commit(&mut row);
    }
    assert_eq!(row.request, [4, 4]);
    assert_eq!(row.result, [0, 0, 0, 0, 0, 4, 4]);
    assert_eq!(row.stop[End::Matched as usize], 4);
    assert_eq!(row.pair, [1; 4]);
    assert_eq!(row.native, [1; 4]);
    assert_eq!(row.bytes, [3440 * 1440 * 4; 4]);
    assert_eq!(row.draws, [4, 4]);
}

#[test]
fn depth_window_cuts_at_every_unproved_write_and_command_boundary() {
    let seed = ready();
    for key in [seed.sync.depth, seed.sync.colour] {
        let mut check = seed;
        assert_eq!(check.event(15, Event::Write(key)), Some(End::Write));
    }
    for reason in [
        End::Close,
        End::Reset,
        End::Discard,
        End::Other,
        End::ComputeRead,
        End::ComputeRisk,
        End::DepthWrite,
        End::Variant,
        End::Stores,
    ] {
        let mut check = seed;
        assert_eq!(check.event(15, Event::Stop(reason)), Some(reason));
    }
    let mut check = seed;
    assert_eq!(check.event(14, Event::Write(900)), Some(End::Stale));
    assert_eq!(check.closes(&Proof { list: 21, ..check }), End::Stale);
    assert_eq!(check.closes(&check), End::NoDraw);
    assert_eq!(
        check.closes(&Proof {
            sync: TwinSync {
                colour: 77,
                ..sync()
            },
            ..check
        }),
        End::DifferentPair
    );
    assert_eq!(
        check.closes(&Proof {
            sync: TwinSync {
                depth: 77,
                ..sync()
            },
            ..check
        }),
        End::DifferentPair
    );
    assert_eq!(
        check.closes(&Proof {
            payload: Payload::default(),
            ..check
        }),
        End::DifferentPair
    );
}

#[test]
fn depth_window_rejects_missing_replaced_or_stale_ticket() {
    let original = Binding(1, 2);
    for changed in [Binding(3, 2), Binding(1, 3)] {
        let mut seed = ready();
        assert_eq!(
            seed.event(15, Event::Issue(original, false)),
            Some(End::BadTicket)
        );
        assert_eq!(seed.event(15, Event::Arm(original)), None);
        assert_eq!(seed.closes(&seed), End::BadTicket);
        assert_eq!(seed.event(15, Event::Arm(original)), Some(End::BadTicket));
        assert_eq!(
            seed.event(15, Event::Issue(changed, true)),
            Some(End::BadTicket)
        );
    }
    let mut seed = ready();
    seed.draws[0] = u64::MAX;
    assert_eq!(seed.event(15, Event::Arm(original)), None);
    assert_eq!(
        seed.event(15, Event::Issue(original, false)),
        Some(End::Overflow)
    );
}

#[test]
fn depth_window_unavailable_or_stock_covered_paths_never_report_savings() {
    let mut proof = ready();
    proof.draws = [1, 2];
    for disposition in [
        ResultKind::Unsupported,
        ResultKind::Stock,
        ResultKind::Failed,
        ResultKind::NotPrivate,
        ResultKind::NotWhole,
    ] {
        let mut row = EMPTY;
        let mut b = incoming(Some(proof), false);
        b.result = disposition;
        if disposition == ResultKind::Stock {
            b.end = End::Stock;
        }
        b.commit(&mut row);
        assert_eq!(row.result[disposition as usize], 1);
        assert_eq!(row.pair, [0; 4]);
        assert_eq!(row.draws, [0, 0]);
        assert_eq!(row.bytes, [0; 4]);
    }
}

#[cfg(all(feature = "local-performance", not(feature = "continuation")))]
#[test]
fn depth_window_profile_excludes_raw_and_late_pipeline_switches() {
    for mesh in [false, true] {
        for pixel in [false, true] {
            assert_eq!(profile_draw_stop(true, mesh, pixel), Some(End::RawExcluded));
            assert_eq!(
                profile_draw_stop(false, mesh, pixel),
                (mesh || pixel).then_some(End::Variant)
            );
        }
    }
    // The private counter must not shift any of the original audit slots.
    assert_eq!(AUDIT_STOPS, 18);
    assert_eq!(End::RawExcluded as usize, AUDIT_STOPS);
}

#[test]
fn depth_window_disjoint_pairs_keep_destination_order_and_count_one_payload() {
    let native = Payload::new(&depth(), true);
    let small = Payload::new(&D3D12_RESOURCE_DESC {
        Width: 512,
        Height: 512,
        Format: DXGI_FORMAT_R16_TYPELESS,
        ..depth()
    }, true);
    let mut row = EMPTY;
    let mut pending = None;
    for (colour, payload) in [
        (false, native), (true, native), // depth then colour
        (true, small), (false, small),  // colour then depth, twice
        (true, small), (false, small),
        (true, small),                  // outstanding seed, no extra pair
    ] {
        let mut attempt = incoming(pending.take(), colour);
        pending = attempt.finish(sync(), payload);
        attempt.commit(&mut row);
        if let Some(seed) = pending.as_mut() {
            let binding = Binding(4, 5);
            assert_eq!(seed.event(15, Event::Arm(binding)), None);
            assert_eq!(seed.event(15, Event::Issue(binding, true)), None);
        }
    }
    assert!(pending.is_some());
    assert_eq!(row.request, [3, 4]);
    assert_eq!(row.result[ResultKind::Seed as usize], 4);
    assert_eq!(row.result[ResultKind::Match as usize], 3);
    assert_eq!(row.stop[End::Matched as usize], 3);
    assert_eq!(row.pair, [0, 1, 2, 0]);
    assert_eq!(row.bytes, [0, 3440 * 1440 * 4, 2 * 512 * 512 * 2, 0]);
    assert_eq!(row.native, [0, 1, 0, 0]);
    assert_eq!(row.draws, [0, 3]);
}
