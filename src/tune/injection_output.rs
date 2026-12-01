//! Independent publication of the fixed-window injection measurement.
use std::collections::HashMap;
use std::ops::Deref;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::Serialize;

use super::injection::{self, InjectionResult};
use super::redis_io::{self, PREFIX, Publisher, now_ms};
use super::runtime::Source;
use super::{SourceProvenance, SpillInput};

const STALE_MS: u64 = 30_000;
const KEYS: [&str; 9] = [
    "INJ:RESULT_R",
    "INJ:SOURCE_MS_R",
    "INJ:PUBLISHED_MS_R",
    "INJ:H:DQ_R",
    "INJ:H:VALID_R",
    "INJ:H:SUPPORT_R",
    "INJ:V:DQ_R",
    "INJ:V:VALID_R",
    "INJ:V:SUPPORT_R",
];

/// Both workers use this cache, so a saved result contains precisely the
/// injection estimate measured on this input even when later shots arrive.
pub(super) struct MeasuredInput {
    input: SpillInput,
    injection: OnceLock<Option<InjectionResult>>,
}

impl MeasuredInput {
    pub(super) fn new(input: SpillInput) -> Self {
        Self {
            input,
            injection: OnceLock::new(),
        }
    }

    pub(super) fn spill(&self) -> &SpillInput {
        &self.input
    }

    pub(super) fn injection(&self) -> Option<&InjectionResult> {
        self.injection
            .get_or_init(|| {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    injection::measure(&self.input)
                }))
                .map_err(|_| {
                    eprintln!(
                        "injection estimator panicked for {}",
                        self.input.acquisition_id
                    )
                })
                .ok()
            })
            .as_ref()
    }
}

impl Deref for MeasuredInput {
    type Target = SpillInput;
    fn deref(&self) -> &Self::Target {
        &self.input
    }
}

#[derive(Clone)]
enum Observation {
    Unavailable(String),
    Capture {
        input: Arc<MeasuredInput>,
        refresh: bool,
    },
}

struct Inbox {
    sequence: u64,
    observation: Observation,
}

#[derive(Clone)]
pub(super) struct FastFeed {
    inbox: Arc<(Mutex<Inbox>, Condvar)>,
}

impl FastFeed {
    pub(super) fn start(url: String, sources: Vec<Source>) -> Result<Self> {
        let initial = Inbox {
            sequence: 1,
            observation: Observation::Unavailable("awaiting a new source capture".into()),
        };
        let feed = Self {
            inbox: Arc::new((Mutex::new(initial), Condvar::new())),
        };
        let worker = feed.clone();
        thread::Builder::new()
            .name("injection-publication".into())
            .spawn(move || worker.run(url, sources))?;
        Ok(feed)
    }

    fn offer(&self, observation: Observation) {
        let (lock, wake) = &*self.inbox;
        let mut inbox = lock.lock().unwrap();
        inbox.sequence += 1;
        inbox.observation = observation;
        wake.notify_one();
    }

    pub(super) fn submit(&self, input: Arc<MeasuredInput>, refresh: bool) {
        self.offer(Observation::Capture { input, refresh });
    }

    pub(super) fn unavailable(&self, reason: String) {
        self.offer(Observation::Unavailable(reason));
    }

