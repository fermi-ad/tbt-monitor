//! The right-hand panels, one at a time: Settings, Test mode, Log. Each builds
//! lines that scroll; the put outcome stays on the bottom row.

use super::controls::{array_block, test_block, trigger_block, ArrayField, Staged, ARRAY_SETTINGS};
use super::feed::Level;
use super::state::{DringState, Panel};
use super::ui::{button, draw_line, fg, line, link, put, sp, wrapped, Ln};
use super::{Action, Ui};
use crate::theme;
use bpm_registry::dring::settings_text::{node_setting_effect, setting_effect};
use bpm_registry::dring::soft_trigger::TRIGGER_SETTING;
use bpm_registry::dring::status::{fmt_age, fmt_clock_utc, num_text};
use bpm_registry::dring::test_mode::{test_stages, TestRequest};
use bpm_registry::dring::{node_pv, setting_pv, test_pv, NODES, SETTINGS};
use ratatui::layout::Rect;
use ratatui::widgets::{Block, Borders};
use ratatui::Frame;

pub fn render(s: &mut DringState, ui: &mut Ui, frame: &mut Frame, area: Rect, panel: Panel) {
    let title = match panel {
        Panel::Settings => " Settings ",
        Panel::Test => " Test mode ",
        Panel::Log => " Log ",
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(fg(theme::DIM))
        .title(ratatui::text::Span::styled(title, fg(theme::FG)))
        .style(ratatui::style::Style::default().bg(theme::BG));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    ui.panel = area;
    if inner.width < 16 || inner.height < 3 {
        return;
    }
    let lines = match panel {
        Panel::Settings => settings_lines(s, inner.width),
        Panel::Test => test_lines(s, inner.width),
        Panel::Log => log_lines(s),
    };
    let foot = s.writes.latest().map(|b| b.summary());
    let foot_lines = foot.as_deref().map_or(Vec::new(), |t| {
        let c = match s.writes.latest() {
            Some(b) if !b.done() => theme::WARN,
            Some(b) if b.all_ok() => theme::OK,
            _ => theme::ALERT,
        };
        wrapped(t, inner.width, c)
    });
    let foot_h = (foot_lines.len() as u16).min(inner.height / 3);
    let body_h = inner.height - foot_h;
    let max_scroll = lines.len().saturating_sub(usize::from(body_h));
    ui.panel_scroll = ui.panel_scroll.min(max_scroll);
    for (k, ln) in lines
        .iter()
        .skip(ui.panel_scroll)
        .take(usize::from(body_h))
        .enumerate()
    {
        draw_line(
            frame,
            &mut ui.hits,
            inner.x,
            inner.y + k as u16,
            inner.width,
            ln,
        );
    }
    if max_scroll > 0 {
        let t = format!(" {}/{} ", ui.panel_scroll, max_scroll);
        let x = area.x + area.width.saturating_sub(t.len() as u16 + 1);
        put(frame, x, area.y, t.len() as u16, &t, fg(theme::DIM));
    }
    for (k, ln) in foot_lines.iter().take(usize::from(foot_h)).enumerate() {
        draw_line(
            frame,
            &mut ui.hits,
            inner.x,
            inner.y + body_h + k as u16,
            inner.width,
            ln,
        );
    }
}

fn readback_text(s: &DringState, name: &str, unit: &str) -> String {
    let unit = if unit.is_empty() {
        String::new()
    } else {
        format!(" {unit}")
    };
    match s.feed.scalar(&setting_pv(name)) {
        Some(v) => format!("{}{unit}", num_text(v)),
        None => match s.feed.sample(&setting_pv(name)) {
            Some(x) if x.seen.is_some() => "lost".to_string(),
            _ => "pending".to_string(),
        },
    }
}

fn settings_lines(s: &DringState, w: u16) -> Vec<Ln> {
    let mut out: Vec<Ln> = wrapped(
        "Stage a value, then Commit: a dialog names every PV and value before anything is sent, \
         and the readback confirms it within 10 s.",
        w,
        theme::DIM,
    );
    let c = &s.controls;
    let busy = s.writes.busy();
    let staged_any = c.staged.is_some();
    out.push(vec![
        button("Commit", staged_any && !busy, Action::Commit),
        sp(" ", theme::DIM),
        button("Discard", staged_any, Action::Discard),
        sp(if busy { "  put pending" } else { "" }, theme::WARN),
    ]);
    if let Some(m) = &c.message {
        out.extend(wrapped(m, w, theme::WARN));
    }
    out.extend(trigger_box(s, w));
    out.push(line("SYSTEM", theme::ACCENT));
    for st in SETTINGS
        .iter()
        .filter(|x| !ARRAY_SETTINGS.contains(&x.name) && x.name != TRIGGER_SETTING)
    {
        let mut ln = vec![link(
            format!("{:<28}", st.name),
            theme::FG,
            Action::EditSetting(st.name),
        )];
        ln.push(link(
            readback_text(s, st.name, st.unit),
            theme::ACCENT,
            Action::EditSetting(st.name),
        ));
        let staged = match c.staged {
            Some(Staged::System { name, value }) if name == st.name => Some(value),
            _ => None,
        };
        if let Some(v) = staged {
            ln.push(sp(format!("  \u{2192} {}", num_text(v)), theme::WARN));
        }
        out.push(ln);
        if staged.is_some() {
            let doc = format!(
                "{} (uint32{}): {}",
                setting_pv(st.name),
                if st.unit.is_empty() {
                    String::new()
                } else {
                    format!(", {}", st.unit)
                },
                setting_effect(st.name)
            );
            out.extend(wrapped(&doc, w, theme::DIM));
        }
    }
    out.push(line(format!("NODE {}", NODES[s.node]), theme::ACCENT));
    let pv = node_pv(NODES[s.node], "GATE_MARKER_DELAY");
    let gate = s
        .feed
        .int(&pv)
        .map_or("pending".to_string(), |v| v.to_string());
    let mut ln = vec![
        link(
            format!("{:<28}", "GATE_MARKER_DELAY"),
            theme::FG,
            Action::EditGate,
        ),
        link(gate, theme::ACCENT, Action::EditGate),
    ];
    if let Some(Staged::Gate { value, .. }) = c.staged {
        ln.push(sp(format!("  \u{2192} {}", num_text(value)), theme::WARN));
    }
    out.push(ln);
    let scope = |text: &str, on: bool, all: bool| {
        let mut b = button(text, true, Action::GateScope(all));
        if on {
            b.style = ratatui::style::Style::default()
                .fg(theme::INK)
                .bg(theme::ACCENT);
        }
        b
    };
    out.push(vec![
        sp("scope ", theme::DIM),
        scope("this node", !c.gate_all, false),
        sp(" ", theme::DIM),
        scope("all 30 nodes", c.gate_all, true),
    ]);
    out.extend(wrapped(
        &node_setting_effect("GATE_MARKER_DELAY"),
        w,
        theme::DIM,
    ));
    out.push(line("ARRAYS", theme::ACCENT));
    let mut fields: Ln = Vec::new();
    for f in ArrayField::ALL {
        let mut b = button(short_field(f), true, Action::Field(f));
        if f == c.field {
            b.style = ratatui::style::Style::default()
                .fg(theme::INK)
                .bg(theme::ACCENT);
        }
        fields.push(b);
        fields.push(sp(" ", theme::DIM));
    }
    out.push(fields);
    array_lines(s, w, &mut out);
    out
}

/// The soft trigger in a box of its own: one button, no number to remember.
fn trigger_box(s: &DringState, w: u16) -> Vec<Ln> {
    let inner = w.saturating_sub(4);
    let block = trigger_block(s);
    let mut rows: Vec<Ln> = vec![vec![button(
        "Trigger all boards",
        block.is_none(),
        Action::Trigger,
    )]];
    if let Some(why) = &block {
        rows.extend(wrapped(why, inner, theme::DIM));
    }
    if let Some((at, watched)) = s.controls.trigger_sent {
        let clock = fmt_clock_utc(at);
        let (text, color) = match s.writes.latest().filter(|b| b.noun == "trigger") {
            Some(b) if !b.done() => (
                format!("sent {clock} UTC \u{b7} waiting for {watched} nodes"),
                theme::WARN,
            ),
            Some(b) => (
                format!(
                    "{clock} UTC \u{b7} {}",
                    b.detail()
                        .unwrap_or(if b.all_ok() { "fired" } else { "failed" })
                ),
                if b.all_ok() { theme::OK } else { theme::ALERT },
            ),
            None => (
                format!("last sent {clock} UTC; the Log has its outcome"),
                theme::DIM,
            ),
        };
        rows.extend(wrapped(&text, inner, color));
    }
    rows.extend(wrapped(
        "Fires every board in the ring once, as D:BPMSTAT = 16 does. A dialog asks first.",
        inner,
        theme::DIM,
    ));
    boxed("Soft trigger", rows, w)
}

/// `rows` inside a box `w` wide. Each row must fit `w - 4`.
fn boxed(title: &str, rows: Vec<Ln>, w: u16) -> Vec<Ln> {
    let w = usize::from(w);
    if w < 8 {
        return rows;
    }
    let edge = theme::DIM;
    let fill = w.saturating_sub(title.chars().count() + 4);
    let mut out = vec![vec![
        sp("\u{250c} ", edge),
        sp(title, theme::ACCENT),
        sp(format!(" {}\u{2510}", "\u{2500}".repeat(fill)), edge),
    ]];
    for mut r in rows {
        let used: usize = r.iter().map(|x| x.text.chars().count()).sum();
        let mut ln = vec![sp("\u{2502} ", edge)];
        ln.append(&mut r);
        ln.push(sp(" ".repeat((w - 4).saturating_sub(used)), edge));
        ln.push(sp(" \u{2502}", edge));
        out.push(ln);
    }
    out.push(line(
        format!("\u{2514}{}\u{2518}", "\u{2500}".repeat(w - 2)),
        edge,
    ));
    out
}

fn short_field(f: ArrayField) -> &'static str {
    match f {
        ArrayField::Gain => "GAIN",
        ArrayField::Delay => "DELAY",
        ArrayField::ClosedStart => "CLOSED START",
        ArrayField::ClosedSize => "CLOSED SIZE",
    }
}

