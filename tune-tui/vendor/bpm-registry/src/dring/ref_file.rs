//! Delivery Ring reference orbits as JSON files: save, load, list.

use super::orbit::{OrbitType, Reference};
use super::{bpm_at, index_of, BPM_COUNT};
use crate::files::{utc_stamp, write_new};
use std::io;
use std::path::{Path, PathBuf};

pub const REF_VERSION: u32 = 1;
pub const PREFIX: &str = "dring-ref-";
const MACHINE: &str = "dring";

/// A loaded reference and its operator label.
#[derive(Debug, Clone)]
pub struct Saved {
    pub reference: Reference,
    pub label: String,
}

/// On-disk form; NaN (no data) is written as `null`.
#[derive(serde::Serialize, serde::Deserialize)]
struct RefFile {
    version: u32,
    machine: String,
    orbit: String,
    label: String,
    captured_at: f64,
    bpms: Vec<String>,
    position: Vec<Option<f64>>,
}

/// Writes `<dir>/dring-ref-<ORBIT>-<UTC>.json` (`-2`... on a clash).
pub fn save(dir: &Path, r: &Reference, label: &str) -> io::Result<PathBuf> {
    let f = RefFile {
        version: REF_VERSION,
        machine: MACHINE.into(),
        orbit: r.orbit.clone(),
        label: label.into(),
        captured_at: r.captured_at,
        bpms: (0..BPM_COUNT).map(|i| bpm_at(i).to_string()).collect(),
        position: (0..BPM_COUNT)
            .map(|i| r.position.get(i).copied().filter(|x| x.is_finite()))
            .collect(),
    };
    let text = serde_json::to_string_pretty(&f).map_err(io::Error::other)?;
    let orbit: String = r
        .orbit
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        .collect();
    let base = format!("{PREFIX}{orbit}-{}", utc_stamp(r.captured_at));
    write_new(dir, &base, "json", text.as_bytes())
}

/// Reads and validates a reference. Errors name the file or the BPM.
pub fn load(path: &Path) -> Result<Saved, String> {
    let at = path.display();
    let text = std::fs::read_to_string(path).map_err(|e| format!("{at}: {e}"))?;
    let f: RefFile = serde_json::from_str(&text)
        .map_err(|e| format!("{at}: not a Delivery Ring reference ({e})"))?;
    if f.machine != MACHINE {
        return Err(format!(
            "{at}: a {:?} reference, not the Delivery Ring",
            f.machine
        ));
    }
    if f.version != REF_VERSION {
        return Err(format!(
            "{at}: unsupported version {} (expected {REF_VERSION})",
            f.version
        ));
    }
    if f.bpms.len() != f.position.len() {
        return Err(format!(
            "{at}: {} BPM names but {} values",
            f.bpms.len(),
            f.position.len()
        ));
    }
    if !OrbitType::ALL.iter().any(|t| t.is_orbit_name(&f.orbit)) {
        return Err(format!("{at}: unknown orbit {:?}", f.orbit));
    }
    let mut position = vec![f64::NAN; BPM_COUNT];
    let mut seen = [false; BPM_COUNT];
    for (name, v) in f.bpms.iter().zip(&f.position) {
        let i = index_of(name)
            .ok_or_else(|| format!("{at}: unknown BPM {name} (not in the ring roster)"))?;
        if std::mem::replace(&mut seen[i], true) {
            return Err(format!("{at}: BPM {name} listed twice"));
        }
        position[i] = v.unwrap_or(f64::NAN);
    }
    Ok(Saved {
        reference: Reference {
            orbit: f.orbit,
            captured_at: f.captured_at,
            position,
        },
        label: f.label,
    })
}

