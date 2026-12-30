//! Geometry, parity and robustness tests.

use std::collections::BTreeMap;

use crate::util::tiled_area;

use super::*;

const EPS: f64 = 1.0e-9;

fn opts() -> LayoutOptions {
    LayoutOptions {
        master_factor: 0.5,
        new_is_master: false,
        scroller_structs: 0.0,
        ..LayoutOptions::default()
    }
}

fn opts_gaps(inner: f64, outer: f64) -> LayoutOptions {
    LayoutOptions {
        gaps: Gaps::new(inner, inner, outer, outer),
        ..opts()
    }
}

fn specs(ids: &[u64]) -> Vec<ClientSpec> {
    ids.iter().copied().map(ClientSpec::tiled).collect()
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect::new(x, y, w, h)
}

#[track_caller]
fn close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() <= EPS,
        "expected {expected}, got {actual}"
    );
}

#[track_caller]
fn check(actual: Rect, expected: Rect) {
    close(actual.x, expected.x);
    close(actual.y, expected.y);
    close(actual.w, expected.w);
    close(actual.h, expected.h);
}

#[track_caller]
fn check_all(actual: &[Rect], expected: &[Rect]) {
    assert_eq!(
        actual.len(),
        expected.len(),
        "expected {} rectangles, got {actual:?}",
        expected.len()
    );
    for (actual, expected) in actual.iter().zip(expected) {
        check(*actual, *expected);
    }
}

fn by_id(placements: &[Placement]) -> BTreeMap<ClientId, Rect> {
    placements
        .iter()
        .map(|placement| (placement.id, placement.rect))
        .collect()
}

#[track_caller]
fn placed(map: &BTreeMap<ClientId, Rect>, id: ClientId) -> Rect {
    *map.get(&id).expect("client id must have been placed")
}

#[test]
fn zero_clients_produce_no_rectangles() {
    let kinds = [
        LayoutKind::Horizontal,
        LayoutKind::Vertical,
        LayoutKind::Dwindle,
        LayoutKind::Scroller,
        LayoutKind::VerticalScroller,
        LayoutKind::Monocle,
        LayoutKind::Grid,
        LayoutKind::VerticalGrid,
        LayoutKind::Deck,
        LayoutKind::VerticalDeck,
        LayoutKind::CenterMaster,
        LayoutKind::RightMaster,
        LayoutKind::Fair,
        LayoutKind::VerticalFair,
    ];
    for kind in kinds {
        assert_eq!(
            arrange(kind, rect(0.0, 0.0, 100.0, 100.0), &[], &opts()),
            Vec::<Rect>::new()
        );
    }
}

#[test]
fn horizontal_exact_zero_gaps() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = opts();

    check_all(
        &arrange(LayoutKind::Horizontal, area, &specs(&[1]), &options),
        &[rect(0.0, 0.0, 100.0, 100.0)],
    );
    check_all(
        &arrange(LayoutKind::Horizontal, area, &specs(&[1, 2]), &options),
        &[rect(0.0, 0.0, 50.0, 100.0), rect(50.0, 0.0, 50.0, 100.0)],
    );
    check_all(
        &arrange(LayoutKind::Horizontal, area, &specs(&[1, 2, 3]), &options),
        &[
            rect(0.0, 0.0, 50.0, 100.0),
            rect(50.0, 0.0, 50.0, 50.0),
            rect(50.0, 50.0, 50.0, 50.0),
        ],
    );
    let third = 100.0 / 3.0;
    check_all(
        &arrange(
            LayoutKind::Horizontal,
            area,
            &specs(&[1, 2, 3, 4]),
            &options,
        ),
        &[
            rect(0.0, 0.0, 50.0, 100.0),
            rect(50.0, 0.0, 50.0, third),
            rect(50.0, third, 50.0, third),
            rect(50.0, 2.0 * third, 50.0, third),
        ],
    );
}

#[test]
fn horizontal_exact_nonzero_gaps() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = opts_gaps(10.0, 10.0);

    check_all(
        &arrange(LayoutKind::Horizontal, area, &specs(&[1]), &options),
        &[rect(10.0, 10.0, 80.0, 80.0)],
    );
    check_all(
        &arrange(LayoutKind::Horizontal, area, &specs(&[1, 2]), &options),
        &[rect(10.0, 10.0, 35.0, 80.0), rect(55.0, 10.0, 35.0, 80.0)],
    );
    check_all(
        &arrange(LayoutKind::Horizontal, area, &specs(&[1, 2, 3]), &options),
        &[
            rect(10.0, 10.0, 35.0, 80.0),
            rect(55.0, 10.0, 35.0, 35.0),
            rect(55.0, 55.0, 35.0, 35.0),
        ],
    );
    check_all(
        &arrange(
            LayoutKind::Horizontal,
            area,
            &specs(&[1, 2, 3, 4]),
            &options,
        ),
        &[
            rect(10.0, 10.0, 35.0, 80.0),
            rect(55.0, 10.0, 35.0, 20.0),
            rect(55.0, 40.0, 35.0, 20.0),
            rect(55.0, 70.0, 35.0, 20.0),
        ],
    );
}

#[test]
fn vertical_exact_zero_gaps() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = opts();

    check_all(
        &arrange(LayoutKind::Vertical, area, &specs(&[1]), &options),
        &[rect(0.0, 0.0, 100.0, 100.0)],
    );
    check_all(
        &arrange(LayoutKind::Vertical, area, &specs(&[1, 2]), &options),
        &[rect(0.0, 0.0, 100.0, 50.0), rect(0.0, 50.0, 100.0, 50.0)],
    );
    check_all(
        &arrange(LayoutKind::Vertical, area, &specs(&[1, 2, 3]), &options),
        &[
            rect(0.0, 0.0, 100.0, 50.0),
            rect(0.0, 50.0, 50.0, 50.0),
            rect(50.0, 50.0, 50.0, 50.0),
        ],
    );
    let third = 100.0 / 3.0;
    check_all(
        &arrange(LayoutKind::Vertical, area, &specs(&[1, 2, 3, 4]), &options),
        &[
            rect(0.0, 0.0, 100.0, 50.0),
            rect(0.0, 50.0, third, 50.0),
            rect(third, 50.0, third, 50.0),
            rect(2.0 * third, 50.0, third, 50.0),
        ],
    );
}

