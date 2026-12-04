//! Position-archive qualification from transient raw-intensity and mode evidence.
//!
//! A passing window uses a fixed H/V channel pair on each of a fixed set of
//! digitizers in distinct houses. Samples outside the qualified raw prefix never
//! contribute. Search limits fail closed rather than accepting an incomplete
//! search. The caller establishes exact position/intensity pairing and complete
//! mode-stream retrieval; these functions do not read Redis or change controls.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use super::SOURCE_COUNT;

pub(crate) const GATE_VERSION: &str = "raw-intensity-fixed-pairs-v1";
const QUALIFIED_MAX_TURNS: usize = 50_000;
const MAX_TRACES: usize = 512;
const MAX_PAIRS: usize = 512;
// Bound pathological, individually plausible but mutually inconsistent masks.
// This counts intersections of 64-turn words, not just completed combinations.
const MAX_SEARCH_WORDS: usize = 8_000_000;
const MAX_MODE_SAMPLES: usize = 65_536;

/// The archive retains threshold decisions for stored turns 1 through 1000.
pub const EARLY_INTENSITY_TURNS: usize = 1000;
pub const EARLY_INTENSITY_VERSION: &str = "raw-intensity-threshold-mask-v1";

/// Beam evidence from one exact-ID raw intensity partner. Bit zero of the
/// first byte corresponds to stored turn 1. A zero above-threshold bit is a
/// measured weak turn unless the nonfinite mask marks the sample unavailable.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SourceIntensitySupport {
    stream_id: String,
    threshold: f64,
    turn_count: usize,
    #[serde(rename = "above_threshold_hex", serialize_with = "serialize_mask")]
    above_threshold: Vec<u8>,
    #[serde(
        rename = "nonfinite_hex",
        serialize_with = "serialize_mask",
        skip_serializing_if = "Vec::is_empty"
    )]
    nonfinite: Vec<u8>,
}

fn serialize_mask<S: serde::Serializer>(mask: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(mask.len() * 2);
    for byte in mask {
        text.push(HEX[(byte >> 4) as usize] as char);
        text.push(HEX[(byte & 15) as usize] as char);
    }
    serializer.serialize_str(&text)
}

fn decode_mask(text: &str, turns: usize) -> Result<Vec<u8>> {
    ensure!(
        text.len() == turns.div_ceil(8) * 2
            && text
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
        "invalid early intensity mask length or hex encoding"
    );
    let bytes = (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16))
        .collect::<Result<Vec<_>, _>>()?;
    if !turns.is_multiple_of(8) {
        ensure!(
            bytes.last().is_some_and(|b| b >> (turns % 8) == 0),
            "early intensity mask has set padding bits"
        );
    }
    Ok(bytes)
}

fn canonical_stream_id(id: &str) -> bool {
    let Some((ms, seq)) = id.split_once('-') else {
        return false;
    };
    [ms, seq].iter().all(|&part| {
        part.len() <= 20
            && part
                .parse::<u64>()
                .is_ok_and(|value| value.to_string() == part)
    })
}

impl SourceIntensitySupport {
    /// Callers verify the original source, position/intensity payload lengths,
    /// acquisition mode and (for recovered data) checksums before using this.
    pub fn from_raw(
        position_stream_id: &str,
        intensity_stream_id: &str,
        threshold: f64,
        intensity: &[f32],
    ) -> Option<Self> {
        if position_stream_id != intensity_stream_id
            || !canonical_stream_id(position_stream_id)
            || !threshold.is_finite()
            || threshold < 0.0
            || intensity.is_empty()
        {
            return None;
        }
        let turn_count = intensity.len().min(EARLY_INTENSITY_TURNS);
        let bytes = turn_count.div_ceil(8);
        let mut above_threshold = vec![0; bytes];
        let mut nonfinite = Vec::new();
        for (turn, &sample) in intensity[..turn_count].iter().enumerate() {
            let bit = 1 << (turn % 8);
            if !sample.is_finite() {
                if nonfinite.is_empty() {
                    nonfinite.resize(bytes, 0);
                }
                nonfinite[turn / 8] |= bit;
            } else if f64::from(sample) > threshold {
                above_threshold[turn / 8] |= bit;
            }
        }
        Some(Self {
            stream_id: intensity_stream_id.into(),
            threshold,
            turn_count,
            above_threshold,
            nonfinite,
        })
    }

