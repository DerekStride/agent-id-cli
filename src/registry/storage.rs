use super::*;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

trait Store {
    fn session(&self, id: &str) -> Result<Option<Assignment>>;
    fn by_slug(&self, slug: &str) -> Result<Option<Assignment>>;
    fn all(&self) -> Result<Vec<Assignment>>;
    /// False means the slug is taken. The caller tries another candidate.
    fn insert(&self, assignment: &Assignment) -> Result<bool>;
    fn update(&self, assignment: &Assignment) -> Result<()>;
    /// None means removal failed. Otherwise report whether the claim was removed.
    fn remove(&self, assignment: &Assignment, errors: &mut Vec<String>) -> Result<Option<bool>>;
}

#[derive(Debug)]
pub(super) struct Filesystem(pub(super) PathBuf);

#[derive(Debug)]
pub(super) struct Sqlite(pub(super) PathBuf);

// Only local stores share this implementation detail. Remote backends
// implement Operations directly.
trait Local: std::fmt::Debug + Send + Sync {
    fn transaction<T>(
        &self,
        write: bool,
        operation: impl FnOnce(&dyn Store) -> Result<T>,
    ) -> Result<T>;
}

impl Local for Filesystem {
    fn transaction<T>(
        &self,
        write: bool,
        operation: impl FnOnce(&dyn Store) -> Result<T>,
    ) -> Result<T> {
        let root = &self.0;
        let files = Files { root };
        let path = root.join(".registry.lock");
        if write {
            fs::create_dir_all(root)?;
            let file = File::options().create(true).append(true).open(path)?;
            file.lock()?;
            return operation(&files);
        }

        // Open existing locks read-only. On first use, create the
        // same lock as writers before reading any claims.
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                match File::options()
                    .read(true)
                    .append(true)
                    .create(true)
                    .open(&path)
                {
                    Ok(file) => file,
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::NotFound
                                | std::io::ErrorKind::PermissionDenied
                                | std::io::ErrorKind::ReadOnlyFilesystem
                        ) =>
                    {
                        // Missing or read-only legacy registry. A cooperating
                        // writer must leave a lock behind. Reject a torn read
                        // if one appeared while we were reading.
                        let result = operation(&files);
                        if path.try_exists()? {
                            bail!("registry changed during read; retry the operation");
                        }
                        return result;
                    }
                    Err(e) => return Err(e.into()),
                }
            }
            Err(e) => return Err(e.into()),
        };
        file.lock_shared()?;
        operation(&files)
    }
}

impl Local for Sqlite {
    fn transaction<T>(
        &self,
        write: bool,
        operation: impl FnOnce(&dyn Store) -> Result<T>,
    ) -> Result<T> {
        let path = &std::path::absolute(&self.0)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        // Treat paths literally, including filenames beginning with "file:".
        let flags =
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_CREATE;
        let mut db = Connection::open_with_flags(path, flags)
            .with_context(|| format!("open {}", path.display()))?;
        db.busy_timeout(BUSY_TIMEOUT)?;
        db.pragma_update(None, "foreign_keys", true)?;
        // Ordinary WAL readers must not queue behind another tool's writer.
        let ready = {
            let snapshot = db.transaction()?;
            registry_ready(&snapshot, path)
                .with_context(|| format!("validate {}", path.display()))?
        };
        if !ready {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            // A peer may have initialized the file while we waited.
            if !registry_ready(&tx, path)? {
                initialize(&tx).with_context(|| format!("initialize {}", path.display()))?;
            }
            tx.commit()?;
        }
        enable_wal(&db)?;
        let tx = db.transaction_with_behavior(if write {
            TransactionBehavior::Immediate
        } else {
            TransactionBehavior::Deferred
        })?;
        // A concurrent upgrade can occur between bootstrap and this snapshot.
        check_version(component_version(&tx)?.context("missing Agent ID schema version")?)?;
        let result = operation(&*tx)?;
        tx.commit()?;
        Ok(result)
    }
}