#[test]
fn vertical_exact_nonzero_gaps() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = opts_gaps(10.0, 10.0);

    check_all(
        &arrange(LayoutKind::Vertical, area, &specs(&[1]), &options),
        &[rect(10.0, 10.0, 80.0, 80.0)],
    );
    check_all(
        &arrange(LayoutKind::Vertical, area, &specs(&[1, 2]), &options),
        &[rect(10.0, 10.0, 80.0, 35.0), rect(10.0, 55.0, 80.0, 35.0)],
    );
    check_all(
        &arrange(LayoutKind::Vertical, area, &specs(&[1, 2, 3]), &options),
        &[
            rect(10.0, 10.0, 80.0, 35.0),
            rect(10.0, 55.0, 35.0, 35.0),
            rect(55.0, 55.0, 35.0, 35.0),
        ],
    );
    check_all(
        &arrange(LayoutKind::Vertical, area, &specs(&[1, 2, 3, 4]), &options),
        &[
            rect(10.0, 10.0, 80.0, 35.0),
            rect(10.0, 55.0, 20.0, 35.0),
            rect(40.0, 55.0, 20.0, 35.0),
            rect(70.0, 55.0, 20.0, 35.0),
        ],
    );
}

#[test]
fn dwindle_exact_zero_gaps() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = opts();

    check_all(
        &arrange(LayoutKind::Dwindle, area, &specs(&[1]), &options),
        &[rect(0.0, 0.0, 100.0, 100.0)],
    );
    check_all(
        &arrange(LayoutKind::Dwindle, area, &specs(&[1, 2]), &options),
        &[rect(0.0, 0.0, 50.0, 100.0), rect(50.0, 0.0, 50.0, 100.0)],
    );
    check_all(
        &arrange(LayoutKind::Dwindle, area, &specs(&[1, 2, 3]), &options),
        &[
            rect(0.0, 0.0, 50.0, 100.0),
            rect(50.0, 0.0, 50.0, 50.0),
            rect(50.0, 50.0, 50.0, 50.0),
        ],
    );
    check_all(
        &arrange(LayoutKind::Dwindle, area, &specs(&[1, 2, 3, 4]), &options),
        &[
            rect(0.0, 0.0, 50.0, 100.0),
            rect(50.0, 0.0, 50.0, 50.0),
            rect(50.0, 50.0, 25.0, 50.0),
            rect(75.0, 50.0, 25.0, 50.0),
        ],
    );
}

#[test]
fn dwindle_exact_nonzero_gaps() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = opts_gaps(10.0, 10.0);

    check_all(
        &arrange(LayoutKind::Dwindle, area, &specs(&[1]), &options),
        &[rect(10.0, 10.0, 80.0, 80.0)],
    );
    check_all(
        &arrange(LayoutKind::Dwindle, area, &specs(&[1, 2]), &options),
        &[rect(10.0, 10.0, 35.0, 80.0), rect(55.0, 10.0, 35.0, 80.0)],
    );
    check_all(
        &arrange(LayoutKind::Dwindle, area, &specs(&[1, 2, 3]), &options),
        &[
            rect(10.0, 10.0, 35.0, 80.0),
            rect(55.0, 10.0, 35.0, 35.0),
            rect(55.0, 55.0, 35.0, 35.0),
        ],
    );
    check_all(
        &arrange(LayoutKind::Dwindle, area, &specs(&[1, 2, 3, 4]), &options),
        &[
            rect(10.0, 10.0, 35.0, 80.0),
            rect(55.0, 10.0, 35.0, 35.0),
            rect(55.0, 55.0, 12.5, 35.0),
            rect(77.5, 55.0, 12.5, 35.0),
        ],
    );
}

#[test]
fn scroller_exact_zero_gaps() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = opts();

    check_all(
        &arrange(LayoutKind::Scroller, area, &specs(&[1]), &options),
        &[rect(0.0, 0.0, 100.0, 100.0)],
    );
    check_all(
        &arrange(LayoutKind::Scroller, area, &specs(&[1, 2]), &options),
        &[rect(0.0, 0.0, 50.0, 100.0), rect(50.0, 0.0, 50.0, 100.0)],
    );
    let third = 100.0 / 3.0;
    check_all(
        &arrange(LayoutKind::Scroller, area, &specs(&[1, 2, 3]), &options),
        &[
            rect(0.0, 0.0, third, 100.0),
            rect(third, 0.0, third, 100.0),
            rect(2.0 * third, 0.0, third, 100.0),
        ],
    );
    check_all(
        &arrange(LayoutKind::Scroller, area, &specs(&[1, 2, 3, 4]), &options),
        &[
            rect(0.0, 0.0, 25.0, 100.0),
            rect(25.0, 0.0, 25.0, 100.0),
            rect(50.0, 0.0, 25.0, 100.0),
            rect(75.0, 0.0, 25.0, 100.0),
        ],
    );
}

#[test]
fn scroller_exact_nonzero_gaps() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = opts_gaps(10.0, 10.0);

    check_all(
        &arrange(LayoutKind::Scroller, area, &specs(&[1]), &options),
        &[rect(10.0, 10.0, 80.0, 80.0)],
    );
    check_all(
        &arrange(LayoutKind::Scroller, area, &specs(&[1, 2]), &options),
        &[rect(10.0, 10.0, 35.0, 80.0), rect(55.0, 10.0, 35.0, 80.0)],
    );
    check_all(
        &arrange(LayoutKind::Scroller, area, &specs(&[1, 2, 3]), &options),
        &[
            rect(10.0, 10.0, 20.0, 80.0),
            rect(40.0, 10.0, 20.0, 80.0),
            rect(70.0, 10.0, 20.0, 80.0),
        ],
    );
    check_all(
        &arrange(LayoutKind::Scroller, area, &specs(&[1, 2, 3, 4]), &options),
        &[
            rect(10.0, 10.0, 12.5, 80.0),
            rect(32.5, 10.0, 12.5, 80.0),
            rect(55.0, 10.0, 12.5, 80.0),
            rect(77.5, 10.0, 12.5, 80.0),
        ],
    );
}

#[test]
fn vertical_scroller_exact_zero_gaps() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = opts();

    check_all(
        &arrange(LayoutKind::VerticalScroller, area, &specs(&[1]), &options),
        &[rect(0.0, 0.0, 100.0, 100.0)],
    );
    check_all(
        &arrange(
            LayoutKind::VerticalScroller,
            area,
            &specs(&[1, 2]),
            &options,
        ),
        &[rect(0.0, 0.0, 100.0, 50.0), rect(0.0, 50.0, 100.0, 50.0)],
    );
    let third = 100.0 / 3.0;
    check_all(
        &arrange(
            LayoutKind::VerticalScroller,
            area,
            &specs(&[1, 2, 3]),
            &options,
        ),
        &[
            rect(0.0, 0.0, 100.0, third),
            rect(0.0, third, 100.0, third),
            rect(0.0, 2.0 * third, 100.0, third),
        ],
    );
    check_all(
        &arrange(
            LayoutKind::VerticalScroller,
            area,
            &specs(&[1, 2, 3, 4]),
            &options,
        ),
        &[
            rect(0.0, 0.0, 100.0, 25.0),
            rect(0.0, 25.0, 100.0, 25.0),
            rect(0.0, 50.0, 100.0, 25.0),
            rect(0.0, 75.0, 100.0, 25.0),
        ],
    );
}

