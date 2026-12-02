use super::*;

#[test]
fn canonical_defaults_keep_the_small_score_floor_exact_through_editor_and_request() {
    let source = include_str!("../../../../../tests/fixtures/dring_tune_default_spec.json");
    let defaults: Value = serde_json::from_str(source).unwrap();
    let exact = 1e-24_f64.to_bits();
    let floor = |v: &Value| {
        v.pointer("/search/score/log_power_floor")
            .unwrap()
            .as_f64()
            .unwrap()
            .to_bits()
    };
    assert_eq!(
        floor(&defaults),
        exact,
        "loading canonical defaults must not change 1e-24"
    );
    let accepted = AcceptedSpec {
        revision: 7,
        spec: defaults.clone(),
    };
    let accepted_wire = serde_json::to_string(&accepted).unwrap();
    let readback: AcceptedSpec = serde_json::from_str(&accepted_wire).unwrap();
    let mut editor = editor::Editor::default();
    editor.load(readback.revision, &readback.spec);
    assert_eq!(editor.staged.as_ref(), Some(&defaults));
    // Changing an unrelated control must not silently override any default.
    editor.cursor = editor
        .rows()
        .iter()
        .position(|f| f.path == "/planes/H/n")
        .unwrap();
    editor.start_edit();
    editor.editing.as_mut().unwrap().text = "6".into();
    assert!(editor.accept_edit());
    assert_eq!(editor.changed_paths(&defaults), vec!["/planes/H/n"]);
    let request = SpecRequest {
        request_id: "precision-check".into(),
        expected_revision: 7,
        spec: editor.staged.clone().unwrap(),
    };
    let request_wire = serde_json::to_string(&request).unwrap();
    let decoded: SpecRequest = serde_json::from_str(&request_wire).unwrap();
    assert_eq!(floor(&decoded.spec), exact);
    assert_eq!(decoded.spec["search"], defaults["search"]);
    editor.load(7, &defaults);
    assert!(
        editor.changed_paths(&defaults).is_empty(),
        "Reset Defaults must not manufacture overrides"
    );
}

#[test]
fn canonical_defaults_preserve_float_control_types_for_exact_readback() {
    let defaults: Value = serde_json::from_str(include_str!(
        "../../../../../tests/fixtures/dring_tune_default_spec.json"
    ))
    .unwrap();
    let mut editor = editor::Editor::default();
    editor.load(7, &defaults);
    editor.cursor = editor
        .rows()
        .iter()
        .position(|f| f.path == "/quality/min_peak_confidence")
        .unwrap();
    editor.start_edit();
    editor.editing.as_mut().unwrap().text = "2".into();
    assert!(editor.accept_edit());
    assert!(
        editor.changed_paths(&defaults).is_empty(),
        "2 entered for an existing 2.0 control is unchanged"
    );
    editor.cursor = editor
        .rows()
        .iter()
        .position(|f| f.path == "/search/score/local_peak_weights")
        .unwrap();
    editor.start_edit();
    editor.editing.as_mut().unwrap().text = "[1,0]".into();
    assert!(editor.accept_edit());
    let values = editor
        .staged
        .as_ref()
        .unwrap()
        .pointer("/search/score/local_peak_weights")
        .unwrap()
        .as_array()
        .unwrap();
    assert!(values.iter().all(Value::is_f64));
    assert_eq!(values, &vec![json!(1.0), json!(0.0)]);
    let request = SpecRequest {
        request_id: "float-type-check".into(),
        expected_revision: 7,
        spec: editor.staged.clone().unwrap(),
    };
    let decoded: SpecRequest =
        serde_json::from_str(&serde_json::to_string(&request).unwrap()).unwrap();
    assert_eq!(
        decoded.spec, request.spec,
        "canonical floating-point readback matches the exact request"
    );
}

#[test]
fn canonical_best_n_can_stage_static_members_and_a_nullable_float_for_one_plane() {
    let defaults: Value = serde_json::from_str(include_str!(
        "../../../../../tests/fixtures/dring_tune_default_spec.json"
    ))
    .unwrap();
    let mut e = editor::Editor::default();
    e.load(7, &defaults);
    for (path, typed) in [
        ("/planes/H/mode", r#""static""#),
        ("/planes/H/members", r#"["HP101","HP103"]"#),
        ("/quality/beam_threshold_override", "2"),
    ] {
        e.requested_path = Some(path);
        e.focus_requested(true);
        e.editing.as_mut().unwrap().text = typed.into();
        assert!(e.accept_edit());
    }
    let staged = e.staged.as_ref().unwrap();
    assert_eq!(staged["planes"]["H"]["mode"], "static");
    assert_eq!(staged["planes"]["H"]["members"], json!(["HP101", "HP103"]));
    assert_eq!(staged["planes"]["V"], defaults["planes"]["V"]);
    assert_eq!(staged["quality"]["beam_threshold_override"], json!(2.0));
    assert_eq!(e.changed_paths(&defaults).len(), 3);
}
