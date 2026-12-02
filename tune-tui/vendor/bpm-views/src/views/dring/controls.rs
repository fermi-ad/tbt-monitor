//! Everything the page writes, and the rules around it: the 14 scalar system
//! settings, a node's `GATE_MARKER_DELAY` (this node or all 30), the `GAIN`,
//! `DELAY` and closed-orbit arrays, and test mode.
//!
//! A write always goes staged edit, then a dialog naming every PV and value, then
//! a click. Enter and Space never send one. Each is confirmed by its readback.
//! The soft trigger has no staged value: its button opens the dialog, and every
//! node's `LAST_TRIGGER_TIME` moving confirms it.

use super::feed::Level;
use super::state::DringState;
use super::writes::{
    array_value, scalar_value, value_text, Confirm, Plan, MINUTES_WINDOW, SETTING_WINDOW,
};
use bpm_registry::dring::array_edit::{ArrayEdit, Element};
use bpm_registry::dring::settings_text::{node_setting_effect, setting_effect, write_plain};
use bpm_registry::dring::soft_trigger::{FireWatch, TRIGGER_SETTING, TRIGGER_WORD};
use bpm_registry::dring::status::{num_text, NodeStack};
use bpm_registry::dring::test_mode::{TestModeJudge, TestModeState, TestRequest};
use bpm_registry::dring::{node_pv, setting_pv, NODES, NODE_BPMS};
use pv_registry::{Handle, PvValue};

/// The system settings edited as arrays, not rows.
pub const ARRAY_SETTINGS: [&str; 2] = ["CLOSED_ORBIT_START_TURN", "CLOSED_ORBIT_SIZE"];

/// How long `GAIN` stays blocked after test mode waiting for a value newer than
/// its end. A monitor delivers the restored gains at once, so this only bounds
/// the wait for a restore that changed nothing.
const FRESH_GAIN_WAIT: f64 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrayField {
    Gain,
    Delay,
    ClosedStart,
    ClosedSize,
}

impl ArrayField {
    pub const ALL: [ArrayField; 4] = [
        ArrayField::Gain,
        ArrayField::Delay,
        ArrayField::ClosedStart,
        ArrayField::ClosedSize,
    ];

    pub fn name(self) -> &'static str {
        match self {
            ArrayField::Gain => "GAIN",
            ArrayField::Delay => "DELAY",
            ArrayField::ClosedStart => "CLOSED_ORBIT_START_TURN",
            ArrayField::ClosedSize => "CLOSED_ORBIT_SIZE",
        }
    }

    pub fn element(self) -> Element {
        match self {
            ArrayField::Gain => Element::F32,
            ArrayField::Delay => Element::I32,
            _ => Element::U32,
        }
    }

    pub fn per_node(self) -> bool {
        matches!(self, ArrayField::Gain | ArrayField::Delay)
    }

    pub fn pv(self, node: usize) -> String {
        if self.per_node() {
            node_pv(NODES[node], self.name())
        } else {
            setting_pv(self.name())
        }
    }

    /// Element `i`'s label: the BPM and plate it belongs to.
    pub fn label(self, node: usize, i: usize) -> String {
        if !self.per_node() {
            return String::new();
        }
        NODE_BPMS[node].get(i / 2).map_or(String::new(), |b| {
            format!("{b} {}", if i % 2 == 0 { "A" } else { "B" })
        })
    }

    pub fn effect(self) -> String {
        if self.per_node() {
            node_setting_effect(self.name())
        } else {
            setting_effect(self.name()).to_string()
        }
    }
}

