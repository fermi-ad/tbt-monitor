//! The read-only PVA bridge forwards these unary calls from the Delivery Ring IOC.
//! JSON metadata stays separate from the original schema-1 result bytes.

use std::{net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use tonic::{Request, Response, Status, transport::Server};

use super::{
    MeasurementSpec, TuneResult,
    history::{self, Cursor, GetError, SavedResult, redis_saved},
    recent,
    redis_state::RedisState,
    replay::{OrbitRange, ReplayOptions, ReplayQueue, ReplaySource, ReplayStatus},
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
}

#[derive(Deserialize)]
struct GetRequest {
    id: String,
    generation: u64,
    orbit: Option<OrbitRange>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ReplayInput {
    Redis,
}

#[derive(Deserialize)]
struct ReplayRequest {
    kind: CaptureKind,
    id: String,
    generation: Option<u64>,
    source: Option<ReplayInput>,
    orbit: Option<OrbitRange>,
    spec: Option<MeasurementSpec>,
}

#[derive(Deserialize)]
struct ReplayGetRequest {
    token: String,
}

#[derive(Clone)]
struct HistoryQuery {
    state_dir: PathBuf,
    redis: Option<RedisState>,
    replay: Option<Arc<ReplayQueue>>,
    io_slots: Arc<Semaphore>,
    raw_orbit_slot: Arc<Semaphore>,
}

#[derive(Serialize)]
struct SavedProjection {
    capture: TuneResult,
    orbit: Option<recent::Page>,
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

    fn saved(&self, id: &str, generation: u64) -> std::result::Result<SavedResult, GetError> {
        match &self.redis {
            Some(redis) => redis_saved::get(redis, id, generation),
            None => history::get(&self.state_dir, id, generation),
        }
    }

    fn recent(
        &self,
        limit: usize,
        orbit: recent::OrbitSlice,
        known: Option<&str>,
    ) -> Result<recent::Read> {
        match &self.redis {
            Some(redis) => recent::read_redis(redis, limit, orbit, known),
            None => recent::read(&self.state_dir, limit, orbit, known),
        }
    }

    fn saved_projection(
        &self,
        query: &GetRequest,
        saved: &SavedResult,
        orbit: recent::OrbitSlice,
        mut meta: Value,
    ) -> Reply {
        let capture: TuneResult = serde_json::from_str(&saved.json)
            .map_err(|_| Status::internal("Saved capture could not be decoded"))?;
        let page = if let Some(redis) = &self.redis {
            let waveforms = match redis_saved::waveform_status(redis, &query.id, query.generation) {
                Ok(info) => info,
                Err(error) => return read_error(error),
            };
            let has_waveforms = waveforms.status != "recorded_only";
            meta["waveforms"] = json!(waveforms);
            match recent::read_saved_orbit_redis(redis, &query.id, orbit) {
                Ok(None) if has_waveforms => {
                    // An older capture can require decoding its saved raw
                    // data. Bound this work separately from ordinary RPCs.
                    let Ok(_slot) = self.raw_orbit_slot.try_acquire() else {
                        return status("busy", "Another saved orbit is being reconstructed");
                    };
                    redis_saved::load_waveforms(redis, &query.id, query.generation)
                        .map_err(anyhow::Error::from)
                        .and_then(|waveforms| match waveforms {
                            Some(waveforms) => {
                                super::replay::project_retained_orbit(&waveforms, &capture, orbit)
                            }
                            None => Ok(None),
                        })
                }
                current => current,
            }
        } else {
            meta["waveforms"] = json!({"status": "recorded_only"});
            recent::read_saved_orbit(&self.state_dir, &query.id, orbit)
        };
        let page = match page {
            Ok(page) => page,
            Err(error) => {
                if let Some(error) = error.downcast_ref::<GetError>()
                    && matches!(error, GetError::Expired)
                {
                    return status("expired", "Capture changed or expired");
                }
                eprintln!("TUNE saved orbit read: {error:#}");
                return status("unavailable", "Saved orbit could not be read");
            }
        };
        let projection = SavedProjection {
            capture,
            orbit: page,
        };
        let json = serde_json::to_string(&projection)
            .map_err(|_| Status::internal("Could not encode saved capture projection"))?;
        reply(meta, json)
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
            let service = self.clone();
            return self
                .io(move || {
                    match service.recent(limit, query.orbit, query.known_revision.as_deref()) {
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
        let state_dir = self.state_dir.clone();
        let replay = self.replay.clone();
        let redis = self.redis.clone();
        self.io(move || {
            let page = match query.kind {
                CaptureKind::RecentInjections => unreachable!(),
                CaptureKind::Saved => match &redis {
                    Some(redis) => redis_saved::list(redis, query.before.as_ref(), limit, query.before_ms),
                    None => history::list(&state_dir, query.before.as_ref(), limit, query.before_ms),
                }.map(|page| json!({"status": "ok", "entries": page.captures, "next": page.next_cursor})),
                CaptureKind::Archive => {
                    let Some(replay) = replay.filter(|queue| queue.archive_configured()) else {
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
        let orbit = query
            .orbit
            .map(OrbitRange::slice)
            .transpose()
            .map_err(|e| Status::invalid_argument(e.to_string()))?;
        let service = self.clone();
        let replay = self.replay.clone();
        self.io(move || {
            let saved = match service.saved(&query.id, query.generation) {
                Ok(saved) => saved,
                Err(error) => return read_error(error),
            };
            let archive_id = replay.and_then(|replay| {
                replay
                    .archive_candidate(saved.metadata.source_time_ms)
                    .ok()
                    .flatten()
            });
            let meta = json!({"status": "ok", "archive_id": archive_id});
            if let Some(orbit) = orbit {
                service.saved_projection(&query, &saved, orbit, meta)
            } else {
                reply(meta, saved.json)
            }
        })
        .await
    }

    async fn tune_replay_request(&self, rpc: Request<QueryRequest>) -> Reply {
        let query: ReplayRequest = request(rpc)?;
        let retained = matches!(query.source, Some(ReplayInput::Redis));
        if retained && !matches!(query.kind, CaptureKind::Saved) {
            return status("invalid", "Retained waveforms require a saved capture");
        }
        if !retained && query.orbit.is_some() {
            return status(
                "invalid",
                "A replay orbit range requires retained waveforms",
            );
        }
        if let Some(range) = query.orbit {
            range
                .slice()
                .map_err(|e| Status::invalid_argument(e.to_string()))?;
        }
        if retained && self.redis.is_none() {
            return status("unavailable", "Retained waveforms are not configured");
        }
        let Some(replay) = self
            .replay
            .clone()
            .filter(|queue| retained || queue.archive_configured())
        else {
            return status("unavailable", "Spark archive is not configured");
        };
        let service = self.clone();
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
                    let saved = match service.saved(&query.id, generation) {
                        Ok(saved) => saved,
                        Err(error) => return read_error(error),
                    };
                    let capture: TuneResult = serde_json::from_str(&saved.json)
                        .map_err(|_| Status::internal("Saved capture could not be decoded"))?;
                    if let Some(redis) = service.redis.as_ref().filter(|_| retained) {
                        let waveforms =
                            match redis_saved::waveform_status(redis, &query.id, generation) {
                                Ok(status) => status,
                                Err(error) => return read_error(error),
                            };
                        if waveforms.status == "recorded_only" {
                            return status(
                                "unavailable",
                                "No retained waveforms for this saved capture",
                            );
                        }
                        replay.request_retained(&capture, query.spec, query.orbit)
                    } else {
                        replay.request(ReplaySource::Saved(&capture), query.spec)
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
    replay_work_dir: PathBuf,
) -> Result<()> {
    ensure!(
        address.ip().is_loopback(),
        "TUNE history must listen on loopback"
    );
    let redis = RedisState::from_env()?;
    let replay = match (replay_options, &redis) {
        (Some(options), Some(redis)) => {
            Some(ReplayQueue::new(options)?.with_retained(redis.clone()))
        }
        (Some(options), None) => Some(ReplayQueue::new(options)?),
        (None, Some(redis)) => Some(ReplayQueue::retained_only(replay_work_dir, redis.clone())),
        (None, None) => None,
    }
    .map(Arc::new);
    let service = HistoryQuery {
        state_dir,
        redis,
        replay,
        io_slots: Arc::new(Semaphore::new(8)),
        raw_orbit_slot: Arc::new(Semaphore::new(1)),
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
    fn recent_history_cold_start_revision_and_supported_ranges() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let service = HistoryQuery {
            state_dir: dir.path().to_owned(),
            redis: None,
            replay: None,
            io_slots: Arc::new(Semaphore::new(1)),
            raw_orbit_slot: Arc::new(Semaphore::new(1)),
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
        recent::upsert_shot(
            directory.path(),
            &recent::BeamShot {
                id: capture.acquisition_id.clone(),
                source_time_ms: capture.source_time_ms,
                sources: capture.sources.clone(),
                orbit_evidence: "live_paired_intensity".into(),
                calibration_sha256: Some("a".repeat(64)),
                bpms: [("H".into(), vec!["HP101".into()]), ("V".into(), vec![])].into(),
                positions: [("H".into(), vec![vec![2.5; 999]]), ("V".into(), vec![])].into(),
                injection: None,
            },
        )?;
        let query = HistoryQuery {
            state_dir: directory.path().to_owned(),
            redis: None,
            replay: None,
            io_slots: Arc::new(Semaphore::new(1)),
            raw_orbit_slot: Arc::new(Semaphore::new(1)),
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
                let projection = query
                    .tune_capture_get(rpc(json!({
                        "version":1, "id":"fixture-acquisition", "generation":37,
                        "orbit":{"start":970,"end":1000}
                    })))
                    .await?
                    .into_inner();
                let metadata: Value = serde_json::from_str(&projection.meta_json)?;
                assert_eq!(metadata["waveforms"]["status"], "recorded_only");
                let projection: Value = serde_json::from_str(&projection.result_json)?;
                assert_eq!(projection["capture"], serde_json::to_value(&capture)?);
                assert_eq!(projection["orbit"]["shots"][0]["H"]["orbit"], json!([2.5]));
                assert_eq!(
                    projection["orbit"]["shots"][0]["H"]["orbit_counts"],
                    json!([31])
                );
                let bad_range = query
                    .tune_capture_get(rpc(json!({
                        "version":1, "id":"fixture-acquisition", "generation":37,
                        "orbit":{"start":1000,"end":1001}
                    })))
                    .await
                    .unwrap_err();
                assert_eq!(bad_range.code(), tonic::Code::InvalidArgument);
                let refit = query
                    .tune_replay_request(rpc(json!({
                        "version":1, "kind":"saved", "source":"redis",
                        "id":"fixture-acquisition", "generation":37
                    })))
                    .await?
                    .into_inner();
                assert_eq!(
                    serde_json::from_str::<Value>(&refit.meta_json)?["status"],
                    "unavailable"
                );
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