/// Every reference file in `dir` (`dring-ref-*.json`): loadable ones
/// newest first as `Ok("<ORBIT> <HH:MM:SS UTC> <label>")`, then the ones
/// that do not load, by name, as `Err(<why>)` (the reason without its path).
pub fn list_all(dir: &Path) -> Vec<(PathBuf, Result<String, String>)> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return vec![];
    };
    let mut good: Vec<(f64, PathBuf, String)> = Vec::new();
    let mut bad: Vec<(PathBuf, String)> = Vec::new();
    let files = rd.flatten().map(|e| e.path()).filter(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(PREFIX) && n.ends_with(".json"))
    });
    for p in files {
        match load(&p) {
            Ok(s) => {
                let r = &s.reference;
                let clock = utc_stamp(r.captured_at);
                let hms = format!("{}:{}:{}", &clock[9..11], &clock[11..13], &clock[13..15]);
                let label = format!("{} {hms} UTC {}", r.orbit, s.label);
                good.push((r.captured_at, p, label));
            }
            Err(e) => {
                let at = format!("{}: ", p.display());
                let why = e.strip_prefix(&at).unwrap_or(&e).to_string();
                bad.push((p, why));
            }
        }
    }
    good.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    bad.sort_by(|a, b| a.0.cmp(&b.0));
    let good = good.into_iter().map(|(_, p, l)| (p, Ok(l)));
    good.chain(bad.into_iter().map(|(p, e)| (p, Err(e))))
        .collect()
}

