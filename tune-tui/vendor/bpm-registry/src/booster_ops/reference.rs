//! Saved reference orbits (JSON files) and orbit-minus-reference.

use super::{BoosterOrbit, OrbitSource};
use crate::booster::bpm_config;
use std::io;
use std::path::{Path, PathBuf};

pub const REF_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq)]
pub struct OrbitRef {
    pub version: u32,
    pub source: OrbitSource,
    pub label: String,
    pub captured_at: f64,
    pub h: Vec<f64>,
    pub v: Vec<f64>,
    pub h_names: Vec<String>,
    pub v_names: Vec<String>,
}

/// On-disk form. NaN (no data) is written as `null`.
#[derive(serde::Serialize, serde::Deserialize)]
struct RefFile {
    version: u32,
    source: OrbitSource,
    label: String,
    captured_at: f64,
    h_names: Vec<String>,
    h: Vec<Option<f64>>,
    v_names: Vec<String>,
    v: Vec<Option<f64>>,
}

fn names(p: &super::Plane) -> Vec<String> {
    p.names.iter().map(|n| n.to_string()).collect()
}

/// Snapshot `orbit` as a reference (`now` = Unix seconds).
pub fn capture(orbit: &BoosterOrbit, src: OrbitSource, label: &str, now: f64) -> OrbitRef {
    OrbitRef {
        version: REF_VERSION,
        source: src,
        label: label.to_string(),
        captured_at: now,
        h: orbit.h.pos.clone(),
        v: orbit.v.pos.clone(),
        h_names: names(&orbit.h),
        v_names: names(&orbit.v),
    }
}

fn minus(plane: &super::Plane, rn: &[String], rv: &[f64]) -> Vec<f64> {
    plane
        .names
        .iter()
        .zip(&plane.pos)
        .map(|(n, p)| match rn.iter().position(|x| x == n) {
            Some(i) => p - rv[i], // NaN on either side stays NaN
            None => f64::NAN,
        })
        .collect()
}

/// `orbit - ref`, matched by BPM name; a BPM absent from the ref is NaN.
/// Intensity, stamp and ages are the orbit's own.
pub fn delta(orbit: &BoosterOrbit, r: &OrbitRef) -> BoosterOrbit {
    let mut d = orbit.clone();
    d.h.pos = minus(&orbit.h, &r.h_names, &r.h);
    d.v.pos = minus(&orbit.v, &r.v_names, &r.v);
    d
}

pub use crate::files::utc_stamp;

/// Write `<dir>/booster-ref-<source>-<UTC>.json` (`-2`, `-3`... on a clash,
/// never overwriting); creates `dir`.
pub fn save(dir: &Path, r: &OrbitRef) -> io::Result<PathBuf> {
    let opt = |v: &[f64]| {
        v.iter()
            .map(|x| x.is_finite().then_some(*x))
            .collect::<Vec<_>>()
    };
    let f = RefFile {
        version: r.version,
        source: r.source,
        label: r.label.clone(),
        captured_at: r.captured_at,
        h_names: r.h_names.clone(),
        h: opt(&r.h),
        v_names: r.v_names.clone(),
        v: opt(&r.v),
    };
    let text = serde_json::to_string_pretty(&f).map_err(io::Error::other)?;
    let base = format!(
        "booster-ref-{}-{}",
        r.source.file_token(),
        utc_stamp(r.captured_at)
    );
    crate::files::write_new(dir, &base, "json", text.as_bytes())
}

/// Loadable references in `dir`, newest first, as `(path, label)`.
pub fn list(dir: &Path) -> Vec<(PathBuf, String)> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return vec![];
    };
    let mut v: Vec<(f64, PathBuf, String)> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("booster-ref-") && n.ends_with(".json"))
        })
        .filter_map(|p| load(&p).ok().map(|r| (r.captured_at, p, r.label)))
        .collect();
    v.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    v.into_iter().map(|(_, p, l)| (p, l)).collect()
}