const APPLICATION_ID: i32 = 0x4147544C; // AGTL
const SCHEMA_VERSION: i64 = 1;
const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

fn registry_ready(tx: &rusqlite::Transaction<'_>, path: &Path) -> Result<bool> {
    let id: i32 = tx.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    let global_version: i32 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    // A new database can have an in-memory page under BEGIN IMMEDIATE.
    // Only take ownership of a still-empty file under the writer lock.
    if id == 0 && global_version == 0 && fs::metadata(path)?.len() == 0 {
        return Ok(false);
    } else if id != APPLICATION_ID || global_version != 0 {
        bail!("not an agent-tools database; choose a new --sqlite-path or deliberately export and import data with compatible tools");
    }

    let has_versions:bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='agent_tools_schema_versions')",
        [], |row| row.get(0))?;
    if !has_versions {
        return Ok(false);
    }
    match component_version(tx)? {
        None => Ok(false),
        Some(version) => {
            check_version(version)?;
            Ok(true)
        }
    }
}

fn initialize(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    if tx.query_row("PRAGMA application_id", [], |r| r.get::<_, i32>(0))? == 0 {
        tx.pragma_update(None, "application_id", APPLICATION_ID)?;
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_tools_schema_versions (
        tool TEXT PRIMARY KEY NOT NULL,
        version INTEGER NOT NULL CHECK (version >= 1)
    )",
    )?;

    tx.execute_batch(
        "CREATE TABLE agent_id_assignments (
            session_id TEXT PRIMARY KEY NOT NULL,
            slug TEXT UNIQUE NOT NULL,
            record TEXT NOT NULL
        )",
    )?;
    tx.execute(
        "INSERT INTO agent_tools_schema_versions(tool,version) VALUES ('agent-id',?1)",
        [SCHEMA_VERSION],
    )?;
    Ok(())
}

fn component_version(db: &Connection) -> Result<Option<i64>> {
    Ok(db
        .query_row(
            "SELECT version FROM agent_tools_schema_versions WHERE tool='agent-id'",
            [],
            |r| r.get(0),
        )
        .optional()?)
}

fn check_version(version: i64) -> Result<()> {
    if version != SCHEMA_VERSION {
        bail!("unsupported Agent ID schema version {version} (expected {SCHEMA_VERSION})");
    }
    Ok(())
}