#[test]
fn vertical_scroller_exact_nonzero_gaps() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = opts_gaps(10.0, 10.0);

    check_all(
        &arrange(LayoutKind::VerticalScroller, area, &specs(&[1]), &options),
        &[rect(10.0, 10.0, 80.0, 80.0)],
    );
    check_all(
        &arrange(
            LayoutKind::VerticalScroller,
            area,
            &specs(&[1, 2]),
            &options,
        ),
        &[rect(10.0, 10.0, 80.0, 35.0), rect(10.0, 55.0, 80.0, 35.0)],
    );
    check_all(
        &arrange(
            LayoutKind::VerticalScroller,
            area,
            &specs(&[1, 2, 3]),
            &options,
        ),
        &[
            rect(10.0, 10.0, 80.0, 20.0),
            rect(10.0, 40.0, 80.0, 20.0),
            rect(10.0, 70.0, 80.0, 20.0),
        ],
    );
    check_all(
        &arrange(
            LayoutKind::VerticalScroller,
            area,
            &specs(&[1, 2, 3, 4]),
            &options,
        ),
        &[
            rect(10.0, 10.0, 80.0, 12.5),
            rect(10.0, 32.5, 80.0, 12.5),
            rect(10.0, 55.0, 80.0, 12.5),
            rect(10.0, 77.5, 80.0, 12.5),
        ],
    );
}

#[test]
fn monocle_exact() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let zero = opts();
    let gapped = opts_gaps(10.0, 10.0);

    for count in 1..=4usize {
        let ids: Vec<u64> = (0..count)
            .map(|index| u64::try_from(index).expect("small index fits u64"))
            .collect();
        let clients = specs(&ids);
        check_all(
            &arrange(LayoutKind::Monocle, area, &clients, &zero),
            &vec![rect(0.0, 0.0, 100.0, 100.0); count],
        );
        check_all(
            &arrange(LayoutKind::Monocle, area, &clients, &gapped),
            &vec![rect(10.0, 10.0, 80.0, 80.0); count],
        );
    }
}

#[test]
fn grid_exact_zero_gaps() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = opts();

    check_all(
        &arrange(LayoutKind::Grid, area, &specs(&[1]), &options),
        &[rect(0.0, 0.0, 100.0, 100.0)],
    );
    check_all(
        &arrange(LayoutKind::Grid, area, &specs(&[1, 2]), &options),
        &[rect(0.0, 0.0, 50.0, 100.0), rect(50.0, 0.0, 50.0, 100.0)],
    );

    let third = 100.0 / 3.0;
    check_all(
        &arrange(LayoutKind::Grid, area, &specs(&[1, 2, 3, 4, 5]), &options),
        &[
            rect(0.0, 0.0, third, 50.0),
            rect(third, 0.0, third, 50.0),
            rect(2.0 * third, 0.0, third, 50.0),
            rect(0.0, 50.0, third, 50.0),
            rect(third, 50.0, 2.0 * third, 50.0),
        ],
    );
}

#[test]
fn grid_last_window_fills_the_hole() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = opts();

    check_all(
        &arrange(LayoutKind::Grid, area, &specs(&[1, 2, 3]), &options),
        &[
            rect(0.0, 0.0, 50.0, 50.0),
            rect(50.0, 0.0, 50.0, 50.0),
            rect(0.0, 50.0, 100.0, 50.0),
        ],
    );
    check_all(
        &arrange(LayoutKind::VerticalGrid, area, &specs(&[1, 2, 3]), &options),
        &[
            rect(0.0, 0.0, 50.0, 50.0),
            rect(0.0, 50.0, 50.0, 50.0),
            rect(50.0, 0.0, 50.0, 100.0),
        ],
    );

    for kind in [LayoutKind::Grid, LayoutKind::VerticalGrid] {
        for count in 1..=12_u64 {
            let ids: Vec<u64> = (1..=count).collect();
            let covered: f64 = arrange(kind, area, &specs(&ids), &options)
                .iter()
                .map(|cell| cell.w * cell.h)
                .sum();
            assert!((covered - 10_000.0).abs() < 1e-6, "{kind:?} {count}: {covered}");
        }
    }
}

#[test]
fn vertical_grid_exact_zero_gaps() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = opts();

    check_all(
        &arrange(LayoutKind::VerticalGrid, area, &specs(&[1]), &options),
        &[rect(0.0, 0.0, 100.0, 100.0)],
    );
    check_all(
        &arrange(LayoutKind::VerticalGrid, area, &specs(&[1, 2]), &options),
        &[rect(0.0, 0.0, 100.0, 50.0), rect(0.0, 50.0, 100.0, 50.0)],
    );

    let third = 100.0 / 3.0;
    check_all(
        &arrange(
            LayoutKind::VerticalGrid,
            area,
            &specs(&[1, 2, 3, 4, 5]),
            &options,
        ),
        &[
            rect(0.0, 0.0, 50.0, third),
            rect(0.0, third, 50.0, third),
            rect(0.0, 2.0 * third, 50.0, third),
            rect(50.0, 0.0, 50.0, third),
            rect(50.0, third, 50.0, 2.0 * third),
        ],
    );
}

#[test]
fn fair_exact_zero_gaps() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = opts();

    check_all(
        &arrange(LayoutKind::Fair, area, &specs(&[1]), &options),
        &[rect(0.0, 0.0, 100.0, 100.0)],
    );
    check_all(
        &arrange(LayoutKind::Fair, area, &specs(&[1, 2]), &options),
        &[rect(0.0, 0.0, 50.0, 100.0), rect(50.0, 0.0, 50.0, 100.0)],
    );

    let third = 100.0 / 3.0;
    check_all(
        &arrange(LayoutKind::Fair, area, &specs(&[1, 2, 3, 4, 5]), &options),
        &[
            rect(0.0, 0.0, third, 50.0),
            rect(third, 0.0, third, 50.0),
            rect(2.0 * third, 0.0, third, 50.0),
            rect(0.0, 50.0, 50.0, 50.0),
            rect(50.0, 50.0, 50.0, 50.0),
        ],
    );

    let wide = rect(0.0, 0.0, 200.0, 100.0);
    let wide_third = 200.0 / 3.0;
    check_all(
        &arrange(LayoutKind::Fair, wide, &specs(&[1, 2, 3, 4]), &options),
        &[
            rect(0.0, 0.0, wide_third, 50.0),
            rect(wide_third, 0.0, wide_third, 50.0),
            rect(2.0 * wide_third, 0.0, wide_third, 50.0),
            rect(0.0, 50.0, 200.0, 50.0),
        ],
    );
}