/// Read and validate a reference: version 1, equal name/value lengths, and
/// every name in the Booster roster (`booster::BPM_CONFIG`).
pub fn load(path: &Path) -> Result<OrbitRef, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let f: RefFile = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    if f.version != REF_VERSION {
        return Err(format!(
            "unsupported reference version {} (expected {REF_VERSION})",
            f.version
        ));
    }
    if f.h.len() != f.h_names.len() || f.v.len() != f.v_names.len() {
        return Err("reference value and name counts differ".into());
    }
    for n in f.h_names.iter().chain(&f.v_names) {
        if bpm_config(n).is_none() {
            return Err(format!("unknown BPM {n} (not in the Booster roster)"));
        }
    }
    let nan = |v: Vec<Option<f64>>| v.into_iter().map(|x| x.unwrap_or(f64::NAN)).collect();
    Ok(OrbitRef {
        version: f.version,
        source: f.source,
        label: f.label,
        captured_at: f.captured_at,
        h: nan(f.h),
        v: nan(f.v),
        h_names: f.h_names,
        v_names: f.v_names,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::booster_ops::{assemble, fixture_words};

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bpm-ref-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn orbit() -> BoosterOrbit {
        let w = fixture_words("FLASH_ORBIT_21");
        assemble(OrbitSource::Flash, &[("21", &w)], 0)
    }

    #[test]
    fn delta_is_orbit_minus_ref_by_name() {
        let o = orbit();
        let mut r = capture(&o, OrbitSource::Flash, "x", 0.0);
        let i = o.h.names.iter().position(|n| *n == "HP21L").unwrap();
        r.h[i] -= 1.5;
        // drop VP21L from the ref: unmatched -> NaN
        let j = o.v.names.iter().position(|n| *n == "VP21L").unwrap();
        r.v_names[j] = "ZZZ".into();
        let d = delta(&o, &r);
        assert!((d.h.pos[i] - 1.5).abs() < 1e-9);
        assert!(d.v.pos[j].is_nan());
        let k = o.h.names.iter().position(|n| *n == "HP21S").unwrap();
        assert_eq!(d.h.pos[k], 0.0);
        // NaN stays NaN
        assert!(d.h.pos[o.h.names.iter().position(|n| *n == "HP06L").unwrap()].is_nan());
        assert_eq!(d.h.names, o.h.names);
    }

    #[test]
    fn save_load_round_trip() {
        let d = tmp("rt");
        let o = orbit();
        let r = capture(&o, OrbitSource::Flash, "my ref", 1_794_000_000.0);
        let p1 = save(&d, &r).unwrap();
        let p2 = save(&d, &r).unwrap();
        assert_ne!(p1, p2);
        assert!(p1
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("booster-ref-flash-2026"));
        assert!(p2.to_str().unwrap().ends_with("-2.json"));
        let back = load(&p1).unwrap();
        assert_eq!(back.label, "my ref");
        assert_eq!(back.h_names, r.h_names);
        for (a, b) in back.h.iter().zip(&r.h) {
            assert!(a == b || (a.is_nan() && b.is_nan()));
        }
        let l = list(&d);
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].1, "my ref");
    }

    #[test]
    fn load_rejects_wrong_roster_and_corrupt() {
        let d = tmp("bad");
        let o = orbit();
        let mut r = capture(&o, OrbitSource::Flash, "x", 1.0);
        r.h_names[3] = "HPXX9".into();
        let p = save(&d, &r).unwrap();
        let e = load(&p).unwrap_err();
        assert!(e.contains("HPXX9"), "{e}");

        let c = d.join("corrupt.json");
        std::fs::write(&c, "{not json").unwrap();
        assert!(load(&c).is_err());

        let mut r2 = capture(&o, OrbitSource::Flash, "x", 1.0);
        r2.version = 2;
        let p2 = save(&d, &r2).unwrap();
        assert!(load(&p2).unwrap_err().contains("version"));
        assert!(load(&d.join("missing.json")).is_err());
    }
}