// Changing journal mode needs an exclusive lock outside the migration.
// Competing first opens may get SQLITE_BUSY without invoking the busy handler.
fn enable_wal(db: &Connection) -> Result<()> {
    let start = std::time::Instant::now();
    loop {
        match db.query_row("PRAGMA journal_mode=WAL", [], |r| r.get::<_, String>(0)) {
            Ok(mode) if mode.eq_ignore_ascii_case("wal") => return Ok(()),
            Ok(mode) => bail!("SQLite WAL required, got {mode}"),
            Err(e)
                if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                    && start.elapsed() < BUSY_TIMEOUT =>
            {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(e) => return Err(e).context("enable SQLite WAL"),
        }
    }
}

struct Files<'a> {
    root: &'a Path,
}
impl Files<'_> {
    fn session_path(&self, id: &str) -> PathBuf {
        self.root.join("by-session").join(format!("{id}.json"))
    }
}
impl Store for Files<'_> {
    fn session(&self, id: &str) -> Result<Option<Assignment>> {
        let path = self.session_path(&validate_session_id(id)?);
        if !path.try_exists()? {
            return Ok(None);
        }
        let a =
            read_assignment(&path).with_context(|| format!("read assignment for session {id}"))?;
        if a.session_id != id {
            bail!("identity registry entry does not belong to session {id}");
        }
        Ok(Some(a))
    }

    fn by_slug(&self, slug: &str) -> Result<Option<Assignment>> {
        let path = self.root.join("by-name").join(slug);
        if !path.is_file() {
            return Ok(None);
        }
        let id = require_nonempty(&fs::read_to_string(path)?, "claimed session ID")?;
        let found = self
            .session(&id)?
            .with_context(|| format!("resolve name claim {slug}"))?;
        Ok(Some(found))
    }

    fn all(&self) -> Result<Vec<Assignment>> {
        let path = self.root.join("by-session");
        if !path.try_exists()? {
            return Ok(vec![]);
        }
        let mut assignments = Vec::new();
        for entry in fs::read_dir(path)? {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == "json") {
                assignments.push(
                    read_assignment(&path)
                        .with_context(|| format!("read assignment {}", path.display()))?,
                );
            }
        }
        Ok(assignments)
    }

    fn insert(&self, a: &Assignment) -> Result<bool> {
        let path = self.root.join("by-name").join(&a.slug);
        let claim = claim_name(&path, &a.session_id)?;
        if claim == Claim::Other {
            return Ok(false);
        }
        if let Err(error) = write_assignment(&self.session_path(&a.session_id), a) {
            if claim == Claim::Claimed {
                fs::remove_file(path)?;
            }
            return Err(error);
        }
        Ok(true)
    }

    fn update(&self, a: &Assignment) -> Result<()> {
        replace_assignment(&self.session_path(&a.session_id), a)
    }

    fn remove(&self, assignment: &Assignment, errors: &mut Vec<String>) -> Result<Option<bool>> {
        let session_path = self.session_path(&assignment.session_id);
        if let Err(error) = fs::remove_file(&session_path) {
            errors.push(format!("remove {}: {error}", session_path.display()));
            return Ok(None);
        }

        let claim_path = self.root.join("by-name").join(&assignment.slug);
        let claim_removed = match fs::read_to_string(&claim_path) {
            Ok(owner) if owner.trim() == assignment.session_id => {
                if let Err(error) = fs::remove_file(&claim_path) {
                    errors.push(format!(
                        "remove name claim {}: {error}",
                        claim_path.display()
                    ));
                    false
                } else {
                    true
                }
            }
            Ok(owner) => {
                errors.push(format!(
                    "name claim {} belongs to {}, not {}",
                    claim_path.display(),
                    owner.trim(),
                    assignment.session_id
                ));
                false
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => {
                errors.push(format!("read name claim {}: {error}", claim_path.display()));
                false
            }
        };
        Ok(Some(claim_removed))
    }
}

fn decode(record: String) -> Result<Assignment> {
    Ok(serde_json::from_str::<StoredAssignment>(&record)?.into_assignment())
}

impl Store for Connection {
    fn session(&self, id: &str) -> Result<Option<Assignment>> {
        self.query_row(
            "SELECT record FROM agent_id_assignments WHERE session_id=?1",
            [id],
            |row| row.get(0),
        )
        .optional()?
        .map(decode)
        .transpose()
    }

    fn by_slug(&self, slug: &str) -> Result<Option<Assignment>> {
        self.query_row(
            "SELECT record FROM agent_id_assignments WHERE slug=?1",
            [slug],
            |row| row.get(0),
        )
        .optional()?
        .map(decode)
        .transpose()
    }

    fn all(&self) -> Result<Vec<Assignment>> {
        let mut query = self.prepare("SELECT record FROM agent_id_assignments")?;
        let rows = query.query_map([], |row| row.get(0))?;
        rows.map(|row| decode(row?)).collect()
    }

    fn insert(&self, a: &Assignment) -> Result<bool> {
        let record = serde_json::to_string(&persisted_assignment(a))?;
        let inserted = self.execute(
            "INSERT INTO agent_id_assignments(session_id, slug, record)
             VALUES (?1, ?2, ?3) ON CONFLICT(slug) DO NOTHING",
            params![a.session_id, a.slug, record],
        )?;
        Ok(inserted == 1)
    }

    fn update(&self, a: &Assignment) -> Result<()> {
        let record = serde_json::to_string(&persisted_assignment(a))?;
        if self.execute(
            "UPDATE agent_id_assignments SET record=?1 WHERE session_id=?2 AND slug=?3",
            params![record, a.session_id, a.slug],
        )? != 1
        {
            bail!("assignment mismatch");
        }
        Ok(())
    }

