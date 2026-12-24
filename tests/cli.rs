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
        .env_remove("AGENT_ID_SQLITE_PATH")
        .env("XDG_CONFIG_HOME", root.path().join("config"))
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
        "PRAGMA application_id=0x41474944; PRAGMA user_version=1;",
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
                String::from_utf8_lossy(&result.stderr).contains("not an agent-tools database"),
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
        0
    );
    db.execute_batch("UPDATE agent_tools_schema_versions SET version=999 WHERE tool='agent-id'")
        .unwrap();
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

fn write_config(root: &TempDir, text: &str) {
    let dir = root.path().join("config/agent-id");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.toml"), text).unwrap();
}

#[test]
fn backend_and_filename_precedence() {
    let root = TempDir::new().unwrap();
    write_config(&root, "backend='sqlite'\n[sqlite]\npath='shared.db'");
    let cmd = || {
        let mut c = default_command(&root);
        c.current_dir(root.path());
        c
    };
    let configured = root.path().join("config/agent-id/shared.db");
    let mut http = cmd();
    let out = http
        .env("AGENT_ID_BACKEND", "http")
        .args(["register", "ignored"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stderr).contains("HTTP backend not implemented"));
    assert!(!configured.exists());
    assert!(!root.path().join("by-session").exists());
    let mut files = cmd();
    files
        .env("AGENT_ID_BACKEND", "sqlite")
        .args(["--backend", "filesystem"]);
    json_run(files, &["register", "file"]);
    assert!(root.path().join("by-session/file.json").exists());
    assert!(!configured.exists());
    json_run(cmd(), &["register", "configured"]);
    assert!(configured.is_file());
    let mut via_env = cmd();
    via_env.env("AGENT_ID_SQLITE_PATH", "env.db");
    assert_eq!(json_run(via_env, &["discover"]), serde_json::json!([]));
    assert!(root.path().join("env.db").is_file());
    let mut via_flag = cmd();
    via_flag
        .env("AGENT_ID_BACKEND", "filesystem")
        .env("AGENT_ID_SQLITE_PATH", "env.db");
    json_run(
        via_flag,
        &[
            "register",
            "flag",
            "--backend",
            "sqlite",
            "--sqlite-path",
            "flag.db",
        ],
    );
    assert!(root.path().join("flag.db").is_file());
    assert_eq!(
        json_run(cmd(), &["discover"])[0]["session_id"],
        "configured"
    );
    assert!(!root.path().join("registry.sqlite3").exists());
}

#[test]
fn malformed_config_is_reported_before_storage() {
    let root = TempDir::new().unwrap();
    for bad in ["[sqlite", "backend='other'", "[sqlite]\npath=42"] {
        write_config(&root, bad);
        let out = default_command(&root)
            .args(["register", "bad"])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("config.toml"));
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
    }
}

fn install_peer(path: &std::path::Path) {
    let mut db = rusqlite::Connection::open(path).unwrap();
    db.busy_timeout(std::time::Duration::from_secs(15)).unwrap();
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    let app: i32 = tx
        .query_row("PRAGMA application_id", [], |r| r.get(0))
        .unwrap();
    if app == 0 {
        tx.execute_batch("PRAGMA application_id=0x4147544C")
            .unwrap();
    } else {
        assert_eq!(app, 0x4147544C);
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_tools_schema_versions (
        tool TEXT PRIMARY KEY NOT NULL, version INTEGER NOT NULL CHECK (version >= 1));
        CREATE TABLE sq_fixture(body TEXT);
        INSERT INTO sq_fixture VALUES ('preserved');
        INSERT INTO agent_tools_schema_versions VALUES ('sq',999);",
    )
    .unwrap();
    tx.commit().unwrap();
}

#[test]
fn shared_database_bootstrap_and_peer_isolation() {
    for order in ["peer-first", "id-first", "race"] {
        let root = TempDir::new().unwrap();
        let path = root.path().join("agent-tools.sqlite3");
        let cmd = || {
            let mut c = default_command(&root);
            c.args(["--backend", "sqlite", "--sqlite-path"]).arg(&path);
            c
        };
        let register = || json_run(cmd(), &["register", "shared"]);
        match order {
            "peer-first" => {
                install_peer(&path);
                register();
            }
            "id-first" => {
                register();
                install_peer(&path);
            }
            _ => std::thread::scope(|s| {
                s.spawn(|| install_peer(&path));
                register();
            }),
        }
        json_run(cmd(), &["annotate", "shared", "--summary", "updated"]);
        let db = rusqlite::Connection::open(&path).unwrap();
        let number = |sql| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        let string = |sql| db.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap();
        assert_eq!(number("PRAGMA application_id"), 0x4147544C);
        assert_eq!(number("PRAGMA user_version"), 0);
        assert_eq!(string("PRAGMA journal_mode"), "wal");
        assert_eq!(
            number("SELECT version FROM agent_tools_schema_versions WHERE tool='agent-id'"),
            1
        );
        assert_eq!(
            number("SELECT version FROM agent_tools_schema_versions WHERE tool='sq'"),
            999
        );
        assert_eq!(string("SELECT body FROM sq_fixture"), "preserved");
        assert_eq!(number("SELECT count(*) FROM agent_id_assignments"), 1);
        assert!(!root.path().join("registry.sqlite3").exists());
    }
}

#[test]
fn shared_bootstrap_rolls_back_on_schema_collision() {
    let root = TempDir::new().unwrap();
    let path = root.path().join("registry.sqlite3");
    install_peer(&path);
    rusqlite::Connection::open(&path).unwrap().execute_batch(
        "CREATE TABLE agent_id_assignments(sentinel TEXT); INSERT INTO agent_id_assignments VALUES ('old');"
    ).unwrap();
    let before = std::fs::read(&path).unwrap();
    let result = registry_command(&root, "sqlite")
        .args(["register", "test"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("already exists"));
    assert!(std::fs::read(&path).unwrap() == before);
}

#[test]
fn home_config_uses_absolute_filename_and_path_alone_does_not_opt_in() {
    let root = TempDir::new().unwrap();
    let path = root.path().join("shared.sqlite");
    let mut files = default_command(&root);
    files.arg("--sqlite-path").arg(&path);
    json_run(files, &["register", "file"]);
    assert!(!path.exists());
    std::fs::create_dir_all(root.path().join(".config/agent-id")).unwrap();
    std::fs::write(
        root.path().join(".config/agent-id/config.toml"),
        format!("backend='sqlite'\n[sqlite]\npath='{}'", path.display()),
    )
    .unwrap();
    let mut sql = default_command(&root);
    sql.env_remove("XDG_CONFIG_HOME").env("HOME", root.path());
    json_run(sql, &["register", "shared"]);
    assert!(path.is_file());
}

#[test]
fn initialized_registry_can_read_during_peer_write() {
    let root = TempDir::new().unwrap();
    let path = root.path().join("registry.sqlite3");
    install_peer(&path);
    json_run(registry_command(&root, "sqlite"), &["register", "saved"]);
    let mut db = rusqlite::Connection::open(path).unwrap();
    let writer = db.transaction().unwrap();
    writer
        .execute("UPDATE sq_fixture SET body='pending'", [])
        .unwrap();
    let record = json_run(registry_command(&root, "sqlite"), &["lookup", "saved"]);
    assert_eq!(record["session_id"], "saved");
    writer.rollback().unwrap();
}