#[test]
fn vertical_fair_exact_zero_gaps() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = opts();

    check_all(
        &arrange(LayoutKind::VerticalFair, area, &specs(&[1]), &options),
        &[rect(0.0, 0.0, 100.0, 100.0)],
    );
    check_all(
        &arrange(LayoutKind::VerticalFair, area, &specs(&[1, 2]), &options),
        &[rect(0.0, 0.0, 100.0, 50.0), rect(0.0, 50.0, 100.0, 50.0)],
    );

    let third = 100.0 / 3.0;
    check_all(
        &arrange(
            LayoutKind::VerticalFair,
            area,
            &specs(&[1, 2, 3, 4, 5]),
            &options,
        ),
        &[
            rect(0.0, 0.0, 50.0, third),
            rect(0.0, third, 50.0, third),
            rect(0.0, 2.0 * third, 50.0, third),
            rect(50.0, 0.0, 50.0, 50.0),
            rect(50.0, 50.0, 50.0, 50.0),
        ],
    );
}

#[test]
fn deck_exact_zero_gaps() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = opts();

    check_all(
        &arrange(LayoutKind::Deck, area, &specs(&[1]), &options),
        &[rect(0.0, 0.0, 100.0, 100.0)],
    );
    check_all(
        &arrange(LayoutKind::Deck, area, &specs(&[1, 2]), &options),
        &[rect(0.0, 0.0, 50.0, 100.0), rect(50.0, 0.0, 50.0, 100.0)],
    );

    check_all(
        &arrange(LayoutKind::Deck, area, &specs(&[1, 2, 3, 4, 5]), &options),
        &[
            rect(0.0, 0.0, 50.0, 100.0),
            rect(50.0, 0.0, 50.0, 100.0),
            rect(50.0, 0.0, 50.0, 100.0),
            rect(50.0, 0.0, 50.0, 100.0),
            rect(50.0, 0.0, 50.0, 100.0),
        ],
    );

    let no_masters = LayoutOptions {
        master_count: 0,
        ..opts()
    };
    check_all(
        &arrange(LayoutKind::Deck, area, &specs(&[1, 2, 3]), &no_masters),
        &[rect(0.0, 0.0, 100.0, 100.0); 3],
    );
}

#[test]
fn vertical_deck_exact_zero_gaps() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = opts();

    check_all(
        &arrange(LayoutKind::VerticalDeck, area, &specs(&[1]), &options),
        &[rect(0.0, 0.0, 100.0, 100.0)],
    );
    check_all(
        &arrange(LayoutKind::VerticalDeck, area, &specs(&[1, 2]), &options),
        &[rect(0.0, 0.0, 100.0, 50.0), rect(0.0, 50.0, 100.0, 50.0)],
    );
    check_all(
        &arrange(
            LayoutKind::VerticalDeck,
            area,
            &specs(&[1, 2, 3, 4, 5]),
            &options,
        ),
        &[
            rect(0.0, 0.0, 100.0, 50.0),
            rect(0.0, 50.0, 100.0, 50.0),
            rect(0.0, 50.0, 100.0, 50.0),
            rect(0.0, 50.0, 100.0, 50.0),
            rect(0.0, 50.0, 100.0, 50.0),
        ],
    );
}

#[test]
fn center_master_exact_zero_gaps() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = opts();

    check_all(
        &arrange(LayoutKind::CenterMaster, area, &specs(&[1]), &options),
        &[rect(0.0, 0.0, 100.0, 100.0)],
    );

    check_all(
        &arrange(LayoutKind::CenterMaster, area, &specs(&[1, 2]), &options),
        &[rect(25.0, 0.0, 50.0, 100.0), rect(75.0, 0.0, 25.0, 100.0)],
    );

    check_all(
        &arrange(
            LayoutKind::CenterMaster,
            area,
            &specs(&[1, 2, 3, 4, 5]),
            &options,
        ),
        &[
            rect(25.0, 0.0, 50.0, 100.0),
            rect(0.0, 0.0, 25.0, 50.0),
            rect(75.0, 0.0, 25.0, 50.0),
            rect(0.0, 50.0, 25.0, 50.0),
            rect(75.0, 50.0, 25.0, 50.0),
        ],
    );
}

#[test]
fn center_master_degenerate_master_counts() {
    let area = rect(0.0, 0.0, 100.0, 100.0);

    let no_masters = LayoutOptions {
        master_count: 0,
        ..opts()
    };
    check_all(
        &arrange(
            LayoutKind::CenterMaster,
            area,
            &specs(&[1, 2, 3]),
            &no_masters,
        ),
        &[
            rect(0.0, 0.0, 50.0, 50.0),
            rect(50.0, 0.0, 50.0, 100.0),
            rect(0.0, 50.0, 50.0, 50.0),
        ],
    );

    let all_masters = LayoutOptions {
        master_count: 3,
        ..opts()
    };
    let third = 100.0 / 3.0;
    check_all(
        &arrange(
            LayoutKind::CenterMaster,
            area,
            &specs(&[1, 2, 3]),
            &all_masters,
        ),
        &[
            rect(25.0, 0.0, 50.0, third),
            rect(25.0, third, 50.0, third),
            rect(25.0, 2.0 * third, 50.0, third),
        ],
    );
}

#[test]
fn right_master_exact_zero_gaps() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = opts();

    check_all(
        &arrange(LayoutKind::RightMaster, area, &specs(&[1]), &options),
        &[rect(0.0, 0.0, 100.0, 100.0)],
    );
    check_all(
        &arrange(LayoutKind::RightMaster, area, &specs(&[1, 2]), &options),
        &[rect(50.0, 0.0, 50.0, 100.0), rect(0.0, 0.0, 50.0, 100.0)],
    );
    check_all(
        &arrange(
            LayoutKind::RightMaster,
            area,
            &specs(&[1, 2, 3, 4, 5]),
            &options,
        ),
        &[
            rect(50.0, 0.0, 50.0, 100.0),
            rect(0.0, 0.0, 50.0, 25.0),
            rect(0.0, 25.0, 50.0, 25.0),
            rect(0.0, 50.0, 50.0, 25.0),
            rect(0.0, 75.0, 50.0, 25.0),
        ],
    );
}

