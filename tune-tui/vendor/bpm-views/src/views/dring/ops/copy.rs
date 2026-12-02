//! Copy puts a table on both X selections over OSC 52; Export writes the
//! view's table as CSV beside a PNG of the page. `crate::export` does the
//! work, as it does for the Booster page. The tables are in `tables.rs`.

use super::super::state::{DringState, View};
use crate::export::{self, Table};
use bpm_registry::files::utc_stamp;
use std::path::{Path, PathBuf};

pub use super::tables::{grid_table, main_len, main_table, main_what};

/// `t` on both selections (OSC 52, sent with the next frame).
pub fn copy(s: &mut DringState, t: &Table, what: &str) {
    let text = export::to_tsv(t, export::COPY_LIMIT);
    let n = text.lines().count().saturating_sub(1);
    crate::term_out::queue_write(export::osc52(&text));
    let now = s.now;
    if n < t.rows.len() {
        s.ops.say(
            format!(
                "copied {n} rows ({what}): the newest {n} of {} fit the clipboard",
                t.rows.len()
            ),
            now,
        );
    } else {
        s.ops.say(format!("copied {n} rows ({what})"), now);
    }
}

/// ` (lost when the console closes)` when the export directory goes with the
/// container.
fn lost_note(dir: &Path) -> &'static str {
    if export::lost_on_exit(dir) {
        " (lost when the console closes)"
    } else {
        ""
    }
}

/// The view's name and UTC time, shared by the CSV and the PNG.
pub fn export_stem(s: &DringState) -> String {
    let what = match s.view {
        View::Overview => s.orbit.name(),
        View::Tbt => "tbt".to_string(),
        View::Donut => "donut".to_string(),
        View::Tune => "tune".to_string(),
    };
    let ev = if s.view == View::Tbt {
        s.arm.stem_suffix()
    } else {
        String::new()
    };
    format!("dring-{what}-{}{ev}", utc_stamp(s.now))
}

/// A PNG waiting for the frame to be drawn (`shot_png` needs the buffer).
pub struct PendingPng {
    pub name: String,
    pub csv: PathBuf,
    /// ` (+ fft, fall)`: the other CSVs written under the stem.
    pub more: String,
}

/// Writes the CSVs now (the view's table, and in TBT the FFT's and the
/// waterfall's when they are on) and asks for a PNG of the next frame.
pub fn export(s: &mut DringState) -> Option<PendingPng> {
    let capture = if s.view == View::Tune {
        s.tune.browser.selected.clone()
    } else {
        None
    };
    if let Some(c) = &capture {
        s.tune.browser.export_pin = Some(c.clone());
    }
    let stem = export_stem(s);
    let csv = export::to_csv(&main_table(s));
    let now = s.now;
    match export::save_bytes(&format!("{stem}.csv"), csv.as_bytes()) {
        Ok(p) => {
            let mut names = Vec::new();
            if let Some(c) = &capture {
                match export::save_bytes(&format!("{stem}.json"), c.raw.as_bytes()) {
                    Ok(_) => names.push("exact capture JSON".into()),
                    Err(e) => names.push(format!("capture JSON not saved: {e}")),
                }
            }
            for (suffix, t) in super::fall_tables::extras(s) {
                let bytes = export::to_csv(&t);
                match export::save_bytes(&format!("{stem}-{suffix}.csv"), bytes.as_bytes()) {
                    Ok(_) => names.push(suffix),
                    Err(e) => names.push(format!("{suffix} not saved: {e}")),
                }
            }
            let more = if names.is_empty() {
                String::new()
            } else {
                format!(" (+ {})", names.join(", "))
            };
            let dir = export::export_dir();
            s.ops.say(
                format!("exported {}{more}{}", p.display(), lost_note(&dir)),
                now,
            );
            Some(PendingPng {
                name: format!("{stem}.png"),
                csv: p,
                more,
            })
        }
        Err(e) => {
            s.tune.finish_capture_export();
            s.ops.say(format!("export failed: {e}"), now);
            None
        }
    }
}

/// Saves the frame as a PNG beside the CSV and names both.
pub fn export_png(s: &mut DringState, job: &PendingPng, png: &[u8]) {
    let dir = export::export_dir();
    let csv = format!("{}{}", job.csv.display(), job.more);
    let now = s.now;
    let text = match export::save_bytes(&job.name, png) {
        Ok(p) => format!("exported {csv} and {}{}", p.display(), lost_note(&dir)),
        Err(e) => format!("exported {csv}; PNG not saved: {e}"),
    };
    s.ops.say(text, now);
    s.tune.finish_capture_export();
}