    pub(super) fn from_archive(row: &serde_json::Value) -> Result<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Record<'a> {
            stream_id: &'a str,
            threshold: f64,
            turn_count: usize,
            above_threshold_hex: &'a str,
            #[serde(default)]
            nonfinite_hex: Option<&'a str>,
        }
        let wire = Record::deserialize(row)?;
        ensure!(
            (1..=EARLY_INTENSITY_TURNS).contains(&wire.turn_count)
                && canonical_stream_id(wire.stream_id)
                && wire.threshold.is_finite()
                && wire.threshold >= 0.0,
            "invalid early intensity source ID, threshold or turn count"
        );
        let above_threshold = decode_mask(wire.above_threshold_hex, wire.turn_count)?;
        let nonfinite = match wire.nonfinite_hex {
            Some(text) => decode_mask(text, wire.turn_count)?,
            None => {
                ensure!(
                    row.get("nonfinite_hex").is_none(),
                    "null early intensity nonfinite mask"
                );
                Vec::new()
            }
        };
        ensure!(
            above_threshold
                .iter()
                .zip(&nonfinite)
                .all(|(a, b)| a & b == 0),
            "nonfinite intensity marked above threshold"
        );
        Ok(Self {
            stream_id: wire.stream_id.into(),
            threshold: wire.threshold,
            turn_count: wire.turn_count,
            above_threshold,
            nonfinite,
        })
    }

    pub fn intensity_stream_id(&self) -> &str {
        &self.stream_id
    }

    pub fn threshold(&self) -> f64 {
        self.threshold
    }

    pub fn turn_count(&self) -> usize {
        self.turn_count
    }

    pub(super) fn mask_bytes(&self) -> usize {
        self.above_threshold.len() + self.nonfinite.len()
    }

    /// Zero-based stored turn. Missing or nonfinite measurements return None.
    pub fn turn_supported(&self, turn: usize) -> Option<bool> {
        if turn >= self.turn_count {
            return None;
        }
        let bit = 1 << (turn % 8);
        if self
            .nonfinite
            .get(turn / 8)
            .is_some_and(|byte| byte & bit != 0)
        {
            return None;
        }
        Some(self.above_threshold[turn / 8] & bit != 0)
    }

    /// An eligible window is fully measured, finite, and strictly above the
    /// recorded threshold on at least 95% of its turns, as in the live fit.
    pub fn window_supported(&self, start: usize, len: usize) -> Option<bool> {
        let end = start.checked_add(len)?;
        if len == 0 || end > self.turn_count {
            return None;
        }
        let mut above = 0;
        for turn in start..end {
            above += usize::from(self.turn_supported(turn)?);
        }
        Some(above * 20 >= len * 19)
    }
}

#[derive(Debug, Clone)]
pub struct EarlyIntensityEvidence {
    sources: BTreeMap<String, SourceIntensitySupport>,
}

impl EarlyIntensityEvidence {
    pub fn from_sources(sources: BTreeMap<String, SourceIntensitySupport>) -> Option<Self> {
        if !(1..=SOURCE_COUNT).contains(&sources.len())
            || sources.keys().any(|id| id.is_empty() || id.len() > 64)
        {
            return None;
        }
        Some(Self { sources })
    }

    /// Use the capture-time threshold when replay has only the verified manifest.
    pub fn recorded_source(
        &self,
        id: &str,
        position_stream_id: &str,
    ) -> Option<&SourceIntensitySupport> {
        self.sources
            .get(id)
            .filter(|proof| proof.stream_id == position_stream_id)
    }

    /// A differently configured threshold requires the original intensity samples.
    pub fn source(
        &self,
        id: &str,
        position_stream_id: &str,
        threshold: f64,
    ) -> Option<&SourceIntensitySupport> {
        self.recorded_source(id, position_stream_id)
            .filter(|proof| proof.threshold == threshold)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GatePolicy {
    pub window_turns: usize,
    pub required_turns: usize,
    pub max_turns: usize,
    pub required_houses: usize,
}

impl Default for GatePolicy {
    fn default() -> Self {
        Self {
            window_turns: 512,
            required_turns: 487,
            max_turns: QUALIFIED_MAX_TURNS,
            required_houses: 3,
        }
    }
}

pub struct GateTrace<'a> {
    pub id: &'a str,
    pub digitizer: &'a str,
    pub house: &'a str,
    pub plane: &'a str,
    pub threshold: f64,
    pub intensity: &'a [f32],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BeamEvidence {
    pub passed: bool,
    pub reason: String,
    pub gate_version: String,
    pub window_start: Option<usize>,
    pub window_end: Option<usize>,
    pub joint_supported_turns: usize,
    pub channels: Vec<String>,
    pub digitizers: Vec<String>,
    pub houses: Vec<String>,
    pub thresholds: BTreeMap<String, f64>,
}

impl BeamEvidence {
    fn rejected(reason: &str) -> Self {
        Self {
            passed: false,
            reason: reason.into(),
            gate_version: GATE_VERSION.into(),
            window_start: None,
            window_end: None,
            joint_supported_turns: 0,
            channels: Vec::new(),
            digitizers: Vec::new(),
            houses: Vec::new(),
            thresholds: BTreeMap::new(),
        }
    }
}

struct Channel<'a> {
    trace: &'a GateTrace<'a>,
    bits: Vec<u64>,
    len: usize,
}

