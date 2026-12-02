use super::super::injection::{
    ALGORITHM, ARCHIVE_PAIRED_INTENSITY, EARLY_TUNE_ALGORITHM, EXTENDED_ARCHIVE_GATE,
    LEGACY_ALGORITHM, LEGACY_EARLY_TUNE_ALGORITHM,
};
use super::*;
use anyhow::{Context, Result, bail, ensure};
use fs2::FileExt;
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use std::{
    borrow::Cow,
    fs::{self, File, OpenOptions},
    io,
    path::Path,
    time::Duration,
};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS meta(singleton INTEGER PRIMARY KEY CHECK(singleton=1), epoch TEXT NOT NULL, revision INTEGER NOT NULL);
INSERT OR IGNORE INTO meta VALUES(1, lower(hex(randomblob(16))), 0);
CREATE TABLE IF NOT EXISTS shots(
 id TEXT PRIMARY KEY, source_ms INTEGER NOT NULL,
 evidence TEXT, calibration TEXT, layout TEXT, width INTEGER, orbit BLOB,
 summary TEXT, summary_rank INTEGER NOT NULL DEFAULT 0,
 generation INTEGER, trajectory TEXT);
CREATE INDEX IF NOT EXISTS recent_time ON shots(source_ms DESC, id DESC);
CREATE TABLE IF NOT EXISTS aliases(alias TEXT PRIMARY KEY, id TEXT NOT NULL REFERENCES shots ON DELETE CASCADE);
CREATE TABLE IF NOT EXISTS positions(id TEXT NOT NULL REFERENCES shots ON DELETE CASCADE, name TEXT NOT NULL, source_key TEXT NOT NULL, entry_id TEXT NOT NULL, PRIMARY KEY(id,name), UNIQUE(name,source_key,entry_id));
"#;

// The legacy summary column and early_tunes table both imply v1. Store new
// methods separately so archive reprocessing and restored old publications
// cannot reinterpret or overwrite results from another method.
const INJECTION_PROFILE_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS injection_profiles(
        id TEXT NOT NULL REFERENCES shots ON DELETE CASCADE,
        algorithm TEXT NOT NULL,
        rank INTEGER NOT NULL CHECK(rank IN (1,2)),
        payload TEXT NOT NULL,
        PRIMARY KEY(id,algorithm)
     )";

const ARCHIVE_RANK: i32 = 1;
const LIVE_RANK: i32 = 2;

// Older readers and writers understand only ranks 1 and 2. Keep their table
// intact and store the exact archived fits separately. A live fit of the same
// algorithm always wins, regardless of which version of the writer saved it.
const PAIRED_PROFILE_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS archive_paired_profiles(
        id TEXT NOT NULL REFERENCES shots ON DELETE CASCADE,
        algorithm TEXT NOT NULL,
        evidence TEXT NOT NULL CHECK(evidence IN ('archive_gate_and_paired_intensity','archive_paired_intensity')),
        payload TEXT NOT NULL,
        PRIMARY KEY(id,algorithm)
     )";

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProfileEvidence {
    Gate,
    ExtendedGate,
    ArchivePaired,
    Live,
}

impl ProfileEvidence {
    fn label(self) -> &'static str {
        match self {
            Self::Gate => "archive_gate",
            Self::ExtendedGate => EXTENDED_ARCHIVE_GATE,
            Self::ArchivePaired => ARCHIVE_PAIRED_INTENSITY,
            Self::Live => "paired_live_intensity",
        }
    }
}

fn tune_evidence(rank: Option<i32>) -> Result<Option<&'static str>> {
    Ok(match rank {
        Some(ARCHIVE_RANK) => Some("archive_gate"),
        Some(LIVE_RANK) => Some("paired_live_intensity"),
        None => None,
        Some(_) => bail!("invalid stored injection tune evidence"),
    })
}

fn reader(dir: &Path) -> Result<Option<Connection>> {
    let path = dir.join(DATABASE_FILE);
    if !path.try_exists()? {
        return Ok(None);
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_millis(1200))?;
    Ok(Some(db))
}

fn has_schema(db: &Connection) -> Result<bool> {
    has_table(db, "meta")
}

fn has_table(db: &Connection, name: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?)",
        [name],
        |r| r.get(0),
    )?)
}

/// A different service UID may add archive rows through the same setgid directory.
fn create_shared_file(path: &Path) -> io::Result<Option<File>> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o660);
    }
    match options.open(path) {
        Ok(file) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(fs::Permissions::from_mode(0o660))?;
            }
            Ok(Some(file))
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(None),
        Err(error) => Err(error),
    }
}

fn wait_for_sqlite_lock(attempt: i32) -> bool {
    // A reader can briefly delay the final exclusive commit. On a slow or
    // busy disk, keep the original transaction rather than discard its shot.
    if attempt == 200 || attempt > 200 && attempt % 1200 == 0 {
        eprintln!("Recent injection writer is waiting for a SQLite lock");
    }
    std::thread::sleep(Duration::from_millis(25));
    true
}