/// Loadable references in `dir`, newest first, as `(path, "<ORBIT> <HH:MM:SS UTC> <label>")`.
pub fn list(dir: &Path) -> Vec<(PathBuf, String)> {
    list_all(dir)
        .into_iter()
        .filter_map(|(p, l)| l.ok().map(|l| (p, l)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dring-ref-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn reference(t: f64) -> Reference {
        let mut position: Vec<f64> = (0..BPM_COUNT).map(|i| i as f64 * 0.5).collect();
        position[0] = f64::NAN;
        position[7] = f64::NAN;
        Reference {
            orbit: "FLASH_9A".into(),
            captured_at: t,
            position,
        }
    }

    #[test]
    fn save_then_load_round_trips() {
        let d = tmp("rt");
        let r = reference(1_794_000_000.0);
        let p = save(&d, &r, "my ref").unwrap();
        assert!(p
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("dring-ref-FLASH_9A-"));
        let s = load(&p).unwrap();
        assert_eq!(
            (s.label.as_str(), s.reference.orbit.as_str()),
            ("my ref", "FLASH_9A")
        );
        for (a, b) in s.reference.position.iter().zip(&r.position) {
            assert!(a == b || (a.is_nan() && b.is_nan()));
        }
    }

    #[test]
    fn a_wall_clock_capture_time_round_trips_exactly() {
        let d = tmp("clock");
        // Wall-clock seconds with a fraction: without serde_json's
        // float_roundtrip this one comes back 1 ULP off (…719937).
        for t in [1_794_625_901.719_937_3, 1_794_625_901.0 + 1.0 / 3.0] {
            let p = save(&d, &reference(t), "").unwrap();
            assert_eq!(
                load(&p).unwrap().reference.captured_at.to_bits(),
                t.to_bits(),
                "{t}"
            );
        }
    }

    #[test]
    fn load_maps_by_name_not_index() {
        let d = tmp("map");
        let p = d.join("a.json");
        std::fs::write(
            &p,
            r#"{"version":1,"machine":"dring","orbit":"FLASH_9A","label":"","captured_at":1,
               "bpms":["VP102","HP101"],"position":[2.0,1.0]}"#,
        )
        .unwrap();
        let pos = load(&p).unwrap().reference.position;
        assert_eq!((pos[0], pos[1]), (1.0, 2.0));
        assert!(pos[2..].iter().all(|x| x.is_nan()));
    }

    #[test]
    fn load_rejects_other_machines_unknown_duplicate_and_corrupt() {
        use crate::booster_ops::{assemble, capture, fixture_words, reference, OrbitSource};
        let d = tmp("bad");
        let w = fixture_words("FLASH_ORBIT_21");
        let o = assemble(OrbitSource::Flash, &[("21", &w)], 0);
        let booster = reference::save(&d, &capture(&o, OrbitSource::Flash, "b", 1.0)).unwrap();
        let w = |name: &str, body: &str| {
            let p = d.join(name);
            std::fs::write(&p, body).unwrap();
            p
        };
        let head = r#""machine":"dring","orbit":"FLASH_9A","label":"","captured_at":1"#;
        let cases = [
            (booster, "booster-ref-"),
            (
                w(
                    "unknown.json",
                    &format!(r#"{{"version":1,{head},"bpms":["HP999"],"position":[1.0]}}"#),
                ),
                "HP999",
            ),
            (
                w(
                    "dup.json",
                    &format!(
                        r#"{{"version":1,{head},"bpms":["HP101","HP101"],"position":[1.0,2.0]}}"#
                    ),
                ),
                "HP101",
            ),
            (
                w(
                    "v2.json",
                    &format!(r#"{{"version":2,{head},"bpms":[],"position":[]}}"#),
                ),
                "v2.json",
            ),
            (
                w("trunc.json", r#"{"version":1,"machine":"dr"#),
                "trunc.json",
            ),
            (w("empty.json", ""), "empty.json"),
        ];
        for (p, needle) in cases {
            let e = load(&p).unwrap_err();
            assert!(e.contains(needle), "{e}");
            assert!(e.contains(p.file_name().unwrap().to_str().unwrap()), "{e}");
        }
    }

    #[test]
    fn orbit_names_are_checked_on_load_and_cleaned_on_save() {
        let d = tmp("orb");
        let mut r = reference(1_794_000_000.0);
        r.orbit = "../x".into();
        let p = save(&d, &r, "").unwrap();
        assert_eq!(p.parent().unwrap(), d);
        assert!(p
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("dring-ref-x-"));
        let e = load(&p).unwrap_err();
        assert!(
            e.contains("unknown orbit") && e.contains("../x") && e.contains("dring-ref-x-"),
            "{e}"
        );
        for ok in ["FLASH_9A", "CLOSED_LAST", "DISPLAY", "SNAPSHOT"] {
            r.orbit = ok.into();
            assert!(load(&save(&d, &r, "").unwrap()).is_ok(), "{ok}");
        }
        for bad in ["DISPLAY_1", "FLASH", "FLASH_", "FLASH_a/b", ""] {
            r.orbit = bad.into();
            let p = d.join("b.json");
            let _ = std::fs::remove_file(&p);
            std::fs::write(
                &p,
                serde_json::json!({"version":1,"machine":"dring","orbit":bad,
                "label":"","captured_at":1,"bpms":[],"position":[]})
                .to_string(),
            )
            .unwrap();
            assert!(load(&p).is_err(), "{bad}");
        }
    }

    #[test]
    fn list_all_names_the_files_that_do_not_load() {
        use crate::booster_ops::{assemble, capture, fixture_words, reference, OrbitSource};
        let d = tmp("listall");
        let good = save(&d, &reference(1_794_000_000.0), "ok").unwrap();
        let x = d.join("dring-ref-x.json");
        std::fs::write(&x, "{").unwrap();
        let w = fixture_words("FLASH_ORBIT_21");
        let o = assemble(OrbitSource::Flash, &[("21", &w)], 0);
        let b = reference::save(&d, &capture(&o, OrbitSource::Flash, "b", 1.0)).unwrap();
        let copied = d.join("dring-ref-booster.json");
        std::fs::copy(&b, &copied).unwrap();
        let l = list_all(&d);
        assert_eq!(l.len(), 3, "{l:?}");
        assert_eq!(l[0].0, good, "loadable first");
        assert!(l[0].1.as_ref().is_ok_and(|t| t.ends_with(" UTC ok")));
        assert_eq!(
            (&l[1].0, &l[2].0),
            (&copied, &x),
            "then the bad ones, by name"
        );
        let why = |k: usize| l[k].1.clone().unwrap_err();
        assert!(
            why(1).starts_with("not a Delivery Ring reference"),
            "{}",
            why(1)
        );
        assert!(
            why(2).starts_with("not a Delivery Ring reference"),
            "{}",
            why(2)
        );
        assert!(
            !why(2).contains(&d.display().to_string()),
            "no path: {}",
            why(2)
        );
        assert_eq!(list(&d).len(), 1, "list keeps only the loadable");
    }

    #[test]
    fn list_skips_unloadable_and_sorts_newest_first() {
        let d = tmp("list");
        let old = save(&d, &reference(1_794_000_000.0), "old").unwrap();
        let new = save(&d, &reference(1_794_003_600.0), "new").unwrap();
        std::fs::write(d.join("dring-ref-BAD-1.json"), "{").unwrap();
        std::fs::write(d.join("notes.txt"), "x").unwrap();
        let l = list(&d);
        assert_eq!(l.iter().map(|x| &x.0).collect::<Vec<_>>(), [&new, &old]);
        assert!(
            l[0].1.starts_with("FLASH_9A ") && l[0].1.ends_with(" UTC new"),
            "{}",
            l[0].1
        );
    }
}
