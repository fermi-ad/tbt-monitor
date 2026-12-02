//! A shared settings request crosses PVA and completes while the operator is
//! back on the Overview. The IOC and registry both use the same loopback port.

use bpm_views::views::dring::{tune::transport::SpecRequest, DringDashboard};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use pv_registry::{Handle, Registry};
use pvxs_sys::Server;
use ratatui::{backend::TestBackend, Terminal};
use serde_json::{json, Value};
use std::{
    net::SocketAddr,
    thread::sleep,
    time::{Duration, Instant},
};

const SPEC: &str = "DR:BPM:TUNE:SPEC";
const STATUS: &str = "DR:BPM:TUNE:SPEC_STATUS";

fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for a TUNE update"
        );
        sleep(Duration::from_millis(10));
    }
}

fn key(page: &mut DringDashboard, registry: &Handle, code: KeyCode) {
    page.handle_event(
        &Event::Key(KeyEvent::new(code, KeyModifiers::NONE)),
        registry,
    );
}

fn click(page: &mut DringDashboard, registry: &Handle, label: &str) {
    let mut terminal = Terminal::new(TestBackend::new(100, 32)).unwrap();
    terminal.draw(|f| page.render(f, f.area())).unwrap();
    let buffer = terminal.backend().buffer();
    for row in 0..buffer.area.height {
        let text: String = (0..buffer.area.width)
            .map(|x| buffer[(x, row)].symbol())
            .collect();
        if let Some((before, _)) = text.split_once(label) {
            page.handle_event(
                &Event::Mouse(MouseEvent {
                    kind: MouseEventKind::Down(MouseButton::Left),
                    column: before.chars().count() as u16,
                    row,
                    modifiers: KeyModifiers::NONE,
                }),
                registry,
            );
            return;
        }
    }
    panic!("missing button {label}");
}

#[test]
fn confirmed_request_survives_leaving_tune_and_releases_its_monitors() {
    let ioc = Server::start_isolated().unwrap();
    let addr = SocketAddr::from(([127, 0, 0, 1], ioc.tcp_port()));
    let defaults: Value =
        serde_json::from_str(include_str!("fixtures/dring_tune_default_spec.json")).unwrap();
    let accepted = json!({"revision": 7, "spec": defaults}).to_string();
    ioc.create_pv_string(SPEC, &accepted, Default::default())
        .unwrap();
    let previous =
        json!({"request_id": "previous", "revision": 7, "accepted": true, "message": "accepted"});
    ioc.create_pv_string(STATUS, &previous.to_string(), Default::default())
        .unwrap();
    ioc.create_pv_string(
        "DR:BPM:TUNE:DEFAULT_SPEC",
        &defaults.to_string(),
        Default::default(),
    )
    .unwrap();
    ioc.create_pv_string("DR:BPM:TUNE:SCHEMA", "{}", Default::default())
        .unwrap();

    let registry = Registry::spawn_for(addr);
    let mut page = DringDashboard::new(&registry);
    key(&mut page, &registry, KeyCode::Char('u'));
    key(&mut page, &registry, KeyCode::Char('s'));
    wait_until(|| {
        page.tick(&registry);
        page.state.tune.editor.base_revision == Some(7) && page.state.feed.text(STATUS).is_some()
    });
    page.state.tune.editor.staged.as_mut().unwrap()["planes"]["H"]["n"] = json!(4);
    click(&mut page, &registry, " Apply ");
    assert!(page.state.tune.confirming);
    key(&mut page, &registry, KeyCode::Enter);
    assert_eq!(ioc.fetch_string(SPEC).unwrap().value, accepted);
    click(&mut page, &registry, " Apply shared settings ");
    assert!(page.state.tune.pending.is_some());
    wait_until(|| ioc.fetch_string(SPEC).unwrap().value != accepted);
    let request: SpecRequest =
        serde_json::from_str(&ioc.fetch_string(SPEC).unwrap().value).unwrap();
    assert_eq!(request.expected_revision, 7);
    assert_eq!(request.spec["planes"]["H"]["n"], 4);
    assert!(!request.request_id.is_empty());
    key(&mut page, &registry, KeyCode::Esc);
    key(&mut page, &registry, KeyCode::Esc);
    assert_eq!(
        page.state.view,
        bpm_views::views::dring::state::View::Overview
    );

    let receipt = json!({"request_id": request.request_id, "revision": 8, "accepted": true, "message": "accepted"}).to_string();
    ioc.post_string(STATUS, &receipt).unwrap();
    wait_until(|| {
        page.tick(&registry);
        page.state.feed.text(STATUS) == Some(receipt.as_str())
    });
    assert!(page.state.tune.pending.is_some());
    ioc.post_string(
        SPEC,
        &json!({"revision": 8, "spec": request.spec}).to_string(),
    )
    .unwrap();
    wait_until(|| {
        page.tick(&registry);
        page.state.tune.pending.is_none() && page.state.feed.text(STATUS).is_none()
    });
    assert!(page
        .state
        .tune
        .message
        .as_deref()
        .unwrap_or_default()
        .contains("revision 8"));
    assert!(page.state.feed.text(SPEC).is_none());

    // A read-only switch after review must still prevent the network put.
    let before = ioc.fetch_string(SPEC).unwrap().value;
    key(&mut page, &registry, KeyCode::Char('u'));
    key(&mut page, &registry, KeyCode::Char('s'));
    wait_until(|| {
        page.tick(&registry);
        page.state.feed.text(SPEC) == Some(before.as_str())
            && page.state.feed.text(STATUS).is_some()
    });
    page.state.tune.editor.staged.as_mut().unwrap()["planes"]["H"]["n"] = json!(3);
    click(&mut page, &registry, " Apply ");
    assert!(page.state.tune.confirming);
    epics_client::read_only::set(true);
    click(&mut page, &registry, " Apply shared settings ");
    assert!(page.state.tune.pending.is_none());
    assert!(page.state.tune.can_apply(&page.state.feed).is_err());
    assert_eq!(ioc.fetch_string(SPEC).unwrap().value, before);
}