/// All writers, including archive seed processes, queue at the same kernel
/// lock before opening SQLite. This prevents a backfill loop repeatedly
/// winning BEGIN IMMEDIATE while another publisher's busy timeout expires.
/// Use a separate, persistent file: closing an unrelated descriptor on the
/// database inode itself can release SQLite's process-owned POSIX locks.
fn write(dir: &Path, action: impl FnOnce(&Transaction<'_>) -> Result<bool>) -> Result<()> {
    let path = dir.join(DATABASE_FILE);
    let folder = path.parent().expect("database has a directory");
    fs::create_dir_all(folder)?;
    let lock_path = folder.join("writer.lock");
    let lock = match create_shared_file(&lock_path)? {
        Some(file) => file,
        None => File::open(&lock_path)?,
    };
    FileExt::lock_exclusive(&lock).context("lock recent injection writer")?;
    drop(create_shared_file(&path)?);
    let mut db = Connection::open(&path)?;
    db.busy_handler(Some(wait_for_sqlite_lock))?;
    db.pragma_update(None, "foreign_keys", true)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .context("begin recent injection write")?;
    if !has_schema(&tx)? {
        tx.execute_batch(SCHEMA)?;
    }
    let changed = action(&tx)?;
    if changed {
        tx.execute("UPDATE meta SET revision=revision+1 WHERE singleton=1", [])?;
    }
    tx.commit().context("commit recent injection write")?;
    // Drop the SQLite connection before releasing the independent writer lock.
    drop(db);
    drop(lock);
    Ok(())
}

type Keys = BTreeMap<String, [String; 2]>;

fn position_keys(sources: &[SourceProvenance]) -> Result<Keys> {
    let mut keys = BTreeMap::new();
    ensure!(
        !sources.is_empty() && sources.len() <= 120,
        "missing or excessive position evidence"
    );
    for p in sources.iter().filter(|p| p.sample_count > 0) {
        ensure!(
            !p.id.is_empty() && !p.source_key.is_empty() && !p.source_stream_id.is_empty(),
            "incomplete position evidence"
        );
        ensure!(
            keys.insert(
                p.id.clone(),
                [p.source_key.clone(), p.source_stream_id.clone()]
            )
            .is_none(),
            "duplicate position BPM"
        );
    }
    ensure!(!keys.is_empty(), "no observed position evidence");
    Ok(keys)
}

fn validate_id(id: &str, ms: u64) -> Result<()> {
    ensure!(
        !id.is_empty() && id.len() <= 512 && ms > 0 && ms <= i64::MAX as u64,
        "invalid acquisition identity"
    );
    Ok(())
}

/// Return a canonical row ID proven by full Redis tuples. Neither the target
/// millisecond nor an identical tune value is sufficient evidence for a join.
fn associate(tx: &Transaction<'_>, id: &str, ms: u64, keys: &Keys) -> Result<Option<String>> {
    let mut candidates = BTreeSet::<String>::new();
    if let Some(prev) = tx
        .query_row("SELECT id FROM aliases WHERE alias=?", [id], |r| r.get(0))
        .optional()?
    {
        candidates.insert(prev);
    }
    let encoded = serde_json::to_string(keys)?;
    let mut find = tx.prepare_cached(
        "SELECT DISTINCT p.id FROM json_each(?1) e JOIN positions p
         ON p.name=e.key AND p.source_key=json_extract(e.value,'$[0]') AND p.entry_id=json_extract(e.value,'$[1]')")?;
    for candidate in find.query_map([&encoded], |r| r.get(0))? {
        candidates.insert(candidate?);
    }
    ensure!(
        candidates.len() <= 1,
        "ambiguous position evidence for {id}"
    );
    let canonical = match candidates.pop_first() {
        Some(canonical) => {
            let (overlap, conflicts): (i64, i64) = tx.query_row(
                "SELECT count(*),
                        coalesce(sum(p.source_key != json_extract(e.value, '$[0]')
                                  OR p.entry_id != json_extract(e.value, '$[1]')), 0)
                 FROM json_each(?1) e JOIN positions p ON p.name=e.key AND p.id=?2",
                params![encoded, canonical],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            ensure!(
                overlap > 0 && conflicts == 0,
                "conflicting acquisition position evidence for {id}"
            );
            canonical
        }
        None => {
            let oldest: Option<(u64, String)> = tx
                .query_row(
                    "SELECT source_ms,id FROM shots WHERE evidence IS NOT NULL
                 ORDER BY source_ms DESC,id DESC LIMIT 1 OFFSET ?",
                    [CAPACITY - 1],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if oldest
                .as_ref()
                .is_some_and(|(time, name)| (ms, id) <= (*time, name.as_str()))
            {
                return Ok(None);
            }
            tx.execute(
                "INSERT INTO shots(id,source_ms) VALUES(?,?)",
                params![id, ms],
            )?;
            id.to_owned()
        }
    };
    tx.execute(
        "INSERT OR IGNORE INTO aliases VALUES(?,?)",
        params![id, canonical],
    )?;
    tx.execute(
        "INSERT OR IGNORE INTO positions(id,name,source_key,entry_id)
         SELECT ?2,e.key,json_extract(e.value,'$[0]'),json_extract(e.value,'$[1]') FROM json_each(?1) e",
         params![encoded,canonical])?;
    Ok(Some(canonical))
}

fn trim(tx: &Transaction<'_>, beam: bool) -> Result<()> {
    let sql = if beam {
        "DELETE FROM shots WHERE id IN (SELECT id FROM shots WHERE evidence IS NOT NULL ORDER BY source_ms DESC,id DESC LIMIT -1 OFFSET ?)"
    } else {
        "DELETE FROM shots WHERE id IN (SELECT id FROM shots WHERE evidence IS NULL ORDER BY source_ms DESC,id DESC LIMIT -1 OFFSET ?)"
    };
    tx.execute(sql, [CAPACITY])?;
    Ok(())
}

pub fn upsert_shot(dir: &Path, shot: &BeamShot) -> Result<()> {
    upsert(dir, shot, None)
}

/// Persist the early fits with the same verified waveform identity as the orbit.
/// Archive calculations can fill missing history. Live beam evidence wins a join.
pub fn upsert_shot_with_early(
    dir: &Path,
    shot: &BeamShot,
    early: &EarlyTuneTrajectory,
) -> Result<()> {
    upsert(dir, shot, Some(early))
}

fn store_injection_profile(
    tx: &Transaction<'_>,
    id: &str,
    algorithm: &str,
    evidence: ProfileEvidence,
    payload: &str,
) -> Result<usize> {
    tx.execute(INJECTION_PROFILE_SCHEMA, [])?;
    tx.execute(PAIRED_PROFILE_SCHEMA, [])?;
    let rank = match evidence {
        ProfileEvidence::ArchivePaired | ProfileEvidence::ExtendedGate => {
            let payload = if evidence == ProfileEvidence::ExtendedGate {
                merge_partial_recovery(tx, id, algorithm, payload)?
            } else {
                Cow::Borrowed(payload)
            };
            return Ok(tx.execute(
                "INSERT INTO archive_paired_profiles(id,algorithm,payload,evidence)
                 SELECT ?1,?2,?3,?4 WHERE NOT EXISTS(
                    SELECT 1 FROM injection_profiles WHERE id=?1 AND algorithm=?2 AND rank=2)
                 ON CONFLICT(id,algorithm) DO UPDATE SET payload=excluded.payload,evidence=excluded.evidence
                 WHERE (archive_paired_profiles.evidence=excluded.evidence OR excluded.evidence='archive_paired_intensity')
                    AND (archive_paired_profiles.payload IS NOT excluded.payload OR archive_paired_profiles.evidence != excluded.evidence)",
                params![id, algorithm, payload, evidence.label()],
            )?);
        }
        ProfileEvidence::Gate => ARCHIVE_RANK,
        ProfileEvidence::Live => LIVE_RANK,
    };
    Ok(tx.execute(
        "INSERT INTO injection_profiles(id,algorithm,rank,payload)
         SELECT ?1,?2,?3,?4 WHERE ?3=2 OR NOT EXISTS(
            SELECT 1 FROM archive_paired_profiles WHERE id=?1 AND algorithm=?2)
         ON CONFLICT(id,algorithm) DO UPDATE SET rank=excluded.rank,payload=excluded.payload
         WHERE injection_profiles.rank <= excluded.rank
           AND (injection_profiles.rank != excluded.rank
                OR injection_profiles.payload IS NOT excluded.payload)",
        params![id, algorithm, rank, payload],
    )?)
}

/// A later scan may find fewer exact Redis entries. Keep the previously
/// verified fit when its qualified BPM count is equal or greater.
fn merge_partial_recovery<'a>(
    tx: &Transaction<'_>,
    id: &str,
    algorithm: &str,
    payload: &'a str,
) -> Result<Cow<'a, str>> {
    let previous: Option<String> = tx
        .query_row(
            "SELECT payload FROM archive_paired_profiles WHERE id=? AND algorithm=? AND evidence=?",
            params![id, algorithm, EXTENDED_ARCHIVE_GATE],
            |r| r.get(0),
        )
        .optional()?;
    let Some(previous) = previous else {
        return Ok(Cow::Borrowed(payload));
    };
    merge_partial_payload(&previous, payload)
}

fn merge_partial_payload<'a>(previous: &str, payload: &'a str) -> Result<Cow<'a, str>> {
    if previous == payload {
        return Ok(Cow::Borrowed(payload));
    }
    let old: EarlyTuneTrajectory = serde_json::from_str(previous)?;
    let mut new: EarlyTuneTrajectory = serde_json::from_str(payload)?;
    for (plane, next) in &mut new {
        for (point, prior) in next
            .iter_mut()
            .zip(old.get(plane).context("missing archived fit plane")?)
        {
            if prior.n_channels.is_some() && prior.n_channels >= point.n_channels {
                *point = prior.clone();
            }
        }
    }
    Ok(Cow::Owned(encode_early_tunes(&new)?))
}

