use super::*;

const T: Ns = 1_796_080_447_537_000_000;

fn shown(held: bool) -> Status {
    Status::Shown {
        event: T,
        held,
        groups: 3,
        of: 3,
    }
}

#[test]
fn status_words() {
    assert_eq!(
        status_text(0x1d, &Status::Waiting, &[], None),
        "waiting for $1D"
    );
    assert_eq!(
        status_text(0x1d, &shown(false), &[], None),
        "$1D 23:14:07.537 UTC \u{b7} 3/3 cards"
    );
    assert_eq!(
        status_text(0x1d, &shown(true), &[], None),
        "HELD $1D 23:14:07.537 UTC \u{b7} 3/3 cards"
    );
    assert_eq!(
        status_text(0x1d, &Status::IncompleteSkipped, &[], None),
        "incomplete shot skipped"
    );
    assert_eq!(status_text(0x1d, &Status::NoClock, &[], None), "no clock");
    assert_eq!(
        status_text(0x1d, &Status::MissedUpdates, &[], None),
        "missed updates"
    );
}

#[test]
fn legacy_picks_and_warnings_follow() {
    assert_eq!(
        status_text(0x1d, &Status::Waiting, &["HP06L"], None),
        "waiting for $1D \u{b7} HP06L: no live data (legacy crate)"
    );
    assert_eq!(
        status_text(0x1d, &Status::Waiting, &["HP06L", "VP12S"], None),
        "waiting for $1D \u{b7} HP06L: no live data (legacy crate) \u{b7} VP12S: no live data (legacy crate)"
    );
    assert_eq!(
        status_text(0x0c, &Status::Waiting, &[], Some("DR acquires on $0C")),
        "waiting for $0C \u{b7} DR acquires on $0C"
    );
}

#[test]
fn dr_counts_nodes() {
    assert_eq!(
        status_text_units(0x1d, &shown(false), &[], None, "nodes"),
        "$1D 23:14:07.537 UTC \u{b7} 3/3 nodes"
    );
}