fn array_lines(s: &DringState, w: u16, out: &mut Vec<Ln>) {
    let c = &s.controls;
    let f = c.field;
    let node = c.array_node;
    let of = if f.per_node() {
        format!("{} of {}", f.name(), NODES[node])
    } else {
        f.name().to_string()
    };
    out.push(line(of, theme::FG));
    let block = array_block(s);
    if let Some(why) = &block {
        out.extend(wrapped(why, w, theme::WARN));
    }
    if let Some(m) = &c.array_message {
        out.extend(wrapped(m, w, theme::WARN));
    }
    let pv = f.pv(node);
    match s.feed.array(&pv) {
        None => out.push(line(
            s.feed
                .sample(&pv)
                .filter(|x| x.seen.is_some())
                .map_or("no data", |_| "lost"),
            theme::DIM,
        )),
        Some([]) => out.push(line("unset: no length yet", theme::DIM)),
        Some(a) => {
            for (i, v) in a.iter().enumerate().take(256) {
                let label = f.label(node, i);
                let mut ln = vec![link(
                    format!("[{i:>2}] {label:<9} {:>12}", num_text(*v)),
                    theme::FG,
                    Action::EditElement(i),
                )];
                if let Some(n) = c.edit.staged.get(&i) {
                    ln.push(sp(format!(" \u{2192} {}", num_text(*n)), theme::WARN));
                }
                out.push(ln);
            }
        }
    }
    let staged = !c.edit.staged.is_empty();
    out.push(vec![
        button(
            "APPLY",
            staged && block.is_none() && !s.writes.busy(),
            Action::Apply,
        ),
        sp(" ", theme::DIM),
        button("REVERT", staged, Action::Revert),
    ]);
    out.extend(wrapped(
        &format!("What it does: {}.", f.effect()),
        w,
        theme::DIM,
    ));
}