#[test]
fn new_layouts_exact_nonzero_gaps() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = opts_gaps(10.0, 10.0);

    check_all(
        &arrange(LayoutKind::Grid, area, &specs(&[1, 2, 3, 4, 5]), &options),
        &[
            rect(10.0, 10.0, 20.0, 35.0),
            rect(40.0, 10.0, 20.0, 35.0),
            rect(70.0, 10.0, 20.0, 35.0),
            rect(10.0, 55.0, 20.0, 35.0),
            rect(40.0, 55.0, 50.0, 35.0),
        ],
    );
    check_all(
        &arrange(
            LayoutKind::VerticalGrid,
            area,
            &specs(&[1, 2, 3, 4, 5]),
            &options,
        ),
        &[
            rect(10.0, 10.0, 35.0, 20.0),
            rect(10.0, 40.0, 35.0, 20.0),
            rect(10.0, 70.0, 35.0, 20.0),
            rect(55.0, 10.0, 35.0, 20.0),
            rect(55.0, 40.0, 35.0, 50.0),
        ],
    );
    check_all(
        &arrange(LayoutKind::Fair, area, &specs(&[1, 2, 3, 4, 5]), &options),
        &[
            rect(10.0, 10.0, 20.0, 35.0),
            rect(40.0, 10.0, 20.0, 35.0),
            rect(70.0, 10.0, 20.0, 35.0),
            rect(10.0, 55.0, 35.0, 35.0),
            rect(55.0, 55.0, 35.0, 35.0),
        ],
    );
    check_all(
        &arrange(
            LayoutKind::VerticalFair,
            area,
            &specs(&[1, 2, 3, 4, 5]),
            &options,
        ),
        &[
            rect(10.0, 10.0, 35.0, 20.0),
            rect(10.0, 40.0, 35.0, 20.0),
            rect(10.0, 70.0, 35.0, 20.0),
            rect(55.0, 10.0, 35.0, 35.0),
            rect(55.0, 55.0, 35.0, 35.0),
        ],
    );
    check_all(
        &arrange(LayoutKind::Deck, area, &specs(&[1, 2, 3]), &options),
        &[
            rect(10.0, 10.0, 35.0, 80.0),
            rect(55.0, 10.0, 35.0, 80.0),
            rect(55.0, 10.0, 35.0, 80.0),
        ],
    );
    check_all(
        &arrange(LayoutKind::VerticalDeck, area, &specs(&[1, 2, 3]), &options),
        &[
            rect(10.0, 10.0, 80.0, 35.0),
            rect(10.0, 55.0, 80.0, 35.0),
            rect(10.0, 55.0, 80.0, 35.0),
        ],
    );
    check_all(
        &arrange(LayoutKind::RightMaster, area, &specs(&[1, 2, 3]), &options),
        &[
            rect(55.0, 10.0, 35.0, 80.0),
            rect(10.0, 10.0, 35.0, 35.0),
            rect(10.0, 55.0, 35.0, 35.0),
        ],
    );

    check_all(
        &arrange(
            LayoutKind::CenterMaster,
            area,
            &specs(&[1, 2, 3, 4, 5]),
            &options,
        ),
        &[
            rect(35.0, 10.0, 30.0, 80.0),
            rect(10.0, 10.0, 15.0, 35.0),
            rect(75.0, 10.0, 15.0, 35.0),
            rect(10.0, 55.0, 15.0, 35.0),
            rect(75.0, 55.0, 15.0, 35.0),
        ],
    );
}

#[test]
fn smart_gaps_fill_the_area_for_a_single_client() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = LayoutOptions {
        smart_gaps: true,
        ..opts_gaps(10.0, 10.0)
    };
    let kinds = [
        LayoutKind::Horizontal,
        LayoutKind::Vertical,
        LayoutKind::Dwindle,
        LayoutKind::Scroller,
        LayoutKind::VerticalScroller,
        LayoutKind::Monocle,
        LayoutKind::Grid,
        LayoutKind::VerticalGrid,
        LayoutKind::Deck,
        LayoutKind::VerticalDeck,
        LayoutKind::CenterMaster,
        LayoutKind::RightMaster,
        LayoutKind::Fair,
        LayoutKind::VerticalFair,
    ];
    for kind in kinds {
        check_all(
            &arrange(kind, area, &specs(&[1]), &options),
            &[rect(0.0, 0.0, 100.0, 100.0)],
        );
    }
}

#[test]
fn monocle_no_gap_ignores_outer_gaps() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = LayoutOptions {
        monocle_no_gap: true,
        ..opts_gaps(10.0, 10.0)
    };
    check_all(
        &arrange(LayoutKind::Monocle, area, &specs(&[1, 2, 3]), &options),
        &[rect(0.0, 0.0, 100.0, 100.0); 3],
    );
}

#[test]
fn scroller_offset_and_structs() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let clients = specs(&[1, 2, 3, 4]);

    let mut options = opts();
    options.scroller_offset = 20.0;
    check_all(
        &arrange(LayoutKind::Scroller, area, &clients, &options),
        &[
            rect(-20.0, 0.0, 25.0, 100.0),
            rect(5.0, 0.0, 25.0, 100.0),
            rect(30.0, 0.0, 25.0, 100.0),
            rect(55.0, 0.0, 25.0, 100.0),
        ],
    );
    check_all(
        &arrange(LayoutKind::VerticalScroller, area, &clients, &options),
        &[
            rect(0.0, -20.0, 100.0, 25.0),
            rect(0.0, 5.0, 100.0, 25.0),
            rect(0.0, 30.0, 100.0, 25.0),
            rect(0.0, 55.0, 100.0, 25.0),
        ],
    );

    options.scroller_offset = 0.0;
    options.scroller_structs = 10.0;
    check_all(
        &arrange(LayoutKind::Scroller, area, &clients, &options),
        &[
            rect(10.0, 0.0, 20.0, 100.0),
            rect(30.0, 0.0, 20.0, 100.0),
            rect(50.0, 0.0, 20.0, 100.0),
            rect(70.0, 0.0, 20.0, 100.0),
        ],
    );
    check_all(
        &arrange(LayoutKind::Scroller, area, &specs(&[1]), &options),
        &[rect(0.0, 0.0, 100.0, 100.0)],
    );
}

#[test]
fn master_factor_changes_and_clamping() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let clients = specs(&[1, 2]);

    let mut options = opts();
    options.master_factor = 0.25;
    check_all(
        &arrange(LayoutKind::Horizontal, area, &clients, &options),
        &[rect(0.0, 0.0, 25.0, 100.0), rect(25.0, 0.0, 75.0, 100.0)],
    );
    options.master_factor = 0.75;
    check_all(
        &arrange(LayoutKind::Horizontal, area, &clients, &options),
        &[rect(0.0, 0.0, 75.0, 100.0), rect(75.0, 0.0, 25.0, 100.0)],
    );
    options.master_factor = 0.0;
    check_all(
        &arrange(LayoutKind::Horizontal, area, &clients, &options),
        &[rect(0.0, 0.0, 10.0, 100.0), rect(10.0, 0.0, 90.0, 100.0)],
    );
    options.master_factor = 1.0;
    check_all(
        &arrange(LayoutKind::Horizontal, area, &clients, &options),
        &[rect(0.0, 0.0, 90.0, 100.0), rect(90.0, 0.0, 10.0, 100.0)],
    );
    options.master_factor = f64::NAN;
    check_all(
        &arrange(LayoutKind::Horizontal, area, &clients, &options),
        &[rect(0.0, 0.0, 55.0, 100.0), rect(55.0, 0.0, 45.0, 100.0)],
    );
}

