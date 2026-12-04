//! The read-only PVA bridge forwards these unary calls from the Delivery Ring IOC.
//! JSON metadata stays separate from the original schema-1 result bytes.

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use tonic::{Request, Response, Status, transport::Server};

use super::{
    MeasurementSpec, TuneResult,
    archived::{self, Filter, FitMode},
    history::{self, Cursor, GetError},
    replay::{ReplayOptions, ReplayQueue, ReplaySource, ReplayStatus},
};

mod protocol {
    tonic::include_proto!("tune.history.v1");
}
use protocol::{
    QueryReply, QueryRequest,
    query_server::{Query, QueryServer},
};

const VERSION: u64 = 1;
const MAX_REQUEST_BYTES: usize = 64 * 1024;
const MAX_META_BYTES: usize = 256 * 1024;
const PAGE_SIZE: usize = 50;
const DESCRIPTOR: &[u8] = tonic::include_file_descriptor_set!("tune_history_descriptor");

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum CaptureKind {
    Saved,
    Archive,
    RecentInjections,
    ArchivedTune,
}

#[derive(Deserialize)]
struct ListRequest {
    kind: CaptureKind,
    limit: Option<usize>,
    before: Option<Cursor>,
    before_ms: Option<u64>,
    #[serde(default)]
    orbit: super::recent::OrbitSlice,
    known_revision: Option<String>,
    filter: Option<Filter>,
    vertical_minimum: Option<usize>,
    fit_mode: Option<FitMode>,
}

#[derive(Deserialize)]
struct GetRequest {
    kind: Option<CaptureKind>,
    id: String,
    generation: Option<u64>,
    revision: Option<String>,
    fit_mode: Option<FitMode>,
}

#[derive(Deserialize)]
struct ReplayRequest {
    kind: CaptureKind,
    id: String,
    generation: Option<u64>,
    spec: Option<MeasurementSpec>,
    revision: Option<String>,
    threshold: Option<f64>,
    fit_mode: Option<FitMode>,
}

#[derive(Deserialize)]
struct ReplayGetRequest {
    token: String,
}

#[derive(Clone)]
struct HistoryQuery {
    state_dir: PathBuf,
    archived_index: Option<PathBuf>,
    replay: Option<Arc<ReplayQueue>>,
    io_slots: Arc<Semaphore>,
}

type Reply = std::result::Result<Response<QueryReply>, Status>;

fn request<T: DeserializeOwned>(request: Request<QueryRequest>) -> std::result::Result<T, Status> {
    let payload = request.into_inner().request_json;
    if payload.len() > MAX_REQUEST_BYTES {
        return Err(Status::invalid_argument("TUNE request exceeds 64 KiB"));
    }
    let value: Value = serde_json::from_str(&payload)
        .map_err(|error| Status::invalid_argument(format!("Invalid TUNE request: {error}")))?;
    if value.get("version").and_then(Value::as_u64) != Some(VERSION) {
        return Err(Status::invalid_argument(
            "Unsupported TUNE history request version",
        ));
    }
    serde_json::from_value(value).map_err(|error| Status::invalid_argument(error.to_string()))
}

fn reply(mut metadata: Value, result_json: String) -> Reply {
    metadata["version"] = json!(VERSION);
    let meta_json = metadata.to_string();
    if meta_json.len() > MAX_META_BYTES || result_json.len() > history::MAX_RESULT_BYTES {
        return Err(Status::resource_exhausted(
            "TUNE reply exceeds its size limit",
        ));
    }
    Ok(Response::new(QueryReply {
        meta_json,
        result_json,
    }))
}

fn status(state: &str, message: &str) -> Reply {
    reply(json!({"status": state, "message": message}), String::new())
}

fn archived_status(mode: FitMode, state: &str, message: &str) -> Reply {
    reply(
        json!({"status": state, "message": message, "fit_mode": mode}),
        String::new(),
    )
}

