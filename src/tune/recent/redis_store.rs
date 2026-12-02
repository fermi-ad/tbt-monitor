//! Redis stores each acquisition's metadata and turn samples independently.
//! A watched revision coordinates the live writer, archive seeder and importer.
use super::*;
use crate::tune::redis_state::{KEY_PREFIX, RedisState};
use sha2::{Digest, Sha256};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const READ_ATTEMPTS: usize = 12;
const WRITE_DEADLINE: Duration = Duration::from_secs(5);
const ORBIT_BATCH: usize = 16;

fn key(suffix: &str) -> String {
    format!("{KEY_PREFIX}recent:{suffix}")
}

fn orbit_key(id: &str) -> String {
    key(&format!("orbit:{id}"))
}

fn index(beam: bool) -> String {
    key(if beam { "beam" } else { "pending" })
}

fn member(time: u64, id: &str) -> String {
    // A fixed-width decimal prefix preserves exact integer order without
    // rounding Redis sorted-set scores. Equal times sort by canonical ID.
    format!("{time:020}:{id}")
}

fn member_id(value: &str) -> Result<&str> {
    Ok(value
        .split_once(':')
        .context("invalid recent index member")?
        .1)
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Version {
    epoch: String,
    mutations: u64,
    visible: u64,
}

impl Version {
    fn new() -> Self {
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        Self {
            epoch: format!("{time:x}-{:x}", std::process::id()),
            mutations: 0,
            visible: 0,
        }
    }

    fn revision(&self, limit: usize, slice: &str) -> String {
        format!(
            "redis:{}:{}:{limit}:{slice}:paired-v1",
            self.epoch, self.visible
        )
    }
}

fn version(conn: &mut redis::Connection) -> Result<Option<Version>> {
    let raw: Option<Vec<u8>> = redis::cmd("GET").arg(key("version")).query(conn)?;
    raw.map(|bytes| serde_json::from_slice(&bytes).context("read recent Redis revision"))
        .transpose()
}

fn stored(conn: &mut redis::Connection, id: &str) -> Result<Option<Record>> {
    let raw: Option<Vec<u8>> = redis::cmd("HGET").arg(key("records")).arg(id).query(conn)?;
    raw.map(|bytes| decode_record(id, &bytes)).transpose()
}

fn decode_record(id: &str, bytes: &[u8]) -> Result<Record> {
    let record: Record = serde_json::from_slice(bytes).context("read recent Redis record")?;
    ensure!(record.id == id, "recent Redis record identity mismatch");
    Ok(record)
}

fn stored_members(
    conn: &mut redis::Connection,
    beam: bool,
    start: usize,
    end: usize,
) -> Result<Vec<String>> {
    Ok(redis::cmd("ZREVRANGE")
        .arg(index(beam))
        .arg(start)
        .arg(end)
        .query(conn)?)
}

fn source_field(name: &str, source: &[String; 2]) -> Result<String> {
    Ok(serde_json::to_string(&[name, &source[0], &source[1]])?)
}

fn find_record(
    conn: &mut redis::Connection,
    id: &str,
    time: u64,
    aliases: &BTreeSet<String>,
    positions: &Keys,
) -> Result<Option<Record>> {
    ensure!(
        !aliases.is_empty() && !positions.is_empty(),
        "missing acquisition identity"
    );
    let fields = positions
        .iter()
        .map(|(name, source)| source_field(name, source))
        .collect::<Result<Vec<_>>>()?;
    let (alias_ids, source_ids): (Vec<Option<String>>, Vec<Option<String>>) = redis::pipe()
        .cmd("HMGET")
        .arg(key("aliases"))
        .arg(aliases.iter().collect::<Vec<_>>())
        .cmd("HMGET")
        .arg(key("positions"))
        .arg(fields)
        .query(conn)?;
    let mut ids: BTreeSet<String> = alias_ids.into_iter().chain(source_ids).flatten().collect();
    ensure!(ids.len() <= 1, "ambiguous position evidence for {id}");
    if let Some(stored_id) = ids.pop_first() {
        let record =
            stored(conn, &stored_id)?.context("recent identity points to a missing record")?;
        let mut overlap = false;
        for (name, source) in positions {
            if let Some(old) = record.positions.get(name) {
                ensure!(
                    old == source,
                    "conflicting acquisition position evidence for {id}"
                );
                overlap = true;
            }
        }
        ensure!(
            overlap,
            "conflicting acquisition position evidence for {id}"
        );
        return Ok(Some(record));
    }
    let oldest = stored_members(conn, true, CAPACITY - 1, CAPACITY - 1)?;
    if oldest.first().is_some_and(|old| member(time, id) <= *old) {
        Ok(None)
    } else {
        Ok(Some(Record::pending(id, time)))
    }
}

fn extend_identity(record: &mut Record, aliases: &BTreeSet<String>, positions: &Keys) {
    record.aliases.extend(aliases.iter().cloned());
    for (name, source) in positions {
        record
            .positions
            .entry(name.clone())
            .or_insert_with(|| source.clone());
    }
}

fn delete_record(pipe: &mut redis::Pipeline, record: &Record) -> Result<()> {
    let sources = record
        .positions
        .iter()
        .map(|(name, source)| source_field(name, source))
        .collect::<Result<Vec<_>>>()?;
    pipe.cmd("HDEL")
        .arg(key("records"))
        .arg(&record.id)
        .ignore();
    if !record.aliases.is_empty() {
        pipe.cmd("HDEL")
            .arg(key("aliases"))
            .arg(record.aliases.iter().collect::<Vec<_>>())
            .ignore();
    }
    if !sources.is_empty() {
        pipe.cmd("HDEL").arg(key("positions")).arg(sources).ignore();
    }
    pipe.cmd("ZREM")
        .arg(index(record.orbit.is_some()))
        .arg(member(record.source_ms, &record.id))
        .ignore();
    if record.orbit.is_some() {
        pipe.cmd("DEL").arg(orbit_key(&record.id)).ignore();
    }
    Ok(())
}

/// The only increment to the client revision is a change to a visible row.
/// Identity-only edits still change the watched version to serialize writers.
fn save_record(
    conn: &mut redis::Connection,
    pipe: &mut redis::Pipeline,
    old: &Record,
    next: &Record,
    orbit: Option<&[u8]>,
    visible: bool,
) -> Result<Option<bool>> {
    if old == next {
        return Ok(None);
    }
    let existed = !old.aliases.is_empty();
    let beam = next.orbit.is_some();
    let new_member = member(next.source_ms, &next.id);
    if !existed || old.orbit.is_some() != beam {
        let tail = stored_members(conn, beam, CAPACITY - 1, CAPACITY - 1)?;
        if let Some(last) = tail.first() {
            if new_member <= *last {
                // When an old pending row is confirmed after the beam set has
                // filled, detach it from the pending set just as pruning does.
                if existed {
                    delete_record(pipe, old)?;
                    return Ok(Some(false));
                }
                return Ok(None);
            }
            let record = stored(conn, member_id(last)?)?
                .context("recent index points to a missing record")?;
            delete_record(pipe, &record)?;
        }
        if existed {
            pipe.cmd("ZREM")
                .arg(index(old.orbit.is_some()))
                .arg(&new_member)
                .ignore();
        }
        pipe.cmd("ZADD")
            .arg(index(beam))
            .arg(0)
            .arg(&new_member)
            .ignore();
    }
    if let Some(bytes) = orbit {
        pipe.cmd("SET").arg(orbit_key(&next.id)).arg(bytes).ignore();
    }
    pipe.cmd("HSET")
        .arg(key("records"))
        .arg(&next.id)
        .arg(serde_json::to_vec(next)?)
        .ignore();
    for alias in next.aliases.difference(&old.aliases) {
        pipe.cmd("HSET")
            .arg(key("aliases"))
            .arg(alias)
            .arg(&next.id)
            .ignore();
    }
    for (name, source) in &next.positions {
        if !old.positions.contains_key(name) {
            pipe.cmd("HSET")
                .arg(key("positions"))
                .arg(source_field(name, source)?)
                .arg(&next.id)
                .ignore();
        }
    }
    Ok(Some(visible))
}

fn write(
    state: &RedisState,
    mut operation: impl FnMut(&mut redis::Connection, &mut redis::Pipeline) -> Result<Option<bool>>,
) -> Result<()> {
    let mut conn = state.connect()?;
    let revision_key = key("version");
    let started = Instant::now();
    while started.elapsed() < WRITE_DEADLINE {
        redis::cmd("WATCH").arg(&revision_key).exec(&mut conn)?;
        let before = version(&mut conn)?;
        let mut revision = before.clone().unwrap_or_else(Version::new);
        let mut pipe = redis::pipe();
        pipe.atomic();
        let changed = match operation(&mut conn, &mut pipe) {
            Ok(changed) => changed,
            Err(error) => {
                if version(&mut conn)? != before {
                    redis::cmd("UNWATCH").exec(&mut conn)?;
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                }
                return Err(error);
            }
        };
        let Some(visible) = changed else {
            // Confirm the no-op against the watched version as another writer
            // may have changed the identity/evidence while we read it.
            pipe.cmd("GET").arg(&revision_key).ignore();
            if pipe.query::<Option<()>>(&mut conn)?.is_some() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(5));
            continue;
        };
        revision.mutations = revision
            .mutations
            .checked_add(1)
            .context("recent version exhausted")?;
        if visible {
            revision.visible = revision
                .visible
                .checked_add(1)
                .context("recent revision exhausted")?;
        }
        pipe.cmd("SET")
            .arg(&revision_key)
            .arg(serde_json::to_vec(&revision)?)
            .ignore();
        if pipe.query::<Option<()>>(&mut conn)?.is_some() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    bail!("concurrent recent history update did not settle")
}

fn orbit_precedence(old: &OrbitRecord, new: &OrbitRecord) -> bool {
    (old.calibration.is_none() && new.calibration.is_some())
        || (old.calibration.is_some() == new.calibration.is_some()
            && (new.evidence == "live_paired_intensity"
                || old.evidence == "archive_gate"
                || old.evidence == new.evidence))
}

fn save_orbit(record: &mut Record, orbit: &OrbitRecord) -> bool {
    if record
        .orbit
        .as_ref()
        .is_none_or(|old| old != orbit && orbit_precedence(old, orbit))
    {
        record.orbit = Some(orbit.clone());
        true
    } else {
        false
    }
}

impl Profiles {
    pub(super) fn update(
        &mut self,
        evidence: ProfileEvidence,
        payload: &str,
        legacy: bool,
    ) -> Result<()> {
        if legacy {
            if evidence != ProfileEvidence::ArchivePaired {
                let rank = if evidence == ProfileEvidence::Live {
                    LIVE_RANK
                } else {
                    ARCHIVE_RANK
                };
                if self.legacy.as_ref().is_none_or(|(old, _)| *old <= rank) {
                    self.legacy = Some((rank, payload.into()));
                }
            }
            return Ok(());
        }
        match evidence {
            ProfileEvidence::ArchivePaired | ProfileEvidence::ExtendedGate => {
                if self
                    .current
                    .as_ref()
                    .is_none_or(|(rank, _)| *rank != LIVE_RANK)
                    && self.paired.as_ref().is_none_or(|(old, _)| {
                        old == evidence.label() || evidence == ProfileEvidence::ArchivePaired
                    })
                {
                    let payload = if evidence == ProfileEvidence::ExtendedGate {
                        if let Some((_, previous)) = self.paired.as_ref() {
                            merge_partial_payload(previous, payload)?
                        } else {
                            Cow::Borrowed(payload)
                        }
                    } else {
                        Cow::Borrowed(payload)
                    };
                    self.paired = Some((evidence.label().into(), payload.into_owned()));
                }
            }
            ProfileEvidence::Gate => {
                if self.paired.is_none()
                    && self
                        .current
                        .as_ref()
                        .is_none_or(|(rank, _)| *rank <= ARCHIVE_RANK)
                {
                    self.current = Some((ARCHIVE_RANK, payload.into()));
                }
            }
            ProfileEvidence::Live => self.current = Some((LIVE_RANK, payload.into())),
        }
        Ok(())
    }

    fn merge_import(&mut self, imported: &Self) -> Result<()> {
        for (legacy, entry) in [(true, &imported.legacy), (false, &imported.current)] {
            let current = if legacy { &self.legacy } else { &self.current };
            if let Some((rank, payload)) = entry
                && current.as_ref().is_none_or(|(existing, _)| existing < rank)
            {
                let evidence = match rank {
                    &LIVE_RANK => ProfileEvidence::Live,
                    &ARCHIVE_RANK => ProfileEvidence::Gate,
                    _ => bail!("invalid imported injection tune evidence"),
                };
                self.update(evidence, payload, legacy)?;
            }
        }
        if let Some((label, payload)) = &imported.paired {
            let evidence = match label.as_str() {
                ARCHIVE_PAIRED_INTENSITY => ProfileEvidence::ArchivePaired,
                EXTENDED_ARCHIVE_GATE => ProfileEvidence::ExtendedGate,
                _ => bail!("unknown archived injection evidence"),
            };
            // The frozen legacy copy may have a better fit from a completed
            // recovery, but it cannot overwrite a paired/live Redis result.
            if self
                .paired
                .as_ref()
                .is_none_or(|(label, _)| label != ARCHIVE_PAIRED_INTENSITY)
            {
                self.update(evidence, payload, false)?;
            }
        }
        Ok(())
    }
}

pub(super) fn update_summary(
    record: &mut Record,
    injection: &InjectionResult,
    evidence: ProfileEvidence,
) -> Result<()> {
    if injection.beam_evidence == evidence.label()
        && matches!(injection.algorithm.as_str(), ALGORITHM | LEGACY_ALGORITHM)
    {
        record.fixed.update(
            evidence,
            &serde_json::to_string(&short_tunes(injection))?,
            injection.algorithm == LEGACY_ALGORITHM,
        )?;
    }
    Ok(())
}

pub(crate) fn upsert_shot_redis(
    state: &RedisState,
    shot: &BeamShot,
    early: &EarlyTuneTrajectory,
) -> Result<()> {
    let PreparedBeam {
        keys,
        evidence,
        width,
        orbit,
        early,
    } = prepare_beam(shot, Some(early))?;
    let metadata = OrbitRecord {
        evidence: shot.orbit_evidence.clone(),
        calibration: shot.calibration_sha256.clone(),
        layout: shot.bpms.clone(),
        width,
        bytes: orbit.len(),
        sha256: format!("{:x}", Sha256::digest(&orbit)),
    };
    let aliases = BTreeSet::from([shot.id.clone()]);
    write(state, |conn, pipe| {
        let Some(old) = find_record(conn, &shot.id, shot.source_time_ms, &aliases, &keys)? else {
            return Ok(None);
        };
        let mut next = old.clone();
        extend_identity(&mut next, &aliases, &keys);
        let orbit_changed = save_orbit(&mut next, &metadata);
        if let Some(injection) = &shot.injection {
            update_summary(&mut next, injection, evidence)?;
        }
        if let Some((payload, evidence)) = &early {
            next.early.update(*evidence, payload, false)?;
        }
        let visible = orbit_changed || old.fixed != next.fixed || old.early != next.early;
        save_record(
            conn,
            pipe,
            &old,
            &next,
            orbit_changed.then_some(&orbit),
            visible,
        )
    })
}

pub(crate) fn update_trajectory_redis(state: &RedisState, result: &TuneResult) -> Result<()> {
    if !trajectory_eligible(result) {
        return Ok(());
    }
    validate_id(&result.acquisition_id, result.source_time_ms)?;
    let keys = position_keys(&result.sources)?;
    let trajectory = serde_json::to_string(&projected_trajectories(result))?;
    let aliases = BTreeSet::from([result.acquisition_id.clone()]);
    write(state, |conn, pipe| {
        let Some(old) = find_record(
            conn,
            &result.acquisition_id,
            result.source_time_ms,
            &aliases,
            &keys,
        )?
        else {
            return Ok(None);
        };
        let mut next = old.clone();
        extend_identity(&mut next, &aliases, &keys);
        let newer = old.generation.is_none_or(|value| value < result.generation);
        if newer {
            next.generation = Some(result.generation);
            next.trajectory = Some(trajectory.clone());
            if let Some(injection) = result.injection.as_ref().filter(|value| {
                value.acquisition_id == result.acquisition_id
                    && value.source_time_ms == result.source_time_ms
            }) {
                update_summary(&mut next, injection, ProfileEvidence::Live)?;
            }
        }
        save_record(conn, pipe, &old, &next, None, newer && next.orbit.is_some())
    })
}

fn read_projection(
    conn: &mut redis::Connection,
    select: Selection<'_>,
    start: usize,
    length: usize,
    include_counts: bool,
) -> Result<Projection> {
    let ids = match select {
        Selection::Recent(limit) => {
            let members = stored_members(conn, true, 0, limit - 1)?;
            members
                .iter()
                .map(|value| member_id(value))
                .collect::<Result<Vec<_>>>()?
                .into_iter()
                .map(str::to_owned)
                .collect()
        }
        Selection::Saved(id) => {
            let alias: Option<String> =
                redis::cmd("HGET").arg(key("aliases")).arg(id).query(conn)?;
            vec![alias.unwrap_or_else(|| id.into())]
        }
        Selection::Import => unreachable!("SQL only"),
    };
    let mut projection = Projection::new();
    for batch in ids.chunks(ORBIT_BATCH) {
        let rows: Vec<Option<Vec<u8>>> = redis::cmd("HMGET")
            .arg(key("records"))
            .arg(batch)
            .query(conn)?;
        ensure!(
            rows.len() == batch.len(),
            "incomplete recent Redis record response"
        );
        let mut selected = Vec::with_capacity(rows.len());
        let mut pipe = redis::pipe();
        for (id, row) in batch.iter().zip(rows) {
            let Some(bytes) = row else {
                ensure!(
                    matches!(select, Selection::Saved(_)),
                    "recent index points to a missing record"
                );
                continue;
            };
            let record = decode_record(id, &bytes)?;
            let Some(orbit) = record.orbit.as_ref() else {
                ensure!(
                    matches!(select, Selection::Saved(_)),
                    "recent index points to an unconfirmed shot"
                );
                continue;
            };
            let row_len = orbit.row_bytes()?;
            ensure!(
                orbit.bytes.is_multiple_of(row_len)
                    && (2..=MAX_ORBIT_SAMPLES + 2).contains(&(orbit.bytes / row_len)),
                "invalid recent orbit blob length"
            );
            let offset = start * row_len;
            let count = orbit.bytes.saturating_sub(offset).min(length * row_len);
            if count != 0 {
                pipe.cmd("GETRANGE")
                    .arg(orbit_key(id))
                    .arg(offset)
                    .arg(offset + count - 1);
            }
            selected.push((record, count));
        }
        let mut blobs: std::vec::IntoIter<Vec<u8>> = pipe.query::<Vec<_>>(conn)?.into_iter();
        for (record, expected) in selected {
            let blob = if expected == 0 {
                Vec::new()
            } else {
                blobs.next().context("missing orbit response")?
            };
            ensure!(
                blob.len() == expected,
                "recent Redis orbit slice is incomplete"
            );
            projection.push(record, &blob, length, include_counts)?;
        }
    }
    Ok(projection)
}

fn read_from_redis(
    state: &RedisState,
    select: Selection<'_>,
    orbit: OrbitSlice,
    known: Option<&str>,
) -> Result<Read> {
    let limit = select.limit();
    ensure!(
        (1..=CAPACITY).contains(&limit),
        "limit must be 1 through 200"
    );
    let (start, length) = orbit.slots()?;
    let slice = slice_id(orbit, start);
    let counts = matches!(orbit, OrbitSlice::Turn(_) | OrbitSlice::Range { .. });
    let mut conn = state.connect()?;
    for _ in 0..READ_ATTEMPTS {
        let Some(before) = version(&mut conn)? else {
            return Ok(empty_page(limit, &slice, known));
        };
        let revision = before.revision(limit, &slice);
        if known == Some(&revision) {
            return Ok(Read::Unchanged(revision));
        }
        let projection = read_projection(&mut conn, select, start, length, counts);
        if version(&mut conn)? == Some(before) {
            return Ok(Read::Page(projection?.finish(revision)));
        }
    }
    bail!("concurrent recent history read did not settle")
}

pub fn read_redis(
    state: &RedisState,
    limit: usize,
    orbit: OrbitSlice,
    known: Option<&str>,
) -> Result<Read> {
    read_from_redis(state, Selection::Recent(limit), orbit, known)
}

pub(crate) fn read_saved_orbit_redis(
    state: &RedisState,
    id: &str,
    orbit: OrbitSlice,
) -> Result<Option<Page>> {
    match read_from_redis(state, Selection::Saved(id), orbit, None)? {
        Read::Page(page) => Ok((!page.shots.is_empty()).then_some(page)),
        Read::Unchanged(_) => unreachable!("a first read always returns a page"),
    }
}

fn import_record(state: &RedisState, mut record: Record, blob: &[u8]) -> Result<()> {
    validate_id(&record.id, record.source_ms)?;
    if let Some(orbit) = &mut record.orbit {
        let row_len = orbit.row_bytes()?;
        ensure!(
            blob.len() == orbit.bytes
                && blob.len().is_multiple_of(row_len)
                && (2..=MAX_ORBIT_SAMPLES + 2).contains(&(blob.len() / row_len)),
            "invalid imported orbit blob"
        );
        orbit.sha256 = format!("{:x}", Sha256::digest(blob));
    }
    record.aliases.insert(record.id.clone());
    write(state, |conn, pipe| {
        let Some(old) = find_record(
            conn,
            &record.id,
            record.source_ms,
            &record.aliases,
            &record.positions,
        )?
        else {
            return Ok(None);
        };
        if old.aliases.is_empty() {
            return save_record(
                conn,
                pipe,
                &old,
                &record,
                record.orbit.as_ref().map(|_| blob),
                record.orbit.is_some(),
            );
        }
        let mut next = old.clone();
        extend_identity(&mut next, &record.aliases, &record.positions);
        let orbit_changed = record.orbit.as_ref().is_some_and(|incoming| {
            // Equal-strength existing provenance can be a newer replay.
            let stronger = next.orbit.as_ref().is_none_or(|stored| {
                !orbit_precedence(incoming, stored) && orbit_precedence(stored, incoming)
            });
            stronger && save_orbit(&mut next, incoming)
        });
        next.fixed.merge_import(&record.fixed)?;
        next.early.merge_import(&record.early)?;
        if record.generation > next.generation {
            next.generation = record.generation;
            next.trajectory = record.trajectory.clone();
        }
        let visible = next.orbit.is_some()
            && (orbit_changed
                || old.fixed != next.fixed
                || old.early != next.early
                || old.generation != next.generation);
        save_record(
            conn,
            pipe,
            &old,
            &next,
            orbit_changed.then_some(blob),
            visible,
        )
    })
}

/// Read a frozen SQLite snapshot once; subsequent writes to either backend
/// do not consult the other. A repeat import preserves stronger live data.
pub(crate) fn import_redis(state: &RedisState, dir: &Path) -> Result<usize> {
    let Some(mut db) = reader(dir)? else {
        return Ok(0);
    };
    let txn = db.transaction()?;
    if !has_schema(&txn)? {
        return Ok(0);
    }
    visit_sql_rows(
        &txn,
        Selection::Import,
        0,
        MAX_ORBIT_SAMPLES + 2,
        |record, blob| import_record(state, record, blob),
    )
}