#[test]
fn a_late_injection_pv_reaches_the_open_tune_pane_without_operator_input() {
    use bpm_registry::dring::injection::RESULT_PV;

    let ioc = Server::start_isolated().unwrap();
    let addr = SocketAddr::from(([127, 0, 0, 1], ioc.tcp_port()));
    let registry = Registry::spawn_for(addr);
    let mut page = DringDashboard::new(&registry);
    key(&mut page, &registry, KeyCode::Char('u'));
    assert!(page.state.feed.subscribed(RESULT_PV));
    wait_until(|| {
        page.tick(&registry);
        page.state
            .feed
            .log_lines()
            .any(|l| l.text == "Reopening missing injection monitor")
    });

    let mut publication: Value =
        serde_json::from_str(include_str!("fixtures/dring_injection_publication.json")).unwrap();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    for name in ["source_time_ms", "captured_at_ms", "published_at_ms"] {
        publication[name] = json!(stamp);
    }
    publication["injection"]["source_time_ms"] = json!(stamp);
    let id = format!("{stamp}-late-injection");
    publication["acquisition_id"] = json!(id);
    publication["injection"]["acquisition_id"] = json!(id);
    let wire = publication.to_string();
    ioc.create_pv_string(RESULT_PV, &wire, Default::default())
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        page.tick(&registry);
        if page.state.feed.text(RESULT_PV) == Some(wire.as_str()) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "late injection monitor: {:?}, counts {:?}, logs {:?}",
            page.state.feed.sample(RESULT_PV),
            page.state.feed.counts(),
            page.state
                .feed
                .log_lines()
                .map(|l| l.text.as_str())
                .collect::<Vec<_>>()
        );
        sleep(Duration::from_millis(10));
    }
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal.draw(|f| page.render(f, f.area())).unwrap();
    let buffer = terminal.backend().buffer();
    assert!((0..24).any(|y| {
        let row: String = (0..80).map(|x| buffer[(x, y)].symbol()).collect();
        row.contains("H ΔQ +0.00200")
    }));
}
