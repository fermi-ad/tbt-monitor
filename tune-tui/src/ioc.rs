use std::{env, ffi::OsString, process::Command, sync::Arc};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::data::{Capture, CapturedShot, CurrentOrbit, Page, SavedPage, TurnRange};

const LIST: &str = "DR:TUNE_CAPTURE_LIST_RPC";
const GET: &str = "DR:TUNE_CAPTURE_GET_RPC";
const REFIT: &str = "DR:TUNE_REPLAY_REQUEST_RPC";
const REFIT_GET: &str = "DR:TUNE_REPLAY_GET_RPC";
const SPEC: &str = "DR:BPM:TUNE:SPEC";
const ORBIT_NAMES: &str = "DR:BPM:ORBIT:BPMS";
const ORBIT_POSITIONS: &str = "DR:BPM:ORBIT:DISPLAY:POSITION";

#[derive(Clone)]
pub struct Ioc {
    address: String,
    get: OsString,
    call: OsString,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecentQuery {
    pub range: TurnRange,
    pub depth: usize,
}

#[derive(Clone, Debug)]
pub struct CaptureView {
    pub capture: Capture,
    pub orbit: Option<Page>,
    pub waveforms: Waveforms,
    pub refit: bool,
}

#[derive(Clone, Debug, Default)]
pub enum Waveforms {
    #[default]
    RecordedOnly,
    Retained,
    Partial,
}

impl Waveforms {
    pub fn available(&self) -> bool {
        matches!(self, Self::Retained | Self::Partial)
    }

    pub fn describe(&self) -> &'static str {
        match self {
            Self::RecordedOnly => "Recorded only",
            Self::Retained => "Retained waveforms",
            Self::Partial => "Partial waveforms",
        }
    }

    pub fn from_metadata(meta: &Value) -> Self {
        let value = &meta["waveforms"];
        let status = value
            .as_str()
            .or_else(|| value["status"].as_str())
            .or_else(|| meta["waveform_status"].as_str());
        match status {
            Some("partial" | "partial_pairs") => Self::Partial,
            Some("complete" | "paired" | "retained" | "exact" | "available" | "exact_pairs") => {
                Self::Retained
            }
            _ if value == &Value::Bool(true)
                || value["available"] == Value::Bool(true)
                || meta["refit_available"] == Value::Bool(true) =>
            {
                Self::Retained
            }
            _ => Self::RecordedOnly,
        }
    }
}

#[derive(Debug, Deserialize)]
struct CaptureReply {
    capture: Capture,
    orbit: Option<Page>,
}

#[derive(Debug, Deserialize)]
struct RefitReply {
    #[serde(flatten)]
    capture: Capture,
    orbit: Option<Page>,
    retained: CapturedGeneration,
}

#[derive(Debug, Deserialize)]
struct CapturedGeneration {
    id: String,
    generation: u64,
}

pub enum Replay {
    Pending(String),
    Done(Value),
}

struct Reply {
    meta: Value,
    result: Option<Value>,
}

impl Reply {
    fn status(&self) -> &str {
        self.meta["status"].as_str().unwrap_or("invalid")
    }

    fn ensure_status(&self, expected: &str) -> Result<()> {
        ensure!(
            self.status() == expected,
            "{}",
            self.meta["message"]
                .as_str()
                .unwrap_or_else(|| self.status())
        );
        Ok(())
    }

    fn result(self) -> Result<Value> {
        self.result.context("IOC response omitted result_json")
    }
}

impl Ioc {
    pub fn new(address: String) -> Result<Self> {
        let (host, port) = address.rsplit_once(':').context("Use --ioc HOST:PORT")?;
        ensure!(
            !host.is_empty()
                && !host.chars().any(char::is_whitespace)
                && port.parse::<u16>().is_ok_and(|port| port != 0),
            "Use --ioc HOST:PORT"
        );
        Ok(Self {
            address,
            get: env::var_os("TUNE_TUI_PVXGET").unwrap_or_else(|| OsString::from("pvxget")),
            call: env::var_os("TUNE_TUI_PVXCALL").unwrap_or_else(|| OsString::from("pvxcall")),
        })
    }