    fn remove(&self, a: &Assignment, _: &mut Vec<String>) -> Result<Option<bool>> {
        if self.execute(
            "DELETE FROM agent_id_assignments WHERE session_id=?1 AND slug=?2",
            params![a.session_id, a.slug],
        )? != 1
        {
            bail!("assignment mismatch");
        }
        Ok(Some(true))
    }
}

impl<T: Local> Operations for T {
    fn register(
        &self,
        session_id: &str,
        family_name: Option<&str>,
        realm: &str,
    ) -> Result<Assignment> {
        let session_id = validate_session_id(session_id)?;
        self.transaction(true, |store| {
            if let Some(mut existing) = store.session(&session_id)? {
                existing.updated_at = Utc::now();
                store.update(&existing)?;
                return Ok(existing);
            }

            let realm = normalize_component(realm, "realm")?;
            let requested_family = family_name
                .map(|value| normalize_component(value, "family name"))
                .transpose()?;
            let first_names = names::first_names();
            let family_names = names::family_names();
            if first_names.is_empty() || family_names.is_empty() {
                bail!("name lists are empty");
            }

            for attempt in 0..100_000_u64 {
                let (first, family) = candidate(
                    &session_id,
                    attempt,
                    &first_names,
                    &family_names,
                    requested_family.as_deref(),
                );
                if first == family {
                    continue;
                }

                let first_name = title_word(first);
                let family_name = title_word(&family);

                let name = format!("{first_name} {family_name} of {realm}");
                let slug = slug(&first_name, &family_name, &realm);
                let now = Utc::now();
                let assignment = Assignment {
                    version: 1,
                    session_id: session_id.clone(),
                    name,
                    slug,
                    first_name,
                    family_name,
                    realm: realm.clone(),
                    state: ActivityState::unknown(now),
                    cwd: None,
                    summary: None,
                    extensions: BTreeMap::new(),
                    created_at: now,
                    updated_at: now,
                };
                if !store.insert(&assignment)? {
                    continue;
                }
                return Ok(assignment);
            }

            bail!("exhausted available names for realm {realm}")
        })
    }

    fn lookup(&self, input: &str) -> Result<Assignment> {
        let input = require_nonempty(input, "lookup identifier")?;
        self.transaction(false, |store| {
            if let Ok(session_id) = validate_session_id(&input) {
                if let Some(found) = store.session(&session_id)? {
                    return Ok(found);
                }
            }
            for slug in lookup_slugs(&input) {
                if let Some(found) = store.by_slug(&slug)? {
                    return Ok(found);
                }
            }
            bail!(
            "no identity found for '{input}'; lookup accepts a session ID, canonical name, or slug"
        )
        })
    }

