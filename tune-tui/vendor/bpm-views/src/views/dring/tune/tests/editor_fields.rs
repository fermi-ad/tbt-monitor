use super::*;
use crate::views::dring::tune::editor::{Editor, TextEdit};

#[test]
fn every_expert_leaf_and_array_is_editable_and_staged() {
    let accepted = json!({"window":{"length":512},"expert":{"bpms":["HP101","HP102"],"enabled":true,"mode":"hann","threshold":null}});
    let mut e = Editor::default();
    e.load(7, &accepted);
    assert_eq!(e.rows().len(), 5);
    for i in 0..e.rows().len() {
        e.cursor = i;
        e.start_edit();
        assert!(e.accept_edit());
    }
    e.cursor = e
        .rows()
        .iter()
        .position(|f| f.path == "/expert/bpms")
        .unwrap();
    e.start_edit();
    e.editing.as_mut().unwrap().text = r#"["HP103"]"#.into();
    assert!(e.accept_edit());
    assert_eq!(
        e.staged.as_ref().unwrap()["expert"]["bpms"],
        json!(["HP103"])
    );
    assert_eq!(accepted["expert"]["bpms"], json!(["HP101", "HP102"]));
    assert_eq!(e.base_revision, Some(7));
    assert_eq!(e.changed_paths(&accepted), vec!["/expert/bpms"]);
}
#[test]
fn invalid_json_preserves_text_and_staged_value() {
    let mut e = Editor::default();
    e.load(1, &json!({"length":512}));
    e.start_edit();
    e.editing.as_mut().unwrap().text = "[".into();
    assert!(!e.accept_edit());
    assert!(e.editing.is_some());
    assert_eq!(e.staged.unwrap(), json!({"length":512}));
}
#[test]
fn text_navigation_can_change_the_middle_and_accept_paste() {
    let mut t = TextEdit {
        path: String::new(),
        text: "[1,2]".into(),
        cursor: 4,
    };
    t.key(&KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
    t.insert("30");
    assert_eq!(t.text, "[1,30]");
    t.key(&KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
    t.key(&KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE));
    assert_eq!(t.text, "1,30]");
}

#[test]
fn common_trace_controls_leave_the_selection_fit_window_independent() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    d.state.show_view(View::Tune, &r);
    d.state.now = 100.2;
    live(&mut d.state.feed);
    d.state.tune.tick(&d.state.feed, 100.2, true);
    let text = draw(&mut d, 80, 24);
    assert!(text.contains("Trace window 512"), "{text}");
    assert!(text.contains("Trace step 256"), "{text}");
    assert!(text.contains("Fit window 4096"), "{text}");
    d.apply(
        Action::Tune(TuneAction::EditPath("/trajectory/window_turns")),
        &r,
    );
    assert!(d.state.tune.editor.open && d.state.tune.editor.editing.is_none());
    settings(&mut d.state.feed);
    d.state.tune.tick(&d.state.feed, 100.2, true);
    let t = &mut d.state.tune;
    assert_eq!(
        t.editor.editing.as_ref().unwrap().path,
        "/trajectory/window_turns"
    );
    t.editor.editing.as_mut().unwrap().text = "1024".into();
    assert!(t.editor.accept_edit());
    assert_eq!(
        t.editor.staged.as_ref().unwrap()["selection"]["window_turns"],
        4096
    );
    t.action(
        TuneAction::EditPath("/selection/window_turns"),
        &r,
        &d.state.feed,
        100.2,
    );
    assert_eq!(
        t.editor.editing.as_ref().unwrap().path,
        "/selection/window_turns"
    );
    t.editor.editing.as_mut().unwrap().text = "2048".into();
    assert!(t.editor.accept_edit());
    assert_eq!(
        t.editor.staged.as_ref().unwrap()["trajectory"]["window_turns"],
        1024
    );
    assert_eq!(
        t.accepted.as_ref().unwrap().spec["selection"]["window_turns"],
        4096
    );
    assert!(t.pending.is_none());
}

#[test]
fn review_includes_removed_controls_and_object_replacements() {
    let original = json!({"floor": 2.0, "old/field": null, "a": {"b": 1}});
    let mut e = Editor::default();
    e.load(8, &original);
    e.staged = Some(json!({"floor": {}, "a": {"b": 1}, "new": [2]}));
    assert_eq!(
        e.changed_paths(&original),
        ["/floor", "/new", "/old~1field"]
    );
    assert!(e.rows().iter().any(|f| f.path == "/floor"));
}