fn archived_result(mode: FitMode, entry: archived::Entry, plot: Value) -> Reply {
    let mut metadata = serde_json::to_value(entry)
        .map_err(|_| Status::internal("Could not encode historical metadata"))?;
    metadata["status"] = json!("ok");
    metadata["fit_mode"] = json!(mode);
    reply(metadata, plot.to_string())
}

fn archived_get(index: &Path, id: &str, revision: Option<&str>, mode: FitMode) -> Reply {
    let found = match mode {
        FitMode::BeamVerified => archived::get(index, id, revision).map(|stored| {
            stored.map(|stored| archived_result(mode, stored.entry, stored.record.plot()))
        }),
        FitMode::PositionOnly => archived::get_position(index, id, revision).and_then(|stored| {
            let Some(stored) = stored else {
                return Ok(None);
            };
            if let Some(reason) = &stored.record.unavailable_reason {
                return Ok(Some(reply(
                    json!({"status": "unavailable", "fit_mode": mode,
                        "message": "Position-only fit is unavailable", "unavailable_reason": reason}),
                    String::new(),
                )));
            }
            Ok(Some(archived_result(mode, stored.entry, stored.record.plot()?)))
        }),
    };
    match found {
        Ok(Some(result)) => result,
        Ok(None) if revision.is_some() => {
            archived_status(mode, "expired", "Archived result changed or is unavailable")
        }
        Ok(None) => archived_status(mode, "unavailable", "Archived result is unavailable"),
        Err(error) => {
            eprintln!("Archived tune read: {error:#}");
            archived_status(mode, "unavailable", "Archived result could not be read")
        }
    }
}

fn read_error(error: GetError) -> Reply {
    if matches!(error, GetError::Expired) {
        return status("expired", "Capture changed or expired");
    }
    eprintln!("TUNE capture read: {error:#}");
    status("unavailable", "Saved capture could not be read")
}

fn replay_reply(outcome: ReplayStatus, include_result: bool) -> Reply {
    match outcome {
        ReplayStatus::Pending(token) => {
            reply(json!({"status": "pending", "token": token}), String::new())
        }
        ReplayStatus::Ready { token, result_json } => {
            if include_result {
                reply(
                    json!({"status": "ok", "token": token}),
                    result_json.to_string(),
                )
            } else {
                reply(json!({"status": "pending", "token": token}), String::new())
            }
        }
        ReplayStatus::Busy => status("busy", "Another replay is running"),
        ReplayStatus::Expired => status("expired", "Replay expired"),
        ReplayStatus::Failed(message) => status("error", &message),
    }
}

impl HistoryQuery {
    async fn io(&self, operation: impl FnOnce() -> Reply + Send + 'static) -> Reply {
        let Ok(slot) = self.io_slots.clone().try_acquire_owned() else {
            return status("busy", "TUNE query service is busy");
        };
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            operation()
        })
        .await
        .map_err(|_| Status::internal("TUNE query worker failed"))?
    }
}

