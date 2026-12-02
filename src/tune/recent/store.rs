use super::super::injection::{
    ALGORITHM, EARLY_TUNE_ALGORITHM, LEGACY_ALGORITHM, LEGACY_EARLY_TUNE_ALGORITHM,
};
use super::*;
use anyhow::{Context, Result, bail, ensure};
use fs2::FileExt;
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::Path,
    time::Duration,
};

const FILENAME: &str = "recent-injections/history.sqlite";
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

fn tune_evidence(rank: Option<i32>) -> Result<Option<&'static str>> {
    Ok(match rank {
        Some(ARCHIVE_RANK) => Some("archive_gate"),
        Some(LIVE_RANK) => Some("paired_live_intensity"),
        None => None,
        Some(_) => bail!("invalid stored injection tune evidence"),
    })
}

fn reader(dir: &Path) -> Result<Option<Connection>> {
    let path = dir.join(FILENAME);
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
    let path = dir.join(FILENAME);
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
    rank: i32,
    payload: &str,
) -> Result<usize> {
    tx.execute(INJECTION_PROFILE_SCHEMA, [])?;
    Ok(tx.execute(
        "INSERT INTO injection_profiles(id,algorithm,rank,payload) VALUES(?1,?2,?3,?4)
         ON CONFLICT(id,algorithm) DO UPDATE SET rank=excluded.rank,payload=excluded.payload
         WHERE injection_profiles.rank <= excluded.rank
           AND (injection_profiles.rank != excluded.rank
                OR injection_profiles.payload IS NOT excluded.payload)",
        params![id, algorithm, rank, payload],
    )?)
}

fn store_summary(
    tx: &Transaction<'_>,
    id: &str,
    injection: &InjectionResult,
    rank: i32,
) -> Result<usize> {
    if tune_evidence(Some(rank))? != Some(injection.beam_evidence.as_str()) {
        return Ok(0);
    }
    match injection.algorithm.as_str() {
        ALGORITHM => store_injection_profile(
            tx,
            id,
            ALGORITHM,
            rank,
            &serde_json::to_string(&short_tunes(injection))?,
        ),
        LEGACY_ALGORITHM => Ok(tx.execute(
            "UPDATE shots SET summary=?2,summary_rank=?3
             WHERE id=?1 AND summary_rank<=?3 AND (summary IS NOT ?2 OR summary_rank!=?3)",
            params![id, serde_json::to_string(&short_tunes(injection))?, rank],
        )?),
        _ => Ok(0),
    }
}

