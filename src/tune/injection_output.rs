//! Independent publication of the fixed-window injection measurement.
use std::collections::HashMap;
use std::ops::Deref;
use std::sync::{Arc, Condvar, Mutex, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::Serialize;

use super::injection::{self, InjectionResult};
use super::redis_io::{self, PREFIX, Publisher, now_ms};
use super::runtime::Source;
use super::{SourceProvenance, SpillInput};

const STALE_MS: u64 = 30_000;
const SKIPPED_KEY: &str = "INJ:SKIPPED_R";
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
    reader: Option<Arc<super::injection_modes::ModeReader>>,
    modes: OnceLock<super::InjectionModes>,
}

impl MeasuredInput {
    pub(super) fn new(input: SpillInput) -> Self {
        Self {
            input,
            injection: OnceLock::new(),
            reader: None,
            modes: OnceLock::new(),
        }
    }

    pub(super) fn live(input: SpillInput, reader: Arc<super::injection_modes::ModeReader>) -> Self {
        Self {
            reader: Some(reader),
            ..Self::new(input)
        }
    }

    pub(super) fn persist(&self, path: &std::path::Path) -> Result<()> {
        // Live inputs carry the proof fetched by the independent worker. Borrow
        // multi-megabyte waveforms during serialization. Restored records already
        // contain their proof and must never query today's mode.
        #[derive(Serialize)]
        struct Retained<'a> {
            #[serde(flatten)]
            input: &'a SpillInput,
            injection_modes: &'a super::InjectionModes,
        }
        match self.modes.get() {
            Some(modes) => super::runtime::atomic_json(
                path,
                &Retained {
                    input: &self.input,
                    injection_modes: modes,
                },
            ),
            None => super::runtime::atomic_json(path, &self.input),
        }
    }

    pub(super) fn spill(&self) -> &SpillInput {
        &self.input
    }

    pub(super) fn live_source(&self) -> bool {
        self.reader.is_some()
    }

    pub(super) fn modes(&self) -> Option<&super::InjectionModes> {
        match &self.reader {
            Some(reader) => Some(self.modes.get_or_init(|| reader.read(&self.input))),
            None => self.input.injection_modes.as_ref(),
        }
    }

    pub(super) fn injection(&self) -> Option<&InjectionResult> {
        self.injection
            .get_or_init(|| {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match self.modes() {
                    Some(proof) => injection::measure_qualified(&self.input, proof),
                    None => injection::measure(&self.input),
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
    claimed: bool,
    observation: Observation,
}

#[derive(Clone)]
pub(super) struct FastFeed {
    inbox: Arc<(Mutex<Inbox>, Condvar)>,
    inventory: Arc<HashMap<String, Source>>,
    audit: mpsc::SyncSender<Envelope>,
}

impl FastFeed {
    pub(super) fn start(url: String, sources: Vec<Source>) -> Result<Self> {
        let initial = Inbox {
            sequence: 1,
            claimed: false,
            observation: Observation::Unavailable("awaiting a new source capture".into()),
        };
        let (audit, skipped) = mpsc::sync_channel(512);
        let audit_url = url.clone();
        thread::Builder::new()
            .name("injection-skipped".into())
            .spawn(move || publish_skipped(audit_url, skipped))?;
        let feed = Self {
            inbox: Arc::new((Mutex::new(initial), Condvar::new())),
            inventory: Arc::new(sources.into_iter().map(|s| (s.id.clone(), s)).collect()),
            audit,
        };
        let worker = feed.clone();
        thread::Builder::new()
            .name("injection-publication".into())
            .spawn(move || worker.run(url))?;
        Ok(feed)
    }

    fn offer(&self, observation: Observation) {
        let (lock, wake) = &*self.inbox;
        let mut inbox = lock.lock().unwrap();
        if !inbox.claimed
            && let Observation::Capture { input, .. } = &inbox.observation
        {
            self.skipped(
                Envelope::metadata(input, &self.inventory),
                "newer event replaced pending acquisition",
            );
        }
        inbox.sequence += 1;
        inbox.claimed = false;
        inbox.observation = observation;
        wake.notify_one();
    }

    pub(super) fn submit(&self, input: Arc<MeasuredInput>, refresh: bool) {
        self.offer(Observation::Capture { input, refresh });
    }

    pub(super) fn unavailable(&self, reason: String) {
        self.offer(Observation::Unavailable(reason));
    }

    fn skipped(&self, mut record: Envelope, reason: &str) {
        if record.acquisition_id.is_empty() {
            return;
        }
        record.result_kind = if record.published_at_ms == 0 {
            "superseded"
        } else {
            "skipped"
        };
        record.injection = None;
        record.published_at_ms = 0;
        record.warnings.push(reason.into());
        if let Err(error) = self.audit.try_send(record) {
            eprintln!(
                "injection skipped-event audit unavailable for {}: buffer full or disconnected",
                match error {
                    mpsc::TrySendError::Full(row) | mpsc::TrySendError::Disconnected(row) =>
                        row.acquisition_id,
                }
            );
        }
    }

    fn run(self, url: String) {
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
                let (mut inbox, _) = wake
                    .wait_timeout_while(inbox, Duration::from_millis(250), |i| {
                        i.sequence == sequence
                    })
                    .unwrap();
                (inbox.sequence != sequence).then(|| {
                    inbox.claimed = true;
                    (inbox.sequence, inbox.observation.clone())
                })
            };
            if let Some((id, observation)) = next {
                sequence = id;
                let next_record = match observation {
                    Observation::Unavailable(reason) => Envelope::unavailable(reason),
                    Observation::Capture { input, refresh } => {
                        Envelope::capture(&input, refresh, &self.inventory)
                    }
                };
                let previous = std::mem::replace(&mut record, next_record);
                if !committed {
                    self.skipped(
                        previous,
                        "newer event arrived before confirmed injection publication",
                    );
                }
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
                if committed && previous_scalars == Some(current) {
                    if last_native.elapsed() >= Duration::from_secs(1) {
                        // Probe transport without creating additional plot points.
                        redis::cmd("PING")
                            .query::<String>(publisher.as_mut().unwrap().connection())?;
                        last_native = Instant::now();
                    }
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

// Independent audit connection: a stalled audit sink cannot hold up native
// measurements. The queue contains metadata only, never the raw waveform.
fn publish_skipped(url: String, skipped: mpsc::Receiver<Envelope>) {
    let mut publisher = None;
    for mut record in skipped {
        loop {
            let result = (|| -> Result<()> {
                if publisher.is_none() {
                    let mut restored = Publisher::connect_for(&url, &[SKIPPED_KEY])?;
                    if record.published_at_ms != 0 {
                        let existing = redis_io::latest(
                            restored.connection(),
                            &format!("{PREFIX}{SKIPPED_KEY}"),
                        )?;
                        let bytes = serde_json::to_vec(&record)?;
                        if existing
                            .as_ref()
                            .and_then(|entry| redis_io::payload(&entry.1).ok())
                            == Some(bytes.as_slice())
                        {
                            publisher = Some(restored);
                            return Ok(());
                        }
                    }
                    publisher = Some(restored);
                }
                if record.published_at_ms == 0 {
                    record.published_at_ms = now_ms();
                }
                let bytes = serde_json::to_vec(&record)?;
                publisher
                    .as_mut()
                    .unwrap()
                    .publish(&[(SKIPPED_KEY, bytes)])?;
                Ok(())
            })();
            match result {
                Ok(()) => break,
                Err(error) => {
                    eprintln!("skipped injection audit retry: {error:#}");
                    publisher = None;
                    thread::sleep(Duration::from_secs(1));
                }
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
        let mut record = Self::metadata(input, inventory);
        record.injection = input.injection().cloned();
        record.processed_at_ms = now_ms();
        record.result_kind = if refresh { "source_refresh" } else { "live" };
        if record.injection.is_none() {
            record.warnings.push("injection estimator failed".into());
        }
        record
    }

    fn metadata(input: &MeasuredInput, inventory: &HashMap<String, Source>) -> Self {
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
        Self {
            schema_version: 1,
            algorithm: injection::ALGORITHM,
            software_version: super::runtime::software_version(),
            result_kind: "superseded",
            acquisition_id: input.acquisition_id.clone(),
            source_time_ms: input.source_time_ms,
            captured_at_ms: input.captured_at_ms,
            processed_at_ms: now_ms(),
            published_at_ms: 0,
            stale_after_ms: STALE_MS,
            synthetic: input.synthetic,
            sources,
            injection: None,
            warnings: input.warnings.clone(),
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
                        && product.is_some_and(|r| {
                            r.beam_evidence == "paired_live_intensity"
                                && r.mode_evidence
                                    .as_ref()
                                    .is_some_and(|proof| proof.global.qualified)
                        })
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
            injection_modes: None,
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
    fn superseded_capture_retains_identity_without_running_or_publishing_a_measurement() {
        let (audit, receiver) = mpsc::sync_channel(2);
        let feed = FastFeed {
            inbox: Arc::new((
                Mutex::new(Inbox {
                    sequence: 1,
                    claimed: false,
                    observation: Observation::Unavailable("startup".into()),
                }),
                Condvar::new(),
            )),
            inventory: Arc::new(HashMap::new()),
            audit,
        };
        let first = Arc::new(MeasuredInput::new(input()));
        feed.submit(Arc::clone(&first), false);
        let mut next = input();
        next.acquisition_id = "100015-b".into();
        next.source_time_ms = 100_015;
        feed.submit(Arc::new(MeasuredInput::new(next)), false);
        let skipped = receiver.try_recv().unwrap();
        assert_eq!(skipped.result_kind, "superseded");
        assert_eq!(skipped.acquisition_id, first.acquisition_id);
        assert_eq!(skipped.source_time_ms, first.source_time_ms);
        assert!(skipped.injection.is_none() && first.injection.get().is_none());
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn current_scalar_requires_fresh_real_beam_and_the_matching_gate() {
        let mut record = Envelope::capture(&MeasuredInput::new(input()), false, &HashMap::new());
        let product = record.injection.as_mut().unwrap();
        product.mode_evidence = Some(super::super::InjectionModes {
            interval_start_ms: 98_000,
            interval_end_ms: 102_000,
            global: crate::archive::gate::ModeEvidence {
                qualified: true,
                reason: "test".into(),
                samples: vec![],
            },
            digitizers: BTreeMap::new(),
        });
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