    fn run(self, url: String, sources: Vec<Source>) {
        let inventory: HashMap<_, _> = sources.into_iter().map(|s| (s.id.clone(), s)).collect();
        let (lock, wake) = &*self.inbox;
        let mut publisher = None;
        let mut sequence = 0;
        let mut record = Envelope::unavailable("startup".into());
        let mut previous_scalars = None;
        let mut committed = false;
        let mut last_native = Instant::now();
        loop {
            let next = {
                let inbox = lock.lock().unwrap();
                let (inbox, _) = wake
                    .wait_timeout_while(inbox, Duration::from_millis(250), |i| {
                        i.sequence == sequence
                    })
                    .unwrap();
                (inbox.sequence != sequence).then(|| (inbox.sequence, inbox.observation.clone()))
            };
            if let Some((id, observation)) = next {
                sequence = id;
                record = match observation {
                    Observation::Unavailable(reason) => Envelope::unavailable(reason),
                    Observation::Capture { input, refresh } => {
                        Envelope::capture(&input, refresh, &inventory)
                    }
                };
                committed = false;
                if lock.lock().unwrap().sequence != sequence {
                    continue;
                }
            }

            let result = (|| -> Result<()> {
                if publisher.is_none() {
                    let mut output = Publisher::connect_for(&url, &KEYS)?;
                    // On a lost acknowledgement or a Redis restart, restore the
                    // latest result only if this exact entry is no longer there.
                    if record.published_at_ms != 0 {
                        let existing = redis_io::latest(
                            output.connection(),
                            &format!("{PREFIX}INJ:RESULT_R"),
                        )?;
                        let bytes = serde_json::to_vec(&record)?;
                        let found = existing.as_ref().and_then(|e| redis_io::payload(&e.1).ok())
                            == Some(bytes.as_slice());
                        if !committed && !found {
                            // The earlier attempt did not reach this Redis instance.
                            record.published_at_ms = 0;
                        }
                        committed = found;
                    }
                    previous_scalars = None;
                    publisher = Some(output);
                }
                let now = now_ms();
                let current = record.current(now);
                if committed
                    && previous_scalars == Some(current)
                    && last_native.elapsed() < Duration::from_secs(1)
                {
                    return Ok(());
                }
                if !committed && record.published_at_ms == 0 {
                    record.published_at_ms = now;
                }
                let values = record.values(current, !committed)?;
                publisher.as_mut().unwrap().publish(&values)?;
                last_native = Instant::now();
                previous_scalars = Some(current);
                committed = true;
                Ok(())
            })();
            if let Err(error) = result {
                eprintln!("injection publication unavailable: {error:#}");
                publisher = None;
                thread::sleep(Duration::from_secs(1));
            }
        }
    }
}

#[derive(Serialize)]
struct LiveSource {
    #[serde(flatten)]
    provenance: SourceProvenance,
    source_endpoint: String,
    intensity_endpoint: String,
    intensity_key: String,
}

#[derive(Serialize)]
struct Envelope {
    schema_version: u32,
    algorithm: &'static str,
    software_version: String,
    result_kind: &'static str,
    acquisition_id: String,
    source_time_ms: u64,
    captured_at_ms: u64,
    processed_at_ms: u64,
    published_at_ms: u64,
    stale_after_ms: u64,
    synthetic: bool,
    sources: Vec<LiveSource>,
    injection: Option<InjectionResult>,
    warnings: Vec<String>,
}

impl Envelope {
    fn unavailable(reason: String) -> Self {
        Self {
            schema_version: 1,
            algorithm: injection::ALGORITHM,
            software_version: super::runtime::software_version(),
            result_kind: "unavailable",
            acquisition_id: String::new(),
            source_time_ms: 0,
            captured_at_ms: 0,
            processed_at_ms: now_ms(),
            published_at_ms: 0,
            stale_after_ms: STALE_MS,
            synthetic: false,
            sources: Vec::new(),
            injection: None,
            warnings: vec![reason],
        }
    }

    fn capture(input: &MeasuredInput, refresh: bool, inventory: &HashMap<String, Source>) -> Self {
        let injection = input.injection().cloned();
        let sources = input
            .traces
            .iter()
            .map(|trace| {
                // Only validated inventory sources enter the live acquisition loop.
                let source = &inventory[&trace.id];
                let endpoint = source.url();
                LiveSource {
                    provenance: SourceProvenance::from(trace),
                    source_endpoint: endpoint.clone(),
                    intensity_endpoint: endpoint,
                    intensity_key: source.intensity_key.clone(),
                }
            })
            .collect();
        let mut warnings = input.warnings.clone();
        if injection.is_none() {
            warnings.push("injection estimator failed".into());
        }
        Self {
            schema_version: 1,
            algorithm: injection::ALGORITHM,
            software_version: super::runtime::software_version(),
            result_kind: if refresh { "source_refresh" } else { "live" },
            acquisition_id: input.acquisition_id.clone(),
            source_time_ms: input.source_time_ms,
            captured_at_ms: input.captured_at_ms,
            processed_at_ms: now_ms(),
            published_at_ms: 0,
            stale_after_ms: STALE_MS,
            synthetic: input.synthetic,
            sources,
            injection,
            warnings,
        }
    }

