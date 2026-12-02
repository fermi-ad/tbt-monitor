use super::*;

#[test]
fn concurrent_revision_keeps_edits_and_requires_reload() {
    let mut feed = Feed::new();
    live(&mut feed);
    let mut t = editor_ready(&mut feed);
    t.editor.staged.as_mut().unwrap()["trajectory"]["window_turns"] = json!(1024);
    ingest(
        &mut feed,
        "SPEC",
        AcceptedSpec {
            revision: 8,
            spec: spec(),
        },
        101.0,
    );
    t.tick(&feed, 101.0, true);
    assert!(t.conflict());
    assert_eq!(
        t.editor.staged.as_ref().unwrap()["trajectory"]["window_turns"],
        1024
    );
    assert!(t.can_apply(&feed).unwrap_err().contains("conflict"));
    t.reload();
    assert!(!t.conflict());
    assert_eq!(t.editor.base_revision, Some(8));
}

#[test]
fn apply_requires_matching_receipt_and_matching_accepted_readback_in_either_order() {
    for receipt_first in [true, false] {
        let mut feed = Feed::new();
        live(&mut feed);
        let mut t = editor_ready(&mut feed);
        pending(&mut t);
        let changed = t.pending.as_ref().unwrap().request.spec.clone();
        let receipt = SpecReceipt {
            request_id: "request-1".into(),
            accepted: true,
            revision: 8,
            message: "accepted".into(),
        };
        let accepted = AcceptedSpec {
            revision: 8,
            spec: changed,
        };
        if receipt_first {
            ingest(&mut feed, "SPEC_STATUS", &receipt, 101.0);
        } else {
            ingest(&mut feed, "SPEC", &accepted, 101.0);
        }
        t.tick(&feed, 101.0, true);
        assert!(t.pending.is_some(), "one half is not confirmation");
        if receipt_first {
            ingest(&mut feed, "SPEC", &accepted, 102.0);
        } else {
            ingest(&mut feed, "SPEC_STATUS", &receipt, 102.0);
        }
        t.tick(&feed, 102.0, true);
        assert!(t.pending.is_none());
        assert!(t.message.as_ref().unwrap().contains("read back revision 8"));
        assert_eq!(t.editor.base_revision, Some(8));
    }
}

#[test]
fn another_clients_receipt_and_transport_ack_are_not_acceptance() {
    let mut feed = Feed::new();
    live(&mut feed);
    let mut t = editor_ready(&mut feed);
    pending(&mut t);
    ingest(
        &mut feed,
        "SPEC_STATUS",
        SpecReceipt {
            request_id: "other".into(),
            accepted: true,
            revision: 8,
            message: "accepted".into(),
        },
        101.0,
    );
    t.tick(&feed, 101.0, true);
    assert!(t.pending.is_some());
    t.tick(&feed, 111.0, true);
    assert!(t.pending.is_none());
    assert!(t.message.as_ref().unwrap().contains("UNCONFIRMED"));
}

#[test]
fn rejected_request_keeps_edits_and_reports_reason() {
    let mut feed = Feed::new();
    live(&mut feed);
    let mut t = editor_ready(&mut feed);
    pending(&mut t);
    ingest(
        &mut feed,
        "SPEC_STATUS",
        SpecReceipt {
            request_id: "request-1".into(),
            accepted: false,
            revision: 8,
            message: "revision conflict".into(),
        },
        101.0,
    );
    t.tick(&feed, 101.0, true);
    assert!(t.pending.is_none());
    assert_eq!(
        t.editor.staged.as_ref().unwrap()["trajectory"]["window_turns"],
        1024
    );
    assert!(t.message.as_ref().unwrap().contains("revision conflict"));
}

#[test]
fn pending_settings_finish_off_page_while_paused_in_either_order() {
    for receipt_first in [true, false] {
        let registry = Registry::spawn_for(([127, 0, 0, 1], 9).into());
        let mut d = DringDashboard::new(&registry);
        let s = &mut d.state;
        s.show_view(View::Tune, &registry);
        s.tune.open_settings();
        s.replan(&registry);
        live(&mut s.feed);
        settings(&mut s.feed);
        s.tune.tick(&s.feed, 100.2, true);
        pending(&mut s.tune);
        let p = s.tune.pending.as_mut().unwrap();
        let (ack, rx) = crossbeam_channel::bounded(1);
        p.ack = Some(rx);
        let accepted = AcceptedSpec {
            revision: 8,
            spec: p.request.spec.clone(),
        };
        let receipt = SpecReceipt {
            request_id: p.request.request_id.clone(),
            accepted: true,
            revision: 8,
            message: "accepted".into(),
        };
        s.ops.live.pause(100.2, None);
        s.tune.pause_capture();
        s.ops.fall.on = true;
        s.show_view(
            if receipt_first {
                View::Overview
            } else {
                View::Tbt
            },
            &registry,
        );
        assert!(!s.tune.editor.open);
        assert_eq!(s.feed.subscribed(&pv("RESULT")), !receipt_first);
        for leaf in transport::SETTINGS_LEAVES {
            assert!(s.feed.subscribed(&pv(leaf)));
        }
        ack.send(Ok(())).unwrap();
        if receipt_first {
            ingest(&mut s.feed, "SPEC_STATUS", &receipt, 101.0);
        } else {
            ingest(&mut s.feed, "SPEC", &accepted, 101.0);
            ingest(&mut s.feed, "RESULT", result(2), 101.0);
        }
        s.tick_at(&registry, 101.0);
        assert!(
            s.tune.pending.is_some(),
            "a PUT ack plus one monitor is insufficient"
        );
        if receipt_first {
            ingest(&mut s.feed, "SPEC", &accepted, 102.0);
        } else {
            ingest(&mut s.feed, "SPEC_STATUS", &receipt, 102.0);
        }
        s.tick_at(&registry, 102.0);
        assert!(s.tune.pending.is_none());
        assert!(s
            .tune
            .message
            .as_ref()
            .unwrap()
            .contains("read back revision 8"));
        assert!(s.ops.live.is_paused());
        assert!(!s.tune.browser.following);
        assert_eq!(s.tune.result_updates, 1);
        assert_eq!(s.tune.result.as_ref().unwrap().generation, 1);
        if !receipt_first {
            assert!(
                s.tune.browser.recent.lookup("spill-2").is_some(),
                "collection continues while the selected capture is paused"
            );
        }
        for leaf in transport::SETTINGS_LEAVES {
            assert!(!s.feed.subscribed(&pv(leaf)), "{leaf}");
        }
        assert_eq!(s.feed.subscribed(&pv("RESULT")), !receipt_first);
        s.show_view(View::Tune, &registry);
        s.tune.capture_live();
        assert!(
            s.ops.live.is_paused(),
            "TUNE Live leaves the operations pause alone"
        );
        live(&mut s.feed);
        s.tune.tick(&s.feed, 102.1, true);
        assert_eq!(s.tune.freshness(&s.feed, 102.1), "REANALYZING");
        let mut updated = result(3);
        updated.configuration_revision = accepted.revision;
        updated.effective_spec = accepted.spec;
        ingest(&mut s.feed, "RESULT", updated, 102.2);
        s.tune.tick(&s.feed, 102.2, true);
        assert_eq!(s.tune.freshness(&s.feed, 102.2), "LIVE");
    }
}