    fn annotate(&self, session_id: &str, update: ActivityUpdate) -> Result<Assignment> {
        let session_id = validate_session_id(session_id)?;
        if update.summary.is_none()
            && !update.clear_summary
            && update.state.is_none()
            && !update.clear_state
            && update.cwd.is_none()
            && !update.clear_cwd
            && update.extensions.is_empty()
            && update.clear_extensions.is_empty()
        {
            bail!("pass at least one activity update");
        }
        if update.summary.is_some() && update.clear_summary {
            bail!("summary and clear_summary are mutually exclusive");
        }
        if update.state.is_some() && update.clear_state {
            bail!("state and clear_state are mutually exclusive");
        }
        if update.cwd.is_some() && update.clear_cwd {
            bail!("cwd and clear_cwd are mutually exclusive");
        }
        if let Some(owner) = update
            .extensions
            .keys()
            .find(|owner| update.clear_extensions.contains(*owner))
        {
            bail!("extension {owner} cannot be set and cleared together");
        }

        self.transaction(true, |store| {
            let mut assignment = store.session(&session_id)?.with_context(|| {
                format!(
                    "no identity registered for session {session_id}; run `agent-id register {session_id}`"
                )
            })?;
            let summary = update
                .summary
                .as_deref()
                .map(normalize_summary)
                .transpose()?;
            let cwd = update.cwd.as_deref().map(normalize_cwd).transpose()?;
            let now = Utc::now();
            if update.summary.is_some() {
                assignment.summary = summary.map(|text| ActivitySummary {
                    text,
                    updated_at: now,
                });
            } else if update.clear_summary {
                assignment.summary = None;
            }
            if update.cwd.is_some() {
                assignment.cwd = cwd;
            } else if update.clear_cwd {
                assignment.cwd = None;
            }
            for (owner, data) in update.extensions {
                assignment.extensions.insert(
                    owner,
                    ExtensionMetadata {
                        data,
                        updated_at: now,
                    },
                );
            }
            for owner in update.clear_extensions {
                assignment.extensions.remove(&owner);
            }
            if let Some(value) = update.state {
                set_omp_activity_state(&mut assignment.extensions, value, now);
            } else if update.clear_state {
                clear_omp_activity_state(&mut assignment.extensions, now);
            }
            normalize_omp_activity_state(&mut assignment.extensions, now);
            assignment.updated_at = now;
            assignment.state = materialize_omp_activity_state(&assignment.extensions, now);
            store.update(&assignment)?;
            Ok(assignment)
        })
    }

    fn discover(&self, recent_hours: Option<i64>, realm: Option<&str>) -> Result<Vec<Assignment>> {
        if recent_hours.is_some_and(|hours| hours < 0) {
            bail!("--recent must be non-negative");
        }
        let realm = realm
            .map(|value| normalize_component(value, "realm"))
            .transpose()?;
        let cutoff = recent_hours.map(|hours| Utc::now() - Duration::hours(hours));
        let mut assignments = self.transaction(false, |store| store.all())?;
        assignments.retain(|a| {
            realm.as_ref().is_none_or(|r| r == &a.realm)
                && cutoff.is_none_or(|time| a.updated_at >= time)
        });
        assignments.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
        Ok(assignments)
    }

    fn prune(&self, cutoff: DateTime<Utc>, dry_run: bool) -> Result<PruneReport> {
        self.transaction(!dry_run, |store| {
            let mut candidates = store.all()?;
            candidates.retain(|a| a.updated_at < cutoff);
            candidates.sort_by(|left, right| left.updated_at.cmp(&right.updated_at));
            let mut report = PruneReport {
                cutoff,
                dry_run,
                candidates,
                removed: Vec::new(),
                errors: Vec::new(),
            };
            if dry_run {
                return Ok(report);
            }

            for assignment in &report.candidates {
                let Some(claim_removed) = store.remove(assignment, &mut report.errors)? else {
                    continue;
                };
                report.removed.push(PrunedIdentity {
                    session_id: assignment.session_id.clone(),
                    name: assignment.name.clone(),
                    slug: assignment.slug.clone(),
                    updated_at: assignment.updated_at,
                    claim_removed,
                });
            }
            Ok(report)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_reader_excludes_writer_between_claim_and_session() -> Result<()> {
        let root = tempfile::tempdir()?;
        let backend = Filesystem(root.path().to_owned());
        let a = backend.register("legacy", None, "Darkwood")?;
        let lock = root.path().join(".registry.lock");
        fs::remove_file(&lock)?;
        backend.transaction(false, |store| {
            let owner = fs::read_to_string(root.path().join("by-name").join(&a.slug))?;
            let writer = File::options().create(true).append(true).open(&lock)?;
            assert!(matches!(
                writer.try_lock(),
                Err(std::fs::TryLockError::WouldBlock)
            ));
            assert_eq!(store.session(owner.trim())?, Some(a));
            Ok(())
        })?;
        File::options().append(true).open(lock)?.try_lock()?;
        Ok(())
    }

    #[test]
    fn missing_registry_stays_absent_on_read() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("missing");
        assert!(Registry::new(path.clone()).discover(None, None)?.is_empty());
        assert!(!path.exists());
        Ok(())
    }
}