    fn current(&self, now: u64) -> bool {
        self.source_time_ms != 0
            && !self.synthetic
            && self.source_time_ms <= self.captured_at_ms.saturating_add(25)
            && self.source_time_ms <= now.saturating_add(25)
            && now.saturating_sub(self.source_time_ms) <= self.stale_after_ms
    }

    fn values(
        &self,
        current: bool,
        include_envelope: bool,
    ) -> Result<Vec<(&'static str, Vec<u8>)>> {
        let mut values = vec![
            (KEYS[1], self.source_time_ms.to_le_bytes().to_vec()),
            (KEYS[2], self.published_at_ms.to_le_bytes().to_vec()),
        ];
        if include_envelope {
            values.push((KEYS[0], serde_json::to_vec(self)?));
        }
        for (name, keys) in [("H", &KEYS[3..6]), ("V", &KEYS[6..9])] {
            let product = self.injection.as_ref();
            let plane = product.and_then(|r| r.planes.get(name));
            let value = plane
                .filter(|p| {
                    current
                        && p.state == "valid"
                        && product.is_some_and(|r| r.beam_evidence == "paired_live_intensity")
                })
                .and_then(|p| p.delta_q)
                .filter(|q| q.is_finite());
            let support = plane.map_or(0, |p| p.early.n_channels.min(p.late.n_channels)) as u32;
            values.push((keys[0], value.unwrap_or(f64::NAN).to_le_bytes().to_vec()));
            values.push((keys[1], u32::from(value.is_some()).to_le_bytes().to_vec()));
            values.push((keys[2], support.to_le_bytes().to_vec()));
        }
        Ok(values)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn input() -> SpillInput {
        SpillInput {
            schema_version: 1,
            acquisition_id: "100000-a".into(),
            source_time_ms: 100_000,
            captured_at_ms: 100_125,
            synthetic: false,
            traces: vec![],
            warnings: vec![],
        }
    }

    fn scalars(record: &Envelope, now: u64) -> (f64, u32, u32) {
        let values: BTreeMap<_, _> = record
            .values(record.current(now), false)
            .unwrap()
            .into_iter()
            .collect();
        assert!(!values.contains_key("INJ:RESULT_R"));
        let q = f64::from_le_bytes(values["INJ:H:DQ_R"].as_slice().try_into().unwrap());
        let valid = u32::from_le_bytes(values["INJ:H:VALID_R"].as_slice().try_into().unwrap());
        let support = u32::from_le_bytes(values["INJ:H:SUPPORT_R"].as_slice().try_into().unwrap());
        (q, valid, support)
    }

    #[test]
    fn current_scalar_requires_fresh_real_beam_and_the_matching_gate() {
        let mut record = Envelope::capture(&MeasuredInput::new(input()), false, &HashMap::new());
        let product = record.injection.as_mut().unwrap();
        let plane = product.planes.get_mut("H").unwrap();
        plane.state = "valid".into();
        plane.delta_q = Some(-0.007);
        plane.early.n_channels = 40;
        plane.late.n_channels = 36;
        assert_eq!(scalars(&record, 100_500), (-0.007, 1, 36));
        for now in [99_974, 130_001] {
            let (q, valid, support) = scalars(&record, now);
            assert!(q.is_nan() && valid == 0 && support == 36);
        }
        record.synthetic = true;
        assert!(scalars(&record, 101_000).0.is_nan());
        record.synthetic = false;
        record.injection.as_mut().unwrap().beam_evidence = "archive_gate".into();
        assert!(scalars(&record, 101_000).0.is_nan());
        record.injection.as_mut().unwrap().beam_evidence = "paired_live_intensity".into();
        record.captured_at_ms = 90_000;
        assert!(scalars(&record, 101_000).0.is_nan());
        let startup = Envelope::unavailable("awaiting source".into());
        let (q, valid, support) = scalars(&startup, 101_000);
        assert!(q.is_nan() && valid == 0 && support == 0);
    }
}