    fn task(&self, program: &OsString, args: &[&str]) -> Result<String> {
        let output = Command::new(program)
            .args(args)
            .env("EPICS_PVA_NAME_SERVERS", &self.address)
            .env("EPICS_PVA_AUTO_ADDR_LIST", "NO")
            .env("EPICS_PVA_ADDR_LIST", "")
            .output()
            .with_context(|| format!("Start {}", program.to_string_lossy()))?;
        ensure!(
            output.status.success(),
            "{} {}",
            args.last()
                .filter(|arg| arg.starts_with("DR:"))
                .copied()
                .unwrap_or("IOC"),
            String::from_utf8_lossy(&output.stderr).trim()
        );
        ensure!(
            output.stdout.len() <= 64 * 1024 * 1024,
            "IOC response exceeds 64 MiB"
        );
        String::from_utf8(output.stdout).context("IOC output is not UTF-8")
    }

    fn rpc(&self, channel: &str, request: Value) -> Result<Reply> {
        let arg = format!("request_json={request}");
        let output = self.task(&self.call, &["-w", "4", channel, &arg])?;
        let meta_text = field(&output, "meta_json").context("IOC response omitted meta_json")?;
        let meta: Value = decode_quoted_json(meta_text).context("Decode IOC metadata")?;
        ensure!(
            meta["version"] == json!(1),
            "Unsupported IOC response version"
        );
        let result = field(&output, "result_json")
            .map(|contents| -> Result<Option<Value>> {
                let text = decode_quoted(contents).context("Decode IOC result string")?;
                if text.is_empty() {
                    return Ok(None);
                }
                Ok(Some(
                    serde_json::from_str(&text).context("Decode IOC result")?,
                ))
            })
            .transpose()?
            .flatten();
        Ok(Reply { meta, result })
    }

    pub fn recent_raw(&self, query: RecentQuery, known: Option<String>) -> Result<Option<Value>> {
        let mut request = json!({"version": 1, "kind": "recent_injections",
            "limit": query.depth, "orbit": query.range});
        if let Some(revision) = known {
            request["known_revision"] = revision.into();
        }
        let reply = self.rpc(LIST, request)?;
        if reply.status() == "unchanged" {
            return Ok(None);
        }
        reply.ensure_status("ok")?;
        reply.result().map(Some)
    }

    pub fn recent(&self, query: RecentQuery, known: Option<String>) -> Result<Option<Page>> {
        self.recent_raw(query, known)?
            .map(|v| serde_json::from_value::<Page>(v)?.project(query.range, query.depth))
            .transpose()
    }

    pub fn saved_raw(&self, before: Option<Value>) -> Result<Value> {
        let mut request = json!({"version": 1, "kind": "saved", "limit": 25});
        if let Some(cursor) = before {
            request["before"] = cursor;
        }
        let reply = self.rpc(LIST, request)?;
        reply.ensure_status("ok")?;
        Ok(reply.meta)
    }

    pub fn saved(&self, before: Option<Value>) -> Result<SavedPage> {
        Ok(serde_json::from_value(self.saved_raw(before)?)?)
    }

    fn capture_reply(&self, id: &str, generation: u64, range: TurnRange) -> Result<Reply> {
        let reply = self.rpc(
            GET,
            json!({
                "version": 1, "id": id, "generation": generation, "orbit": range,
            }),
        )?;
        reply.ensure_status("ok")?;
        Ok(reply)
    }

    pub fn capture_raw(&self, id: &str, generation: u64, range: TurnRange) -> Result<Value> {
        let reply = self.capture_reply(id, generation, range)?;
        Ok(json!({"meta": reply.meta, "result": reply.result()?}))
    }

    pub fn capture(&self, shot: &CapturedShot, range: TurnRange) -> Result<CaptureView> {
        let reply = self.capture_reply(&shot.id, shot.generation, range)?;
        let waveforms = Waveforms::from_metadata(&reply.meta);
        let value = reply.result()?;
        let (capture, orbit) = if value.get("capture").is_some() {
            let CaptureReply { capture, orbit } = serde_json::from_value(value)?;
            (capture, orbit)
        } else {
            (serde_json::from_value(value)?, None)
        };
        ensure!(
            capture.acquisition_id == shot.id
                && capture.generation == shot.generation
                && capture.configuration_revision == shot.configuration_revision
                && capture.source_time_ms == shot.source_time_ms,
            "Saved capture does not match the selected generation"
        );
        Ok(CaptureView {
            capture,
            orbit: orbit.map(|page| page.project(range, 1)).transpose()?,
            waveforms,
            refit: false,
        })
    }

