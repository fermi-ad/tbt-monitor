//! The proof that nothing the waterfall does writes a PV: only the four
//! read leaves of `DR:BPM:TUNE` are watched, every waterfall action and key
//! leaves the write path untouched, and no waterfall source names a put.

use super::super::Action;
use super::fall::FallSource;
use super::test_util::{draw, key, ExportDir};
use super::tests_fall_server::served_page;
use super::OpsAction;
use crate::test_env::gfx;
use bpm_registry::dring::tune_result::{pv, WATCHED};
use crossterm::event::KeyCode;
use pv_registry::Registry;

/// Only the four read leaves are watched, and no waterfall action or key
/// writes anything: no TUNE settings PV is even subscribed.
#[test]
fn no_put_on_any_tune_pv() {
    let _g = gfx();
    let _dir = ExportDir::new("fall-nowrite");
    let r = Registry::spawn();
    let mut d = served_page(&r);
    for leaf in WATCHED {
        assert!(d.state.feed.subscribed(&pv(leaf)), "{leaf}");
    }
    for leaf in [
        "SPEC",
        "SPEC_STATUS",
        "DEFAULT_SPEC",
        "SCHEMA",
        "H:Q",
        "V:Q",
    ] {
        assert!(!d.state.feed.subscribed(&pv(leaf)), "{leaf} is not watched");
    }
    for a in [
        OpsAction::Window(1),
        OpsAction::Window(-1),
        OpsAction::FallQ,
        OpsAction::CopyFall,
        OpsAction::CopyFft,
        OpsAction::FallSource(FallSource::Local),
        OpsAction::FallSource(FallSource::Server),
        OpsAction::Export,
        OpsAction::Waterfall,
        OpsAction::Waterfall,
    ] {
        d.apply(Action::Ops(a), &r);
        draw(&mut d, 120, 40);
    }
    for c in ['w', '[', ']', 'Q', 'w', 'E'] {
        d.handle_event(&key(KeyCode::Char(c)), &r);
        draw(&mut d, 120, 40);
    }
    let _ = crate::term_out::take_writes();
    assert!(d.state.writes.latest().is_none());
    assert!(d.state.controls.dialog.is_none());
    assert!(d.state.controls.staged.is_none());
    // No code path: the waterfall's sources name no put and no write.
    for src in [
        include_str!("fall.rs"),
        include_str!("fall_actions.rs"),
        include_str!("fall_draw.rs"),
        include_str!("fall_tables.rs"),
        include_str!("fall_titles.rs"),
        include_str!("server_tune.rs"),
        include_str!("server_paint.rs"),
        include_str!("../tbt_layout.rs"),
    ] {
        for bad in [".put(", "Writes", "s.writes", "\"SPEC"] {
            assert!(!src.contains(bad), "{bad:?} in a waterfall source");
        }
    }
}
