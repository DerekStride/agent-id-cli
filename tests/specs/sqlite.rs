use serde_json::Value;
use tempfile::TempDir;

const BACKEND: &str = "sqlite";

#[path = "behavior.rs"]
mod behavior;

fn db(root: &TempDir) -> rusqlite::Connection {
    assert!(!root.path().join("by-session").exists());
    assert!(!root.path().join("by-name").exists());
    rusqlite::Connection::open_with_flags(
        root.path().join("registry.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap()
}
fn persisted_record(root: &TempDir, session: &str) -> String {
    db(root)
        .query_row(
            "SELECT record FROM agent_id_assignments WHERE session_id=?1",
            [session],
            |row| row.get(0),
        )
        .unwrap()
}
fn replace_legacy_record(root: &TempDir, persisted: &Value) {
    let conn = rusqlite::Connection::open_with_flags(
        root.path().join("registry.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )
    .unwrap();
    assert_eq!(
        conn.execute(
            "UPDATE agent_id_assignments SET record=?1 WHERE session_id='legacy-state'",
            [persisted.to_string()]
        )
        .unwrap(),
        1
    );
}
fn assert_released(root: &TempDir, slug: &str) {
    assert_eq!(
        db(root)
            .query_row(
                "SELECT count(*) FROM agent_id_assignments WHERE slug=?1",
                [slug],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
}
fn claim_count(root: &TempDir) -> usize {
    db(root)
        .query_row("SELECT count(*) FROM agent_id_assignments", [], |row| {
            row.get(0)
        })
        .unwrap()
}