/// The one staged scalar.
#[derive(Debug, Clone, PartialEq)]
pub enum Staged {
    System { name: &'static str, value: f64 },
    Gate { value: f64, node: usize },
}

/// What a text box is editing.
#[derive(Debug, Clone, PartialEq)]
pub enum InputTarget {
    Search,
    Minutes,
    Setting(&'static str),
    Gate,
    Element(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlotId {
    H,
    V,
    Pos,
    Int,
    Fft,
    TuneTrajectory,
    TuneSpectrum,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Input {
    pub target: InputTarget,
    pub text: String,
}

/// What the dialog's confirm button does.
#[derive(Debug, Clone)]
pub enum DialogAction {
    Scalar {
        label: String,
        noun: &'static str,
        plans: Vec<Plan>,
    },
    Array {
        label: String,
        plan: Plan,
        field: ArrayField,
        node: usize,
        readback: Vec<f64>,
    },
    Test {
        request: TestRequest,
        minutes: i64,
    },
    /// The soft trigger. The times it is judged against are read on the click.
    Trigger,
}

/// Modal: names every PV and value. Only a click on its confirm button sends.
#[derive(Debug, Clone)]
pub struct Dialog {
    pub title: String,
    pub plain: Vec<String>,
    pub rows: Vec<String>,
    pub confirm_label: String,
    pub action: DialogAction,
}

pub struct ControlsState {
    pub staged: Option<Staged>,
    pub gate_all: bool,
    pub field: ArrayField,
    pub array_node: usize,
    pub edit: ArrayEdit,
    pub message: Option<String>,
    pub array_message: Option<String>,
    pub dialog: Option<Dialog>,
    pub input: Option<Input>,
    /// `Some` while `TEST_MODE_MINUTES` is confirming; `TEST_MODE` goes next.
    pub after_minutes: Option<TestRequest>,
    /// The batch in flight is a start or extend, which a Stop may supersede.
    pub test_request_pending: bool,
    pub minutes_text: Option<String>,
    pub log_level: Level,
    /// When the last soft trigger was sent, and how many nodes it was watched on.
    pub trigger_sent: Option<(f64, usize)>,
}

impl ControlsState {
    pub fn new() -> Self {
        Self {
            staged: None,
            gate_all: false,
            field: ArrayField::Gain,
            array_node: 0,
            edit: ArrayEdit::new(Element::F32),
            message: None,
            array_message: None,
            dialog: None,
            input: None,
            after_minutes: None,
            test_request_pending: false,
            minutes_text: None,
            log_level: Level::Info,
            trigger_sent: None,
        }
    }

    /// A node array's indices mean nothing against another node's array.
    pub fn follow_node(&mut self, n: usize) {
        if n == self.array_node {
            return;
        }
        self.array_node = n;
        if self.field.per_node() && !self.edit.staged.is_empty() {
            self.array_message = Some(format!(
                "node change dropped {} staged value(s)",
                self.edit.staged.len()
            ));
            self.edit.clear();
        }
    }

    /// Another field drops the staging, with a notice.
    pub fn select_field(&mut self, f: ArrayField) {
        if f == self.field {
            return;
        }
        let n = self.edit.staged.len();
        self.field = f;
        self.edit = ArrayEdit::new(f.element());
        self.array_message = (n > 0).then(|| format!("field switch dropped {n} staged value(s)"));
    }
}

impl Default for ControlsState {
    fn default() -> Self {
        Self::new()
    }
}

/// `0x` hex or decimal, whole, in `lo..=hi`.
pub fn parse_whole(text: &str, lo: f64, hi: f64) -> Result<f64, String> {
    let t = text.trim();
    let v = match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        Some(h) => u64::from_str_radix(h, 16).map(|v| v as f64).map_err(|_| ()),
        None => t.parse::<f64>().map_err(|_| ()),
    };
    let bad = format!("whole numbers {} to {} only", lo as i64, hi as i64);
    match v {
        Ok(x) if x.is_finite() && x == x.round() && x >= lo && x <= hi => Ok(x),
        _ => Err(bad),
    }
}

/// Why nothing can be written now: test mode owns the gains, or the stack is
/// legacy, which serves every setting read-only.
pub fn write_block(s: &DringState, node: Option<usize>) -> Option<String> {
    if s.test_mode_on() {
        return Some("test mode owns the gains; stop it first".into());
    }
    let legacy = match node {
        Some(n) => s.node_stack(n) == NodeStack::Legacy,
        None => (0..NODES.len()).all(|n| s.node_stack(n) == NodeStack::Legacy),
    };
    legacy.then(|| "legacy: read-only".to_string())
}

/// Why `pv`'s readback cannot back a write.
pub fn readback_problem(s: &DringState, pv: &str) -> Option<String> {
    match s.feed.sample(pv) {
        Some(x) if x.connected() && x.seen.is_some() => None,
        Some(x) if x.seen.is_some() => Some("PV lost".into()),
        _ => Some("PV pending (no data)".into()),
    }
}

/// Stages a typed setting; a refusal becomes the status line.
pub fn stage_setting(s: &mut DringState, name: &'static str, text: &str) {
    if name == TRIGGER_SETTING {
        s.controls.message = Some(format!(
            "{name}: use the Soft trigger button; no other value does anything"
        ));
        return;
    }
    if let Some(why) = write_block(s, None).or_else(|| readback_problem(s, &setting_pv(name))) {
        s.controls.message = Some(format!("{name}: {why}"));
        return;
    }
    match parse_whole(text, 0.0, 4294967295.0) {
        Ok(value) => {
            s.controls.staged = Some(Staged::System { name, value });
            s.controls.message = None;
        }
        Err(e) => s.controls.message = Some(format!("{name}: {e}")),
    }
}

pub fn stage_gate(s: &mut DringState, text: &str) {
    let n = s.node;
    let pv = node_pv(NODES[n], "GATE_MARKER_DELAY");
    if let Some(why) = write_block(s, Some(n)).or_else(|| readback_problem(s, &pv)) {
        s.controls.message = Some(format!("GATE_MARKER_DELAY: {why}"));
        return;
    }
    match parse_whole(text, -2147483648.0, 2147483647.0) {
        Ok(value) => {
            s.controls.staged = Some(Staged::Gate { value, node: n });
            s.controls.message = None;
        }
        Err(e) => s.controls.message = Some(format!("GATE_MARKER_DELAY: {e}")),
    }
}

fn plan_row(p: &Plan) -> String {
    let pre = if p.name == p.pv {
        String::new()
    } else {
        format!("{} \u{b7} ", p.name)
    };
    format!("{pre}{} \u{2190} {}", p.pv, value_text(&p.value))
}

fn equals_plan(name: &str, pv: String, value: f64) -> Plan {
    Plan {
        name: name.to_string(),
        pv: pv.clone(),
        value: scalar_value(value),
        confirm: Confirm::Equals { pv, value },
        window: SETTING_WINDOW,
    }
}

/// Commit: opens the dialog for what is staged. A value staged for one node
/// never lands on the node selected since.
pub fn commit(s: &mut DringState) {
    let Some(staged) = s.controls.staged.clone() else {
        s.controls.message = Some("nothing staged".into());
        return;
    };
    if s.writes.busy() {
        s.controls.message = Some("put pending \u{2014} wait".into());
        return;
    }
    let (label, noun, plans, place): (String, &'static str, Vec<Plan>, Option<String>) =
        match staged {
            Staged::System { name, value } => {
                if let Some(why) = write_block(s, None) {
                    s.controls.message = Some(why);
                    return;
                }
                let label = format!("{name} = {}", num_text(value));
                let plan = equals_plan(name, setting_pv(name), value);
                (label, "setting", vec![plan], None)
            }
            Staged::Gate { value, node } => {
                if !s.controls.gate_all && node != s.node {
                    s.controls.staged = None;
                    s.controls.message = Some(
                        "selection changed since staging \u{2014} staged edit discarded".into(),
                    );
                    return;
                }
                if let Some(why) = write_block(s, Some(s.node)) {
                    s.controls.message = Some(why);
                    return;
                }
                let label = format!("GATE_MARKER_DELAY = {}", num_text(value));
                let names: Vec<&str> = if s.controls.gate_all {
                    NODES.to_vec()
                } else {
                    vec![NODES[s.node]]
                };
                let plans: Vec<Plan> = names
                    .iter()
                    .map(|n| equals_plan(n, node_pv(n, "GATE_MARKER_DELAY"), value))
                    .collect();
                let place = (names.len() == 1).then(|| names[0].to_string());
                (label, "node", plans, place)
            }
        };
    s.controls.dialog = Some(Dialog {
        title: format!("Write {}", label.split(" = ").next().unwrap_or("")),
        plain: write_plain(&label, plans.len(), place.as_deref()),
        rows: plans.iter().map(plan_row).collect(),
        confirm_label: "Write".into(),
        action: DialogAction::Scalar { label, noun, plans },
    });
}

/// The nodes a soft trigger is watched on: all but those on the legacy stack,
/// which take theirs from ACNET.
pub fn trigger_nodes(s: &DringState) -> Vec<usize> {
    (0..NODES.len())
        .filter(|&n| s.node_stack(n) != NodeStack::Legacy)
        .collect()
}

/// Why the soft trigger cannot be sent now.
pub fn trigger_block(s: &DringState) -> Option<String> {
    if let Some(why) = write_block(s, None) {
        return Some(why);
    }
    if s.writes.busy() || s.controls.after_minutes.is_some() {
        return Some("a write is pending".into());
    }
    readback_problem(s, &setting_pv(TRIGGER_SETTING))
}

/// The Soft trigger button: opens the dialog. Nothing is sent from here.
pub fn request_trigger(s: &mut DringState) {
    if let Some(why) = trigger_block(s) {
        s.controls.message = Some(format!("Soft trigger: {why}"));
        return;
    }
    let nodes = trigger_nodes(s);
    let left_out: Vec<&str> = (0..NODES.len())
        .filter(|n| !nodes.contains(n))
        .map(|n| NODES[n])
        .collect();
    let mut plain = vec![
        format!(
            "Fires the boards of all {} nodes once, at the same moment: each takes one \
             acquisition, with or without beam.",
            nodes.len()
        ),
        "No clock event goes with it, so orbit-builder runs no cycle: the DR:BPM:ORBIT \
         orbits stay as they are."
            .to_string(),
        format!(
            "Confirmed when every node's LAST_TRIGGER_TIME moves, within {SETTING_WINDOW:.0} s."
        ),
    ];
    if !left_out.is_empty() {
        plain.push(format!(
            "Left out, on the legacy stack: {}.",
            left_out.join(", ")
        ));
    }
    s.controls.message = None;
    s.controls.dialog = Some(Dialog {
        title: "Soft trigger: every board".into(),
        plain,
        rows: vec![format!(
            "{} \u{2190} {TRIGGER_WORD}",
            setting_pv(TRIGGER_SETTING)
        )],
        confirm_label: "Fire".into(),
        action: DialogAction::Trigger,
    });
}

/// Sends the soft trigger, with each node's trigger time as it is now.
fn send_trigger(s: &mut DringState, registry: &Handle) {
    if let Some(why) = trigger_block(s) {
        s.controls.message = Some(format!("Soft trigger: {why}: nothing was sent"));
        return;
    }
    let base: Vec<(usize, Option<f64>)> = trigger_nodes(s)
        .into_iter()
        .map(|n| (n, s.feed.scalar(&node_pv(NODES[n], "LAST_TRIGGER_TIME"))))
        .collect();
    let watched = base.len();
    let plan = Plan {
        name: "ring".into(),
        pv: setting_pv(TRIGGER_SETTING),
        value: PvValue::Long(TRIGGER_WORD as i32),
        confirm: Confirm::Fired(FireWatch::new(base)),
        window: SETTING_WINDOW,
    };
    let now = s.now;
    if s.writes.begin(
        registry,
        "soft trigger".into(),
        "trigger",
        vec![plan],
        &mut s.feed,
        now,
    ) {
        s.controls.trigger_sent = Some((now, watched));
    }
}

/// The arrays editor's readback for the field shown.
pub fn array_readback(s: &DringState) -> Option<&[f64]> {
    let c = &s.controls;
    s.feed.array(&c.field.pv(c.array_node))
}

/// Why the array cannot be written now.
pub fn array_block(s: &DringState) -> Option<String> {
    let c = &s.controls;
    let node = c.field.per_node().then_some(c.array_node);
    if let Some(why) = write_block(s, node) {
        return Some(why);
    }
    // Right after a stop the gains may still be the test pattern: an APPLY over
    // it would write the pattern back.
    if c.field == ArrayField::Gain {
        if let Some(ended) = s.test_ended_at {
            let arrived = s
                .feed
                .sample(&c.field.pv(c.array_node))
                .map_or(0.0, |x| x.arrived);
            if arrived < ended && s.now - ended < FRESH_GAIN_WAIT {
                return Some("waiting for fresh gains after test mode".into());
            }
        }
    }
    None
}

/// APPLY: opens the dialog listing every element that changes.
pub fn apply_array(s: &mut DringState) {
    let (field, node) = (s.controls.field, s.controls.array_node);
    if let Some(why) = array_block(s) {
        s.controls.array_message = Some(why);
        return;
    }
    if s.controls.edit.staged.is_empty() {
        s.controls.array_message = Some("nothing staged".into());
        return;
    }
    let Some(rb) = array_readback(s).map(<[f64]>::to_vec) else {
        s.controls.array_message = Some("no data".into());
        return;
    };
    if rb.is_empty() {
        s.controls.array_message = Some("unset: no length yet".into());
        return;
    }
    if s.writes.busy() {
        s.controls.array_message = Some("put pending \u{2014} wait".into());
        return;
    }
    let merged = s.controls.edit.merged(&rb);
    let mut plain = vec!["Writes the whole array; only these elements change:".to_string()];
    let mut n = 0;
    for &i in s.controls.edit.staged.keys() {
        if i < rb.len() {
            let l = field.label(node, i);
            let l = if l.is_empty() {
                String::new()
            } else {
                format!(" {l}")
            };
            plain.push(format!(
                "[{i}]{l}: {} \u{2192} {}",
                num_text(rb[i]),
                num_text(merged[i])
            ));
            n += 1;
        }
    }
    plain.push(format!("What it does: {}.", field.effect()));
    let name = if field.per_node() {
        NODES[node].to_string()
    } else {
        field.name().to_string()
    };
    let pv = field.pv(node);
    let plan = Plan {
        name,
        pv: pv.clone(),
        value: array_value(field.element(), &merged),
        confirm: Confirm::Array {
            pv,
            element: field.element(),
            written: merged,
        },
        window: SETTING_WINDOW,
    };
    let of = if field.per_node() {
        format!(" of {}", NODES[node])
    } else {
        String::new()
    };
    s.controls.dialog = Some(Dialog {
        title: format!("Write {}{of}", field.name()),
        plain,
        rows: vec![plan_row(&plan)],
        confirm_label: "Write".into(),
        action: DialogAction::Array {
            label: format!(
                "{} ({n} element{})",
                field.name(),
                if n == 1 { "" } else { "s" }
            ),
            plan,
            field,
            node,
            readback: rb,
        },
    });
}

/// Why `r` cannot be sent now. A Stop is an abort: only a write it cannot
/// supersede holds it back.
pub fn test_block(s: &DringState, r: TestRequest) -> Option<&'static str> {
    if !s.test_served() {
        return Some("test mode not available");
    }
    let busy = s.writes.busy() || s.controls.after_minutes.is_some();
    let held = if r == TestRequest::Stop {
        busy && !s.controls.test_request_pending
    } else {
        busy
    };
    if held {
        return Some("a write is pending");
    }
    match (r, s.test_mode()) {
        (TestRequest::Start, Some(TestModeState::Off)) => None,
        (TestRequest::Start, _) => Some("only while off"),
        (TestRequest::Extend, Some(TestModeState::On)) => None,
        (TestRequest::Extend, _) => Some("only while on"),
        (TestRequest::Stop, Some(TestModeState::On | TestModeState::Starting)) => None,
        (TestRequest::Stop, _) => Some("only while on or starting"),
    }
}

/// The minutes typed, 1-60, else what the controller holds, else 15.
pub fn minutes_wanted(s: &DringState) -> i64 {
    s.controls
        .minutes_text
        .as_deref()
        .and_then(|t| t.trim().parse::<i64>().ok())
        .filter(|m| (1..=60).contains(m))
        .or_else(|| s.test_minutes())
        .unwrap_or(15)
}

/// Opens the test-mode dialog for `r`.
pub fn request_test(s: &mut DringState, r: TestRequest) {
    if test_block(s, r).is_some() {
        return;
    }
    let minutes = minutes_wanted(s);
    let change = r != TestRequest::Stop && Some(minutes) != s.test_minutes();
    let mode_value = if r == TestRequest::Stop { 0 } else { 1 };
    let mut rows = Vec::new();
    if change {
        rows.push(format!(
            "test-mode minutes \u{b7} {} \u{2190} {minutes}",
            setting_pv("TEST_MODE_MINUTES")
        ));
    }
    rows.push(format!(
        "test mode \u{b7} {} \u{2190} {mode_value}",
        setting_pv("TEST_MODE")
    ));
    let (title, plain, label) = match r {
        TestRequest::Start => (
            "Start test mode",
            vec![
                "Every node's digitizer switches to its own test signal.".to_string(),
                "Every node's gains are replaced by a test pattern until test mode stops."
                    .to_string(),
                "Every BPM, node and orbit value on every display is synthetic meanwhile."
                    .to_string(),
                format!("It stops by itself after {minutes} min; Stop ends it sooner."),
                "The controller refuses if any node had a real acquisition in the last 10 minutes."
                    .to_string(),
            ],
            "Start",
        ),
        TestRequest::Extend => (
            "Extend test mode",
            vec![format!("Test mode continues until {minutes} min from now.")],
            "Extend",
        ),
        TestRequest::Stop => (
            "Stop test mode",
            vec![
                "Test mode stops; every node's gains are restored and each node takes one normal \
                 acquisition."
                    .to_string(),
            ],
            "Stop",
        ),
    };
    s.controls.dialog = Some(Dialog {
        title: title.into(),
        plain,
        rows,
        confirm_label: label.into(),
        action: DialogAction::Test {
            request: r,
            minutes,
        },
    });
}

/// The dialog's confirm button was clicked. The only way a write leaves the page.
pub fn confirm_dialog(s: &mut DringState, registry: &Handle) {
    let Some(d) = s.controls.dialog.take() else {
        return;
    };
    let now = s.now;
    match d.action {
        DialogAction::Scalar { label, noun, plans } => {
            if s.writes
                .begin(registry, label, noun, plans, &mut s.feed, now)
            {
                s.controls.staged = None;
            }
        }
        DialogAction::Array {
            label,
            plan,
            field,
            node,
            readback,
        } => {
            // The world may have moved while the dialog was up.
            if s.controls.field != field
                || s.controls.array_node != node
                || array_block(s).is_some()
            {
                s.controls.array_message = Some("the selection changed: nothing was sent".into());
                return;
            }
            if array_readback(s) != Some(readback.as_slice()) {
                s.controls.array_message =
                    Some("the array changed while the dialog was open: nothing was sent".into());
                return;
            }
            if s.writes
                .begin(registry, label, "array", vec![plan], &mut s.feed, now)
            {
                s.controls.edit.clear();
                s.controls.array_message = None;
            }
        }
        DialogAction::Test { request, minutes } => send_test(s, registry, request, minutes),
        DialogAction::Trigger => send_trigger(s, registry),
    }
}

/// Sends `r`: first the time box if it differs from the one the controller holds,
/// so a start never runs on the old one; then `TEST_MODE`.
fn send_test(s: &mut DringState, registry: &Handle, r: TestRequest, minutes: i64) {
    if test_block(s, r).is_some() {
        return;
    }
    if r != TestRequest::Stop && Some(minutes) != s.test_minutes() {
        let pv = setting_pv("TEST_MODE_MINUTES");
        let plan = Plan {
            name: "test-mode minutes".into(),
            pv: pv.clone(),
            value: PvValue::Long(minutes as i32),
            confirm: Confirm::Equals {
                pv,
                value: minutes as f64,
            },
            window: MINUTES_WINDOW,
        };
        let now = s.now;
        let label = format!("test-mode minutes = {minutes}");
        if s.writes
            .begin(registry, label, "setting", vec![plan], &mut s.feed, now)
        {
            s.controls.after_minutes = Some(r);
        }
        return;
    }
    send_mode(s, registry, r);
}

fn send_mode(s: &mut DringState, registry: &Handle, r: TestRequest) {
    let judge = TestModeJudge::new(
        r,
        s.now,
        s.test_status().map(str::to_string),
        s.test_expires(),
    );
    if r == TestRequest::Stop && s.writes.busy() {
        if !s.controls.test_request_pending {
            return;
        }
        s.writes.abandon("superseded by Stop");
    }
    let value = if r == TestRequest::Stop { 0 } else { 1 };
    let plan = Plan {
        name: "test mode".into(),
        pv: setting_pv("TEST_MODE"),
        value: PvValue::Long(value),
        confirm: Confirm::Judge(judge),
        window: r.window(),
    };
    let now = s.now;
    let label = format!("test mode: {}", r.name());
    if s.writes
        .begin(registry, label, "request", vec![plan], &mut s.feed, now)
    {
        s.controls.test_request_pending = r != TestRequest::Stop;
    }
}

/// Moves the two-step test-mode send on. Returns whether anything changed.
pub fn advance(s: &mut DringState, registry: &Handle) -> bool {
    if !s.writes.busy() {
        s.controls.test_request_pending = false;
    }
    let Some(r) = s.controls.after_minutes else {
        return false;
    };
    if s.writes.busy() {
        return false;
    }
    s.controls.after_minutes = None;
    if s.writes.latest().is_some_and(|b| b.all_ok()) {
        send_mode(s, registry, r);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use pv_registry::{PvStatus, Registry};

    fn connected(s: &mut DringState, pv: &str, v: PvValue) {
        let now = s.now;
        s.feed.ingest(pv, PvStatus::Connected, Some(v), now);
    }

    /// Every node answering on the new stack, test mode off.
    fn live() -> (DringState, Handle) {
        let mut s = DringState::new();
        s.now = 1000.0;
        for n in NODES {
            connected(&mut s, &node_pv(n, "PROCESSING_DONE"), PvValue::Long(1));
            connected(
                &mut s,
                &node_pv(n, "CONTROLLER_HEARTBEAT"),
                PvValue::Long(1),
            );
            connected(&mut s, &node_pv(n, "GATE_MARKER_DELAY"), PvValue::Long(7));
            connected(
                &mut s,
                &node_pv(n, "GAIN"),
                PvValue::DoubleArray(vec![1.0; 8]),
            );
        }
        connected(&mut s, &setting_pv("TEST_MODE"), PvValue::Long(0));
        connected(&mut s, &setting_pv("TEST_MODE_MINUTES"), PvValue::Long(15));
        connected(
            &mut s,
            &setting_pv("TEST_MODE_STATUS"),
            PvValue::String("off".into()),
        );
        connected(&mut s, &setting_pv("TEST_MODE_EXPIRES"), PvValue::Long(0));
        connected(&mut s, &setting_pv("DMA_SIZE"), PvValue::Long(100));
        connected(&mut s, &setting_pv("BPM_DIGITAL_STATUS"), PvValue::Long(16));
        for n in NODES {
            connected(
                &mut s,
                &node_pv(n, "LAST_TRIGGER_TIME"),
                PvValue::Double(1.0e18),
            );
        }
        (s, Registry::spawn())
    }

    /// Every node but `except` takes a new acquisition.
    fn fire(s: &mut DringState, except: &[&str], t: f64) {
        for n in NODES.iter().filter(|n| !except.contains(n)) {
            connected(s, &node_pv(n, "LAST_TRIGGER_TIME"), PvValue::Double(t));
        }
    }

    #[test]
    fn the_soft_trigger_names_its_pv_and_sends_only_from_the_dialog() {
        let (mut s, r) = live();
        request_trigger(&mut s);
        let d = s.controls.dialog.as_ref().expect("dialog");
        assert_eq!(d.confirm_label, "Fire");
        assert_eq!(d.rows, ["DR:BPM:BPM_DIGITAL_STATUS \u{2190} 16"]);
        assert!(
            d.plain.iter().any(|l| l.contains("all 30 nodes")),
            "{:?}",
            d.plain
        );
        assert!(s.writes.latest().is_none(), "only a click sends");
        confirm_dialog(&mut s, &r);
        assert_eq!(s.writes.latest().unwrap().label, "soft trigger");
        assert!(s.writes.busy());
    }

    #[test]
    fn the_trigger_is_confirmed_by_every_node_firing_not_by_the_echo() {
        let (mut s, r) = live();
        request_trigger(&mut s);
        confirm_dialog(&mut s, &r);
        connected(&mut s, &setting_pv("BPM_DIGITAL_STATUS"), PvValue::Long(16));
        s.writes.poll(&mut s.feed, 1001.0);
        assert!(s.writes.busy(), "the echo of 16 proves nothing");
        fire(&mut s, &[], 2.0e18);
        s.writes.poll(&mut s.feed, 1002.0);
        let b = s.writes.latest().unwrap();
        assert!(b.all_ok());
        assert!(
            b.summary().contains("fired 30 of 30 nodes"),
            "{}",
            b.summary()
        );
    }

    #[test]
    fn nodes_that_never_fire_are_named() {
        let (mut s, r) = live();
        request_trigger(&mut s);
        confirm_dialog(&mut s, &r);
        fire(&mut s, &["digit10", "digit41"], 2.0e18);
        s.writes.poll(&mut s.feed, 1005.0);
        assert!(s.writes.busy(), "still inside the window");
        s.writes.poll(&mut s.feed, 1000.0 + SETTING_WINDOW);
        let b = s.writes.latest().unwrap();
        assert!(b.done() && !b.all_ok());
        let t = b.summary();
        assert!(t.contains("fired 28 of 30 nodes"), "{t}");
        assert!(t.contains("digit10") && t.contains("digit41"), "{t}");
    }

    #[test]
    fn the_times_before_are_read_when_fire_is_clicked() {
        let (mut s, r) = live();
        request_trigger(&mut s);
        // A beam trigger while the dialog is up must not count as this one.
        fire(&mut s, &[], 2.0e18);
        confirm_dialog(&mut s, &r);
        s.writes.poll(&mut s.feed, 1001.0);
        assert!(s.writes.busy());
    }

    #[test]
    fn the_trigger_waits_for_test_mode_a_pending_write_and_its_pv() {
        let (mut s, r) = live();
        connected(&mut s, &setting_pv("TEST_MODE"), PvValue::Long(1));
        assert!(trigger_block(&s).unwrap().contains("test mode"));
        request_trigger(&mut s);
        assert!(s.controls.dialog.is_none());

        let (mut s, _r2) = live();
        stage_setting(&mut s, "DMA_SIZE", "200");
        commit(&mut s);
        confirm_dialog(&mut s, &r);
        assert_eq!(trigger_block(&s).as_deref(), Some("a write is pending"));

        let (mut s, _r3) = live();
        s.feed.ingest(
            &setting_pv("BPM_DIGITAL_STATUS"),
            PvStatus::Disconnected,
            None,
            1000.0,
        );
        assert_eq!(trigger_block(&s).as_deref(), Some("PV lost"));
    }

    #[test]
    fn bpm_digital_status_is_never_typed_as_a_number() {
        let (mut s, _r) = live();
        stage_setting(&mut s, "BPM_DIGITAL_STATUS", "16");
        assert!(s.controls.staged.is_none());
        assert!(
            s.controls
                .message
                .as_deref()
                .unwrap()
                .contains("Soft trigger"),
            "{:?}",
            s.controls.message
        );
    }

    #[test]
    fn a_legacy_node_is_left_out_and_the_dialog_says_so() {
        let (mut s, r) = live();
        s.now = 2000.0;
        s.feed.ingest(
            &node_pv("digit10", "PROCESSING_DONE"),
            PvStatus::Disconnected,
            None,
            2000.0,
        );
        assert_eq!(s.node_stack(0), NodeStack::Legacy);
        request_trigger(&mut s);
        let d = s.controls.dialog.as_ref().unwrap();
        assert!(
            d.plain.iter().any(|l| l.contains("29 nodes")),
            "{:?}",
            d.plain
        );
        assert!(
            d.plain.iter().any(|l| l.contains("digit10")),
            "{:?}",
            d.plain
        );
        confirm_dialog(&mut s, &r);
        fire(&mut s, &["digit10"], 2.0e18);
        s.writes.poll(&mut s.feed, 2001.0);
        assert!(s.writes.latest().unwrap().all_ok());
    }

    #[test]
    fn nothing_is_sent_by_staging_or_by_opening_a_dialog() {
        let (mut s, _r) = live();
        stage_setting(&mut s, "DMA_SIZE", "200");
        assert!(s.controls.staged.is_some());
        commit(&mut s);
        let d = s.controls.dialog.as_ref().expect("dialog");
        assert!(
            d.rows[0].contains("DR:BPM:DMA_SIZE \u{2190} 200"),
            "{:?}",
            d.rows
        );
        assert!(d.plain[1].contains("losing 1-2"));
        assert!(s.writes.latest().is_none(), "only a click sends");
    }

    #[test]
    fn confirm_sends_and_the_readback_ends_it() {
        let (mut s, r) = live();
        stage_setting(&mut s, "DMA_SIZE", "200");
        commit(&mut s);
        confirm_dialog(&mut s, &r);
        assert!(s.writes.busy());
        assert!(s.controls.staged.is_none());
        connected(&mut s, &setting_pv("DMA_SIZE"), PvValue::Long(200));
        s.writes.poll(&mut s.feed, 1001.0);
        assert!(s.writes.latest().unwrap().all_ok());
    }

    #[test]
    fn test_mode_owns_every_write() {
        let (mut s, _r) = live();
        connected(&mut s, &setting_pv("TEST_MODE"), PvValue::Long(1));
        stage_setting(&mut s, "DMA_SIZE", "200");
        assert!(s.controls.staged.is_none());
        assert!(s
            .controls
            .message
            .as_deref()
            .unwrap()
            .contains("test mode owns the gains"));
        assert!(array_block(&s).unwrap().contains("test mode owns"));
    }

    #[test]
    fn the_legacy_stack_is_read_only() {
        let (mut s, _r) = live();
        s.now = 2000.0;
        s.feed.ingest(
            &node_pv("digit10", "PROCESSING_DONE"),
            PvStatus::Disconnected,
            None,
            2000.0,
        );
        s.feed.ingest(
            &node_pv("digit10", "CONTROLLER_HEARTBEAT"),
            PvStatus::Connected,
            Some(PvValue::Long(2)),
            2000.0,
        );
        assert_eq!(s.node_stack(0), NodeStack::Legacy);
        assert_eq!(
            write_block(&s, Some(0)).as_deref(),
            Some("legacy: read-only")
        );
        assert_eq!(write_block(&s, None), None, "the others are still ours");
    }

    #[test]
    fn a_gate_staged_for_one_node_never_lands_on_another() {
        let (mut s, _r) = live();
        s.select_node(0);
        stage_gate(&mut s, "9");
        s.select_node(1);
        commit(&mut s);
        assert!(s.controls.dialog.is_none());
        assert!(s.controls.staged.is_none());
        assert!(s.controls.message.as_deref().unwrap().contains("discarded"));
    }

    #[test]
    fn all_30_names_all_30_nodes() {
        let (mut s, _r) = live();
        s.controls.gate_all = true;
        stage_gate(&mut s, "9");
        commit(&mut s);
        let d = s.controls.dialog.as_ref().unwrap();
        assert_eq!(d.rows.len(), 30);
        assert_eq!(d.plain[0], "Sets GATE_MARKER_DELAY = 9 on 30 nodes.");
    }

    #[test]
    fn values_are_checked_before_staging() {
        assert_eq!(parse_whole("0x10", 0.0, 4294967295.0), Ok(16.0));
        assert_eq!(
            parse_whole("4294967295", 0.0, 4294967295.0),
            Ok(4294967295.0)
        );
        assert!(parse_whole("1.5", 0.0, 10.0).is_err());
        assert!(parse_whole("-1", 0.0, 10.0).is_err());
        assert!(parse_whole("abc", 0.0, 10.0).is_err());
        assert!(parse_whole("inf", 0.0, 1e30).is_err());
    }

    #[test]
    fn apply_rechecks_the_readback_after_its_dialog() {
        let (mut s, r) = live();
        s.controls.edit.stage(0, "2");
        apply_array(&mut s);
        let d = s.controls.dialog.as_ref().unwrap();
        assert!(
            d.plain
                .iter()
                .any(|l| l.contains("[0] HP101 A: 1 \u{2192} 2")),
            "{:?}",
            d.plain
        );
        connected(
            &mut s,
            &node_pv("digit10", "GAIN"),
            PvValue::DoubleArray(vec![5.0; 8]),
        );
        confirm_dialog(&mut s, &r);
        assert!(s.writes.latest().is_none());
        assert!(s
            .controls
            .array_message
            .as_deref()
            .unwrap()
            .contains("nothing was sent"));
    }

    #[test]
    fn apply_rechecks_the_selection_after_its_dialog() {
        let (mut s, r) = live();
        s.controls.edit.stage(0, "2");
        apply_array(&mut s);
        s.select_node(1);
        confirm_dialog(&mut s, &r);
        assert!(s.writes.latest().is_none());
        assert!(s
            .controls
            .array_message
            .as_deref()
            .unwrap()
            .contains("selection changed"));
    }

    #[test]
    fn a_node_change_drops_a_node_arrays_staging() {
        let (mut s, _r) = live();
        s.controls.edit.stage(0, "2");
        s.select_node(1);
        assert!(s.controls.edit.staged.is_empty());
        assert!(s
            .controls
            .array_message
            .as_deref()
            .unwrap()
            .contains("dropped 1"));
    }

    #[test]
    fn gain_waits_for_a_fresh_value_after_test_mode() {
        let (mut s, _r) = live();
        s.test_ended_at = Some(1005.0);
        s.now = 1006.0;
        assert_eq!(
            array_block(&s).as_deref(),
            Some("waiting for fresh gains after test mode")
        );
        connected(
            &mut s,
            &node_pv("digit10", "GAIN"),
            PvValue::DoubleArray(vec![2.0; 8]),
        );
        assert_eq!(array_block(&s), None);
    }

    #[test]
    fn test_requests_follow_the_state() {
        let (mut s, _r) = live();
        assert_eq!(test_block(&s, TestRequest::Start), None);
        assert_eq!(test_block(&s, TestRequest::Extend), Some("only while on"));
        assert_eq!(
            test_block(&s, TestRequest::Stop),
            Some("only while on or starting")
        );
        connected(&mut s, &setting_pv("TEST_MODE"), PvValue::Long(1));
        assert_eq!(test_block(&s, TestRequest::Start), Some("only while off"));
        assert_eq!(test_block(&s, TestRequest::Extend), None);
        assert_eq!(test_block(&s, TestRequest::Stop), None);
    }

    #[test]
    fn minutes_go_first_and_test_mode_only_after_their_readback() {
        let (mut s, r) = live();
        s.controls.minutes_text = Some("30".into());
        request_test(&mut s, TestRequest::Start);
        let d = s.controls.dialog.as_ref().unwrap();
        assert_eq!(d.rows.len(), 2);
        assert!(d.rows[0].contains("TEST_MODE_MINUTES \u{2190} 30"));
        confirm_dialog(&mut s, &r);
        assert!(s.writes.latest().unwrap().label.contains("minutes"));
        advance(&mut s, &r);
        assert!(
            s.writes.latest().unwrap().label.contains("minutes"),
            "not yet"
        );
        connected(&mut s, &setting_pv("TEST_MODE_MINUTES"), PvValue::Long(30));
        s.writes.poll(&mut s.feed, 1001.0);
        advance(&mut s, &r);
        assert_eq!(s.writes.latest().unwrap().label, "test mode: start");
    }

    #[test]
    fn a_failed_time_box_never_starts_test_mode() {
        let (mut s, r) = live();
        s.controls.minutes_text = Some("30".into());
        request_test(&mut s, TestRequest::Start);
        confirm_dialog(&mut s, &r);
        s.writes.poll(&mut s.feed, 1100.0);
        advance(&mut s, &r);
        assert!(s.writes.latest().unwrap().label.contains("minutes"));
        assert!(s.controls.after_minutes.is_none());
    }

    #[test]
    fn stop_supersedes_this_pages_own_start() {
        let (mut s, r) = live();
        request_test(&mut s, TestRequest::Start);
        confirm_dialog(&mut s, &r);
        assert_eq!(
            test_block(&s, TestRequest::Start),
            Some("a write is pending")
        );
        connected(&mut s, &setting_pv("TEST_MODE"), PvValue::Long(2));
        s.writes.poll(&mut s.feed, 1001.0);
        assert!(s.writes.busy());
        assert_eq!(test_block(&s, TestRequest::Stop), None);
        request_test(&mut s, TestRequest::Stop);
        confirm_dialog(&mut s, &r);
        assert_eq!(s.writes.latest().unwrap().label, "test mode: stop");
    }

    #[test]
    fn stop_does_not_supersede_a_settings_write() {
        let (mut s, r) = live();
        stage_setting(&mut s, "DMA_SIZE", "200");
        commit(&mut s);
        confirm_dialog(&mut s, &r);
        connected(&mut s, &setting_pv("TEST_MODE"), PvValue::Long(1));
        assert_eq!(
            test_block(&s, TestRequest::Stop),
            Some("a write is pending")
        );
    }

    #[test]
    fn a_refused_start_is_reported_in_the_batch() {
        let (mut s, r) = live();
        request_test(&mut s, TestRequest::Start);
        confirm_dialog(&mut s, &r);
        connected(
            &mut s,
            &setting_pv("TEST_MODE_STATUS"),
            PvValue::String("refused: real acquisition on digit10".into()),
        );
        s.writes.poll(&mut s.feed, 1001.0);
        let b = s.writes.latest().unwrap();
        assert!(b.done() && !b.all_ok());
        assert!(
            b.summary().contains("refused: real acquisition"),
            "{}",
            b.summary()
        );
    }
}