fn store_summary(
    tx: &Transaction<'_>,
    id: &str,
    injection: &InjectionResult,
    evidence: ProfileEvidence,
) -> Result<usize> {
    if injection.beam_evidence != evidence.label() {
        return Ok(0);
    }
    match injection.algorithm.as_str() {
        ALGORITHM => store_injection_profile(
            tx,
            id,
            ALGORITHM,
            evidence,
            &serde_json::to_string(&short_tunes(injection))?,
        ),
        LEGACY_ALGORITHM if evidence != ProfileEvidence::ArchivePaired => Ok(tx.execute(
            "UPDATE shots SET summary=?2,summary_rank=?3
             WHERE id=?1 AND summary_rank<=?3 AND (summary IS NOT ?2 OR summary_rank!=?3)",
            params![
                id,
                serde_json::to_string(&short_tunes(injection))?,
                if evidence == ProfileEvidence::Live {
                    LIVE_RANK
                } else {
                    ARCHIVE_RANK
                }
            ],
        )?),
        _ => Ok(0),
    }
}

struct PreparedBeam {
    keys: Keys,
    evidence: ProfileEvidence,
    width: usize,
    orbit: Vec<u8>,
    early: Option<(String, ProfileEvidence)>,
}

fn prepare_beam(shot: &BeamShot, early: Option<&EarlyTuneTrajectory>) -> Result<PreparedBeam> {
    validate_id(&shot.id, shot.source_time_ms)?;
    let keys = position_keys(&shot.sources)?;
    let evidence = match shot.orbit_evidence.as_str() {
        "archive_gate" => ProfileEvidence::Gate,
        ARCHIVE_PAIRED_INTENSITY => ProfileEvidence::ArchivePaired,
        "live_paired_intensity" => ProfileEvidence::Live,
        _ => bail!("unrecognized recent orbit beam evidence"),
    };
    let (width, orbit) = encode_orbit(shot)?;
    if let Some(injection) = &shot.injection {
        ensure!(
            injection.acquisition_id == shot.id && injection.source_time_ms == shot.source_time_ms,
            "injection and orbit identities differ"
        );
    }
    let early = early
        .map(|trajectory| -> Result<_> {
            let extended = trajectory
                .values()
                .flatten()
                .any(|p| p.beam_evidence.is_some());
            ensure!(
                !extended || evidence == ProfileEvidence::Gate,
                "unexpected mixed archive provenance"
            );
            let rank = if extended {
                ProfileEvidence::ExtendedGate
            } else {
                evidence
            };
            Ok((encode_early_tunes(trajectory)?, rank))
        })
        .transpose()?;
    Ok(PreparedBeam {
        keys,
        evidence,
        width,
        orbit,
        early,
    })
}