#[test]
fn master_count_changes() {
    let area = rect(0.0, 0.0, 100.0, 100.0);

    let mut options = opts();
    options.master_count = 0;
    check_all(
        &arrange(
            LayoutKind::Horizontal,
            area,
            &specs(&[1, 2, 3, 4]),
            &options,
        ),
        &[
            rect(0.0, 0.0, 100.0, 25.0),
            rect(0.0, 25.0, 100.0, 25.0),
            rect(0.0, 50.0, 100.0, 25.0),
            rect(0.0, 75.0, 100.0, 25.0),
        ],
    );

    options.master_count = 2;
    check_all(
        &arrange(
            LayoutKind::Horizontal,
            area,
            &specs(&[1, 2, 3, 4]),
            &options,
        ),
        &[
            rect(0.0, 0.0, 50.0, 50.0),
            rect(0.0, 50.0, 50.0, 50.0),
            rect(50.0, 0.0, 50.0, 50.0),
            rect(50.0, 50.0, 50.0, 50.0),
        ],
    );
}

#[test]
fn more_masters_than_clients_fills_the_area() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = LayoutOptions {
        master_count: 10,
        ..opts()
    };
    let third = 100.0 / 3.0;
    check_all(
        &arrange(LayoutKind::Horizontal, area, &specs(&[1, 2, 3]), &options),
        &[
            rect(0.0, 0.0, 100.0, third),
            rect(0.0, third, 100.0, third),
            rect(0.0, 2.0 * third, 100.0, third),
        ],
    );
}

#[test]
fn ineligible_clients_go_to_the_stack() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = LayoutOptions {
        master_count: 2,
        ..opts()
    };
    let clients = [
        ClientSpec::tiled(1),
        ClientSpec::tiled(2).with_master_eligible(false),
        ClientSpec::tiled(3),
    ];
    let placements = arrange_placements(LayoutKind::Horizontal, area, &clients, &options);
    let map = by_id(&placements);
    check(placed(&map, 1), rect(0.0, 0.0, 50.0, 50.0));
    check(placed(&map, 3), rect(0.0, 50.0, 50.0, 50.0));
    check(placed(&map, 2), rect(50.0, 0.0, 50.0, 100.0));
}

#[test]
fn master_side_can_be_reversed() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = LayoutOptions {
        master_on_secondary_side: true,
        ..opts()
    };
    check_all(
        &arrange(LayoutKind::Horizontal, area, &specs(&[1, 2]), &options),
        &[rect(50.0, 0.0, 50.0, 100.0), rect(0.0, 0.0, 50.0, 100.0)],
    );
    check_all(
        &arrange(LayoutKind::Vertical, area, &specs(&[1, 2]), &options),
        &[rect(0.0, 50.0, 100.0, 50.0), rect(0.0, 0.0, 100.0, 50.0)],
    );
}

#[test]
fn new_is_master_reverses_stack_layouts_but_not_scrollers() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = LayoutOptions {
        new_is_master: true,
        ..opts()
    };
    let clients = specs(&[1, 2, 3]);

    let map = by_id(&arrange_placements(
        LayoutKind::Horizontal,
        area,
        &clients,
        &options,
    ));
    check(placed(&map, 3), rect(0.0, 0.0, 50.0, 100.0));
    check(placed(&map, 2), rect(50.0, 0.0, 50.0, 50.0));
    check(placed(&map, 1), rect(50.0, 50.0, 50.0, 50.0));

    let map = by_id(&arrange_placements(
        LayoutKind::Dwindle,
        area,
        &clients,
        &options,
    ));
    check(placed(&map, 3), rect(0.0, 0.0, 50.0, 100.0));
    check(placed(&map, 2), rect(50.0, 0.0, 50.0, 50.0));
    check(placed(&map, 1), rect(50.0, 50.0, 50.0, 50.0));

    let placements = arrange_placements(LayoutKind::Scroller, area, &clients, &options);
    assert_eq!(
        placements
            .iter()
            .map(|placement| placement.id)
            .collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    let third = 100.0 / 3.0;
    check(placements[0].rect, rect(0.0, 0.0, third, 100.0));
}

#[test]
fn floating_clients_are_omitted_and_do_not_count_for_smart_gaps() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let clients = [
        ClientSpec::tiled(1),
        ClientSpec::floating(2),
        ClientSpec::tiled(3),
    ];
    let placements = arrange_placements(LayoutKind::Horizontal, area, &clients, &opts());
    assert_eq!(
        placements
            .iter()
            .map(|placement| placement.id)
            .collect::<Vec<_>>(),
        vec![1, 3]
    );
    assert_eq!(placements.len(), 2);

    let all_floating = [ClientSpec::floating(1), ClientSpec::floating(2)];
    let kinds = [
        LayoutKind::Horizontal,
        LayoutKind::Vertical,
        LayoutKind::Dwindle,
        LayoutKind::Scroller,
        LayoutKind::VerticalScroller,
        LayoutKind::Monocle,
        LayoutKind::Grid,
        LayoutKind::VerticalGrid,
        LayoutKind::Deck,
        LayoutKind::VerticalDeck,
        LayoutKind::CenterMaster,
        LayoutKind::RightMaster,
        LayoutKind::Fair,
        LayoutKind::VerticalFair,
    ];
    for kind in kinds {
        assert_eq!(
            arrange(kind, area, &all_floating, &opts()),
            Vec::<Rect>::new()
        );
    }

    let one_tiled = LayoutOptions {
        smart_gaps: true,
        ..opts_gaps(10.0, 10.0)
    };
    let mixed = [
        ClientSpec::floating(9),
        ClientSpec::tiled(1),
        ClientSpec::floating(8),
    ];
    check_all(
        &arrange(LayoutKind::Horizontal, area, &mixed, &one_tiled),
        &[rect(0.0, 0.0, 100.0, 100.0)],
    );
}

