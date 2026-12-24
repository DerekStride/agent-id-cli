use serde_json::Value;
use std::process::Command;
use tempfile::TempDir;

mod specs {
    mod filesystem;
    mod sqlite;
}

fn default_command(root: &TempDir) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_agent-id"));
    command
        .env("AGENT_ID_HOME", root.path())
        .env_remove("AGENT_ID_BACKEND")
        .env("AGENT_REALM", "Darkwood")
        .env_remove("AGENT_ID_SESSION_ID")
        .env_remove("AGENT_SESSION_ID")
        .env_remove("OMP_SESSION_ID")
        .env_remove("PI_SESSION_ID")
        .env_remove("REX_BLOCK")
        .env_remove("HERDR_ENV")
        .env_remove("HERDR_SOCKET_PATH")
        .env_remove("HERDR_BIN_PATH");
    command
}

fn registry_command(root: &TempDir, backend: &str) -> Command {
    let mut cmd = default_command(root);
    cmd.env("AGENT_ID_BACKEND", backend)
        .env("AGENT_ID_SESSION_ID", "durable")
        .env_remove("REX_BLOCK");
    cmd
}

fn json_run(mut cmd: Command, args: &[&str]) -> Value {
    let result = cmd.args(args).arg("--json").output().unwrap();
    assert!(result.status.success(), "{args:?} {result:?}");
    serde_json::from_slice(&result.stdout).unwrap()
}

#[test]
fn selection_is_explicit_and_isolated() {
    let root = TempDir::new().unwrap();
    let failed = default_command(&root)
        .args(["--backend", "http", "register"])
        .output()
        .unwrap();
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("HTTP backend not implemented"));
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    let a = json_run(default_command(&root), &["register", "only-files"]);
    assert!(!root.path().join("registry.sqlite3").exists());
    assert_eq!(
        json_run(registry_command(&root, "sqlite"), &["discover", "--all"]),
        serde_json::json!([])
    );
    assert!(root.path().join("registry.sqlite3").is_file());
    json_run(registry_command(&root, "sqlite"), &["register", "only-db"]);
    assert_eq!(
        json_run(
            registry_command(&root, "sqlite"),
            &["discover", "--backend", "filesystem", "--all"]
        ),
        serde_json::json!([a])
    );
}

#[test]
fn sqlite_rejects_foreign_databases_without_changing_them() {
    for sql in [
        "CREATE TABLE notes(body TEXT); INSERT INTO notes VALUES ('keep me');",
        "PRAGMA application_id=12345;",
        "CREATE TABLE old(id INTEGER); DROP TABLE old;",
    ] {
        let root = TempDir::new().unwrap();
        let path = root.path().join("registry.sqlite3");
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(sql)
            .unwrap();
        let before = std::fs::read(&path).unwrap();
        for args in [
            vec!["lookup", "missing"],
            vec!["discover"],
            vec!["register", "new"],
        ] {
            let result = registry_command(&root, "sqlite")
                .args(args)
                .output()
                .unwrap();
            assert!(!result.status.success());
            assert!(
                String::from_utf8_lossy(&result.stderr).contains("not an Agent ID database"),
                "{result:?}"
            );
            assert!(std::fs::read(&path).unwrap() == before);
        }
    }
}

#[test]
fn sqlite_rejects_unsupported_registry_version() {
    let root = TempDir::new().unwrap();
    json_run(registry_command(&root, "sqlite"), &["register", "saved"]);
    let path = root.path().join("registry.sqlite3");
    let db = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))
            .unwrap(),
        1
    );
    db.execute_batch("PRAGMA user_version=999").unwrap();
    drop(db);
    let before = std::fs::read(&path).unwrap();
    let result = registry_command(&root, "sqlite")
        .args(["lookup", "saved"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("unsupported Agent ID schema version 999")
    );
    assert!(std::fs::read(&path).unwrap() == before);
}

#[test]
fn prime_json_contains_the_agent_workflow_and_command_contract() {
    let root = TempDir::new().unwrap();
    let output = default_command(&root)
        .args(["prime", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");

    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    let documentation = value["documentation"].as_str().unwrap();
    assert!(documentation.contains("agent-id register"));
    assert!(documentation.contains("agent-id lookup"));
    assert!(documentation.contains("agent-id annotate"));
    assert!(documentation.contains("agent-id current --json"));
    assert!(documentation.contains("agent-id discover"));
    assert!(documentation.contains("--all"));
    assert!(documentation.contains("--herdr-session NAME"));
    assert!(documentation.contains("two-second deadline"));
    assert!(documentation.contains("--state VALUE"));
    assert!(documentation.contains("--extension OWNER=JSON"));
    assert!(documentation.contains("Inside Herdr"));
    assert!(documentation.contains("stopped"));
    assert!(documentation.contains("appropriate neighbor"));
    assert!(documentation.contains("Do not contact arbitrary agents"));
}

#[test]
fn discover_help_contains_neighbor_guardrails() {
    let root = TempDir::new().unwrap();
    let output = default_command(&root)
        .args(["discover", "--help"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let help = String::from_utf8(output.stdout).unwrap();
    assert!(help.contains("Do not contact arbitrary agents"), "{help}");
    assert!(help.contains("explicit recipient"), "{help}");
    assert!(help.contains("--herdr-session <NAME>"), "{help}");
    assert!(help.contains("2s timeout"), "{help}");
}