#[tonic::async_trait]
impl Query for HistoryQuery {
    async fn tune_capture_list(&self, rpc: Request<QueryRequest>) -> Reply {
        let query: ListRequest = request(rpc)?;
        if matches!(query.kind, CaptureKind::RecentInjections) {
            let limit = query.limit.unwrap_or(20);
            if !(1..=super::recent::CAPACITY).contains(&limit)
                || query.before.is_some()
                || query.before_ms.is_some()
            {
                return Err(Status::invalid_argument(
                    "Recent injections requires a limit from 1 through 200 and no date cursor",
                ));
            }
            let dir = self.state_dir.clone();
            return self
                .io(move || {
                    match super::recent::read(
                        &dir,
                        limit,
                        query.orbit,
                        query.known_revision.as_deref(),
                    ) {
                        Ok(super::recent::Read::Unchanged(revision)) => reply(
                            json!({"status":"unchanged","revision":revision}),
                            String::new(),
                        ),
                        Ok(super::recent::Read::Page(page)) => {
                            let json = serde_json::to_string(&page).map_err(|_| {
                                Status::internal("Could not encode injection history")
                            })?;
                            reply(json!({"status":"ok","revision":page.revision}), json)
                        }
                        Err(error) => {
                            eprintln!("Recent injection history unavailable: {error:#}");
                            status("unavailable", "Recent injection history could not be read")
                        }
                    }
                })
                .await;
        }
        let limit = query.limit.unwrap_or(PAGE_SIZE);
        if !(1..=PAGE_SIZE).contains(&limit) {
            return Err(Status::invalid_argument("Page size must be 1 through 50"));
        }
        if matches!(query.kind, CaptureKind::ArchivedTune) {
            let mode = query.fit_mode.unwrap_or_default();
            let Some(index) = self.archived_index.clone() else {
                return archived_status(mode, "unavailable", "Archived fits are not configured");
            };
            let minimum = query.vertical_minimum.unwrap_or(31);
            if !(1..=archived::FIT_COUNT).contains(&minimum) {
                return archived_status(mode, "invalid", "Vertical minimum must be 1 through 37");
            }
            return self
                .io(move || {
                    match archived::list_for_mode(
                        &index,
                        mode,
                        query.filter.unwrap_or(Filter::Both),
                        minimum,
                        query.before.as_ref(),
                        query.before_ms,
                        limit,
                    ) {
                        Ok(page) => reply(
                            json!({
                                "status": "ok", "fit_mode": mode, "entries": page.entries, "next": page.next,
                                "progress": page.progress, "matches": page.matches,
                            }),
                            String::new(),
                        ),
                        Err(error) => {
                            eprintln!("Archived tune list: {error:#}");
                            archived_status(mode, "unavailable", "Archived fit index could not be read")
                        }
                    }
                })
                .await;
        }
        let state_dir = self.state_dir.clone();
        let replay = self.replay.clone();
        self.io(move || {
            let page = match query.kind {
                CaptureKind::RecentInjections | CaptureKind::ArchivedTune => unreachable!(),
                CaptureKind::Saved => history::list(
                    &state_dir, query.before.as_ref(), limit, query.before_ms,
                ).map(|page| json!({"status": "ok", "entries": page.captures, "next": page.next_cursor})),
                CaptureKind::Archive => {
                    let Some(replay) = replay else {
                        return status("unavailable", "Spark archive is not configured");
                    };
                    let before = query.before.as_ref().map(|c| (c.source_time_ms, c.id.as_str()));
                    replay.list_archives(limit, before, query.before_ms).map(|(entries, next)| {
                        let next = next.map(|(source_time_ms, id)| Cursor { source_time_ms, id });
                        json!({"status": "ok", "entries": entries, "next": next})
                    })
                }
            };
            match page {
                Ok(metadata) => reply(metadata, String::new()),
                Err(error) => {
                    eprintln!("TUNE capture list: {error:#}");
                    status("unavailable", "Capture list could not be loaded")
                }
            }
        }).await
    }

    async fn tune_capture_get(&self, rpc: Request<QueryRequest>) -> Reply {
        let query: GetRequest = request(rpc)?;
        if matches!(query.kind, Some(CaptureKind::ArchivedTune)) {
            let mode = query.fit_mode.unwrap_or_default();
            let Some(index) = self.archived_index.clone() else {
                return archived_status(mode, "unavailable", "Archived fits are not configured");
            };
            if query.fit_mode.is_none() && query.revision.is_none() {
                return archived_status(mode, "invalid", "Historical result revision is required");
            }
            return self
                .io(move || archived_get(&index, &query.id, query.revision.as_deref(), mode))
                .await;
        }
        let Some(generation) = query.generation else {
            return Err(Status::invalid_argument(
                "Saved capture generation is required",
            ));
        };
        let state_dir = self.state_dir.clone();
        let replay = self.replay.clone();
        self.io(move || {
            let saved = match history::get(&state_dir, &query.id, generation) {
                Ok(saved) => saved,
                Err(error) => return read_error(error),
            };
            let archive_id = replay.and_then(|replay| {
                replay
                    .archive_candidate(saved.metadata.source_time_ms)
                    .ok()
                    .flatten()
            });
            reply(
                json!({"status": "ok", "archive_id": archive_id}),
                saved.json,
            )
        })
        .await
    }