    pub fn start_refit(
        &self,
        id: &str,
        generation: u64,
        range: TurnRange,
        spec: Option<Arc<Value>>,
    ) -> Result<Replay> {
        let mut request = json!({"version": 1, "kind": "saved", "source": "redis",
            "id": id, "generation": generation, "orbit": range});
        if let Some(spec) = spec {
            request["spec"] = spec.as_ref().clone();
        }
        let reply = self.rpc(REFIT, request)?;
        Self::replay_reply(reply)
    }

    pub fn poll_refit(&self, token: &str) -> Result<Replay> {
        let reply = self.rpc(REFIT_GET, json!({"version": 1, "token": token}))?;
        Self::replay_reply(reply)
    }

    fn replay_reply(reply: Reply) -> Result<Replay> {
        match reply.status() {
            "ok" => Ok(Replay::Done(reply.result()?)),
            "pending" => {
                let token = reply.meta["token"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .context("IOC response omitted refit token")?;
                Ok(Replay::Pending(token.to_owned()))
            }
            _ => {
                let status = reply.status();
                bail!(
                    "Refit {status} {}",
                    reply.meta["message"].as_str().unwrap_or("")
                );
            }
        }
    }

    pub fn refit_view(
        raw: Value,
        shot: &CapturedShot,
        range: TurnRange,
        waveforms: Waveforms,
    ) -> Result<CaptureView> {
        ensure!(
            raw["result_kind"] == "retained_waveform_replay",
            "IOC did not return a retained-waveform refit"
        );
        let RefitReply {
            capture,
            orbit,
            retained,
        } = serde_json::from_value(raw)?;
        ensure!(
            retained.id == shot.id
                && retained.generation == shot.generation
                && capture.acquisition_id == shot.id
                && capture.source_time_ms == shot.source_time_ms,
            "Refit did not match the selected saved generation"
        );
        Ok(CaptureView {
            capture,
            orbit: orbit.map(|page| page.project(range, 1)).transpose()?,
            waveforms,
            refit: true,
        })
    }

    pub fn orbit(&self) -> Result<CurrentOrbit> {
        let output = self.task(
            &self.get,
            &[
                "-w",
                "4",
                "-#",
                "0",
                "-r",
                "field(value)",
                ORBIT_NAMES,
                ORBIT_POSITIONS,
            ],
        )?;
        let names = decode_quoted(pv_value(&output, ORBIT_NAMES)?)?
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|name| !name.is_empty())
            .map(String::from)
            .collect::<Vec<_>>();
        ensure!(!names.is_empty(), "Current orbit has no BPM inventory");
        let values = float_array(pv_value(&output, ORBIT_POSITIONS)?)?;
        CurrentOrbit::from_wire(&names, &values)
    }

    pub fn spec(&self) -> Result<Value> {
        let output = self.task(&self.get, &["-w", "4", "-r", "field(value)", SPEC])?;
        let spec: Value = decode_quoted_json(pv_value(&output, SPEC)?)?;
        ensure!(
            spec["revision"].is_u64() && spec["spec"].is_object(),
            "IOC accepted spec has no revision or settings"
        );
        Ok(spec)
    }
}

pub fn private_threshold(spec: &Value, threshold: f64) -> Result<Arc<Value>> {
    ensure!(
        threshold.is_finite() && threshold >= 0.0,
        "Threshold must be finite and nonnegative"
    );
    let mut spec = spec.clone();
    let quality = spec
        .get_mut("quality")
        .and_then(Value::as_object_mut)
        .context("Edited threshold requires the recorded measurement spec")?;
    quality.insert("beam_threshold_override".into(), json!(threshold));
    Ok(Arc::new(spec))
}

fn field<'a>(output: &'a str, name: &str) -> Option<&'a str> {
    output.lines().find_map(|line| {
        let (left, right) = line.split_once('=')?;
        let mut fields = left.split_whitespace();
        let first = fields.next()?;
        let second = fields.next()?;
        (fields.next().is_none() && (first == name || second == name)).then_some(right.trim())
    })
}