fn upsert(dir: &Path, shot: &BeamShot, early: Option<&EarlyTuneTrajectory>) -> Result<()> {
    let PreparedBeam {
        keys,
        evidence,
        width,
        orbit,
        early,
    } = prepare_beam(shot, early)?;
    let layout = serde_json::to_string(&shot.bpms)?;
    write(dir, |tx| {
        let Some(id) = associate(tx, &shot.id, shot.source_time_ms, &keys)? else {
            return Ok(false);
        };
        let orbit_changed = tx.execute(
            "UPDATE shots SET evidence=?2,calibration=?3,layout=?4,width=?5,orbit=?6
             WHERE id=?1
             AND (evidence IS NULL OR (calibration IS NULL AND ?3 IS NOT NULL)
                  OR ((calibration IS NULL)=(?3 IS NULL)
                      AND (?2='live_paired_intensity' OR evidence='archive_gate' OR evidence=?2)))
             AND (evidence IS NOT ?2 OR calibration IS NOT ?3 OR layout IS NOT ?4 OR orbit IS NOT ?6)",
            params![id, shot.orbit_evidence, shot.calibration_sha256, layout, width, orbit],
        )?;
        let tune_changed = match &shot.injection {
            Some(injection) => store_summary(tx, &id, injection, evidence)?,
            None => 0,
        };
        let early_changed = if let Some((trajectory, early_evidence)) = early {
            store_injection_profile(tx, &id, EARLY_TUNE_ALGORITHM, early_evidence, &trajectory)?
        } else {
            0
        };
        trim(tx, true)?;
        Ok(orbit_changed + tune_changed + early_changed > 0)
    })
}

fn encode_early_tunes(trajectory: &EarlyTuneTrajectory) -> Result<String> {
    use super::super::injection::{
        EARLY_TUNE_FIRST_TURN, EARLY_TUNE_STEP_TURNS, EARLY_TUNE_WINDOW_TURNS,
    };
    let starts = (EARLY_TUNE_FIRST_TURN..=EARLY_TUNE_MAX_TURN - EARLY_TUNE_WINDOW_TURNS + 1)
        .step_by(EARLY_TUNE_STEP_TURNS);
    ensure!(trajectory.len() == 2, "early tune requires both planes");
    for plane in ["H", "V"] {
        let points = trajectory.get(plane).context("missing early tune plane")?;
        ensure!(
            points.len() == starts.clone().count(),
            "wrong number of early tune windows"
        );
        for (point, start) in points.iter().zip(starts.clone()) {
            ensure!(
                point.turn_start_1 == start
                    && point.turn_stop_1 == start + EARLY_TUNE_WINDOW_TURNS - 1
                    && point
                        .q
                        .is_none_or(|q| (0.0..=1.0).contains(&q) && point.reasons.is_empty())
                    && matches!(
                        (point.beam_evidence.as_deref(), point.n_channels),
                        (None, None) | (Some(ARCHIVE_PAIRED_INTENSITY), Some(20..=60))
                    ),
                "invalid early tune window on {plane} at turn {start}"
            );
        }
    }
    let json = serde_json::to_string(trajectory)?;
    ensure!(json.len() <= 64 * 1024, "early tune payload exceeds 64 KiB");
    Ok(json)
}

/// Purely numerical completions cannot confirm an injection. Unmatched
/// completions wait in their own bounded set and do not occupy display slots.
fn trajectory_eligible(result: &TuneResult) -> bool {
    !result.synthetic
        && matches!(
            result.result_kind.as_str(),
            "live" | "reanalysis" | "source_refresh" | "restored"
        )
}