    async fn tune_replay_request(&self, rpc: Request<QueryRequest>) -> Reply {
        let query: ReplayRequest = request(rpc)?;
        if matches!(query.kind, CaptureKind::ArchivedTune)
            && query.fit_mode == Some(FitMode::PositionOnly)
        {
            return archived_status(
                FitMode::PositionOnly,
                "unavailable",
                "Position-only fits have no intensity refit",
            );
        }
        let Some(replay) = self.replay.clone() else {
            return status("unavailable", "Spark archive is not configured");
        };
        let state_dir = self.state_dir.clone();
        let index = self.archived_index.clone();
        self.io(move || {
            let outcome = match query.kind {
                CaptureKind::RecentInjections => {
                    return status("invalid", "Recent injections is a list query");
                }
                CaptureKind::Archive => {
                    replay.request(ReplaySource::Archive(&query.id), query.spec)
                }
                CaptureKind::Saved => {
                    let Some(generation) = query.generation else {
                        return status("invalid", "Saved capture generation is required");
                    };
                    let saved = match history::get(&state_dir, &query.id, generation) {
                        Ok(saved) => saved,
                        Err(error) => return read_error(error),
                    };
                    let capture: TuneResult = serde_json::from_str(&saved.json)
                        .map_err(|_| Status::internal("Saved capture could not be decoded"))?;
                    replay.request(ReplaySource::Saved(&capture), query.spec)
                }
                CaptureKind::ArchivedTune => {
                    let Some(index) = index else {
                        return status("unavailable", "Archived fits are not configured");
                    };
                    let (Some(revision), Some(threshold)) = (query.revision, query.threshold) else {
                        return status("invalid", "Historical result revision and threshold are required");
                    };
                    if query.spec.is_some() || !threshold.is_finite() || threshold < 0.0 {
                        return status("invalid", "Historical refits require a finite nonnegative raw intensity threshold");
                    }
                    match archived::get(&index, &query.id, Some(&revision)) {
                        Ok(Some(stored)) if stored.entry.refit_available =>
                            replay.request_historical(stored, threshold),
                        Ok(Some(_)) => return status("unavailable", "Verified numeric intensity is unavailable"),
                        Ok(None) => return status("expired", "Archived result changed or is unavailable"),
                        Err(error) => {
                            eprintln!("Archived tune refit lookup: {error:#}");
                            return status("unavailable", "Archived result could not be read");
                        }
                    }
                }
            };
            match outcome {
                Ok(outcome) => replay_reply(outcome, false),
                Err(error) => status("invalid", &format!("{error:#}")),
            }
        })
        .await
    }

    async fn tune_replay_get(&self, rpc: Request<QueryRequest>) -> Reply {
        let query: ReplayGetRequest = request(rpc)?;
        let Some(replay) = self.replay.clone() else {
            return status("unavailable", "Spark archive is not configured");
        };
        self.io(move || match replay.get(&query.token) {
            Ok(outcome) => replay_reply(outcome, true),
            Err(error) => status("error", &format!("{error:#}")),
        })
        .await
    }
}

/// Run the sidecar without access to the writes or acquisition path of the processor.
pub fn serve(
    address: SocketAddr,
    state_dir: PathBuf,
    replay_options: Option<ReplayOptions>,
) -> Result<()> {
    serve_with_archived_index(address, state_dir, replay_options, None)
}