#[test]
fn order_is_deterministic_and_positional() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = opts();
    let clients = specs(&[1, 2, 3]);

    let first = arrange(LayoutKind::Horizontal, area, &clients, &options);
    let second = arrange(LayoutKind::Horizontal, area, &clients, &options);
    assert_eq!(first, second);

    let forward = by_id(&arrange_placements(
        LayoutKind::Horizontal,
        area,
        &clients,
        &options,
    ));
    let reversed = by_id(&arrange_placements(
        LayoutKind::Horizontal,
        area,
        &specs(&[3, 2, 1]),
        &options,
    ));
    check(placed(&forward, 1), placed(&reversed, 3));
    check(placed(&forward, 2), placed(&reversed, 2));
    check(placed(&forward, 3), placed(&reversed, 1));
}

#[test]
fn gaps_are_symmetric_and_exactly_between_neighbours() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = opts_gaps(10.0, 10.0);

    let horizontal = arrange(LayoutKind::Horizontal, area, &specs(&[1, 2, 3]), &options);
    close(horizontal[0].x - area.x, 10.0);
    close(area.right() - horizontal[2].right(), 10.0);
    close(horizontal[0].y - area.y, 10.0);
    close(area.bottom() - horizontal[2].bottom(), 10.0);
    close(horizontal[1].x - horizontal[0].right(), 10.0);
    close(horizontal[2].y - horizontal[1].bottom(), 10.0);

    let vertical = arrange(LayoutKind::Vertical, area, &specs(&[1, 2, 3]), &options);
    close(vertical[0].x - area.x, 10.0);
    close(area.right() - vertical[2].right(), 10.0);
    close(vertical[0].y - area.y, 10.0);
    close(area.bottom() - vertical[2].bottom(), 10.0);
    close(vertical[1].y - vertical[0].bottom(), 10.0);
    close(vertical[2].x - vertical[1].right(), 10.0);

    for kind in [
        LayoutKind::Horizontal,
        LayoutKind::Vertical,
        LayoutKind::Dwindle,
        LayoutKind::Scroller,
        LayoutKind::VerticalScroller,
        LayoutKind::Monocle,
        LayoutKind::Grid,
        LayoutKind::VerticalGrid,
        LayoutKind::Deck,
        LayoutKind::VerticalDeck,
        LayoutKind::CenterMaster,
        LayoutKind::RightMaster,
        LayoutKind::Fair,
        LayoutKind::VerticalFair,
    ] {
        let rects = arrange(kind, area, &specs(&[1, 2, 3, 4]), &options);
        let inset = tiled_area(area, &options.effective_gaps(4));
        for tile in rects {
            assert!(
                tile.x >= inset.x - EPS,
                "{kind:?}: {tile:?} outside {inset:?}"
            );
            assert!(
                tile.y >= inset.y - EPS,
                "{kind:?}: {tile:?} outside {inset:?}"
            );
            assert!(
                tile.right() <= inset.right() + EPS,
                "{kind:?}: {tile:?} outside {inset:?}"
            );
            assert!(
                tile.bottom() <= inset.bottom() + EPS,
                "{kind:?}: {tile:?} outside {inset:?}"
            );
        }
    }
}

#[test]
fn single_window_decoration_hints() {
    let options = LayoutOptions {
        no_border_when_single: true,
        no_radius_when_single: true,
        ..opts()
    };
    assert_eq!(
        options.single_window_decoration(1),
        SingleWindowDecoration {
            no_border: true,
            no_radius: true,
        }
    );
    assert_eq!(
        options.single_window_decoration(2),
        SingleWindowDecoration::default()
    );
}

#[test]
fn insets_and_rect_sanitising() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let insets = Insets {
        top: 10.0,
        right: 5.0,
        bottom: 20.0,
        left: 15.0,
    };
    check(insets.apply(area), rect(15.0, 10.0, 80.0, 70.0));

    let degraded = Rect::new(f64::NAN, f64::INFINITY, -5.0, f64::NEG_INFINITY);
    let sanitized = degraded.sanitized();
    assert!(sanitized.is_finite());
    check(sanitized, rect(0.0, 0.0, 0.0, 0.0));
    assert_eq!(sanitized.sanitized(), sanitized);

    let too_large = Rect::new(1.0e300, -1.0e300, 1.0e300, 1.0e300).sanitized();
    check(too_large, rect(MAX_COORD, -MAX_COORD, MAX_COORD, MAX_COORD));
}

#[test]
fn randomized_layouts_are_finite_and_contained() {
    let kinds = [
        LayoutKind::Horizontal,
        LayoutKind::Vertical,
        LayoutKind::Dwindle,
        LayoutKind::Scroller,
        LayoutKind::VerticalScroller,
        LayoutKind::Monocle,
        LayoutKind::Grid,
        LayoutKind::VerticalGrid,
        LayoutKind::Deck,
        LayoutKind::VerticalDeck,
        LayoutKind::CenterMaster,
        LayoutKind::RightMaster,
        LayoutKind::Fair,
        LayoutKind::VerticalFair,
    ];
    let mut rng = Lcg::new(0x5eed_cafe_f00d_1234);

    for kind in kinds {
        for _ in 0..250 {
            let mut options = opts();
            options.master_factor = rng.between(0.0, 1.0);
            options.master_count =
                u32::try_from(rng.below(5)).expect("small master count fits u32");
            options.gaps = Gaps::new(
                rng.between(0.0, 30.0),
                rng.between(0.0, 30.0),
                rng.between(0.0, 30.0),
                rng.between(0.0, 30.0),
            );
            options.smart_gaps = rng.chance();
            options.master_on_secondary_side = rng.chance();
            options.dwindle_split_ratio = rng.between(0.0, 1.0);
            options.scroller_structs = rng.between(0.0, 40.0);
            options.scroller_offset = 0.0;
            options.monocle_no_gap = false;

            let count = rng.below(9);
            let clients: Vec<ClientSpec> = (0..count)
                .map(|index| {
                    let id = u64::try_from(index).expect("small index fits u64");
                    if rng.chance() {
                        ClientSpec::floating(id)
                    } else {
                        ClientSpec::tiled(id)
                    }
                })
                .collect();
            let area = Rect::new(
                rng.between(-100.0, 100.0),
                rng.between(-100.0, 100.0),
                rng.between(0.0, 2000.0),
                rng.between(0.0, 2000.0),
            );

            let tiled_count = clients.iter().filter(|client| !client.floating).count();
            let placements = arrange_placements(kind, area, &clients, &options);
            let rects = arrange(kind, area, &clients, &options);
            assert_eq!(placements.len(), tiled_count, "{kind:?}");
            assert_eq!(rects.len(), tiled_count, "{kind:?}");

            let inset = tiled_area(area, &options.effective_gaps(tiled_count));
            for placement in &placements {
                assert!(placement.rect.is_finite(), "{kind:?}: {placement:?}");
                assert!(placement.rect.w >= 0.0, "{kind:?}: {placement:?}");
                assert!(placement.rect.h >= 0.0, "{kind:?}: {placement:?}");
                assert!(
                    placement.rect.x >= inset.x - EPS,
                    "{kind:?}: {placement:?} outside {inset:?}"
                );
                assert!(
                    placement.rect.y >= inset.y - EPS,
                    "{kind:?}: {placement:?} outside {inset:?}"
                );
                assert!(
                    placement.rect.right() <= inset.right() + EPS,
                    "{kind:?}: {placement:?} outside {inset:?}"
                );
                assert!(
                    placement.rect.bottom() <= inset.bottom() + EPS,
                    "{kind:?}: {placement:?} outside {inset:?}"
                );
            }
            assert_eq!(
                rects,
                arrange(kind, area, &clients, &options),
                "{kind:?} is not deterministic"
            );
        }
    }
}

