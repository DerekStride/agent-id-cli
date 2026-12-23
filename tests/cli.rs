use std::process::Command;

#[cfg(unix)]
use std::{fs, os::unix::fs::PermissionsExt};

use agent_id_cli::registry::Assignment;
use serde_json::Value;
use tempfile::TempDir;

fn command(root: &TempDir) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_agent-id"));
    command
        .env("AGENT_ID_HOME", root.path())
        .env_remove("AGENT_ID_BACKEND")
        .env("AGENT_REALM", "Darkwood")
        .env_remove("AGENT_ID_SESSION_ID")
        .env_remove("AGENT_SESSION_ID")
        .env_remove("OMP_SESSION_ID")
        .env_remove("PI_SESSION_ID")
        .env_remove("HERDR_ENV")
        .env_remove("HERDR_SOCKET_PATH")
        .env_remove("HERDR_BIN_PATH");
    command
}

#[cfg(unix)]
fn executable(path: &std::path::Path, contents: &str) {
    fs::write(path, contents).unwrap();
    let mut permissions = fs::metadata(path).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).unwrap();
}

#[test]
fn lookup_prints_the_session_id_by_default() {
    let root = TempDir::new().unwrap();
    let registered = command(&root)
        .args(["register", "session-1", "--family", "Oak"])
        .output()
        .unwrap();
    assert!(registered.status.success(), "{registered:?}");

    let name = String::from_utf8(registered.stdout).unwrap();
    assert!(name.ends_with(" Oak of Darkwood\n"), "{name:?}");

    let looked_up = command(&root)
        .args(["lookup", "session-1"])
        .output()
        .unwrap();
    assert!(looked_up.status.success(), "{looked_up:?}");
    assert_eq!(looked_up.stdout, b"session-1\n");
}