fn test_lines(s: &DringState, w: u16) -> Vec<Ln> {
    let mut out = wrapped(
        "Checks the whole data path without beam, on the digitizers' own test signal: every \
         node, the IOC, the orbits and the ACNET keys.",
        w,
        theme::DIM,
    );
    if !s.test_served() {
        out.extend(wrapped(
            "Test mode not available: its PVs are not served (the legacy IOC config).",
            w,
            theme::WARN,
        ));
        return out;
    }
    let state = s.test_mode().map_or("unknown", |m| m.name());
    let c = if s.test_mode_on() {
        theme::WARN
    } else {
        theme::FG
    };
    out.push(vec![sp("STATE ", theme::DIM), sp(state, c)]);
    if let Some(st) = s.test_status().filter(|t| !t.is_empty()) {
        out.extend(wrapped(st, w, theme::FG));
    }
    let minutes = s
        .controls
        .minutes_text
        .clone()
        .unwrap_or_else(|| super::controls::minutes_wanted(s).to_string());
    out.push(vec![
        sp("minutes ", theme::DIM),
        link(
            format!("[{minutes:>3}]"),
            theme::ACCENT,
            Action::EditMinutes,
        ),
        sp(
            format!(
                "  accepted: {} min (1-60)",
                s.test_minutes()
                    .map_or("\u{2014}".to_string(), |m| m.to_string())
            ),
            theme::DIM,
        ),
    ]);
    let mut buttons: Ln = Vec::new();
    let mut why = Vec::new();
    for r in [TestRequest::Start, TestRequest::Extend, TestRequest::Stop] {
        let block = test_block(s, r);
        let label = match r {
            TestRequest::Start => "Start",
            TestRequest::Extend => "Extend",
            TestRequest::Stop => "Stop",
        };
        buttons.push(button(label, block.is_none(), Action::Test(r)));
        buttons.push(sp(" ", theme::DIM));
        if let Some(b) = block {
            why.push(format!("{label}: {b}"));
        }
    }
    out.push(buttons);
    if !why.is_empty() {
        out.extend(wrapped(&why.join(" \u{b7} "), w, theme::DIM));
    }
    let (text, color) = match s.test_result().unwrap_or(0) {
        1 => ("pass", theme::OK),
        2 => ("FAIL", theme::ALERT),
        _ => ("not run", theme::DIM),
    };
    let mut res = vec![sp("RESULTS ", theme::ACCENT), sp(text, color)];
    if let Some(t) = s.feed.scalar(&test_pv("TIME")).filter(|t| *t > 0.0) {
        res.push(sp(
            format!("  cycle {} ago", fmt_age((s.now - t / 1e9).max(0.0))),
            theme::DIM,
        ));
    }
    out.push(res);
    if s.test_has_verdict() {
        let stages = test_stages(
            s.feed.text(&test_pv("STAGES")),
            s.feed.array(&test_pv("STAGE_RESULT")),
        );
        // As many stages to a row as fit: none may run off the panel.
        let mut ln: Ln = Vec::new();
        let mut used = 0_usize;
        for (name, r) in stages {
            let (word, c) = match r {
                1 => ("pass", theme::OK),
                2 => ("fail", theme::ALERT),
                _ => ("skipped", theme::DIM),
            };
            let text = format!("{name} {word}  ");
            let n = text.chars().count();
            if used > 0 && used + n > usize::from(w) {
                out.push(std::mem::take(&mut ln));
                used = 0;
            }
            used += n;
            ln.push(sp(text, c));
        }
        out.push(ln);
        let failures = s.feed.text(&test_pv("FAILURES")).unwrap_or("");
        if failures.trim().is_empty() {
            out.push(line("no failures", theme::OK));
        } else {
            for f in failures.lines() {
                out.extend(wrapped(f, w, theme::ALERT));
            }
        }
    } else {
        out.extend(wrapped(
            "no verdict yet: the first cycle of this run publishes it",
            w,
            theme::DIM,
        ));
    }
    out
}

fn log_lines(s: &DringState) -> Vec<Ln> {
    let lvl = s.controls.log_level;
    let chip = |text: &'static str, l: Level| {
        let mut b = button(text, true, Action::LogLevel(l));
        if lvl == l {
            b.style = ratatui::style::Style::default()
                .fg(theme::INK)
                .bg(theme::ACCENT);
        }
        b
    };
    let mut out: Vec<Ln> = vec![vec![
        chip("all", Level::Info),
        sp(" ", theme::DIM),
        chip("warn", Level::Warn),
        sp(" ", theme::DIM),
        chip("error", Level::Error),
        sp("  ", theme::DIM),
        button("Clear", true, Action::LogClear),
    ]];
    for l in s.feed.log_lines().rev().filter(|l| l.level >= lvl) {
        let c = match l.level {
            Level::Info => theme::FG,
            Level::Warn => theme::WARN,
            Level::Error => theme::ALERT,
        };
        out.push(vec![
            sp(format!("{} ", fmt_clock_utc(l.at)), theme::DIM),
            sp(l.text.clone(), c),
        ]);
    }
    out
}
