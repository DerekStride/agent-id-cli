use super::*;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

pub(super) trait Store {
    fn session(&self, id: &str) -> Result<Option<Assignment>>;
    fn by_slug(&self, slug: &str) -> Result<Option<Assignment>>;
    fn all(&self) -> Result<Vec<Assignment>>;
    /// False means the slug is taken. The caller tries another candidate.
    fn insert(&self, assignment: &Assignment) -> Result<bool>;
    fn update(&self, assignment: &Assignment) -> Result<()>;
    /// None means removal failed. Otherwise report whether the claim was removed.
    fn remove(&self, assignment: &Assignment, errors: &mut Vec<String>) -> Result<Option<bool>>;
}

impl Registry {
    pub(super) fn transaction<T>(
        &self,
        write: bool,
        operation: impl FnOnce(&dyn Store) -> Result<T>,
    ) -> Result<T> {
        match self.backend {
            Backend::Filesystem => {
                let files = Files { root: &self.root };
                let path = self.root.join(".registry.lock");
                let _guard = if write {
                    fs::create_dir_all(&self.root)?;
                    let file = File::options().create(true).append(true).open(path)?;
                    file.lock()?;
                    Some(file)
                } else if path.try_exists()? {
                    let file = File::open(path)?;
                    file.lock_shared()?;
                    Some(file)
                } else {
                    None
                };
                operation(&files)
            }
            Backend::Sqlite => {
                fs::create_dir_all(&self.root)?;
                let path = self.root.join("registry.sqlite3");
                let mut db =
                    Connection::open(&path).with_context(|| format!("open {}", path.display()))?;
                db.busy_timeout(std::time::Duration::from_secs(15))?;
                db.execute_batch(
                    "CREATE TABLE IF NOT EXISTS assignments (
                    session_id TEXT PRIMARY KEY NOT NULL,
                    slug TEXT UNIQUE NOT NULL,
                    record TEXT NOT NULL
                )",
                )?;
                let tx = db.transaction_with_behavior(if write {
                    TransactionBehavior::Immediate
                } else {
                    TransactionBehavior::Deferred
                })?;
                let result = operation(&*tx)?;
                tx.commit()?;
                Ok(result)
            }
            Backend::Http => bail!("HTTP backend not implemented"),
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
            "SELECT record FROM assignments WHERE session_id=?1",
            [id],
            |row| row.get(0),
        )
        .optional()?
        .map(decode)
        .transpose()
    }

    fn by_slug(&self, slug: &str) -> Result<Option<Assignment>> {
        self.query_row(
            "SELECT record FROM assignments WHERE slug=?1",
            [slug],
            |row| row.get(0),
        )
        .optional()?
        .map(decode)
        .transpose()
    }

    fn all(&self) -> Result<Vec<Assignment>> {
        let mut query = self.prepare("SELECT record FROM assignments")?;
        let rows = query.query_map([], |row| row.get(0))?;
        rows.map(|row| decode(row?)).collect()
    }

    fn insert(&self, a: &Assignment) -> Result<bool> {
        let record = serde_json::to_string(&persisted_assignment(a))?;
        let inserted = self.execute(
            "INSERT INTO assignments(session_id, slug, record)
             VALUES (?1, ?2, ?3) ON CONFLICT(slug) DO NOTHING",
            params![a.session_id, a.slug, record],
        )?;
        Ok(inserted == 1)
    }

    fn update(&self, a: &Assignment) -> Result<()> {
        let record = serde_json::to_string(&persisted_assignment(a))?;
        if self.execute(
            "UPDATE assignments SET record=?1 WHERE session_id=?2 AND slug=?3",
            params![record, a.session_id, a.slug],
        )? != 1
        {
            bail!("assignment mismatch");
        }
        Ok(())
    }

    fn remove(&self, a: &Assignment, _: &mut Vec<String>) -> Result<Option<bool>> {
        if self.execute(
            "DELETE FROM assignments WHERE session_id=?1 AND slug=?2",
            params![a.session_id, a.slug],
        )? != 1
        {
            bail!("assignment mismatch");
        }
        Ok(Some(true))
    }
}
