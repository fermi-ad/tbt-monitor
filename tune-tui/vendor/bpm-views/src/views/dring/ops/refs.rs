//! Saved references: Save ref writes the reference of the orbit shown to the
//! export directory, Load ref opens the picker, and a pick adopts the file
//! for the orbit shown. Files are matched by BPM name (`ref_file::load`), a
//! bad one is refused with a message naming it and leaves the reference as
//! it was. Each result goes to the status row and the Log.
//!
//! UI state and files only: nothing here writes a PV.

use super::super::feed::Level;
use super::super::state::DringState;
use super::picker::Picker;
use crate::export;
use bpm_registry::dring::ref_file;
use std::path::Path;

/// What a click on the dim Save ref chip says.
pub const SAVE_NEEDS: &str = "Save ref needs a reference: capture or load one";

fn lost_note(dir: &Path) -> &'static str {
    if export::lost_on_exit(dir) {
        " (lost when the console closes)"
    } else {
        ""
    }
}

pub fn save_ref(s: &mut DringState) {
    let now = s.now;
    let Some(r) = s.orbit.reference().cloned() else {
        s.ops.say(SAVE_NEEDS, now);
        return;
    };
    let dir = export::export_dir();
    let text = match ref_file::save(&dir, &r, "") {
        Ok(p) => format!("saved reference {}{}", p.display(), lost_note(&dir)),
        Err(e) => format!("reference not saved: {e}"),
    };
    s.ops.say(text, now);
}

/// Lists the export directory's references; an open axis box gives way.
pub fn open_picker(s: &mut DringState) {
    let dir = export::export_dir();
    let entries = ref_file::list_all(&dir);
    s.ops.axis = None;
    s.ops.picker = Some(Picker {
        dir,
        entries,
        cursor: 0,
    });
}

/// Loads the picker's row `k` (read again now: it may have changed since it
/// was listed) and closes the picker. A row listed as not loading says why
/// and loads nothing; the picker stays open.
pub fn load_entry(s: &mut DringState, k: usize) {
    let Some((path, listed)) = s
        .ops
        .picker
        .as_ref()
        .and_then(|p| p.entries.get(k))
        .cloned()
    else {
        return;
    };
    let now = s.now;
    let file = path
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Err(why) = listed {
        s.ops.say(format!("{why} \u{b7} {file} not loaded"), now);
        return;
    }
    s.ops.picker = None;
    let text = match ref_file::load(&path) {
        Ok(saved) => {
            let shown = s.orbit.name();
            let from = saved.reference.orbit.clone();
            s.orbit.set_reference(saved.reference);
            s.refit_delta();
            if from == shown {
                format!("loaded reference {file}")
            } else {
                format!("loaded reference {file} \u{b7} captured under {from}, applied to {shown}")
            }
        }
        Err(e) => {
            // The status row leads with the reason, so it survives 80
            // columns; the Log keeps the full path.
            s.log(Level::Warn, format!("reference not loaded: {e}"));
            s.ops.show(load_failure(&path, &file, &e), now);
            return;
        }
    };
    s.ops.say(text, now);
}

/// `<reason> · <file> not loaded, reference unchanged`: `ref_file::load`'s
/// error without its leading path.
pub fn load_failure(path: &Path, file: &str, e: &str) -> String {
    let at = format!("{}: ", path.display());
    let reason = e.strip_prefix(&at).unwrap_or(e);
    format!("{reason} \u{b7} {file} not loaded, reference unchanged")
}

impl DringState {
    /// Orbit and Δ are different scales: after a change to what Δ shows,
    /// the H and V auto axes fit again (a set range stays).
    pub fn refit_delta(&mut self) {
        if self.orbit.delta_mode {
            self.h_plot.refit();
            self.v_plot.refit();
            self.donut.st.scale.refit();
        }
    }

    /// Δ on or off (refused, with the orbit's notice, without a reference);
    /// either way the auto axes fit the new picture.
    pub fn toggle_delta(&mut self) {
        let was = self.orbit.delta_mode;
        self.orbit.toggle_delta();
        if self.orbit.delta_mode != was {
            self.h_plot.refit();
            self.v_plot.refit();
            self.donut.st.scale.refit();
        } else if let Some(n) = self.orbit.notice.clone() {
            // Refused: the notice sits after the heartbeat, off an 80-column
            // row, so the reason also leads the status row.
            let now = self.now;
            self.ops.say(n, now);
        }
    }

    /// Captures the orbit shown as the reference (`R`, Capture ref); in Δ
    /// mode the auto axes fit the new, flat delta.
    pub fn capture_ref(&mut self) {
        let t = super::capture_time(self);
        self.orbit.capture_reference(t);
        self.refit_delta();
    }
}