pub fn serve_with_archived_index(
    address: SocketAddr,
    state_dir: PathBuf,
    replay_options: Option<ReplayOptions>,
    archived_index: Option<PathBuf>,
) -> Result<()> {
    ensure!(
        address.ip().is_loopback(),
        "TUNE history must listen on loopback"
    );
    let replay = replay_options
        .map(ReplayQueue::new)
        .transpose()?
        .map(Arc::new);
    let service = HistoryQuery {
        state_dir,
        archived_index,
        replay,
        io_slots: Arc::new(Semaphore::new(8)),
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let reflection = tonic_reflection::server::Builder::configure()
                .register_encoded_file_descriptor_set(DESCRIPTOR)
                .build_v1alpha()
                .context("configure TUNE history reflection")?;
            let queries = QueryServer::new(service)
                .max_decoding_message_size(MAX_REQUEST_BYTES + 1024)
                .max_encoding_message_size(history::MAX_RESULT_BYTES + MAX_META_BYTES + 1024);
            eprintln!("TUNE history queries listening on {address}");
            Server::builder()
                .concurrency_limit_per_connection(8)
                .timeout(Duration::from_secs(3))
                .add_service(reflection)
                .add_service(queries)
                .serve(address)
                .await
                .context("serve TUNE history RPCs")
        })
}

#[cfg(test)]
mod tests {
    use std::{fs, thread, time::Instant};

    use crate::tune::{PlaneResult, SourceProvenance};

    use super::*;

    fn rpc(value: Value) -> Request<QueryRequest> {
        Request::new(QueryRequest {
            request_json: value.to_string(),
        })
    }

