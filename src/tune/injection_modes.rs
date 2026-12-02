//! Retrieve the same acquisition-time mode evidence as the position archive.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use rayon::prelude::*;

use super::redis_io::{now_ms, stream_id};
use super::runtime::{SourceConfig, redis_url};
use super::{InjectionModes, SpillInput};
use crate::archive::runtime::{
    ArchivePolicy, MODE_KEY, Remote, mode_history, unknown_mode, waveform_mode_interval,
};

pub(super) struct ModeReader {
    policy: ArchivePolicy,
    pool: rayon::ThreadPool,
    boards: BTreeMap<String, Mutex<Remote>>,
    global: Option<(String, Mutex<Remote>)>,
}

impl ModeReader {
    pub(super) fn new(config: &SourceConfig) -> Result<Self> {
        Self::with_policy(config, ArchivePolicy::default())
    }

    pub(super) fn with_policy(config: &SourceConfig, policy: ArchivePolicy) -> Result<Self> {
        let mut urls: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for source in &config.sources {
            urls.entry(source.digitizer.clone())
                .or_default()
                .insert(source.url());
        }
        let boards = urls
            .into_iter()
            .filter_map(|(id, mut urls)| {
                if urls.len() != 1 {
                    return None;
                }
                Some((id, Mutex::new(Remote::new(urls.pop_first().unwrap()))))
            })
            .collect();
        let global = config.test_mode.as_ref().map(|s| {
            (
                s.key.clone(),
                Mutex::new(Remote::new(redis_url(&s.host, s.port, s.db))),
            )
        });
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(policy.reader_threads)
            .thread_name(|i| format!("injection-mode-{i}"))
            .build()?;
        Ok(Self {
            policy,
            pool,
            boards,
            global,
        })
    }

    pub(super) fn read(&self, input: &SpillInput) -> InjectionModes {
        let mut low = u64::MAX;
        let mut high = 0;
        let mut samples = 0;
        let mut present = BTreeSet::new();
        for trace in &input.traces {
            // Live SpillInputs have already passed validate_input.
            if let Ok((ms, _)) = stream_id(&trace.source_stream_id) {
                low = low.min(ms);
                high = high.max(ms);
                samples = samples.max(trace.samples.len());
                present.insert(&trace.digitizer);
            }
        }
        let (start, end) = waveform_mode_interval(low, high, samples, &self.policy);
        let mut proof = InjectionModes {
            interval_start_ms: start,
            interval_end_ms: end,
            global: unknown_mode("missing_global_mode_source"),
            digitizers: BTreeMap::new(),
        };
        for &id in &present {
            if !self.boards.contains_key(id) {
                proof.digitizers.insert(
                    id.clone(),
                    unknown_mode("ambiguous_digitizer_mode_endpoint"),
                );
            }
        }
        if present.is_empty() || high > now_ms().saturating_add(25) {
            proof.global = unknown_mode("empty_or_future_acquisition");
            return proof;
        }
        let max_gap = self.policy.mode_max_gap_ms;
        let now = now_ms();
        let deadline = Instant::now()
            + Duration::from_millis(end.saturating_add(max_gap).saturating_sub(now).min(10_000));
        // Query retained old captures once as well. A strictly bounded I/O budget
        // also applies when the recording is older than the trailing poll deadline.
        let io_deadline = deadline.max(Instant::now() + Duration::from_secs(3));
        if end > now {
            thread::sleep(Duration::from_millis(end.saturating_sub(now).min(10_000)));
        }
        let mut pending: Vec<_> = self
            .boards
            .iter()
            .filter(|(id, _)| present.contains(id))
            .collect();
        loop {
            if now_ms() < end {
                proof.global = unknown_mode("mode_interval_has_not_ended");
                return proof;
            }
            let (global, boards) = self.pool.install(|| {
                rayon::join(
                    || {
                        self.global.as_ref().map(|(key, remote)| {
                            mode_history(
                                &mut remote.lock().unwrap(),
                                key,
                                start,
                                end,
                                false,
                                max_gap,
                            )
                        })
                    },
                    || {
                        pending
                            .par_iter()
                            .map(|(id, remote)| {
                                let evidence = if Instant::now() <= io_deadline {
                                    mode_history(
                                        &mut remote.lock().unwrap(),
                                        MODE_KEY,
                                        start,
                                        end,
                                        true,
                                        max_gap,
                                    )
                                } else {
                                    unknown_mode("board_mode_read_deadline")
                                };
                                ((*id).clone(), evidence)
                            })
                            .collect::<Vec<_>>()
                    },
                )
            });
            if let Some(global) = global {
                proof.global = global;
            }
            proof.digitizers.extend(boards);
            pending
                .retain(|(id, _)| proof.digitizers[*id].reason == "missing_mode_trailing_sample");
            if pending.is_empty() || Instant::now() >= deadline {
                return proof;
            }
            thread::sleep(
                Duration::from_millis(self.policy.poll_interval_ms)
                    .min(deadline.saturating_duration_since(Instant::now())),
            );
        }
    }
}