fn pv_value<'a>(output: &'a str, pv: &str) -> Result<&'a str> {
    let start = output
        .match_indices(pv)
        .find_map(|(i, value)| {
            let (before, after) = output.split_at(i);
            (before.ends_with('\n') || before.is_empty())
                .then(|| after.strip_prefix(value))?
                .filter(|rest| rest.starts_with('\n'))
        })
        .with_context(|| format!("No response from {pv}"))?;
    let start = start.strip_prefix('\n').unwrap();
    let end = start.find("\nDR:").unwrap_or(start.len());
    field(&start[..end], "value").with_context(|| format!("{pv} omitted value"))
}

fn decode_quoted_json(contents: &str) -> Result<Value> {
    Ok(serde_json::from_str(&decode_quoted(contents)?)?)
}

/// PVXS prints a C-escaped UTF-8 string. It can include apostrophe, \xNN, and
/// control escapes that JSON's outer string syntax does not accept.
fn decode_quoted(contents: &str) -> Result<String> {
    let mut bytes = contents.bytes();
    ensure!(bytes.next() == Some(b'"'), "Expected a quoted PVXS string");
    let mut result = Vec::with_capacity(contents.len());
    while let Some(byte) = bytes.next() {
        match byte {
            b'"' => return String::from_utf8(result).context("Invalid UTF-8 in PVXS string"),
            b'\\' => {
                let escaped = bytes.next().context("Incomplete PVXS string escape")?;
                let value = match escaped {
                    b'a' => 7,
                    b'b' => 8,
                    b'f' => 12,
                    b'n' => b'\n',
                    b'r' => b'\r',
                    b't' => b'\t',
                    b'v' => 11,
                    b'x' => {
                        let mut nibble = || {
                            bytes
                                .next()
                                .and_then(|b| char::from(b).to_digit(16))
                                .context("Invalid hexadecimal PVXS escape")
                        };
                        (nibble()? * 16 + nibble()?) as u8
                    }
                    b'\\' | b'"' | b'\'' => escaped,
                    _ => bail!("Unsupported PVXS string escape"),
                };
                result.push(value);
            }
            _ => result.push(byte),
        }
    }
    bail!("Unterminated PVXS string")
}

fn float_array(contents: &str) -> Result<Vec<Option<f64>>> {
    let (header, values) = contents.split_once('[').context("Expected PVXS array")?;
    let values = values
        .trim()
        .strip_suffix(']')
        .context("Incomplete PVXS array")?
        .trim();
    let items = if values.is_empty() {
        Vec::new()
    } else {
        values
            .split(',')
            .map(|item| -> Result<Option<f64>> {
                let value: f64 = item.trim().parse().context("Invalid orbit position")?;
                Ok(value.is_finite().then_some(value))
            })
            .collect::<Result<_>>()?
    };
    if let Some(declared) = header
        .trim()
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
    {
        ensure!(
            declared.parse::<usize>()? == items.len(),
            "Incomplete PVXS orbit array"
        );
    }
    ensure!(
        items.len() <= 120,
        "Current orbit contains more than 120 BPMs"
    );
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pvxs_fields_allow_metadata_before_and_after_the_value() {
        let pv = "DR:BPM:TUNE:SPEC";
        let output = r#"DR:BPM:TUNE:SPEC
    struct "epics:nt/NTScalar:1.0"
    value string = "{\"revision\":4,\"spec\":{\"label\":\"Jose\xc3\xa9\'s \\u0007\"}}"
    timeStamp.secondsPastEpoch int64_t = 1796210000
DR:BPM:ORBIT:DISPLAY:POSITION
    double[] value = {4}[0.1,nan,inf,-5.0]
"#;
        let value = decode_quoted_json(pv_value(output, pv).unwrap()).unwrap();
        assert_eq!(value["revision"], 4);
        assert_eq!(value["spec"]["label"], "Joseé's \u{07}");
        let values = float_array(pv_value(output, ORBIT_POSITIONS).unwrap()).unwrap();
        assert_eq!(values, vec![Some(0.1), None, None, Some(-5.0)]);
        assert!(float_array("{120}[1,2,...]").is_err());
    }

    #[test]
    fn decodes_actual_rpc_structure() {
        let wire = r#"struct {
    string meta_json = "{\"version\":1,\"status\":\"ok\"}"
    string result_json = "{\"revision\":\"1\"}"
}
"#;
        assert_eq!(
            decode_quoted_json(field(wire, "meta_json").unwrap()).unwrap()["status"],
            "ok"
        );
        assert_eq!(
            decode_quoted_json(field(wire, "result_json").unwrap()).unwrap()["revision"],
            "1"
        );
    }
}