    #[test]
    fn archived_list_and_get_keep_the_legacy_envelope() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let index = dir.path().join("historical.sqlite");
        archived::Writer::open(&index)?.import(
            vec![
                archived::tests::sample(100, 37, 37),
                archived::tests::sample(101, 37, 31),
                archived::tests::sample(102, 37, 30),
            ],
            Some(5),
        )?;
        let service = HistoryQuery {
            state_dir: dir.path().to_owned(),
            archived_index: Some(index),
            replay: None,
            io_slots: Arc::new(Semaphore::new(1)),
        };
        tokio::runtime::Builder::new_current_thread()
            .build()?
            .block_on(async {
                let page = service
                    .tune_capture_list(rpc(json!({
                        "version":1,"kind":"archived_tune","filter":"vertical",
                        "vertical_minimum":31,"limit":1,
                    })))
                    .await?
                    .into_inner();
                let meta: Value = serde_json::from_str(&page.meta_json)?;
                assert!(page.result_json.is_empty());
                assert_eq!(meta["fit_mode"], "beam_verified");
                assert_eq!(meta["entries"][0]["id"], "spill_101");
                assert_eq!(meta["matches"], 2);
                assert_eq!(meta["progress"]["expected"], 5);
                let next = service
                    .tune_capture_list(rpc(json!({
                        "version":1,"kind":"archived_tune","filter":"both","before":meta["next"],
                    })))
                    .await?
                    .into_inner();
                let next: Value = serde_json::from_str(&next.meta_json)?;
                assert_eq!(next["entries"][0]["id"], "spill_100");
                assert!(next["next"].is_null());
                let request = |revision: Value| {
                    rpc(json!({
                        "version":1,"kind":"archived_tune","id":"spill_101","revision":revision,
                    }))
                };
                let result = service
                    .tune_capture_get(request(meta["entries"][0]["revision"].clone()))
                    .await?
                    .into_inner();
                let fit: Value = serde_json::from_str(&result.result_json)?;
                assert_eq!(
                    serde_json::from_str::<Value>(&result.meta_json)?["fit_mode"],
                    "beam_verified"
                );
                assert_eq!(fit["id"], "spill_101");
                assert_eq!(fit["V"]["early_trajectory"][30]["q"], 0.67);
                assert!(fit["V"]["early_trajectory"][31]["q"].is_null());
                let expired = service
                    .tune_capture_get(request(json!("0".repeat(64))))
                    .await?
                    .into_inner();
                assert_eq!(
                    serde_json::from_str::<Value>(&expired.meta_json)?["status"],
                    "expired"
                );
                let recent = service
                    .tune_capture_list(rpc(json!({
                        "version":1,"kind":"recent_injections","limit":5,
                    })))
                    .await?
                    .into_inner();
                assert_eq!(
                    serde_json::from_str::<Value>(&recent.result_json)?["shots"],
                    json!([])
                );
                Ok(())
            })
    }

    #[test]
    fn archived_mode_switch_uses_same_shot_and_keeps_fits_separate() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let index = dir.path().join("historical.sqlite");
        archived::Writer::open(&index)?.import_with_positions(
            vec![
                archived::tests::sample(100, 37, 37),
                archived::tests::sample(101, 16, 16),
                archived::tests::sample(102, 0, 0),
            ],
            vec![
                archived::tests::position_sample(101, 37, 31),
                archived::tests::unavailable_position(102),
            ],
            Some(4),
        )?;
        let service = HistoryQuery {
            state_dir: dir.path().to_owned(),
            archived_index: Some(index),
            replay: None,
            io_slots: Arc::new(Semaphore::new(1)),
        };
        tokio::runtime::Builder::new_current_thread().build()?.block_on(async {
            let list = service.tune_capture_list(rpc(json!({
                "version":1,"kind":"archived_tune","filter":"vertical","vertical_minimum":31,"fit_mode":"position_only",
            }))).await?.into_inner();
            let list: Value = serde_json::from_str(&list.meta_json)?;
            assert_eq!(list["fit_mode"], "position_only");
            assert_eq!(list["progress"], json!({"indexed":2,"unavailable":1,"expected":4}));
            assert_eq!(list["matches"], 1);
            assert_eq!(list["entries"][0]["id"], "spill_101");
            assert_eq!(list["entries"][0]["evidence"], "position_only_exploratory");

            let at_shot = |mode: &str, revision: Option<&Value>| {
                let mut request = json!({
                    "version":1,"kind":"archived_tune","id":"spill_101","fit_mode":mode,
                });
                if let Some(revision) = revision {
                    request["revision"] = revision.clone();
                }
                rpc(request)
            };
            let position = service.tune_capture_get(at_shot("position_only", None)).await?.into_inner();
            let meta: Value = serde_json::from_str(&position.meta_json)?;
            assert_eq!(meta["status"], "ok");
            assert_eq!(meta["fit_mode"], "position_only");
            assert_eq!(meta["refit_available"], false);
            for (field, value) in list["entries"][0].as_object().unwrap() {
                assert_eq!(meta[field], *value);
            }
            let plot: Value = serde_json::from_str(&position.result_json)?;
            assert_eq!(plot["early_tune_evidence"], "position_only_exploratory");
            assert_eq!(plot["V"]["position_quality_reasons"], json!({"weak_peak":6}));
            let trajectory = plot["V"]["early_trajectory"].as_array().unwrap();
            assert_eq!(trajectory.len(), 37);
            assert_eq!(trajectory[30]["q"], 0.67);
            assert!(trajectory[31]["q"].is_null());
            assert_eq!(trajectory[31]["reasons"], json!(["position_fit_rejected"]));
            assert_eq!(trajectory[36]["turn_stop_1"], 993);

            let beam = service.tune_capture_get(at_shot("beam_verified", None)).await?.into_inner();
            let beam_meta: Value = serde_json::from_str(&beam.meta_json)?;
            assert_eq!(beam_meta["fit_mode"], "beam_verified");
            assert_eq!(beam_meta["revision"].as_str().unwrap().len(), 64);
            assert_eq!(beam_meta["v_accepted"], 16);
            assert_ne!(beam_meta["revision"], meta["revision"]);
            let wrong_revision = service.tune_capture_get(at_shot("position_only", Some(&beam_meta["revision"])))
                .await?.into_inner();
            let wrong_revision: Value = serde_json::from_str(&wrong_revision.meta_json)?;
            assert_eq!(wrong_revision["status"], "expired");
            assert_eq!(wrong_revision["fit_mode"], "position_only");

            for (id, reason) in [("spill_100", Value::Null), ("spill_102", json!("archive_acquisition_mode_unavailable"))] {
                let unavailable = service.tune_capture_get(rpc(json!({
                    "version":1,"kind":"archived_tune","id":id,"fit_mode":"position_only",
                }))).await?.into_inner();
                assert!(unavailable.result_json.is_empty());
                let unavailable: Value = serde_json::from_str(&unavailable.meta_json)?;
                assert_eq!(unavailable["status"], "unavailable");
                assert_eq!(unavailable["fit_mode"], "position_only");
                assert_eq!(unavailable["unavailable_reason"], reason);
            }
            let old_request = service.tune_capture_get(rpc(json!({
                "version":1,"kind":"archived_tune","id":"spill_101",
            }))).await?.into_inner();
            assert_eq!(serde_json::from_str::<Value>(&old_request.meta_json)?["status"], "invalid");

            let refit = service.tune_replay_request(rpc(json!({
                "version":1,"kind":"archived_tune","id":"spill_101","fit_mode":"position_only",
                "revision":meta["revision"],"threshold":200.0,
            }))).await?.into_inner();
            let refit: Value = serde_json::from_str(&refit.meta_json)?;
            assert_eq!(refit["status"], "unavailable");
            assert_eq!(refit["fit_mode"], "position_only");
            Ok(())
        })
    }

    #[test]
    fn recent_history_cold_start_revision_and_supported_ranges() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let service = HistoryQuery {
            state_dir: dir.path().to_owned(),
            archived_index: None,
            replay: None,
            io_slots: Arc::new(Semaphore::new(1)),
        };
        tokio::runtime::Builder::new_current_thread()
            .build()?
            .block_on(async {
                let mut request =
                    json!({"version":1,"kind":"recent_injections","limit":200,"orbit":465});
                let first = service
                    .tune_capture_list(rpc(request.clone()))
                    .await?
                    .into_inner();
                let page: Value = serde_json::from_str(&first.result_json)?;
                assert_eq!(page["shots"], json!([]));
                assert_eq!(page["bpms"], json!({"H":[],"V":[]}));
                request["known_revision"] = page["revision"].clone();
                let next = service
                    .tune_capture_list(rpc(request.clone()))
                    .await?
                    .into_inner();
                assert!(next.result_json.is_empty());
                assert_eq!(
                    serde_json::from_str::<Value>(&next.meta_json)?["status"],
                    "unchanged"
                );
                request["orbit"] = json!("early");
                let next = service
                    .tune_capture_list(rpc(request.clone()))
                    .await?
                    .into_inner();
                assert_eq!(
                    serde_json::from_str::<Value>(&next.meta_json)?["status"],
                    "ok"
                );
                request["orbit"] = json!({"start":2,"end":512});
                let range: Value = serde_json::from_str(
                    &service
                        .tune_capture_list(rpc(request.clone()))
                        .await?
                        .into_inner()
                        .result_json,
                )?;
                assert_ne!(request["known_revision"], range["revision"]);
                request["known_revision"] = range["revision"].clone();
                let next = service
                    .tune_capture_list(rpc(request.clone()))
                    .await?
                    .into_inner();
                assert_eq!(
                    serde_json::from_str::<Value>(&next.meta_json)?["status"],
                    "unchanged"
                );
                for (field, invalid) in [
                    ("limit", json!(0)),
                    ("limit", json!(201)),
                    ("orbit", json!(466)),
                    ("orbit", json!(1)),
                    ("orbit", json!("average")),
                    ("orbit", json!({"start":1,"end":512})),
                    ("orbit", json!({"start":512,"end":511})),
                    ("orbit", json!({"start":2,"end":1001})),
                    ("orbit", json!({"start":2})),
                ] {
                    let mut bad = request.clone();
                    bad[field] = invalid;
                    let error = service.tune_capture_list(rpc(bad)).await.unwrap_err();
                    assert_eq!(error.code(), tonic::Code::InvalidArgument);
                }
                assert_eq!(std::fs::read_dir(dir.path())?.count(), 0);
                Ok::<_, anyhow::Error>(())
            })
    }

    #[test]
    fn list_and_fetch_preserve_the_saved_result_bytes() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let accepted = PlaneResult {
            state: "valid".into(),
            q: Some(0.65),
            ..Default::default()
        };
        let capture = TuneResult {
            schema_version: 1,
            algorithm: "paper-best-n-v1".into(),
            software_version: "test".into(),
            generation: 37,
            acquisition_id: "fixture-acquisition".into(),
            source_time_ms: 10,
            processed_at_ms: 20,
            configuration_revision: 4,
            result_kind: "live".into(),
            synthetic: false,
            processing_ms: 1,
            superseded_acquisitions: 0,
            effective_spec: MeasurementSpec::default(),
            injection: None,
            sources: vec![SourceProvenance {
                id: "HP101".into(),
                source_key: "{BPM}:HP101:POSITION_RAW_R".into(),
                source_stream_id: "10-0".into(),
                intensity_stream_id: Some("10-0".into()),
                sample_count: 4096,
                intensity_sample_count: Some(4096),
            }],
            planes: [("H".into(), accepted)].into(),
            warnings: vec![],
        };
        let mut original = serde_json::to_string_pretty(&capture)?;
        original.push('\n');
        fs::write(directory.path().join("latest-result.json"), &original)?;
        let _writer = history::Writer::start(directory.path())?;
        let deadline = Instant::now() + Duration::from_secs(2);
        while history::get(directory.path(), "fixture-acquisition", 37).is_err() {
            ensure!(Instant::now() < deadline, "the test capture was not seeded");
            thread::sleep(Duration::from_millis(10));
        }
        let query = HistoryQuery {
            state_dir: directory.path().to_owned(),
            archived_index: None,
            replay: None,
            io_slots: Arc::new(Semaphore::new(1)),
        };
        tokio::runtime::Builder::new_current_thread()
            .build()?
            .block_on(async {
                let listing = query
                    .tune_capture_list(rpc(json!({"version":1,"kind":"saved","limit":1})))
                    .await?
                    .into_inner();
                assert!(listing.result_json.is_empty());
                let meta: Value = serde_json::from_str(&listing.meta_json)?;
                assert_eq!(meta["version"], 1);
                assert_eq!(meta["entries"][0]["accepted_h"], true);
                assert_eq!(meta["entries"][0]["configuration_revision"], 4);
                let exact = query
                    .tune_capture_get(rpc(
                        json!({"version":1,"id":"fixture-acquisition","generation":37}),
                    ))
                    .await?
                    .into_inner();
                assert_eq!(original, exact.result_json);
                let expired = query
                    .tune_capture_get(rpc(
                        json!({"version":1,"id":"fixture-acquisition","generation":36}),
                    ))
                    .await?
                    .into_inner();
                assert_eq!(
                    serde_json::from_str::<Value>(&expired.meta_json)?["status"],
                    "expired"
                );
                assert!(expired.result_json.is_empty());
                let error = query
                    .tune_capture_list(rpc(json!({"version":2,"kind":"saved"})))
                    .await
                    .unwrap_err();
                assert_eq!(error.code(), tonic::Code::InvalidArgument);
                Ok::<_, anyhow::Error>(())
            })
    }
}