pub fn update_trajectory(dir: &Path, result: &TuneResult) -> Result<()> {
    if !trajectory_eligible(result) {
        return Ok(());
    }
    validate_id(&result.acquisition_id, result.source_time_ms)?;
    let keys = position_keys(&result.sources)?;
    let trajectory = serde_json::to_string(&projected_trajectories(result))?;
    write(dir, |tx| {
        let Some(id) = associate(tx, &result.acquisition_id, result.source_time_ms, &keys)? else {
            return Ok(false);
        };
        let changed = tx.execute(
            "UPDATE shots SET generation=?2,trajectory=?3
             WHERE id=?1 AND (generation IS NULL OR generation<?2)",
            params![id, result.generation, trajectory],
        )?;
        if changed > 0
            && let Some(inj) = result.injection.as_ref().filter(|v| {
                v.acquisition_id == result.acquisition_id
                    && v.source_time_ms == result.source_time_ms
                    && v.beam_evidence == "paired_live_intensity"
            })
        {
            store_summary(tx, &id, inj, ProfileEvidence::Live)?;
        }
        trim(tx, false)?;
        let visible: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM shots WHERE id=? AND evidence IS NOT NULL)",
            [id],
            |r| r.get(0),
        )?;
        Ok(changed > 0 && visible)
    })
}

pub fn contains_shot(dir: &Path, id: &str) -> Result<bool> {
    let Some(db) = reader(dir)? else {
        return Ok(false);
    };
    if !has_schema(&db)? {
        return Ok(false);
    }
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM aliases a JOIN shots s ON s.id=a.id
                       WHERE a.alias=? AND s.evidence IS NOT NULL)",
        [id],
        |r| r.get(0),
    )?)
}

fn empty_page(limit: usize, slice: &str, known: Option<&str>) -> Read {
    let revision = format!("empty:{limit}:{slice}");
    if known == Some(&revision) {
        return Read::Unchanged(revision);
    }
    Read::Page(Page {
        revision,
        bpms: [("H".into(), vec![]), ("V".into(), vec![])].into(),
        shots: vec![],
    })
}

