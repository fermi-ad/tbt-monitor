//! Measure successive stored waveform prefixes from stdin, one JSON object per capture.
//! cargo run --release --example injection_prefix < captures.jsonl > measurements.jsonl
//! Each object has an `input` (SpillInput) and an optional original verified archive
//! `beam_evidence`. Omit the latter to apply live, position-paired intensity requirements.
//! Set TBT_INJECTION_OPTICS_FILE when the pinned site calibration is outside /etc/tbt.

use std::io::{self, BufReader, BufWriter, Write};

use anyhow::{Context, Result};
use serde::Deserialize;
use tbt_monitor::archive::gate::BeamEvidence;
use tbt_monitor::tune::{SpillInput, injection};

#[derive(Deserialize)]
struct Record {
    input: SpillInput,
    beam_evidence: Option<BeamEvidence>,
}

fn main() -> Result<()> {
    let stream = serde_json::Deserializer::from_reader(BufReader::new(io::stdin().lock()));
    let mut output = BufWriter::new(io::stdout().lock());
    for (index, record) in stream.into_iter::<Record>().enumerate() {
        let record = record.with_context(|| format!("invalid capture record {}", index + 1))?;
        let result = match record.beam_evidence {
            Some(proof) => injection::measure_archive(&record.input, &proof),
            None => injection::measure(&record.input),
        };
        serde_json::to_writer(&mut output, &result)?;
        output.write_all(b"\n")?;
        output.flush()?;
    }
    Ok(())
}
