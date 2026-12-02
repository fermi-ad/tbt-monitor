//! Immutable, exact RESULT publications and a bounded recent-acquisition list.
use bpm_registry::dring::tune_result::{self, TuneResult};
use std::{cmp::Ordering, sync::Arc};

pub const MAX_CAPTURES: usize = 20;
pub const MAX_RAW_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug)]
pub struct Capture {
    /// The original UTF-8 RESULT, including fields this client does not know.
    pub raw: Arc<str>,
    pub result: Arc<TuneResult>,
}

impl Capture {
    pub fn parse(raw: &str) -> Result<Arc<Self>, String> {
        Self::from_result(raw, tune_result::parse(raw)?)
    }

    /// Uses an already decoded RESULT while retaining its original JSON.
    pub fn from_result(raw: &str, result: TuneResult) -> Result<Arc<Self>, String> {
        result.validate()?;
        if matches!(result.result_kind.as_str(), "failure" | "no_source") {
            return Err("RESULT is a source status or failure publication".into());
        }
        if result.source_time_ms == 0 || result.acquisition_id.trim().is_empty() {
            return Err("RESULT has no captured source acquisition".into());
        }
        // A completed measurement may suppress every Q. Its actual windows,
        // rather than a successful tune estimate, distinguish it from status.
        if !result
            .planes
            .values()
            .any(|plane| !plane.windows.is_empty())
        {
            return Err("RESULT has no captured trajectory windows".into());
        }
        Ok(Arc::new(Self {
            raw: Arc::from(raw),
            result: Arc::new(result),
        }))
    }

    fn version(&self) -> (u64, u64, u64) {
        (
            self.result.processed_at_ms,
            self.result.configuration_revision,
            self.result.generation,
        )
    }
}

fn chronological(a: &Capture, b: &Capture) -> Ordering {
    (a.result.source_time_ms, &a.result.acquisition_id)
        .cmp(&(b.result.source_time_ms, &b.result.acquisition_id))
}

#[derive(Debug, Default)]
pub struct Recent {
    entries: Vec<Arc<Capture>>,
    bytes: usize,
    // Also admits an oversized newest capture without truncating its raw JSON.
    // The displayed/selected and pinned captures belong to the view separately.
    latest: Option<Arc<Capture>>,
}