fn preferred_profile<'a>(
    current: (Option<&'a str>, Option<i32>, &'static str),
    legacy: (Option<&'a str>, Option<i32>, &'static str),
    paired_archive: (Option<&'a str>, Option<&str>),
) -> Result<(&'a str, Option<&'static str>, Option<&'static str>)> {
    if current.1 != Some(LIVE_RANK)
        && let (Some(payload), Some(evidence)) = paired_archive
    {
        let evidence = match evidence {
            ARCHIVE_PAIRED_INTENSITY => ARCHIVE_PAIRED_INTENSITY,
            EXTENDED_ARCHIVE_GATE => EXTENDED_ARCHIVE_GATE,
            _ => bail!("unknown archived injection evidence"),
        };
        return Ok((payload, Some(current.2), Some(evidence)));
    }
    for (payload, rank, algorithm) in [current, legacy] {
        if let Some(payload) = payload {
            return Ok((payload, Some(algorithm), tune_evidence(rank)?));
        }
    }
    Ok(("{}", None, None))
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct Profiles {
    current: Option<(i32, String)>,
    legacy: Option<(i32, String)>,
    /// Paired evidence label followed by its original JSON payload.
    paired: Option<(String, String)>,
}

impl Profiles {
    fn preferred(
        &self,
        current: &'static str,
        legacy: &'static str,
    ) -> Result<(&str, Option<&'static str>, Option<&'static str>)> {
        let profile = |entry: &Option<(i32, String)>| entry.as_ref().map(|(rank, _)| *rank);
        preferred_profile(
            (
                self.current.as_ref().map(|(_, value)| value.as_str()),
                profile(&self.current),
                current,
            ),
            (
                self.legacy.as_ref().map(|(_, value)| value.as_str()),
                profile(&self.legacy),
                legacy,
            ),
            (
                self.paired.as_ref().map(|(_, value)| value.as_str()),
                self.paired.as_ref().map(|(evidence, _)| evidence.as_str()),
            ),
        )
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct OrbitRecord {
    evidence: String,
    calibration: Option<String>,
    layout: Layout,
    width: usize,
    // Only the Redis metadata needs the length and digest of the entire blob.
    bytes: usize,
    sha256: String,
}

impl OrbitRecord {
    fn row_bytes(&self) -> Result<usize> {
        ensure!(
            (1..=120).contains(&self.width)
                && self.layout.len() == 2
                && self.layout.contains_key("H")
                && self.layout.contains_key("V")
                && self.layout.values().map(Vec::len).sum::<usize>() == self.width,
            "invalid recent history width"
        );
        Ok(self.width * size_of::<f32>())
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Record {
    id: String,
    source_ms: u64,
    orbit: Option<OrbitRecord>,
    fixed: Profiles,
    early: Profiles,
    generation: Option<u64>,
    trajectory: Option<String>,
    aliases: BTreeSet<String>,
    positions: Keys,
}

impl Record {
    fn pending(id: &str, source_ms: u64) -> Self {
        Self {
            id: id.into(),
            source_ms,
            orbit: None,
            fixed: Profiles::default(),
            early: Profiles::default(),
            generation: None,
            trajectory: None,
            aliases: BTreeSet::new(),
            positions: Keys::new(),
        }
    }
}

struct Projection {
    bpms: Layout,
    shots: Vec<(Shot, Layout)>,
}

impl Projection {
    fn new() -> Self {
        Self {
            bpms: [("H".into(), vec![]), ("V".into(), vec![])].into(),
            shots: Vec::new(),
        }
    }

    fn push(
        &mut self,
        record: Record,
        bytes: &[u8],
        length: usize,
        include_counts: bool,
    ) -> Result<()> {
        let orbit = record.orbit.context("missing confirmed orbit metadata")?;
        orbit.row_bytes()?;
        let layout = orbit.layout;
        let (summary, fixed_algorithm, fixed_evidence) =
            record.fixed.preferred(ALGORITHM, LEGACY_ALGORITHM)?;
        let mut tunes: ByPlane<ShortTune> = serde_json::from_str(summary)?;
        let mut trajectories: ByPlane<Trajectory> =
            serde_json::from_str(record.trajectory.as_deref().unwrap_or("{}"))?;
        let (mut values, mut counts) = project_orbit(bytes, orbit.width, length)?;
        // Legacy orbit blobs included HP201 under the ring-wide witness gate.
        // Retain the physical slot, but publish it only with per-BPM evidence.
        if !matches!(
            orbit.evidence.as_str(),
            ARCHIVE_PAIRED_INTENSITY | "live_paired_intensity"
        ) && let Some(i) = layout["H"].iter().position(|b| b == "HP201")
        {
            values[i] = None;
            counts[i] = 0;
        }
        let (early, early_algorithm, early_evidence) = record
            .early
            .preferred(EARLY_TUNE_ALGORITHM, LEGACY_EARLY_TUNE_ALGORITHM)?;
        let mut early: EarlyTuneTrajectory = serde_json::from_str(early)?;
        let mut values = values.into_iter();
        let mut counts = counts.into_iter();
        let mut planes = ByPlane::new();
        for name in ["H", "V"] {
            let ids = &layout[name];
            let dest = self.bpms.get_mut(name).unwrap();
            for id in ids {
                if !dest.contains(id) {
                    dest.push(id.clone())
                }
            }
            let traj = trajectories.remove(name).unwrap_or_default();
            let orbit: Vec<_> = values.by_ref().take(ids.len()).collect();
            ensure!(orbit.len() == ids.len(), "incomplete orbit slice");
            planes.insert(
                name.into(),
                Plane {
                    tune: tunes.remove(name).unwrap_or_default(),
                    trajectory: traj.points,
                    original_trajectory_points: traj.original,
                    orbit,
                    orbit_counts: if include_counts {
                        counts.by_ref().take(ids.len()).collect()
                    } else {
                        Vec::new()
                    },
                    early_trajectory: early.remove(name).unwrap_or_default(),
                },
            );
        }
        self.shots.push((
            Shot {
                id: record.id,
                source_time_ms: record.source_ms,
                orbit_evidence: orbit.evidence,
                calibration_sha256: orbit.calibration,
                fixed_tune_algorithm: fixed_algorithm,
                fixed_tune_evidence: fixed_evidence,
                early_tune_algorithm: early_algorithm,
                early_tune_evidence: early_evidence,
                planes,
            },
            layout,
        ));
        Ok(())
    }

    fn finish(self, revision: String) -> Page {
        // The latest named layout supplies the order. Remap older layouts by BPM
        // identity when inventory has changed, preserving missing slots as gaps.
        let Self { bpms, shots } = self;
        let shots = shots
            .into_iter()
            .rev()
            .map(|(mut shot, layout)| {
                for (plane, data) in &mut shot.planes {
                    if bpms[plane] != layout[plane] {
                        let indices: BTreeMap<_, _> = layout[plane]
                            .iter()
                            .enumerate()
                            .map(|(index, id)| (id, index))
                            .collect();
                        if !data.orbit_counts.is_empty() {
                            data.orbit_counts = bpms[plane]
                                .iter()
                                .map(|id| indices.get(id).map_or(0, |&i| data.orbit_counts[i]))
                                .collect();
                        }
                        data.orbit = bpms[plane]
                            .iter()
                            .map(|id| indices.get(id).and_then(|&i| data.orbit[i]))
                            .collect();
                    }
                }
                shot
            })
            .collect();
        Page {
            revision,
            bpms,
            shots,
        }
    }
}

#[derive(Clone, Copy)]
enum Selection<'a> {
    Recent(usize),
    Saved(&'a str),
    Import,
}

impl Selection<'_> {
    fn limit(self) -> usize {
        match self {
            Self::Recent(limit) => limit,
            Self::Saved(_) => 1,
            Self::Import => 2 * CAPACITY,
        }
    }
}

fn slice_id(orbit: OrbitSlice, start: usize) -> String {
    match orbit {
        OrbitSlice::Range { start, end } => format!("{start}-{end}"),
        _ => start.to_string(),
    }
}

/// Pass each existing row and its requested orbit bytes to the common
/// projection. Migration takes the full orbit and each original fit variant.
fn visit_sql_rows(
    tx: &Transaction<'_>,
    select: Selection<'_>,
    start: usize,
    length: usize,
    mut visit: impl FnMut(Record, &[u8]) -> Result<()>,
) -> Result<usize> {
    let (legacy_early_columns, legacy_early_join) = if has_table(tx, "early_tunes")? {
        (
            "early_tunes.rank,early_tunes.trajectory",
            "LEFT JOIN early_tunes USING(id)",
        )
    } else {
        ("NULL,NULL", "")
    };
    let (profile_columns, profile_joins) = if has_table(tx, "injection_profiles")? {
        (
            "fixed.rank,fixed.payload,early.rank,early.payload",
            "LEFT JOIN injection_profiles AS fixed ON fixed.id=shots.id AND fixed.algorithm=?4
             LEFT JOIN injection_profiles AS early ON early.id=shots.id AND early.algorithm=?5",
        )
    } else {
        ("NULL,NULL,NULL,NULL", "")
    };
    let (paired_columns, paired_joins) = if has_table(tx, "archive_paired_profiles")? {
        (
            "paired_fixed.payload,paired_fixed.evidence,paired_early.payload,paired_early.evidence",
            "LEFT JOIN archive_paired_profiles AS paired_fixed ON paired_fixed.id=shots.id AND paired_fixed.algorithm=?4
             LEFT JOIN archive_paired_profiles AS paired_early ON paired_early.id=shots.id AND paired_early.algorithm=?5",
        )
    } else {
        ("NULL,NULL,NULL,NULL", "")
    };
    let mut stmt = tx.prepare(&format!(
        "SELECT shots.id,source_ms,shots.evidence,calibration,layout,summary,shots.trajectory,width,
                substr(orbit,1+?1*width*4,?2*width*4),summary_rank,{legacy_early_columns},
                {profile_columns},{paired_columns},generation
         FROM shots {legacy_early_join} {profile_joins} {paired_joins}
         WHERE (?7 OR shots.evidence IS NOT NULL)
           AND (?6 IS NULL OR shots.id=?6 OR shots.id=(SELECT id FROM aliases WHERE alias=?6))
         ORDER BY source_ms DESC,shots.id DESC LIMIT ?3"
    ))?;
    let exact = match select {
        Selection::Saved(id) => Some(id),
        _ => None,
    };
    let importing = matches!(select, Selection::Import);
    let mut rows = stmt.query(params![
        start,
        length,
        select.limit(),
        ALGORITHM,
        EARLY_TUNE_ALGORITHM,
        exact,
        importing
    ])?;
    let mut count = 0;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let evidence: Option<String> = row.get(2)?;
        let bytes = if evidence.is_some() {
            row.get_ref(8)?.as_blob()?
        } else {
            &[]
        };
        let orbit = evidence
            .map(|evidence| -> Result<OrbitRecord> {
                Ok(OrbitRecord {
                    evidence,
                    calibration: row.get(3)?,
                    layout: serde_json::from_str(row.get_ref(4)?.as_str()?)?,
                    width: row.get(7)?,
                    bytes: bytes.len(),
                    sha256: String::new(),
                })
            })
            .transpose()?;
        let ranked = |rank, payload| -> Result<Option<(i32, String)>> {
            let Some(payload) = row.get::<_, Option<String>>(payload)? else {
                return Ok(None);
            };
            Ok(Some((row.get(rank)?, payload)))
        };
        let paired = |evidence, payload| -> Result<Option<(String, String)>> {
            let Some(payload) = row.get::<_, Option<String>>(payload)? else {
                return Ok(None);
            };
            Ok(Some((row.get(evidence)?, payload)))
        };
        let mut record = Record {
            id,
            source_ms: row.get(1)?,
            orbit,
            fixed: Profiles {
                current: ranked(12, 13)?,
                legacy: ranked(9, 5)?,
                paired: paired(17, 16)?,
            },
            early: Profiles {
                current: ranked(14, 15)?,
                legacy: ranked(10, 11)?,
                paired: paired(19, 18)?,
            },
            generation: row.get(20)?,
            trajectory: row.get(6)?,
            aliases: BTreeSet::new(),
            positions: Keys::new(),
        };
        if importing {
            let mut aliases = tx.prepare_cached("SELECT alias FROM aliases WHERE id=?")?;
            record.aliases = aliases
                .query_map([&record.id], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            let mut positions =
                tx.prepare_cached("SELECT name,source_key,entry_id FROM positions WHERE id=?")?;
            record.positions = positions
                .query_map([&record.id], |row| {
                    Ok((row.get(0)?, [row.get(1)?, row.get(2)?]))
                })?
                .collect::<rusqlite::Result<_>>()?;
        }
        visit(record, bytes)?;
        count += 1;
    }
    Ok(count)
}

pub fn read(dir: &Path, limit: usize, orbit: OrbitSlice, known: Option<&str>) -> Result<Read> {
    read_query(dir, Selection::Recent(limit), orbit, known, false)
}

/// A standalone replay names an existing recording. Report an incorrect
/// path or an uninitialized store instead of the live sidecar's cold-start page.
pub fn read_saved(dir: &Path, limit: usize, orbit: OrbitSlice) -> Result<Page> {
    match read_query(dir, Selection::Recent(limit), orbit, None, true)? {
        Read::Page(page) => Ok(page),
        Read::Unchanged(_) => unreachable!("a first read always returns a page"),
    }
}

pub fn read_saved_orbit(dir: &Path, id: &str, orbit: OrbitSlice) -> Result<Option<Page>> {
    match read_query(dir, Selection::Saved(id), orbit, None, false)? {
        Read::Page(page) => Ok((!page.shots.is_empty()).then_some(page)),
        Read::Unchanged(_) => unreachable!("a first read always returns a page"),
    }
}

/// Reconstruct a selected retained acquisition with the same witness gate
/// and calibrated turn projection as the rolling feed. Mode evidence is
/// always taken from the recorded input.
pub(crate) fn project_retained_orbit(
    input: &super::super::SpillInput,
    sources: &[super::super::runtime::Source],
    calibration: Option<&super::super::recent_feed::OrbitCalibration>,
    policy: &crate::archive::runtime::ArchivePolicy,
    optics: Option<&[u8]>,
    result: &TuneResult,
    orbit: OrbitSlice,
) -> Result<Option<Page>> {
    ensure!(
        input.acquisition_id == result.acquisition_id
            && input.source_time_ms == result.source_time_ms,
        "retained orbit result identity mismatch"
    );
    policy.validate()?;
    let (start, length) = orbit.slots()?;
    let Some((mut shot, early)) =
        super::super::recent_feed::retained_beam_shot(input, sources, calibration, policy, optics)
    else {
        return Ok(None);
    };
    shot.injection = result.injection.clone();
    let PreparedBeam {
        evidence,
        width,
        orbit: samples,
        early,
        ..
    } = prepare_beam(&shot, Some(&early))?;
    let mut record = Record::pending(&shot.id, shot.source_time_ms);
    record.orbit = Some(OrbitRecord {
        evidence: shot.orbit_evidence,
        calibration: shot.calibration_sha256,
        layout: shot.bpms,
        width,
        bytes: samples.len(),
        sha256: String::new(),
    });
    if let Some(injection) = &shot.injection {
        redis_backend::update_summary(&mut record, injection, evidence)?;
    }
    if let Some((payload, evidence)) = early {
        record.early.update(evidence, &payload, false)?;
    }
    record.trajectory = Some(serde_json::to_string(&projected_trajectories(result))?);
    let row_bytes = width * size_of::<f32>();
    let offset = start * row_bytes;
    let count = samples.len().saturating_sub(offset).min(length * row_bytes);
    let bytes = if count == 0 {
        &[]
    } else {
        &samples[offset..offset + count]
    };
    let mut projected = Projection::new();
    projected.push(
        record,
        bytes,
        length,
        matches!(orbit, OrbitSlice::Turn(_) | OrbitSlice::Range { .. }),
    )?;
    Ok(Some(projected.finish(format!(
        "saved:{}:{}:{}:paired-v1",
        shot.id,
        result.generation,
        slice_id(orbit, start)
    ))))
}

fn read_query(
    dir: &Path,
    select: Selection<'_>,
    orbit: OrbitSlice,
    known: Option<&str>,
    require_saved: bool,
) -> Result<Read> {
    let limit = select.limit();
    ensure!(
        (1..=CAPACITY).contains(&limit),
        "limit must be 1 through 200"
    );
    let (start, length) = orbit.slots()?;
    let include_counts = matches!(orbit, OrbitSlice::Turn(_) | OrbitSlice::Range { .. });
    let slice = slice_id(orbit, start);
    let unavailable = || {
        ensure!(
            !require_saved,
            "No saved recent injection history at {}",
            dir.join(DATABASE_FILE).display()
        );
        Ok(empty_page(limit, &slice, known))
    };
    let Some(mut db) = reader(dir)? else {
        return unavailable();
    };
    let tx = db.transaction()?;
    if !has_schema(&tx)? {
        return unavailable();
    }
    let (epoch, count): (String, u64) = tx.query_row(
        "SELECT epoch,revision FROM meta WHERE singleton=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let revision = format!("{epoch}:{count}:{limit}:{slice}:paired-v1");
    if known == Some(&revision) {
        return Ok(Read::Unchanged(revision));
    }
    let mut page = Projection::new();
    visit_sql_rows(&tx, select, start, length, |record, bytes| {
        page.push(record, bytes, length, include_counts)
    })?;
    Ok(Read::Page(page.finish(revision)))
}

/// The SQL projection can end before the requested last turn when an older
/// shot has fewer retained samples. Keep its missing samples out of the mean.
fn project_orbit(
    bytes: &[u8],
    width: usize,
    length: usize,
) -> Result<(Vec<Option<f32>>, Vec<u16>)> {
    let row_bytes = width * size_of::<f32>();
    ensure!(
        bytes.len().is_multiple_of(row_bytes) && bytes.len() / row_bytes <= length,
        "invalid recent orbit slice length"
    );
    let mut totals = vec![0_f64; width];
    let mut counts = vec![0_u16; width];
    for row in bytes.chunks_exact(row_bytes) {
        for ((total, count), bytes) in totals.iter_mut().zip(&mut counts).zip(row.chunks_exact(4)) {
            let value = f32::from_le_bytes(bytes.try_into().unwrap());
            if value.is_finite() {
                *total += f64::from(value);
                *count += 1;
            }
        }
    }
    let mean = totals
        .into_iter()
        .zip(&counts)
        .map(|(total, &count)| (count > 0).then(|| (total / f64::from(count)) as f32))
        .collect();
    Ok((mean, counts))
}

#[path = "redis_store.rs"]
mod redis_backend;
pub use redis_backend::read_redis;
pub(crate) use redis_backend::{
    import_redis, read_saved_orbit_redis, update_trajectory_redis, upsert_shot_redis,
};