struct Pair<'a> {
    h: &'a GateTrace<'a>,
    v: &'a GateTrace<'a>,
    bits: Vec<u64>,
    len: usize,
}

fn bit(words: &[u64], turn: usize) -> usize {
    words
        .get(turn / 64)
        .map_or(0, |word| ((word >> (turn % 64)) & 1) as usize)
}

fn window_words(words: &[u64], start: usize, len: usize) -> Vec<u64> {
    let offset = start % 64;
    let first = start / 64;
    let mut out = Vec::with_capacity(len.div_ceil(64));
    for i in 0..len.div_ceil(64) {
        let low = words.get(first + i).copied().unwrap_or(0);
        let mut value = low >> offset;
        if offset != 0 {
            value |= words.get(first + i + 1).copied().unwrap_or(0) << (64 - offset);
        }
        out.push(value);
    }
    if len % 64 != 0 {
        *out.last_mut().expect("nonempty window") &= (1_u64 << (len % 64)) - 1;
    }
    out
}

fn word_count(words: &[u64]) -> usize {
    words.iter().map(|word| word.count_ones() as usize).sum()
}

enum SearchResult {
    Found(Vec<usize>, usize),
    Absent,
    Exhausted,
}

struct WindowSearch<'a> {
    groups: &'a [Vec<usize>],
    masks: &'a BTreeMap<usize, Vec<u64>>,
    required_houses: usize,
    required_turns: usize,
    window_turns: usize,
    words_left: &'a mut usize,
}

impl WindowSearch<'_> {
    fn visit(
        &mut self,
        first_house: usize,
        chosen: &mut Vec<usize>,
        joint: Option<&[u64]>,
    ) -> SearchResult {
        let needed = self.required_houses - chosen.len();
        for house in first_house..=self.groups.len() - needed {
            for &pair in &self.groups[house] {
                let mask = &self.masks[&pair];
                let mut next = Vec::with_capacity(mask.len());
                let mut count = 0;
                let mut failures = 0;
                for (word_index, &value) in mask.iter().enumerate() {
                    if *self.words_left == 0 {
                        return SearchResult::Exhausted;
                    }
                    *self.words_left -= 1;
                    let value = joint.map_or(value, |prior| prior[word_index] & value);
                    count += value.count_ones() as usize;
                    let valid_bits = (self.window_turns - word_index * 64).min(64);
                    failures += valid_bits - value.count_ones() as usize;
                    if failures > self.window_turns - self.required_turns {
                        break;
                    }
                    next.push(value);
                }
                if count < self.required_turns || next.len() != mask.len() {
                    continue;
                }
                chosen.push(pair);
                if chosen.len() == self.required_houses {
                    return SearchResult::Found(chosen.clone(), count);
                }
                match self.visit(house + 1, chosen, Some(&next)) {
                    SearchResult::Absent => {}
                    found => return found,
                }
                chosen.pop();
            }
        }
        SearchResult::Absent
    }
}