impl Recent {
    /// Returns whether this acquisition ID was absent from the retained set.
    /// Reanalysis replaces its entry; reconnects and older publications do not.
    pub fn insert(&mut self, capture: Arc<Capture>) -> bool {
        let id = &capture.result.acquisition_id;
        let existing = self.lookup(id);
        if existing
            .as_ref()
            .is_some_and(|old| capture.version() <= old.version())
        {
            return false;
        }
        let is_new = existing.is_none();
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.result.acquisition_id == *id)
        {
            self.bytes -= self.entries.remove(index).raw.len();
        }
        if self
            .latest
            .as_ref()
            .is_some_and(|latest| latest.result.acquisition_id == *id)
        {
            self.latest = None;
        }
        if self
            .latest
            .as_ref()
            .map_or(true, |latest| chronological(&capture, latest).is_gt())
        {
            self.latest = Some(Arc::clone(&capture));
        }
        if capture.raw.len() <= MAX_RAW_BYTES {
            self.bytes += capture.raw.len();
            self.entries.push(capture);
            self.entries.sort_by(|a, b| chronological(a, b));
        }
        while self.entries.len() > MAX_CAPTURES || self.bytes > MAX_RAW_BYTES {
            self.bytes -= self.entries.remove(0).raw.len();
        }
        if let Some(last) = self.entries.last() {
            if self
                .latest
                .as_ref()
                .map_or(true, |latest| chronological(last, latest).is_gt())
            {
                self.latest = Some(Arc::clone(last));
            }
        }
        is_new
    }

    pub fn lookup(&self, id: &str) -> Option<Arc<Capture>> {
        self.entries
            .iter()
            .chain(self.latest.iter())
            .find(|capture| capture.result.acquisition_id == id)
            .cloned()
    }

    pub fn previous(&self, id: &str) -> Option<Arc<Capture>> {
        let selected = self.lookup(id)?;
        self.entries
            .iter()
            .chain(self.latest.iter())
            .filter(|capture| chronological(capture, &selected).is_lt())
            .max_by(|a, b| chronological(a, b))
            .cloned()
    }

    pub fn next(&self, id: &str) -> Option<Arc<Capture>> {
        let selected = self.lookup(id)?;
        self.entries
            .iter()
            .chain(self.latest.iter())
            .filter(|capture| chronological(capture, &selected).is_gt())
            .min_by(|a, b| chronological(a, b))
            .cloned()
    }

    pub fn latest(&self) -> Option<Arc<Capture>> {
        self.latest.clone()
    }

    /// Acquisition order, oldest first; selected/pinned Arcs are not counted.
    pub fn entries(&self) -> &[Arc<Capture>] {
        &self.entries
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn result(id: &str, time: u64) -> Value {
        json!({
            "schema_version": 1, "acquisition_id": id, "source_time_ms": time,
            "processed_at_ms": time + 10, "generation": time,
            "configuration_revision": 1, "result_kind": "measured",
            "planes": {"H": {"state": "valid", "q": 0.65,
                "spectrum_tune": [0.64, 0.65], "windows": [{
                    "start_turn": 0, "end_turn_exclusive": 512, "center_turn": 256,
                    "state": "valid", "q": 0.65, "spectrum_power": [0.1, 1.0]
                }]}}
        })
    }

    fn capture(id: &str, time: u64) -> Arc<Capture> {
        Capture::parse(&result(id, time).to_string()).unwrap()
    }

    fn padded_capture(id: &str, time: u64, bytes: usize) -> Arc<Capture> {
        let mut value = result(id, time);
        value["producer_extension"] = json!("");
        let overhead = value.to_string().len();
        value["producer_extension"] = json!("x".repeat(bytes - overhead));
        let raw = value.to_string();
        assert_eq!(raw.len(), bytes);
        Capture::parse(&raw).unwrap()
    }

    #[test]
    fn retains_original_utf8_and_unknown_producer_fields() {
        let mut value = result("spill-α", 100);
        value["superseded_acquisitions"] = json!(37);
        value["planes"]["H"]["score"] = json!({"subset_score": 0.123});
        value["unknown"] = json!({"label": "µ wave", "value": 9007199254740993_u64});
        let raw = format!(" \r\n{}\n\t", serde_json::to_string_pretty(&value).unwrap());
        let capture = Capture::parse(&raw).unwrap();
        assert_eq!(&*capture.raw, raw);
        assert_eq!(capture.result.planes["H"].windows[0].q, Some(0.65));
        assert_eq!(serde_json::from_str::<Value>(&capture.raw).unwrap(), value);
    }

    #[test]
    fn already_parsed_results_use_the_same_admission_and_exact_raw() {
        let raw = format!("\n{}\t", result("spill", 100));
        let parsed = tune_result::parse(&raw).unwrap();
        let direct = Capture::from_result(&raw, parsed).unwrap();
        let reparsed = Capture::parse(&raw).unwrap();
        assert_eq!(direct.raw, reparsed.raw);
        assert_eq!(direct.result.identity(), reparsed.result.identity());
        assert_eq!(direct.result.planes["H"].q, reparsed.result.planes["H"].q);

        let mut invalid = (*direct.result).clone();
        invalid.planes.get_mut("H").unwrap().windows[0].center_turn = 512;
        assert!(Capture::from_result(&raw, invalid).is_err());
        let mut no_source = (*direct.result).clone();
        no_source.source_time_ms = 0;
        assert!(Capture::from_result(&raw, no_source).is_err());
    }

    #[test]
    fn rejects_malformed_results_status_and_invalid_windows() {
        assert!(Capture::parse("not JSON").is_err());
        for path in [
            "source_time_ms",
            "acquisition_id",
            "planes",
            "schema_version",
        ] {
            let mut value = result("spill", 100);
            value[path] = match path {
                "acquisition_id" => json!(" \t"),
                "planes" => json!({"H": {"state": "unavailable"}}),
                _ => json!(0),
            };
            assert!(Capture::parse(&value.to_string()).is_err(), "{path}");
        }
        let mut failure = result("spill", 100);
        failure["result_kind"] = json!("failure");
        assert!(Capture::parse(&failure.to_string()).is_err());
        for kind in ["failure", "no_source"] {
            failure["result_kind"] = json!(kind);
            let parsed = tune_result::parse(&failure.to_string()).unwrap();
            assert!(!parsed.planes["H"].windows.is_empty());
            assert!(Capture::from_result(&failure.to_string(), parsed).is_err());
        }
        failure["planes"] = json!({"H": {"state": "unavailable", "windows": []}});
        assert!(Capture::parse(&failure.to_string()).is_err());
        let mut invalid = result("spill", 100);
        invalid["planes"]["H"]["windows"][0]["center_turn"] = json!(512);
        assert!(Capture::parse(&invalid.to_string()).is_err());
    }

    #[test]
    fn admits_completed_measurements_with_every_q_suppressed() {
        let mut value = result("spill", 100);
        value["planes"]["H"]["q"] = Value::Null;
        value["planes"]["H"]["state"] = json!("low_confidence");
        value["planes"]["H"]["windows"][0]["q"] = Value::Null;
        value["planes"]["H"]["windows"][0]["state"] = json!("no_beam");
        let capture = Capture::parse(&value.to_string()).unwrap();
        assert_eq!(capture.result.planes["H"].q, None);
        assert_eq!(capture.result.planes["H"].windows.len(), 1);
        value["result_kind"] = json!("position_only_replay");
        assert!(Capture::parse(&value.to_string()).is_ok());
    }

    #[test]
    fn reanalysis_refreshes_one_entry_and_preserves_pinned_publication() {
        let mut recent = Recent::default();
        let pinned = capture("spill", 100);
        assert!(recent.insert(Arc::clone(&pinned)));
        let mut revised = result("spill", 100);
        revised["processed_at_ms"] = json!(120);
        revised["configuration_revision"] = json!(2);
        revised["planes"]["H"]["q"] = json!(0.66);
        let revised = Capture::parse(&revised.to_string()).unwrap();
        assert!(!recent.insert(Arc::clone(&revised)));
        assert_eq!(recent.entries().len(), 1);
        assert_eq!(recent.bytes(), revised.raw.len());
        assert!(Arc::ptr_eq(&recent.latest().unwrap(), &revised));
        assert_eq!(pinned.result.planes["H"].q, Some(0.65));
        assert_eq!(pinned.result.configuration_revision, 1);
        assert!(!pinned.raw.contains("0.66"));
    }

    #[test]
    fn reconnect_and_older_get_never_replace_a_newer_version() {
        let mut recent = Recent::default();
        let old = capture("spill", 100);
        recent.insert(Arc::clone(&old));
        let mut value = result("spill", 100);
        value["processed_at_ms"] = json!(120);
        value["generation"] = json!(1); // a restarted producer
        let newest = Capture::parse(&value.to_string()).unwrap();
        assert!(!recent.insert(Arc::clone(&newest)));
        for _ in 0..5 {
            assert!(!recent.insert(capture("spill", 100)));
            assert!(!recent.insert(Capture::parse(&newest.raw).unwrap()));
        }
        assert!(Arc::ptr_eq(&recent.latest().unwrap(), &newest));
        assert_eq!(recent.entries().len(), 1);
    }

    #[test]
    fn acquisition_order_drives_navigation_and_latest() {
        let mut recent = Recent::default();
        for (id, time) in [("second", 200), ("first", 100), ("third", 300)] {
            recent.insert(capture(id, time));
        }
        assert_eq!(recent.entries()[0].result.acquisition_id, "first");
        assert_eq!(
            recent.previous("second").unwrap().result.acquisition_id,
            "first"
        );
        assert_eq!(
            recent.next("second").unwrap().result.acquisition_id,
            "third"
        );
        assert!(recent.previous("first").is_none());
        assert!(recent.next("third").is_none());
        assert!(recent.next("unknown").is_none());
        assert_eq!(recent.latest().unwrap().result.acquisition_id, "third");
    }

    #[test]
    fn reanalysis_of_an_older_acquisition_keeps_its_index_and_newest_pointer() {
        let mut recent = Recent::default();
        let old = capture("first", 100);
        recent.insert(Arc::clone(&old));
        recent.insert(capture("second", 200));
        let newest = capture("third", 300);
        recent.insert(Arc::clone(&newest));
        let mut value = result("first", 100);
        value["processed_at_ms"] = json!(1000);
        value["generation"] = json!(1);
        let reanalysis = Capture::parse(&value.to_string()).unwrap();
        assert!(!recent.insert(Arc::clone(&reanalysis)));
        assert!(Arc::ptr_eq(&recent.entries()[0], &reanalysis));
        assert!(Arc::ptr_eq(&recent.latest().unwrap(), &newest));
        assert_eq!(
            recent.previous("second").unwrap().result.acquisition_id,
            "first"
        );
        assert_eq!(
            recent.next("first").unwrap().result.acquisition_id,
            "second"
        );
        assert_eq!(old.result.processed_at_ms, 110);
    }

    #[test]
    fn count_eviction_keeps_external_selected_and_pinned_arcs() {
        let mut recent = Recent::default();
        let selected = capture("spill-1", 1);
        let pinned = Arc::clone(&selected);
        recent.insert(Arc::clone(&selected));
        for time in 2..=21 {
            recent.insert(capture(&format!("spill-{time}"), time));
        }
        assert_eq!(recent.entries().len(), MAX_CAPTURES);
        assert!(recent.lookup("spill-1").is_none());
        assert_eq!(selected.result.source_time_ms, 1);
        assert_eq!(pinned.raw, selected.raw);
        assert_eq!(recent.entries()[0].result.source_time_ms, 2);
        assert_eq!(
            recent.bytes(),
            recent
                .entries()
                .iter()
                .map(|entry| entry.raw.len())
                .sum::<usize>()
        );
    }

    #[test]
    fn byte_eviction_counts_raw_bytes_and_removes_oldest_first() {
        let mut recent = Recent::default();
        let bytes = 11 * 1024 * 1024;
        for time in [2, 1, 3] {
            recent.insert(padded_capture(&format!("spill-{time}"), time, bytes));
        }
        assert_eq!(recent.bytes(), 2 * bytes);
        assert_eq!(recent.entries().len(), 2);
        assert_eq!(recent.entries()[0].result.source_time_ms, 2);
        assert_eq!(recent.latest().unwrap().result.source_time_ms, 3);
    }

    #[test]
    fn oversized_latest_is_kept_exactly_outside_the_bounded_list() {
        let mut recent = Recent::default();
        recent.insert(capture("ordinary", 1));
        let oversized = padded_capture("oversized", 2, MAX_RAW_BYTES + 1);
        let pinned = Arc::clone(&oversized);
        assert!(recent.insert(Arc::clone(&oversized)));
        assert_eq!(recent.entries().len(), 1);
        assert!(recent.bytes() < MAX_RAW_BYTES);
        assert!(Arc::ptr_eq(
            &recent.lookup("oversized").unwrap(),
            &oversized
        ));
        assert_eq!(
            recent.previous("oversized").unwrap().result.acquisition_id,
            "ordinary"
        );
        assert_eq!(
            recent.next("ordinary").unwrap().result.acquisition_id,
            "oversized"
        );
        assert!(!recent.insert(Arc::clone(&oversized)));
        recent.insert(capture("newer", 3));
        assert_eq!(recent.latest().unwrap().result.acquisition_id, "newer");
        assert_eq!(pinned.raw.len(), MAX_RAW_BYTES + 1);
        assert_eq!(&*pinned.raw, &*oversized.raw);
    }
}
