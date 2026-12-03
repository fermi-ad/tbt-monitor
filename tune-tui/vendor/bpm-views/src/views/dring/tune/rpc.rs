//! The read-only capture/replay RPC wire contract. No shared SPEC puts.
use epics_client::data::{PvData, Scalar, ScalarType};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};

pub const LIST: &str = "DR:TUNE_CAPTURE_LIST_RPC";
pub const GET: &str = "DR:TUNE_CAPTURE_GET_RPC";
pub const REPLAY: &str = "DR:TUNE_REPLAY_REQUEST_RPC";
pub const POLL: &str = "DR:TUNE_REPLAY_GET_RPC";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub source_time_ms: u64,
    pub generation: Option<u64>,
    pub configuration_revision: Option<u64>,
    pub accepted_h: Option<bool>,
    pub accepted_v: Option<bool>,
    pub capture_status: Option<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Cursor {
    pub source_time_ms: u64,
    pub id: String,
}
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Meta {
    pub status: String,
    pub message: String,
    pub entries: Vec<Entry>,
    pub next: Option<Cursor>,
    pub token: Option<String>,
    pub archive_id: Option<String>,
    pub archive: Option<Value>,
}

pub fn args(mut request: Value) -> Vec<(String, PvData)> {
    request["version"] = json!(1);
    vec![(
        "request_json".into(),
        PvData::Scalar(ScalarType::Str, Scalar::Text(request.to_string())),
    )]
}
fn text<'a>(value: &'a PvData, field: &str) -> Result<&'a str, String> {
    match value.at(field) {
        Some(PvData::Scalar(_, Scalar::Text(s))) => Ok(s),
        _ => Err(format!("Capture RPC has no {field} string")),
    }
}
pub fn reply(value: &PvData) -> Result<(Meta, &str), String> {
    typed_reply(value)
}

pub(super) fn typed_reply<T: DeserializeOwned>(value: &PvData) -> Result<(T, &str), String> {
    #[derive(Deserialize)]
    struct Envelope<T> {
        #[serde(default)]
        version: u32,
        #[serde(flatten)]
        fields: T,
    }
    let meta: Envelope<T> = serde_json::from_str(text(value, "meta_json")?)
        .map_err(|e| format!("Invalid capture metadata: {e}"))?;
    if meta.version != 1 {
        return Err(format!("Unsupported capture RPC version {}", meta.version));
    }
    let raw = text(value, "result_json").unwrap_or("");
    Ok((meta.fields, raw))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn real_catalog_reply_decodes_boolean_plane_acceptance() {
        let value=PvData::Struct {
            id:"tune_capture_reply".into(),
            fields:vec![
                ("meta_json".into(),PvData::Scalar(ScalarType::Str,Scalar::Text(r#"{"version":1,"status":"ok","entries":[{"id":"1795651835706","source_time_ms":1795651835706,"generation":42,"configuration_revision":4,"accepted_h":true,"accepted_v":false}]}"#.into()))),
                ("result_json".into(),PvData::Scalar(ScalarType::Str,Scalar::Text(String::new()))),
            ],
        };
        let (meta, raw) = reply(&value).unwrap();
        assert_eq!(meta.entries.len(), 1);
        assert_eq!(meta.entries[0].accepted_h, Some(true));
        assert_eq!(meta.entries[0].accepted_v, Some(false));
        assert_eq!(meta.entries[0].configuration_revision, Some(4));
        assert!(raw.is_empty());
    }
    #[test]
    fn requests_have_one_utf8_json_argument_and_version_one() {
        let a = args(json!({"kind":"saved","limit":50}));
        assert_eq!(a[0].0, "request_json");
        let PvData::Scalar(ScalarType::Str, Scalar::Text(s)) = &a[0].1 else {
            panic!("string argument")
        };
        let j: Value = serde_json::from_str(s).unwrap();
        assert_eq!(j["version"], 1);
        assert_eq!(j["kind"], "saved");
    }
    #[test]
    fn unknown_reply_version_is_refused() {
        let v = PvData::Struct {
            id: String::new(),
            fields: vec![(
                "meta_json".into(),
                PvData::Scalar(
                    ScalarType::Str,
                    Scalar::Text(r#"{"version":2,"status":"ok"}"#.into()),
                ),
            )],
        };
        assert!(reply(&v).unwrap_err().contains("version 2"));
    }
}