/// Evaluate beam evidence only; exact event IDs, mode and payload qualification
/// remain independent prerequisites enforced by the archive collector.
pub fn evaluate(traces: &[GateTrace<'_>], policy: &GatePolicy) -> BeamEvidence {
    if policy.window_turns == 0
        || policy.required_turns == 0
        || policy.required_turns > policy.window_turns
        || policy.max_turns < policy.window_turns
        || policy.max_turns > QUALIFIED_MAX_TURNS
        || policy.required_houses == 0
        || policy.required_houses > 6
    {
        return BeamEvidence::rejected("invalid_gate_policy");
    }
    if traces.len() > MAX_TRACES {
        return BeamEvidence::rejected("gate_inventory_limit_exceeded");
    }
    let mut ids = BTreeSet::new();
    let mut board_houses = BTreeMap::new();
    for trace in traces {
        if trace.id.is_empty()
            || trace.digitizer.is_empty()
            || trace.house.is_empty()
            || !matches!(trace.plane, "H" | "V")
            || !trace.threshold.is_finite()
            || trace.threshold < 0.0
        {
            return BeamEvidence::rejected("invalid_gate_trace_metadata");
        }
        if !ids.insert(trace.id) {
            return BeamEvidence::rejected("duplicate_gate_channel");
        }
        if let Some(prior) = board_houses.insert(trace.digitizer, trace.house)
            && prior != trace.house
        {
            return BeamEvidence::rejected("inconsistent_digitizer_house");
        }
    }

    let mut channels = BTreeMap::<(&str, &str, &str), Vec<Channel<'_>>>::new();
    for trace in traces {
        let len = trace.intensity.len().min(policy.max_turns);
        if len < policy.window_turns {
            continue;
        }
        let mut bits = vec![0_u64; len.div_ceil(64)];
        for (turn, &value) in trace.intensity[..len].iter().enumerate() {
            if value.is_finite() && f64::from(value) > trace.threshold {
                bits[turn / 64] |= 1_u64 << (turn % 64);
            }
        }
        channels
            .entry((trace.house, trace.digitizer, trace.plane))
            .or_default()
            .push(Channel { trace, bits, len });
    }
    for group in channels.values_mut() {
        group.sort_by_key(|channel| channel.trace.id);
    }
    let mut pairs = Vec::new();
    let mut by_house = BTreeMap::<&str, Vec<usize>>::new();
    for (&(house, digitizer, plane), hs) in &channels {
        if plane != "H" {
            continue;
        }
        let Some(vs) = channels.get(&(house, digitizer, "V")) else {
            continue;
        };
        for h in hs {
            for v in vs {
                if pairs.len() == MAX_PAIRS {
                    return BeamEvidence::rejected("gate_pair_limit_exceeded");
                }
                let len = h.len.min(v.len);
                let bits = h.bits.iter().zip(&v.bits).map(|(h, v)| h & v).collect();
                by_house.entry(house).or_default().push(pairs.len());
                pairs.push(Pair {
                    h: h.trace,
                    v: v.trace,
                    bits,
                    len,
                });
            }
        }
    }
    if by_house.len() < policy.required_houses {
        return BeamEvidence::rejected("insufficient_qualified_houses");
    }
    let max_len = pairs.iter().map(|pair| pair.len).max().unwrap_or(0);
    let mut counts: Vec<_> = pairs
        .iter()
        .map(|pair| word_count(&window_words(&pair.bits, 0, policy.window_turns)))
        .collect();
    let mut words_left = MAX_SEARCH_WORDS;
    for start in 0..=max_len - policy.window_turns {
        let end = start + policy.window_turns;
        if start != 0 {
            for (pair, count) in pairs.iter().zip(&mut counts) {
                *count -= bit(&pair.bits, start - 1);
                *count += bit(&pair.bits, end - 1);
            }
        }
        let groups: Vec<Vec<usize>> = by_house
            .values()
            .map(|group| {
                group
                    .iter()
                    .copied()
                    .filter(|&idx| pairs[idx].len >= end && counts[idx] >= policy.required_turns)
                    .collect()
            })
            .filter(|group: &Vec<_>| !group.is_empty())
            .collect();
        if groups.len() < policy.required_houses {
            continue;
        }
        let masks: BTreeMap<_, _> = groups
            .iter()
            .flatten()
            .map(|&idx| {
                (
                    idx,
                    window_words(&pairs[idx].bits, start, policy.window_turns),
                )
            })
            .collect();
        let result = WindowSearch {
            groups: &groups,
            masks: &masks,
            required_houses: policy.required_houses,
            required_turns: policy.required_turns,
            window_turns: policy.window_turns,
            words_left: &mut words_left,
        }
        .visit(0, &mut Vec::new(), None);
        match result {
            SearchResult::Found(selected, count) => {
                let mut result = BeamEvidence {
                    passed: true,
                    reason: "qualified_joint_beam_window".into(),
                    gate_version: GATE_VERSION.into(),
                    window_start: Some(start),
                    window_end: Some(end),
                    joint_supported_turns: count,
                    channels: Vec::new(),
                    digitizers: Vec::new(),
                    houses: Vec::new(),
                    thresholds: BTreeMap::new(),
                };
                for idx in selected {
                    let pair = &pairs[idx];
                    result.digitizers.push(pair.h.digitizer.into());
                    result.houses.push(pair.h.house.into());
                    for channel in [pair.h, pair.v] {
                        result.channels.push(channel.id.into());
                        result
                            .thresholds
                            .insert(channel.id.into(), channel.threshold);
                    }
                }
                return result;
            }
            SearchResult::Exhausted => {
                return BeamEvidence::rejected("gate_search_budget_exhausted");
            }
            SearchResult::Absent => {}
        }
    }
    BeamEvidence::rejected("insufficient_joint_beam_support")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModeSample {
    pub id: String,
    pub ms: u64,
    pub value: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModeEvidence {
    pub qualified: bool,
    pub reason: String,
    pub samples: Vec<ModeSample>,
}

impl ModeEvidence {
    fn rejected(reason: &str, samples: Vec<ModeSample>) -> Self {
        Self {
            qualified: false,
            reason: reason.into(),
            samples,
        }
    }
}

fn ordered_history(samples: &[ModeSample]) -> Result<Vec<ModeSample>, &'static str> {
    if samples.len() > MAX_MODE_SAMPLES {
        return Err("mode_history_limit_exceeded");
    }
    let mut ordered = Vec::with_capacity(samples.len());
    let mut seen = BTreeMap::<&str, (u64, Option<u32>)>::new();
    for sample in samples {
        let Some((ms, seq)) = sample.id.split_once('-') else {
            return Err("invalid_mode_sample_id");
        };
        let (Ok(ms), Ok(seq)) = (ms.parse::<u64>(), seq.parse::<u64>()) else {
            return Err("invalid_mode_sample_id");
        };
        if ms != sample.ms {
            return Err("inconsistent_mode_sample_time");
        }
        if let Some(prior) = seen.insert(&sample.id, (sample.ms, sample.value)) {
            if prior != (sample.ms, sample.value) {
                return Err("conflicting_mode_sample");
            }
            continue;
        }
        ordered.push((ms, seq, sample.clone()));
    }
    ordered.sort_by_key(|(ms, seq, _)| (*ms, *seq));
    Ok(ordered.into_iter().map(|(_, _, sample)| sample).collect())
}

fn qualify_zero_samples(samples: Vec<ModeSample>, reason: &str) -> ModeEvidence {
    if samples.iter().any(|sample| sample.value.is_none()) {
        return ModeEvidence::rejected("unknown_mode_value", samples);
    }
    if samples.iter().any(|sample| sample.value != Some(0)) {
        return ModeEvidence::rejected("test_mode_enabled", samples);
    }
    ModeEvidence {
        qualified: true,
        reason: reason.into(),
        samples,
    }
}

/// State-on-change history has no freshness timeout. The caller must establish
/// that retained baseline and transition retrieval are complete for the interval.
pub fn qualify_state_history(samples: &[ModeSample], start: u64, end: u64) -> ModeEvidence {
    if start > end {
        return ModeEvidence::rejected("invalid_mode_interval", Vec::new());
    }
    let ordered = match ordered_history(samples) {
        Ok(ordered) => ordered,
        Err(reason) => return ModeEvidence::rejected(reason, Vec::new()),
    };
    let Some(baseline) = ordered.iter().rposition(|sample| sample.ms <= start) else {
        return ModeEvidence::rejected("missing_mode_baseline", Vec::new());
    };
    // Include every transition exactly on the interval's starting millisecond,
    // even when the final transition there has returned to zero.
    let first = baseline.min(ordered.partition_point(|sample| sample.ms < start));
    let last = ordered.partition_point(|sample| sample.ms <= end);
    qualify_zero_samples(
        ordered[first..last].to_vec(),
        "qualified_zero_state_history",
    )
}

/// Periodic readbacks require zero-valued samples bracketing the interval and
/// no inter-poll gap exceeding max_gap_ms. A missing trailing poll is unknown.
pub fn qualify_periodic_history(
    samples: &[ModeSample],
    start: u64,
    end: u64,
    max_gap_ms: u64,
) -> ModeEvidence {
    if start > end || max_gap_ms == 0 {
        return ModeEvidence::rejected("invalid_mode_interval", Vec::new());
    }
    let ordered = match ordered_history(samples) {
        Ok(ordered) => ordered,
        Err(reason) => return ModeEvidence::rejected(reason, Vec::new()),
    };
    let Some(baseline) = ordered.iter().rposition(|sample| sample.ms <= start) else {
        return ModeEvidence::rejected("missing_mode_baseline", Vec::new());
    };
    let Some(trailing) = ordered.iter().position(|sample| sample.ms >= end) else {
        return ModeEvidence::rejected("missing_mode_trailing_sample", Vec::new());
    };
    let first = baseline.min(ordered.partition_point(|sample| sample.ms < start));
    // Preserve all observations at the trailing sample's timestamp, rather than
    // hiding a conflicting readback in that millisecond.
    let last = ordered.partition_point(|sample| sample.ms <= ordered[trailing].ms);
    let relevant = ordered[first..last].to_vec();
    if relevant
        .windows(2)
        .any(|pair| pair[1].ms - pair[0].ms > max_gap_ms)
    {
        return ModeEvidence::rejected("mode_poll_gap", relevant);
    }
    qualify_zero_samples(relevant, "qualified_zero_periodic_history")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn early_mask_windows_use_measured_finite_samples_and_strict_thresholds() {
        let mut raw = vec![201.0; 1017];
        raw[120..127].fill(200.0);
        raw[530] = f32::NAN;
        raw[999] = 190.0;
        let support = SourceIntensitySupport::from_raw("1234-2", "1234-2", 200.0, &raw).unwrap();
        assert_eq!(support.turn_count(), 1000);
        assert_eq!(support.window_supported(0, 128), Some(false)); // 121/128
        assert_eq!(support.window_supported(121, 128), Some(true)); // 122/128
        assert_eq!(support.window_supported(403, 128), None); // one nonfinite turn
        assert_eq!(support.window_supported(531, 128), Some(true));
        assert_eq!(support.turn_supported(530), None);
        assert_eq!(support.turn_supported(999), Some(false));
        assert_eq!(support.turn_supported(1000), None);
        assert_eq!(support.window_supported(873, 128), None);
        assert_eq!(support.window_supported(0, 0), None);
        assert_eq!(support.window_supported(usize::MAX, 2), None);

        let encoded = serde_json::to_value(&support).unwrap();
        let decoded = SourceIntensitySupport::from_archive(&encoded).unwrap();
        assert!(
            (0..=1000).all(|turn| decoded.turn_supported(turn) == support.turn_supported(turn))
        );
        let evidence =
            EarlyIntensityEvidence::from_sources(BTreeMap::from([("HP101".into(), decoded)]))
                .unwrap();
        assert!(evidence.source("HP101", "1234-2", 200.0).is_some());
        assert!(evidence.source("HP103", "1234-2", 200.0).is_none());
        assert!(evidence.source("HP101", "1234-3", 200.0).is_none());
        assert!(evidence.source("HP101", "1234-2", 201.0).is_none());
        assert!(SourceIntensitySupport::from_raw("1234-2", "1234-3", 200.0, &raw).is_none());
        assert!(SourceIntensitySupport::from_raw("broken", "broken", 200.0, &raw).is_none());
        assert!(SourceIntensitySupport::from_raw("1234-2", "1234-2", f64::NAN, &raw).is_none());
    }

    #[test]
    fn early_mask_encoding_preserves_short_waveforms_and_rejects_invalid_bits() {
        let mut raw = [0.0; 9];
        raw[0] = 10.0;
        raw[7] = 10.0;
        raw[8] = 10.0;
        let support = SourceIntensitySupport::from_raw("1234-2", "1234-2", 1.0, &raw).unwrap();
        let good = serde_json::to_value(&support).unwrap();
        assert_eq!(good["above_threshold_hex"], "8101");
        assert!(good.get("nonfinite_hex").is_none());
        for (key, value) in [
            ("above_threshold_hex", serde_json::json!("81")),
            ("above_threshold_hex", serde_json::json!("8102")),
            ("above_threshold_hex", serde_json::json!("8Z01")),
            ("turn_count", serde_json::json!(1001)),
            ("nonfinite_hex", serde_json::json!("8000")),
            ("nonfinite_hex", serde_json::Value::Null),
        ] {
            let mut bad = good.clone();
            bad[key] = value;
            assert!(SourceIntensitySupport::from_archive(&bad).is_err(), "{bad}");
        }
    }

    struct OwnedTrace {
        id: String,
        digitizer: String,
        house: String,
        plane: String,
        threshold: f64,
        intensity: Vec<f32>,
    }

    fn fleet(
        houses: usize,
        boards: usize,
        channels_per_plane: usize,
        turns: usize,
    ) -> Vec<OwnedTrace> {
        let mut out = Vec::new();
        for house in 0..houses {
            for board in 0..boards {
                for plane in ["H", "V"] {
                    for channel in 0..channels_per_plane {
                        out.push(OwnedTrace {
                            id: format!("{plane}-{house}-{board}-{channel}"),
                            digitizer: format!("d{house}-{board}"),
                            house: format!("house{house}"),
                            plane: plane.into(),
                            threshold: 200.0,
                            intensity: vec![201.0; turns],
                        });
                    }
                }
            }
        }
        out
    }

    fn gate(traces: &[OwnedTrace], policy: &GatePolicy) -> BeamEvidence {
        let refs: Vec<_> = traces
            .iter()
            .map(|trace| GateTrace {
                id: &trace.id,
                digitizer: &trace.digitizer,
                house: &trace.house,
                plane: &trace.plane,
                threshold: trace.threshold,
                intensity: &trace.intensity,
            })
            .collect();
        evaluate(&refs, policy)
    }

    #[test]
    fn partial_inventory_can_supply_exact_three_house_evidence() {
        let traces = fleet(3, 1, 1, 512);
        let evidence = gate(&traces, &GatePolicy::default());
        assert!(evidence.passed);
        assert_eq!(evidence.window_start, Some(0));
        assert_eq!(evidence.window_end, Some(512));
        assert_eq!(evidence.joint_supported_turns, 512);
        assert_eq!(evidence.channels.len(), 6);
        assert_eq!(evidence.thresholds.len(), 6);
        assert_eq!(evidence.houses, vec!["house0", "house1", "house2"]);
    }

    #[test]
    fn shared_house_or_missing_plane_cannot_supply_independence() {
        assert!(!gate(&fleet(2, 3, 2, 512), &GatePolicy::default()).passed);
        let mut traces = fleet(3, 1, 1, 512);
        traces.retain(|trace| trace.plane == "H");
        assert!(!gate(&traces, &GatePolicy::default()).passed);
    }

    #[test]
    fn producer_threshold_is_strict_and_nonfinite_values_never_count() {
        let mut traces = fleet(3, 1, 1, 512);
        traces[0].intensity.fill(200.0);
        assert!(!gate(&traces, &GatePolicy::default()).passed);
        traces[0]
            .intensity
            .fill(f32::from_bits(200.0_f32.to_bits() + 1));
        assert!(gate(&traces, &GatePolicy::default()).passed);
        for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            traces[0].intensity.fill(invalid);
            assert!(!gate(&traces, &GatePolicy::default()).passed);
        }
    }

    #[test]
    fn joint_support_boundary_is_487_not_486() {
        let mut traces = fleet(3, 1, 1, 512);
        traces[0].intensity[..25].fill(0.0);
        let evidence = gate(&traces, &GatePolicy::default());
        assert!(evidence.passed);
        assert_eq!(evidence.joint_supported_turns, 487);
        traces[1].intensity[25] = 0.0;
        assert!(!gate(&traces, &GatePolicy::default()).passed);
    }

    #[test]
    fn individual_95_percent_support_cannot_replace_joint_support() {
        let mut traces = fleet(3, 1, 1, 512);
        for (idx, trace) in traces.iter_mut().enumerate() {
            trace.intensity[idx * 10..idx * 10 + 10].fill(0.0);
        }
        // Each channel supports 502 turns; the six-channel intersection only 452.
        assert!(!gate(&traces, &GatePolicy::default()).passed);
    }

    #[test]
    fn unrelated_windows_cannot_be_combined() {
        let mut traces = fleet(3, 1, 1, 1024);
        for trace in &mut traces {
            if trace.house == "house2" {
                trace.intensity[..512].fill(0.0);
            } else {
                trace.intensity[512..].fill(0.0);
            }
        }
        assert!(!gate(&traces, &GatePolicy::default()).passed);
    }

    #[test]
    fn rotating_boards_cannot_replace_a_fixed_digitizer_set() {
        let mut traces = fleet(3, 2, 1, 512);
        for trace in &mut traces {
            if trace.house == "house0" {
                if trace.digitizer.ends_with("-0") {
                    trace.intensity[256..].fill(0.0);
                } else {
                    trace.intensity[..256].fill(0.0);
                }
            }
        }
        assert!(!gate(&traces, &GatePolicy::default()).passed);
    }

    #[test]
    fn rotating_channels_cannot_replace_a_fixed_hv_pair() {
        let mut traces = fleet(3, 1, 2, 512);
        for trace in &mut traces {
            if trace.house == "house0" && trace.plane == "H" {
                if trace.id.ends_with("-0") {
                    trace.intensity[256..].fill(0.0);
                } else {
                    trace.intensity[..256].fill(0.0);
                }
            }
        }
        assert!(!gate(&traces, &GatePolicy::default()).passed);
    }

    #[test]
    fn earliest_passing_window_and_selection_are_deterministic() {
        let mut traces = fleet(3, 1, 2, 812);
        for trace in &mut traces {
            trace.intensity[..300].fill(0.0);
        }
        let first = gate(&traces, &GatePolicy::default());
        assert!(first.passed);
        assert_eq!(first.window_start, Some(275));
        assert_eq!(first.joint_supported_turns, 487);
        traces.reverse();
        let reversed = gate(&traces, &GatePolicy::default());
        assert_eq!(first.channels, reversed.channels);
        assert_eq!(first.window_start, reversed.window_start);
    }

    #[test]
    fn unqualified_tails_and_short_recordings_cannot_pass() {
        let mut traces = fleet(3, 1, 1, 51_000);
        for trace in &mut traces {
            trace.intensity[..50_000].fill(0.0);
        }
        assert!(!gate(&traces, &GatePolicy::default()).passed);
        assert!(!gate(&fleet(3, 1, 1, 511), &GatePolicy::default()).passed);
        let mut policy = GatePolicy::default();
        policy.max_turns = 51_000;
        assert_eq!(gate(&traces, &policy).reason, "invalid_gate_policy");
    }

    #[test]
    fn incomplete_partner_cannot_use_missing_turns_as_allowed_failures() {
        let mut traces = fleet(3, 1, 1, 512);
        traces[0].intensity.truncate(490);
        assert!(!gate(&traces, &GatePolicy::default()).passed);
    }

    #[test]
    fn invalid_metadata_and_policies_fail_closed() {
        let mut traces = fleet(3, 1, 1, 512);
        traces[1].id = traces[0].id.clone();
        assert_eq!(
            gate(&traces, &GatePolicy::default()).reason,
            "duplicate_gate_channel"
        );
        let mut traces = fleet(3, 1, 1, 512);
        traces[0].threshold = f64::NAN;
        assert!(!gate(&traces, &GatePolicy::default()).passed);
        for policy in [
            GatePolicy {
                required_turns: 513,
                ..Default::default()
            },
            GatePolicy {
                required_houses: 0,
                ..Default::default()
            },
            GatePolicy {
                window_turns: 0,
                ..Default::default()
            },
        ] {
            assert!(!gate(&fleet(3, 1, 1, 512), &policy).passed);
        }
    }

    #[test]
    fn six_house_fleet_has_fast_positive_and_noise_paths() {
        let mut traces = fleet(6, 5, 2, 30_000);
        let positive = gate(&traces, &GatePolicy::default());
        assert!(positive.passed);
        assert_eq!(positive.window_start, Some(0));
        for trace in &mut traces {
            trace.intensity.fill(0.0);
        }
        assert_eq!(
            gate(&traces, &GatePolicy::default()).reason,
            "insufficient_joint_beam_support"
        );
    }

    #[test]
    fn six_house_mutually_inconsistent_evidence_has_a_bounded_search() {
        let mut traces = fleet(6, 1, 2, 50_000);
        for trace in &mut traces {
            let house: usize = trace.house.strip_prefix("house").unwrap().parse().unwrap();
            for turn in 0..trace.intensity.len() {
                if (house * 10..house * 10 + 10).contains(&(turn % 512)) {
                    trace.intensity[turn] = 0.0;
                }
            }
        }
        let evidence = gate(&traces, &GatePolicy::default());
        assert!(!evidence.passed);
        assert_eq!(evidence.reason, "gate_search_budget_exhausted");
    }

    fn sample(ms: u64, seq: u64, value: Option<u32>) -> ModeSample {
        ModeSample {
            id: format!("{ms}-{seq}"),
            ms,
            value,
        }
    }

    #[test]
    fn unchanged_state_does_not_expire() {
        let evidence = qualify_state_history(&[sample(1, 0, Some(0))], 1_000_000, 1_000_100);
        assert!(evidence.qualified);
        assert_eq!(evidence.samples.len(), 1);
    }

    #[test]
    fn state_transitions_and_unknown_values_inside_interval_reject() {
        for value in [Some(1), None] {
            let history = [
                sample(10, 0, Some(0)),
                sample(30, 0, value),
                sample(40, 0, Some(0)),
            ];
            assert!(!qualify_state_history(&history, 20, 50).qualified);
        }
        assert!(!qualify_state_history(&[sample(30, 0, Some(0))], 20, 50).qualified);
        assert!(
            qualify_state_history(&[sample(10, 0, Some(0)), sample(60, 0, Some(1))], 20, 50)
                .qualified
        );
    }

    #[test]
    fn transition_at_start_is_not_hidden_by_later_zero_in_same_millisecond() {
        let history = [sample(20, 1, Some(1)), sample(20, 2, Some(0))];
        assert!(!qualify_state_history(&history, 20, 50).qualified);
        assert!(
            !qualify_periodic_history(
                &[
                    history[0].clone(),
                    history[1].clone(),
                    sample(60, 0, Some(0))
                ],
                20,
                50,
                100
            )
            .qualified
        );
    }

    #[test]
    fn periodic_samples_require_both_brackets_and_bounded_gaps() {
        let history = [
            sample(0, 0, Some(0)),
            sample(1000, 0, Some(0)),
            sample(2000, 0, Some(0)),
        ];
        assert!(qualify_periodic_history(&history, 900, 1100, 1000).qualified);
        assert!(!qualify_periodic_history(&history[..2], 900, 1100, 1000).qualified);
        assert!(!qualify_periodic_history(&history[1..], 900, 1100, 1000).qualified);
        assert!(!qualify_periodic_history(&history, 900, 1100, 999).qualified);
        assert!(qualify_periodic_history(&[sample(100, 0, Some(0))], 100, 100, 1).qualified);
    }

    #[test]
    fn periodic_unknown_nonzero_and_same_time_conflicts_reject() {
        for value in [Some(1), None] {
            assert!(
                !qualify_periodic_history(
                    &[sample(0, 0, Some(0)), sample(1000, 0, value)],
                    20,
                    900,
                    1000
                )
                .qualified
            );
        }
        assert!(
            !qualify_periodic_history(
                &[
                    sample(0, 0, Some(0)),
                    sample(1000, 0, Some(0)),
                    sample(1000, 1, Some(1))
                ],
                20,
                1000,
                1000
            )
            .qualified
        );
    }

    #[test]
    fn histories_are_sorted_numerically_and_duplicates_checked() {
        let history = [
            sample(20, 10, Some(0)),
            sample(10, 0, Some(0)),
            sample(20, 2, Some(0)),
            sample(10, 0, Some(0)),
        ];
        let evidence = qualify_state_history(&history, 15, 25);
        assert!(evidence.qualified);
        assert_eq!(
            evidence
                .samples
                .iter()
                .map(|sample| sample.id.as_str())
                .collect::<Vec<_>>(),
            vec!["10-0", "20-2", "20-10"]
        );
        assert!(
            !qualify_state_history(&[sample(10, 0, Some(0)), sample(10, 0, Some(1))], 15, 25)
                .qualified
        );
        let mut invalid = sample(10, 0, Some(0));
        invalid.ms = 11;
        assert!(!qualify_state_history(&[invalid], 15, 25).qualified);
        assert!(!qualify_state_history(&[], 25, 15).qualified);
    }
}