#[test]
fn degenerate_inputs_are_sanitized() {
    let areas = [
        rect(0.0, 0.0, 0.0, 0.0),
        rect(10.0, 10.0, -5.0, -5.0),
        Rect::new(f64::NAN, f64::INFINITY, f64::NEG_INFINITY, f64::NAN),
        Rect::new(-1.0e308, 1.0e308, 1.0e308, 1.0e308),
    ];
    let options = LayoutOptions {
        master_count: u32::MAX,
        master_factor: f64::NAN,
        dwindle_split_ratio: f64::INFINITY,
        scroller_structs: f64::INFINITY,
        scroller_offset: f64::NAN,
        gaps: Gaps::new(f64::NAN, f64::INFINITY, -10.0, f64::NEG_INFINITY),
        ..opts()
    };
    let kinds = [
        LayoutKind::Horizontal,
        LayoutKind::Vertical,
        LayoutKind::Dwindle,
        LayoutKind::Scroller,
        LayoutKind::VerticalScroller,
        LayoutKind::Monocle,
        LayoutKind::Grid,
        LayoutKind::VerticalGrid,
        LayoutKind::Deck,
        LayoutKind::VerticalDeck,
        LayoutKind::CenterMaster,
        LayoutKind::RightMaster,
        LayoutKind::Fair,
        LayoutKind::VerticalFair,
    ];

    for kind in kinds {
        for area in areas {
            for count in 0..5usize {
                let ids: Vec<u64> = (0..count)
                    .map(|index| u64::try_from(index).expect("small index fits u64"))
                    .collect();
                let clients = specs(&ids);
                let placements = arrange_placements(kind, area, &clients, &options);
                assert_eq!(placements.len(), count);
                for placement in placements {
                    assert!(placement.rect.is_finite(), "{kind:?}: {placement:?}");
                    assert!(placement.rect.w >= 0.0, "{kind:?}: {placement:?}");
                    assert!(placement.rect.h >= 0.0, "{kind:?}: {placement:?}");
                }
            }
        }
    }
}

#[test]
fn huge_gaps_collapse_without_negative_sizes() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let options = LayoutOptions {
        gaps: Gaps::new(1.0e300, 1.0e300, 1.0e300, 1.0e300),
        ..opts()
    };
    let kinds = [
        LayoutKind::Horizontal,
        LayoutKind::Vertical,
        LayoutKind::Dwindle,
        LayoutKind::Scroller,
        LayoutKind::VerticalScroller,
        LayoutKind::Monocle,
        LayoutKind::Grid,
        LayoutKind::VerticalGrid,
        LayoutKind::Deck,
        LayoutKind::VerticalDeck,
        LayoutKind::CenterMaster,
        LayoutKind::RightMaster,
        LayoutKind::Fair,
        LayoutKind::VerticalFair,
    ];
    for kind in kinds {
        let rects = arrange(kind, area, &specs(&[1, 2, 3, 4]), &options);
        assert_eq!(rects.len(), 4);
        for tile in rects {
            assert!(tile.is_finite(), "{kind:?}: {tile:?}");
            close(tile.w, 0.0);
            close(tile.h, 0.0);
            assert!(tile.x >= area.x - EPS && tile.x <= area.right() + EPS);
            assert!(tile.y >= area.y - EPS && tile.y <= area.bottom() + EPS);
        }
    }
}

#[test]
fn many_dwindle_clients_do_not_recurse() {
    let clients: Vec<ClientSpec> = (0..5000u64).map(ClientSpec::tiled).collect();
    let rects = arrange(
        LayoutKind::Dwindle,
        rect(0.0, 0.0, 1920.0, 1080.0),
        &clients,
        &opts(),
    );
    assert_eq!(rects.len(), 5000);
    for tile in rects {
        assert!(tile.is_finite());
        assert!(tile.w >= 0.0);
        assert!(tile.h >= 0.0);
    }
}

struct Lcg(u64);

impl Lcg {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0
    }

    fn unit(&mut self) -> f64 {
        let bits = u32::try_from(self.next() >> 40).expect("24 bits fit u32");
        f64::from(bits) / f64::from(1_u32 << 24)
    }

    fn between(&mut self, low: f64, high: f64) -> f64 {
        low + self.unit() * (high - low)
    }

    fn below(&mut self, limit: usize) -> usize {
        let modulus = u64::try_from(limit.max(1)).expect("limit fits u64");
        usize::try_from(self.next() % modulus).expect("remainder fits usize")
    }

    fn chance(&mut self) -> bool {
        self.next() & 1 == 1
    }
}

#[test]
fn grid_grows_tracks_to_fit_minimum_sizes() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let clients = [
        ClientSpec::tiled(1),
        ClientSpec::tiled(2).with_min_size(60.0, 0.0),
        ClientSpec::tiled(3).with_min_size(0.0, 70.0),
    ];
    check_all(
        &arrange(LayoutKind::Grid, area, &clients, &opts()),
        &[
            rect(0.0, 0.0, 40.0, 30.0),
            rect(40.0, 0.0, 60.0, 30.0),
            rect(0.0, 30.0, 100.0, 70.0),
        ],
    );
    check_all(
        &arrange(LayoutKind::Grid, area, &clients[..2], &opts_gaps(10.0, 5.0)),
        &[rect(5.0, 5.0, 20.0, 90.0), rect(35.0, 5.0, 60.0, 90.0)],
    );
}

#[test]
fn grid_stays_even_when_minimums_cannot_fit() {
    let area = rect(0.0, 0.0, 100.0, 100.0);
    let clients = [
        ClientSpec::tiled(1).with_min_size(80.0, 500.0),
        ClientSpec::tiled(2).with_min_size(f64::NAN, -5.0),
        ClientSpec::tiled(3).with_min_size(0.0, 0.0),
        ClientSpec::tiled(4).with_min_size(70.0, 10.0),
    ];
    check_all(
        &arrange(LayoutKind::Grid, area, &clients, &opts()),
        &arrange(LayoutKind::Grid, area, &specs(&[1, 2, 3, 4]), &opts()),
    );
}