fn upsert(dir: &Path, shot: &BeamShot, early: Option<&EarlyTuneTrajectory>) -> Result<()> {
    validate_id(&shot.id, shot.source_time_ms)?;
    let keys = position_keys(&shot.sources)?;
    let rank = match shot.orbit_evidence.as_str() {
        "archive_gate" => ARCHIVE_RANK,
        "live_paired_intensity" => LIVE_RANK,
        _ => bail!("unrecognized recent orbit beam evidence"),
    };
    let (width, orbit) = encode_orbit(shot)?;
    let layout = serde_json::to_string(&shot.bpms)?;
    if let Some(injection) = &shot.injection {
        ensure!(
            injection.acquisition_id == shot.id && injection.source_time_ms == shot.source_time_ms,
            "injection and orbit identities differ"
        );
    }
    let early = early.map(encode_early_tunes).transpose()?;
    write(dir, |tx| {
        let Some(id) = associate(tx, &shot.id, shot.source_time_ms, &keys)? else {
            return Ok(false);
        };
        let orbit_changed = tx.execute(
            "UPDATE shots SET evidence=?2,calibration=?3,layout=?4,width=?5,orbit=?6
             WHERE id=?1
             AND (evidence IS NULL OR (calibration IS NULL AND ?3 IS NOT NULL)
                  OR ((calibration IS NULL)=(?3 IS NULL)
                      AND (?2='live_paired_intensity' OR evidence='archive_gate')))
             AND (evidence IS NOT ?2 OR calibration IS NOT ?3 OR layout IS NOT ?4 OR orbit IS NOT ?6)",
            params![id, shot.orbit_evidence, shot.calibration_sha256, layout, width, orbit],
        )?;
        let tune_changed = match &shot.injection {
            Some(injection) => store_summary(tx, &id, injection, rank)?,
            None => 0,
        };
        let early_changed = if let Some(trajectory) = early {
            store_injection_profile(tx, &id, EARLY_TUNE_ALGORITHM, rank, &trajectory)?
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
                        .is_none_or(|q| (0.0..=1.0).contains(&q) && point.reasons.is_empty()),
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
pub fn update_trajectory(dir: &Path, result: &TuneResult) -> Result<()> {
    if result.synthetic
        || !matches!(
            result.result_kind.as_str(),
            "live" | "reanalysis" | "source_refresh" | "restored"
        )
    {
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
            store_summary(tx, &id, inj, LIVE_RANK)?;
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

pub fn read(dir: &Path, limit: usize, orbit: OrbitSlice, known: Option<&str>) -> Result<Read> {
    ensure!(
        (1..=CAPACITY).contains(&limit),
        "limit must be 1 through 200"
    );
    let (start, length) = orbit.slots()?;
    let include_counts = matches!(orbit, OrbitSlice::Turn(_) | OrbitSlice::Range { .. });
    let slice = if let OrbitSlice::Range { start, end } = orbit {
        format!("{start}-{end}")
    } else {
        start.to_string()
    };
    let Some(mut db) = reader(dir)? else {
        return Ok(empty_page(limit, &slice, known));
    };
    let tx = db.transaction()?;
    if !has_schema(&tx)? {
        return Ok(empty_page(limit, &slice, known));
    }
    let (epoch, count): (String, u64) = tx.query_row(
        "SELECT epoch,revision FROM meta WHERE singleton=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let revision = format!("{epoch}:{count}:{limit}:{slice}");
    if known == Some(&revision) {
        return Ok(Read::Unchanged(revision));
    }
    let (legacy_early_columns, legacy_early_join) = if has_table(&tx, "early_tunes")? {
        (
            "early_tunes.rank,early_tunes.trajectory",
            "LEFT JOIN early_tunes USING(id)",
        )
    } else {
        ("NULL,NULL", "")
    };
    let has_profiles = has_table(&tx, "injection_profiles")?;
    let (profile_columns, profile_joins) = if has_profiles {
        (
            "fixed.rank,fixed.payload,early.rank,early.payload",
            "LEFT JOIN injection_profiles AS fixed ON fixed.id=shots.id AND fixed.algorithm=?4
             LEFT JOIN injection_profiles AS early ON early.id=shots.id AND early.algorithm=?5",
        )
    } else {
        ("NULL,NULL,NULL,NULL", "")
    };
    let mut stmt = tx.prepare(&format!(
        "SELECT shots.id,source_ms,evidence,calibration,layout,summary,shots.trajectory,width,
                substr(orbit,1+?1*width*4,?2*width*4),summary_rank,{legacy_early_columns},
                {profile_columns}
         FROM shots {legacy_early_join} {profile_joins} WHERE evidence IS NOT NULL
         ORDER BY source_ms DESC,shots.id DESC LIMIT ?3"
    ))?;
    let mut rows = if has_profiles {
        stmt.query(params![
            start,
            length,
            limit,
            ALGORITHM,
            EARLY_TUNE_ALGORITHM
        ])?
    } else {
        stmt.query(params![start, length, limit])?
    };
    let mut layouts: Vec<Layout> = Vec::new();
    let mut bpms: Layout = [("H".into(), vec![]), ("V".into(), vec![])].into();
    let mut shots = Vec::new();
    while let Some(row) = rows.next()? {
        let layout: Layout = serde_json::from_str(row.get_ref(4)?.as_str()?)?;
        let (summary, fixed_algorithm, fixed_rank) =
            if let Some(summary) = row.get_ref(13)?.as_str_or_null()? {
                (summary, Some(ALGORITHM), row.get(12)?)
            } else if let Some(summary) = row.get_ref(5)?.as_str_or_null()? {
                (summary, Some(LEGACY_ALGORITHM), row.get(9)?)
            } else {
                ("{}", None, None)
            };
        let mut tunes: ByPlane<ShortTune> = serde_json::from_str(summary)?;
        let mut trajectories: ByPlane<Trajectory> =
            serde_json::from_str(row.get_ref(6)?.as_str_or_null()?.unwrap_or("{}"))?;
        let width: usize = row.get(7)?;
        ensure!(
            (1..=120).contains(&width) && layout.values().map(Vec::len).sum::<usize>() == width,
            "invalid recent history width"
        );
        let (values, counts) = project_orbit(row.get_ref(8)?.as_blob()?, width, length)?;
        let (early, early_algorithm, early_rank) =
            if let Some(early) = row.get_ref(15)?.as_str_or_null()? {
                (early, Some(EARLY_TUNE_ALGORITHM), row.get(14)?)
            } else if let Some(early) = row.get_ref(11)?.as_str_or_null()? {
                (early, Some(LEGACY_EARLY_TUNE_ALGORITHM), row.get(10)?)
            } else {
                ("{}", None, None)
            };
        let mut early: EarlyTuneTrajectory = serde_json::from_str(early)?;
        let mut values = values.into_iter();
        let mut counts = counts.into_iter();
        let mut planes = ByPlane::new();
        for name in ["H", "V"] {
            let ids = layout.get(name).context("invalid recent history layout")?;
            let dest = bpms.get_mut(name).unwrap();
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
        shots.push(Shot {
            id: row.get(0)?,
            source_time_ms: row.get(1)?,
            orbit_evidence: row.get(2)?,
            calibration_sha256: row.get(3)?,
            fixed_tune_algorithm: fixed_algorithm,
            fixed_tune_evidence: tune_evidence(fixed_rank)?,
            early_tune_algorithm: early_algorithm,
            early_tune_evidence: tune_evidence(early_rank)?,
            planes,
        });
        layouts.push(layout);
    }
    // The latest named layout supplies the order. Remap older layouts by BPM
    // identity when inventory has changed, preserving missing slots as gaps.
    for (shot, layout) in shots.iter_mut().zip(layouts) {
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
    }
    shots.reverse();
    Ok(Read::Page(Page {
        revision,
        bpms,
        shots,
    }))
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