#[test]
fn json_contains_the_canonical_assignment() {
    let root = TempDir::new().unwrap();
    let output = command(&root)
        .args(["register", "session-2", "--family", "Oak", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");

    let assignment: Assignment = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(assignment.version, 1);
    assert_eq!(assignment.session_id, "session-2");
    assert_eq!(assignment.family_name, "Oak");
    assert_eq!(assignment.realm, "Darkwood");
    assert_eq!(assignment.state.value.to_string(), "unknown");
    let persisted: Value = serde_json::from_str(
        &std::fs::read_to_string(root.path().join("by-session/session-2.json")).unwrap(),
    )
    .unwrap();
    assert!(persisted.get("state").is_none());
    assert_eq!(
        assignment.slug,
        format!(
            "{}-oak-darkwood",
            assignment.first_name.to_ascii_lowercase()
        )
    );

    let lookup = command(&root)
        .args(["lookup", "session-2", "--json"])
        .output()
        .unwrap();
    let looked_up: Assignment = serde_json::from_slice(&lookup.stdout).unwrap();
    assert_eq!(looked_up, assignment);

    for identifier in [assignment.name.as_str(), assignment.slug.as_str()] {
        let lookup = command(&root)
            .args(["lookup", identifier, "--json"])
            .output()
            .unwrap();
        assert!(lookup.status.success(), "{lookup:?}");
        let looked_up: Assignment = serde_json::from_slice(&lookup.stdout).unwrap();
        assert_eq!(looked_up, assignment);
    }
}

#[test]
fn legacy_top_level_state_is_rejected() {
    let root = TempDir::new().unwrap();
    let registered = command(&root)
        .args(["register", "legacy-state", "--json"])
        .output()
        .unwrap();
    assert!(registered.status.success(), "{registered:?}");

    let path = root.path().join("by-session/legacy-state.json");
    let mut persisted: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    persisted["state"] = serde_json::json!({
        "value": "waiting",
        "updated_at": "2026-01-01T00:00:00Z",
    });
    std::fs::write(&path, serde_json::to_vec_pretty(&persisted).unwrap()).unwrap();

    let lookup = command(&root)
        .args(["lookup", "legacy-state", "--json"])
        .output()
        .unwrap();
    assert!(!lookup.status.success(), "{lookup:?}");
    assert!(
        String::from_utf8_lossy(&lookup.stderr).contains("unknown field `state`"),
        "{lookup:?}"
    );
}

#[test]
fn annotate_updates_discovers_and_clears_summary() {
    let root = TempDir::new().unwrap();
    let registered = command(&root)
        .args(["register", "summary-session", "--json"])
        .output()
        .unwrap();
    assert!(registered.status.success(), "{registered:?}");
    let registered: Assignment = serde_json::from_slice(&registered.stdout).unwrap();

    let annotated = command(&root)
        .args([
            "annotate",
            "summary-session",
            "--summary",
            "  Implementing\n  activity summaries  ",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(annotated.status.success(), "{annotated:?}");
    let annotated: Assignment = serde_json::from_slice(&annotated.stdout).unwrap();
    let summary = annotated.summary.as_ref().unwrap();
    assert_eq!(summary.text, "Implementing activity summaries");
    assert!(summary.updated_at >= registered.updated_at);
    assert_eq!(annotated.name, registered.name);
    assert_eq!(annotated.created_at, registered.created_at);

    let lookup = command(&root)
        .args(["lookup", "summary-session", "--json"])
        .output()
        .unwrap();
    assert!(lookup.status.success(), "{lookup:?}");
    assert_eq!(
        serde_json::from_slice::<Assignment>(&lookup.stdout).unwrap(),
        annotated
    );

    let discovered = command(&root)
        .args(["discover", "--json"])
        .output()
        .unwrap();
    assert!(discovered.status.success(), "{discovered:?}");
    let discovered: Vec<Assignment> = serde_json::from_slice(&discovered.stdout).unwrap();
    assert_eq!(discovered, vec![annotated.clone()]);

    let human = command(&root).args(["discover"]).output().unwrap();
    assert!(human.status.success(), "{human:?}");
    assert_eq!(
        String::from_utf8(human.stdout).unwrap(),
        format!(
            "{}\t{}\tstate:unknown\tsummary:Implementing activity summaries\n",
            annotated.name, annotated.session_id
        )
    );

    let cleared = command(&root)
        .args(["annotate", "summary-session", "--clear-summary", "--json"])
        .output()
        .unwrap();
    assert!(cleared.status.success(), "{cleared:?}");
    let cleared: Assignment = serde_json::from_slice(&cleared.stdout).unwrap();
    assert_eq!(cleared.summary, None);
    assert_eq!(cleared.name, registered.name);
    assert_eq!(cleared.created_at, registered.created_at);

    let human = command(&root).args(["discover"]).output().unwrap();
    assert!(human.status.success(), "{human:?}");
    assert_eq!(
        String::from_utf8(human.stdout).unwrap(),
        format!("{}\t{}\tstate:unknown\n", cleared.name, cleared.session_id)
    );
}

#[test]
fn annotate_updates_state_independently_from_summary() {
    let root = TempDir::new().unwrap();
    let registered = command(&root)
        .args(["register", "state-session", "--json"])
        .output()
        .unwrap();
    assert!(registered.status.success(), "{registered:?}");
    let registered: Assignment = serde_json::from_slice(&registered.stdout).unwrap();

    let working = command(&root)
        .args(["annotate", "state-session", "--state", "working", "--json"])
        .output()
        .unwrap();
    assert!(working.status.success(), "{working:?}");
    let working: Assignment = serde_json::from_slice(&working.stdout).unwrap();
    assert_eq!(working.state.value.to_string(), "working");
    assert_eq!(working.extensions["omp"].data["state"]["value"], "working");
    let persisted: Value = serde_json::from_str(
        &std::fs::read_to_string(root.path().join("by-session/state-session.json")).unwrap(),
    )
    .unwrap();
    assert!(persisted.get("state").is_none());
    assert_eq!(
        persisted["extensions"]["omp"]["data"]["state"]["value"],
        "working"
    );
    assert_eq!(working.summary, None);
    assert_eq!(working.name, registered.name);
    assert_eq!(working.created_at, registered.created_at);
    assert!(working.updated_at >= registered.updated_at);

    let waiting = command(&root)
        .args([
            "annotate",
            "state-session",
            "--summary",
            "Waiting for review",
            "--state",
            "waiting",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(waiting.status.success(), "{waiting:?}");
    let waiting: Assignment = serde_json::from_slice(&waiting.stdout).unwrap();
    assert_eq!(waiting.summary.as_ref().unwrap().text, "Waiting for review");
    assert_eq!(waiting.state.value.to_string(), "waiting");

    let human = command(&root).args(["discover"]).output().unwrap();
    assert!(human.status.success(), "{human:?}");
    assert_eq!(
        String::from_utf8(human.stdout).unwrap(),
        format!(
            "{}\t{}\tstate:waiting\tsummary:Waiting for review\n",
            waiting.name, waiting.session_id
        )
    );

    let cleared = command(&root)
        .args(["annotate", "state-session", "--clear-state", "--json"])
        .output()
        .unwrap();
    assert!(cleared.status.success(), "{cleared:?}");
    let cleared: Assignment = serde_json::from_slice(&cleared.stdout).unwrap();
    assert_eq!(cleared.state.value.to_string(), "unknown");
    assert!(cleared.extensions["omp"].data.get("state").is_none());
    assert_eq!(cleared.summary.as_ref().unwrap().text, "Waiting for review");

    let invalid = command(&root)
        .args(["annotate", "state-session", "--state", "not-a-state"])
        .output()
        .unwrap();
    assert!(!invalid.status.success());
}

#[test]
fn annotate_updates_and_clears_cwd_metadata() {
    let root = TempDir::new().unwrap();
    let registered = command(&root)
        .args(["register", "cwd-session", "--json"])
        .output()
        .unwrap();
    assert!(registered.status.success(), "{registered:?}");
    let registered: Assignment = serde_json::from_slice(&registered.stdout).unwrap();

    let annotated = command(&root)
        .args([
            "annotate",
            "cwd-session",
            "--cwd",
            "  /work/agent-id  ",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(annotated.status.success(), "{annotated:?}");
    let annotated: Assignment = serde_json::from_slice(&annotated.stdout).unwrap();
    assert_eq!(annotated.cwd.as_deref(), Some("/work/agent-id"));
    assert_eq!(annotated.name, registered.name);
    assert_eq!(annotated.created_at, registered.created_at);

    let human = command(&root).args(["discover"]).output().unwrap();
    assert!(human.status.success(), "{human:?}");
    assert_eq!(
        String::from_utf8(human.stdout).unwrap(),
        format!(
            "{}\t{}\tstate:unknown\tcwd:/work/agent-id\n",
            annotated.name, annotated.session_id
        )
    );

    let stateful = command(&root)
        .args(["annotate", "cwd-session", "--state", "working", "--json"])
        .output()
        .unwrap();
    assert!(stateful.status.success(), "{stateful:?}");
    let stateful: Assignment = serde_json::from_slice(&stateful.stdout).unwrap();
    assert_eq!(stateful.cwd.as_deref(), Some("/work/agent-id"));
    assert_eq!(stateful.state.value.to_string(), "working");
    let cleared = command(&root)
        .args(["annotate", "cwd-session", "--clear-cwd", "--json"])
        .output()
        .unwrap();
    assert!(cleared.status.success(), "{cleared:?}");
    let cleared: Assignment = serde_json::from_slice(&cleared.stdout).unwrap();
    assert_eq!(cleared.cwd, None);
    assert_eq!(cleared.state.value.to_string(), "working");

    let invalid = command(&root)
        .args(["annotate", "cwd-session", "--cwd", "/work\nagent-id"])
        .output()
        .unwrap();
    assert!(!invalid.status.success());
}

#[test]
fn annotate_updates_and_clears_namespaced_extension_metadata() {
    let root = TempDir::new().unwrap();
    let registered = command(&root)
        .args(["register", "extension-session", "--json"])
        .output()
        .unwrap();
    assert!(registered.status.success(), "{registered:?}");

    let annotated = command(&root)
        .args([
            "annotate",
            "extension-session",
            "--extension",
            r#"omp={"session_file":"/tmp/extension-session.jsonl"}"#,
            "--extension",
            "counter=42",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(annotated.status.success(), "{annotated:?}");
    let annotated: Assignment = serde_json::from_slice(&annotated.stdout).unwrap();
    assert_eq!(
        annotated.extensions["omp"].data["session_file"],
        "/tmp/extension-session.jsonl"
    );
    assert_eq!(annotated.extensions["counter"].data, 42);

    let cleared = command(&root)
        .args([
            "annotate",
            "extension-session",
            "--clear-extension",
            "counter",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(cleared.status.success(), "{cleared:?}");
    let cleared: Assignment = serde_json::from_slice(&cleared.stdout).unwrap();
    assert!(!cleared.extensions.contains_key("counter"));
    assert!(cleared.extensions.contains_key("omp"));

    for extension in ["Missing={}", "missing-json", "omp={"] {
        let invalid = command(&root)
            .args(["annotate", "extension-session", "--extension", extension])
            .output()
            .unwrap();
        assert!(!invalid.status.success(), "{extension}: {invalid:?}");
    }

    let conflicting = command(&root)
        .args([
            "annotate",
            "extension-session",
            "--extension",
            "omp={}",
            "--clear-extension",
            "omp",
        ])
        .output()
        .unwrap();
    assert!(!conflicting.status.success(), "{conflicting:?}");
}

#[test]
fn register_returns_and_updates_an_existing_identity() {
    let root = TempDir::new().unwrap();
    let first = command(&root)
        .args(["register", "session-3", "--json"])
        .output()
        .unwrap();
    assert!(first.status.success(), "{first:?}");
    let first: Assignment = serde_json::from_slice(&first.stdout).unwrap();

    let second = command(&root)
        .args(["register", "session-3", "--json"])
        .output()
        .unwrap();
    assert!(second.status.success(), "{second:?}");
    let second: Assignment = serde_json::from_slice(&second.stdout).unwrap();

    assert_eq!(second.name, first.name);
    assert_eq!(second.created_at, first.created_at);
    assert!(second.updated_at >= first.updated_at);
}

#[test]
fn commands_discover_session_id_from_environment() {
    let root = TempDir::new().unwrap();
    let mut register = command(&root);
    register.env("AGENT_ID_SESSION_ID", "env-session");
    let registered = register
        .args(["register", "--family", "Oak"])
        .output()
        .unwrap();
    assert!(registered.status.success(), "{registered:?}");

    let mut lookup = command(&root);
    lookup.env("AGENT_ID_SESSION_ID", "env-session");
    let looked_up = lookup.args(["lookup"]).output().unwrap();
    assert!(looked_up.status.success(), "{looked_up:?}");
    assert_eq!(looked_up.stdout, b"env-session\n");
}

#[test]
fn current_reads_the_session_id_from_environment() {
    let root = TempDir::new().unwrap();
    let mut register = command(&root);
    register.env("AGENT_ID_SESSION_ID", "current-session");
    let registered = register
        .args(["register", "--family", "Oak", "--json"])
        .output()
        .unwrap();
    assert!(registered.status.success(), "{registered:?}");
    let registered: Assignment = serde_json::from_slice(&registered.stdout).unwrap();

    let mut current = command(&root);
    current.env("AGENT_ID_SESSION_ID", "current-session");
    let output = current.args(["current", "--json"]).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let assignment: Assignment = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(assignment, registered);
}

#[test]
fn current_fails_without_a_session_environment() {
    let root = TempDir::new().unwrap();
    let output = command(&root).args(["current"]).output().unwrap();

    assert!(!output.status.success());
    assert!(String::from_utf8(output.stderr)
        .unwrap()
        .contains("no session ID found"));
}

#[test]
fn legacy_session_environment_names_are_ignored() {
    let root = TempDir::new().unwrap();
    for (key, value) in [
        ("OMP_SESSION_ID", "omp-session"),
        ("PI_SESSION_ID", "pi-session"),
    ] {
        let mut command = command(&root);
        command.env(key, value);
        let output = command.args(["lookup"]).output().unwrap();

        assert!(!output.status.success());
        assert!(String::from_utf8(output.stderr)
            .unwrap()
            .contains("no session ID found"));
    }
}

#[test]
fn lookup_fails_before_registration() {
    let root = TempDir::new().unwrap();
    let output = command(&root).args(["lookup", "missing"]).output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8(output.stderr)
        .unwrap()
        .contains("no identity found"));
}

#[test]
fn prime_json_contains_the_agent_workflow_and_command_contract() {
    let root = TempDir::new().unwrap();
    let output = command(&root).args(["prime", "--json"]).output().unwrap();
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
    let output = command(&root)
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

#[test]
fn discover_lists_recent_assignments() {
    let root = TempDir::new().unwrap();
    for session_id in ["discover-one", "discover-two"] {
        let output = command(&root)
            .args(["register", session_id, "--json"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    let output = command(&root)
        .args(["discover", "--json", "--realm", "Darkwood", "--limit", "1"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let assignments: Vec<Assignment> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(assignments.len(), 1);
    assert_eq!(assignments[0].realm, "Darkwood");

    let output = command(&root)
        .args(["discover", "--json", "--recent", "1"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let assignments: Vec<Assignment> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(assignments.len(), 2);
    assert!(assignments[0].updated_at >= assignments[1].updated_at);
}

#[test]
fn discover_excludes_only_stopped_assignments_by_default() {
    let root = TempDir::new().unwrap();
    for session_id in [
        "unset-session",
        "working-session",
        "idle-session",
        "waiting-session",
        "blocked-session",
        "stopped-session",
    ] {
        let output = command(&root)
            .args(["register", session_id])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    for (session_id, state) in [
        ("working-session", "working"),
        ("idle-session", "idle"),
        ("waiting-session", "waiting"),
        ("blocked-session", "blocked"),
        ("stopped-session", "stopped"),
    ] {
        let output = command(&root)
            .args(["annotate", session_id, "--state", state])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    let output = command(&root)
        .args(["discover", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let assignments: Vec<Assignment> = serde_json::from_slice(&output.stdout).unwrap();
    let mut session_ids: Vec<_> = assignments
        .iter()
        .map(|assignment| assignment.session_id.as_str())
        .collect();
    session_ids.sort_unstable();
    assert_eq!(
        session_ids,
        vec![
            "blocked-session",
            "idle-session",
            "unset-session",
            "waiting-session",
            "working-session",
        ]
    );

    let output = command(&root)
        .args(["discover", "--all", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let assignments: Vec<Assignment> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(assignments.len(), 6);
    assert!(assignments
        .iter()
        .any(|assignment| assignment.session_id == "stopped-session"));
}

#[cfg(unix)]
#[test]
fn discover_overlays_matching_herdr_runtime_without_persisting_it() {
    for backend in ["filesystem", "sqlite"] {
        check_herdr_overlay(backend);
    }
}

#[cfg(unix)]
fn check_herdr_overlay(backend: &str) {
    let command = |root: &TempDir| registry_command(root, backend);
    let root = TempDir::new().unwrap();
    let registered = command(&root)
        .args(["register", "runtime-session", "--json"])
        .output()
        .unwrap();
    assert!(registered.status.success(), "{registered:?}");
    let annotated = command(&root)
        .args([
            "annotate",
            "runtime-session",
            "--state",
            "idle",
            "--extension",
            r#"omp={"session_file":"/tmp/runtime-session.jsonl"}"#,
            "--json",
        ])
        .output()
        .unwrap();
    assert!(annotated.status.success(), "{annotated:?}");

    let unmatched = command(&root)
        .args(["register", "unmatched-session", "--json"])
        .output()
        .unwrap();
    assert!(unmatched.status.success(), "{unmatched:?}");

    let herdr = root.path().join("fake-herdr");
    executable(
        &herdr,
        r#"#!/bin/sh
cat <<'JSON'
{"id":"test","result":{"snapshot":{"agents":[{"agent":"omp","agent_session":{"agent":"omp","kind":"path","source":"herdr:omp","value":"/tmp/runtime-session.jsonl"},"agent_status":"working","cwd":"/work/agent-id","foreground_cwd":"/work/agent-id","pane_id":"w1:p1","tab_id":"w1:t1","workspace_id":"w1"}],"tabs":[{"tab_id":"w1:t1","label":"agents"}],"workspaces":[{"workspace_id":"w1","label":"agent-id","worktree":{"repo_key":"repo","repo_name":"agent-id","repo_root":"/work/agent-id","checkout_path":"/work/agent-id","is_linked_worktree":false}}]}}}
JSON
"#,
    );

    let mut discover = command(&root);
    discover
        .env("HERDR_ENV", "1")
        .env("HERDR_SOCKET_PATH", "/tmp/herdr.sock")
        .env("HERDR_BIN_PATH", &herdr);
    let output = discover.args(["discover", "--json"]).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let records: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(records.as_array().unwrap().len(), 1);
    let runtime = &records[0]["runtime"];
    assert_eq!(records[0]["state"]["value"], "working");
    assert_eq!(runtime["provider"], "herdr");
    assert_eq!(runtime["state"], "working");
    assert_eq!(runtime["locations"][0]["agent_status"], "working");
    assert_eq!(runtime["locations"][0]["pane_id"], "w1:p1");
    assert_eq!(runtime["locations"][0]["workspace_label"], "agent-id");
    assert_eq!(
        runtime["locations"][0]["worktree"]["checkout_path"],
        "/work/agent-id"
    );

    let mut human = command(&root);
    human
        .env("HERDR_ENV", "1")
        .env("HERDR_SOCKET_PATH", "/tmp/herdr.sock")
        .env("HERDR_BIN_PATH", &herdr);
    let human = human.args(["discover"]).output().unwrap();
    assert!(human.status.success(), "{human:?}");
    let human = String::from_utf8(human.stdout).unwrap();
    assert!(human.contains("herdr:working pane:w1:p1 workspace:agent-id"));

    let targeted = command(&root)
        .env("HERDR_BIN_PATH", &herdr)
        .args([
            "discover",
            "--herdr-session",
            "default",
            "--all",
            "--limit",
            "0",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(targeted.status.success(), "{targeted:?}");
    assert!(targeted.stderr.is_empty(), "{targeted:?}");
    let records: Value = serde_json::from_slice(&targeted.stdout).unwrap();
    assert_eq!(records.as_array().unwrap().len(), 2);
    let matched = records
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["session_id"] == "runtime-session")
        .unwrap();
    assert_eq!(matched["runtime"]["locations"][0]["pane_id"], "w1:p1");
    assert_eq!(matched["runtime"]["locations"][0]["tab_label"], "agents");
    assert_eq!(
        matched["runtime"]["locations"][0]["worktree"]["checkout_path"],
        "/work/agent-id"
    );

    let lookup = command(&root)
        .args(["lookup", "runtime-session", "--json"])
        .output()
        .unwrap();
    assert!(lookup.status.success(), "{lookup:?}");
    let assignment: Value = serde_json::from_slice(&lookup.stdout).unwrap();
    assert_eq!(assignment["state"]["value"], "idle");
    assert!(assignment.get("runtime").is_none());

    executable(&herdr, "#!/bin/sh\nprintf 'unavailable\\n' >&2\nexit 1\n");
    let mut degraded = command(&root);
    degraded
        .env("HERDR_ENV", "1")
        .env("HERDR_SOCKET_PATH", "/tmp/herdr.sock")
        .env("HERDR_BIN_PATH", &herdr);
    let degraded = degraded.args(["discover", "--json"]).output().unwrap();
    assert!(degraded.status.success(), "{degraded:?}");
    let records: Value = serde_json::from_slice(&degraded.stdout).unwrap();
    let degraded_runtime = records
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["session_id"] == "runtime-session")
        .unwrap();
    assert_eq!(degraded_runtime["state"]["value"], "idle");
    assert!(degraded_runtime.get("runtime").is_none());
    assert!(String::from_utf8(degraded.stderr)
        .unwrap()
        .contains("unable to enrich discover from Herdr"));
}

#[cfg(unix)]
#[test]
fn discover_targets_explicit_herdr_session_and_preserves_raw_runtime() {
    let root = TempDir::new().unwrap();
    for session_id in ["id-runtime", "unmatched", "stopped"] {
        let registered = command(&root)
            .args(["register", session_id])
            .output()
            .unwrap();
        assert!(registered.status.success(), "{registered:?}");
    }
    for session_id in ["id-runtime", "stopped"] {
        let annotated = command(&root)
            .args(["annotate", session_id, "--state", "stopped"])
            .output()
            .unwrap();
        assert!(annotated.status.success(), "{annotated:?}");
    }
    // No assignment has session-file metadata: explicit ID joins must still run.
    let record_path = root.path().join("by-session/id-runtime.json");
    let persisted = fs::read(&record_path).unwrap();
    let herdr = root.path().join("fake-herdr");
    let snapshot = serde_json::json!({
        "result": { "snapshot": {
            "agents": [{
                "agent": "pi",
                "agent_session": {
                    "agent": "pi", "kind": "id", "source": "herdr:pi", "value": "id-runtime"
                },
                "agent_status": "done", "pane_id": "w1:p1", "tab_id": "w1:t1",
                "workspace_id": "w1", "cwd": "/work", "foreground_cwd": "/work/current"
            }],
            "tabs": [{ "tab_id": "w1:t1", "label": "agents" }],
            "workspaces": [{ "workspace_id": "w1", "label": "project" }],
            // More than a pipe buffer: both streams must be drained while waiting.
            "padding": "x".repeat(256 * 1024)
        }}
    });
    executable(
        &herdr,
        &format!(
            "#!/bin/sh\n[ \"$#\" -eq 4 ] && [ \"$1\" = --session ] && [ \"$2\" = 'gui target' ] && [ \"$3\" = api ] && [ \"$4\" = snapshot ] || exit 90\n[ -z \"${{HERDR_SOCKET_PATH+x}}\" ] || exit 91\ncat <<'JSON'\n{snapshot}\nJSON\n"
        ),
    );

    for inherited_context in [false, true] {
        let mut discover = command(&root);
        discover.env("HERDR_BIN_PATH", &herdr);
        if inherited_context {
            discover
                .env("HERDR_ENV", "1")
                .env("HERDR_SOCKET_PATH", "/tmp/wrong-herdr.sock");
        }
        let output = discover
            .args([
                "discover",
                "--herdr-session",
                "gui target",
                "--limit",
                "0",
                "--json",
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        let records: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(records.as_array().unwrap().len(), 1);
        assert_eq!(records[0]["session_id"], "id-runtime");
        assert_eq!(records[0]["state"]["value"], "unknown");
        let runtime = &records[0]["runtime"];
        assert_eq!(runtime["provider"], "herdr");
        assert_eq!(runtime["state"], "done");
        assert!(runtime["observed_at"].is_string());
        let location = &runtime["locations"][0];
        assert_eq!(location["agent_status"], "done");
        assert_eq!(location["pane_id"], "w1:p1");
        assert_eq!(location["tab_id"], "w1:t1");
        assert_eq!(location["workspace_id"], "w1");
        assert_eq!(location["tab_label"], "agents");
        assert_eq!(location["workspace_label"], "project");
        assert_eq!(location["cwd"], "/work");
        assert_eq!(location["foreground_cwd"], "/work/current");
    }

    let output = command(&root)
        .env("HERDR_BIN_PATH", &herdr)
        .args([
            "discover",
            "--herdr-session",
            "gui target",
            "--all",
            "--limit",
            "0",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let records: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(records.as_array().unwrap().len(), 3);
    let stopped = records
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["session_id"] == "stopped")
        .unwrap();
    assert_eq!(stopped["state"]["value"], "stopped");
    assert!(stopped.get("runtime").is_none());
    assert_eq!(fs::read(&record_path).unwrap(), persisted);

    // Without opt-in or ambient context, even a configured binary is not run.
    let output = command(&root)
        .env("HERDR_BIN_PATH", &herdr)
        .args(["discover", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let records: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(records.as_array().unwrap().len(), 1);
    assert_eq!(records[0]["session_id"], "unmatched");
    assert!(records[0].get("runtime").is_none());

    // A valid empty snapshot is not an unavailable backend: no registry fallback.
    executable(
        &herdr,
        "#!/bin/sh\nprintf '%s' '{\"result\":{\"snapshot\":{\"agents\":[],\"tabs\":[],\"workspaces\":[]}}}'\n",
    );
    let output = command(&root)
        .env("HERDR_BIN_PATH", &herdr)
        .args(["discover", "--herdr-session", "default", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let records: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(records.as_array().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn explicit_herdr_failures_fall_back_to_clean_registry_json() {
    let root = TempDir::new().unwrap();
    let registered = command(&root)
        .args(["register", "fallback"])
        .output()
        .unwrap();
    assert!(registered.status.success(), "{registered:?}");
    let annotated = command(&root)
        .args(["annotate", "fallback", "--state", "idle"])
        .output()
        .unwrap();
    assert!(annotated.status.success(), "{annotated:?}");
    let herdr = root.path().join("fake-herdr");
    for (script, expected_error) in [
        (None, "run Herdr session snapshot"),
        (
            Some("#!/bin/sh\nprintf 'unavailable\\n' >&2\nexit 1\n"),
            "unavailable",
        ),
        (
            Some("#!/bin/sh\nprintf 'not json'\n"),
            "parse Herdr session snapshot",
        ),
        (
            Some("#!/bin/sh\nprintf '{\"result\":{}}'\n"),
            "parse Herdr session snapshot",
        ),
        (
            Some("#!/bin/sh\nhead -c 65537 /dev/zero >&2\n"),
            "output exceeds 65536 bytes",
        ),
        (
            Some("#!/bin/sh\nhead -c 16777217 /dev/zero\n"),
            "output exceeds 16777216 bytes",
        ),
    ] {
        if let Some(script) = script {
            executable(&herdr, script);
        }
        let output = command(&root)
            .env("HERDR_BIN_PATH", &herdr)
            .args(["discover", "--herdr-session", "default", "--json"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let records: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(records.as_array().unwrap().len(), 1);
        assert_eq!(records[0]["session_id"], "fallback");
        assert_eq!(records[0]["state"]["value"], "idle");
        assert!(records[0].get("runtime").is_none());
        let warning = String::from_utf8(output.stderr).unwrap();
        assert!(
            warning.contains("unable to enrich discover from Herdr"),
            "{warning}"
        );
        assert!(warning.contains(expected_error), "{warning}");
    }
}

#[cfg(unix)]
#[test]
fn explicit_herdr_timeout_bounds_child_and_inherited_pipe_waits() {
    use std::time::{Duration, Instant};

    let root = TempDir::new().unwrap();
    let registered = command(&root)
        .args(["register", "timeout"])
        .output()
        .unwrap();
    assert!(registered.status.success(), "{registered:?}");
    let herdr = root.path().join("fake-herdr");
    for script in [
        // The direct child hangs; timeout must kill and reap it.
        "#!/bin/sh\nprintf '%s' \"$$\" > \"${0}.pid\"\nexec sleep 10\n",
        // The direct child exits, but a descendant keeps both pipes open.
        "#!/bin/sh\nsleep 10 &\nprintf '%s' \"$!\" > \"${0}.pid\"\nexit 0\n",
    ] {
        executable(&herdr, script);
        let start = Instant::now();
        let output = command(&root)
            .env("HERDR_BIN_PATH", &herdr)
            .args(["discover", "--herdr-session", "default", "--json"])
            .output()
            .unwrap();
        let elapsed = start.elapsed();
        let pid = fs::read_to_string(root.path().join("fake-herdr.pid")).unwrap();
        let alive = Command::new("kill").args(["-0", &pid]).output().unwrap();
        if alive.status.success() {
            // Clean up the intentionally detached fixture descendant.
            Command::new("kill").arg(&pid).output().unwrap();
        }
        if script.contains("exec sleep") {
            assert!(!alive.status.success(), "timed-out child was not reaped");
        }
        assert!(elapsed < Duration::from_secs(4), "{elapsed:?}");
        assert!(output.status.success(), "{output:?}");
        let records: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(records.as_array().unwrap().len(), 1);
        assert_eq!(records[0]["session_id"], "timeout");
        assert!(records[0].get("runtime").is_none());
        let warning = String::from_utf8(output.stderr).unwrap();
        assert!(warning.contains("timed out after 2000 ms"), "{warning}");
    }
}

#[test]
fn explicit_herdr_target_requires_one_nonempty_name() {
    let root = TempDir::new().unwrap();
    for args in [
        vec!["discover", "--herdr-session", ""],
        vec!["discover", "--herdr-session"],
        vec![
            "discover",
            "--herdr-session",
            "one",
            "--herdr-session",
            "two",
        ],
    ] {
        let output = command(&root).args(args).output().unwrap();
        assert!(!output.status.success(), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
    }
}

#[test]
fn prune_defaults_to_apply_and_dry_run_previews() {
    let root = TempDir::new().unwrap();
    let registered = command(&root)
        .args(["register", "prune-session", "--json"])
        .output()
        .unwrap();
    assert!(registered.status.success(), "{registered:?}");
    let assignment: Assignment = serde_json::from_slice(&registered.stdout).unwrap();

    let cutoff = "2100-01-01T00:00:00Z";
    let dry_run = command(&root)
        .args(["prune", "--before", cutoff, "--dry-run", "--json"])
        .output()
        .unwrap();
    assert!(dry_run.status.success(), "{dry_run:?}");
    let report: Value = serde_json::from_slice(&dry_run.stdout).unwrap();
    assert_eq!(report["dry_run"], true);
    assert_eq!(report["candidates"].as_array().unwrap().len(), 1);

    let still_present = command(&root)
        .args(["lookup", assignment.session_id.as_str()])
        .output()
        .unwrap();
    assert!(still_present.status.success(), "{still_present:?}");

    let applied = command(&root)
        .args(["prune", "--before", cutoff, "--json"])
        .output()
        .unwrap();
    assert!(applied.status.success(), "{applied:?}");
    let report: Value = serde_json::from_slice(&applied.stdout).unwrap();
    assert_eq!(report["dry_run"], false);
    assert_eq!(report["removed"].as_array().unwrap().len(), 1);

    let removed = command(&root)
        .args(["lookup", assignment.session_id.as_str()])
        .output()
        .unwrap();
    assert!(!removed.status.success());
    assert!(!root
        .path()
        .join(format!("by-name/{}.json", assignment.slug))
        .exists());
    assert!(!root
        .path()
        .join(format!("by-name/{}", assignment.slug))
        .exists());
}

#[test]
fn registration_auto_creates_realm_when_missing() {
    let root = TempDir::new().unwrap();
    let config_dir = TempDir::new().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_agent-id"));
    command
        .env("AGENT_ID_HOME", root.path())
        .env_remove("AGENT_ID_BACKEND")
        .env("XDG_CONFIG_HOME", config_dir.path())
        .env_remove("AGENT_REALM")
        .env_remove("AGENT_ID_SESSION_ID");

    let output = command
        .args(["register", "session-auto-realm", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");

    let assignment: Assignment = serde_json::from_slice(&output.stdout).unwrap();
    let realm_file = config_dir.path().join("agent-id/realm");
    assert!(realm_file.is_file());
    let persisted_realm = std::fs::read_to_string(&realm_file).unwrap();
    assert_eq!(persisted_realm.trim(), assignment.realm);
}

fn registry_command(root: &TempDir, backend: &str) -> Command {
    let mut cmd = command(root);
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
fn registry_contract_across_processes() {
    for backend in ["filesystem", "sqlite"] {
        let root = TempDir::new().unwrap();
        let run = |args: &[&str]| json_run(registry_command(&root, backend), args);
        let a = run(&["register", "--family", "Oak"]);
        run(&[
            "annotate",
            "--summary",
            "Review",
            "--state",
            "working",
            "--cwd",
            "/tmp",
            "--extension",
            r#"pi={"session_file":"/tmp/a"}"#,
        ]);
        let again = run(&["register", "--family", "Ash", "--realm", "Elsewhere"]);
        for field in ["name", "slug", "realm", "created_at"] {
            assert_eq!(again[field], a[field]);
        }
        assert_eq!(again["summary"]["text"], "Review");
        assert_eq!(again["extensions"]["pi"]["data"]["session_file"], "/tmp/a");
        assert_eq!(again["state"]["value"], "working");
        assert_eq!(run(&["current"]), again);
        for id in [&a["name"], &a["slug"], &a["session_id"]] {
            let result = registry_command(&root, backend)
                .args(["lookup", id.as_str().unwrap()])
                .output()
                .unwrap();
            assert_eq!(result.stdout, b"durable\n");
            assert_eq!(run(&["lookup", id.as_str().unwrap()]), again);
        }
        run(&["annotate", "--state", "stopped", "--clear-summary"]);
        assert_eq!(run(&["discover"]), serde_json::json!([]));
        assert_eq!(
            run(&["discover", "--all", "--realm", "Darkwood"])[0]["state"]["value"],
            "stopped"
        );
        let before = "2099-01-01T00:00:00Z";
        assert_eq!(
            run(&["prune", "--before", before, "--dry-run"])["candidates"][0]["slug"],
            a["slug"]
        );
        assert_eq!(
            run(&["prune", "--before", before])["removed"][0]["claim_removed"],
            true
        );
        assert_eq!(run(&["discover", "--all"]), serde_json::json!([]));
    }
}

#[test]
fn concurrent_registration_resolves_collisions() {
    use std::{collections::BTreeMap, process::Stdio};
    for backend in ["filesystem", "sqlite"] {
        let root = TempDir::new().unwrap();
        // race2 and race12 have the same first candidate with the bundled lists.
        let children: Vec<_> = (0..12)
            .map(|i| {
                let id = ["race2", "race12", "shared"][i % 3];
                registry_command(&root, backend)
                    .args([
                        "register",
                        id,
                        "--family",
                        if id == "shared" && i % 2 == 0 {
                            "Ash"
                        } else {
                            "Oak"
                        },
                        "--json",
                    ])
                    .stdout(Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect();
        let mut owners = BTreeMap::new();
        for child in children {
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success());
            let a: Assignment = serde_json::from_slice(&out.stdout).unwrap();
            if let Some(owner) = owners.insert(a.slug, a.session_id.clone()) {
                assert_eq!(owner, a.session_id);
            }
        }
        assert_eq!(owners.len(), 3);
        for (slug, id) in owners {
            assert_eq!(
                json_run(registry_command(&root, backend), &["lookup", &slug])["session_id"],
                id
            );
        }
        if backend == "filesystem" {
            assert_eq!(
                std::fs::read_dir(root.path().join("by-name"))
                    .unwrap()
                    .count(),
                3
            );
        }
    }
}

#[test]
fn selection_is_explicit_and_isolated() {
    let root = TempDir::new().unwrap();
    let failed = command(&root)
        .args(["--backend", "http", "register"])
        .output()
        .unwrap();
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("HTTP backend not implemented"));
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    let a = json_run(command(&root), &["register", "only-files"]);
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
fn concurrent_annotations_preserve_other_owners() {
    for backend in ["filesystem", "sqlite"] {
        let root = TempDir::new().unwrap();
        let cmd = || registry_command(&root, backend);
        let original = json_run(cmd(), &["register"]);
        let children: Vec<_> = (0..12)
            .map(|i| {
                cmd()
                    .args(["annotate", "--extension", &format!("owner{i}={i}")])
                    .stdout(std::process::Stdio::null())
                    .spawn()
                    .unwrap()
            })
            .collect();
        for mut child in children {
            assert!(child.wait().unwrap().success());
        }
        let updated = json_run(cmd(), &["current"]);
        assert_eq!(updated["slug"], original["slug"]);
        for i in 0..12 {
            assert_eq!(updated["extensions"][format!("owner{i}")]["data"], i);
        }
    }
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
