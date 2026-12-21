use std::{
    collections::{HashMap, HashSet},
    env,
    ffi::OsString,
    io::Read,
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::activity::ActivityState;
use crate::registry::Assignment;

/// Session-file references written by the OMP and Pi companion integrations.
const SESSION_FILE_OWNERS: [&str; 2] = ["omp", "pi"];
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(2);
const SNAPSHOT_OUTPUT_LIMIT: u64 = 16 * 1024 * 1024;
const SNAPSHOT_ERROR_LIMIT: u64 = 64 * 1024;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DiscoveredAssignment {
    #[serde(flatten)]
    pub assignment: Assignment,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime: Option<RuntimeProjection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rex: Option<crate::rex::RexProjection>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RuntimeProjection {
    pub provider: &'static str,
    pub state: String,
    pub observed_at: DateTime<Utc>,
    pub locations: Vec<HerdrLocation>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct HerdrLocation {
    pub agent_status: String,
    pub pane_id: String,
    pub tab_id: String,
    pub workspace_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tab_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub foreground_cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<HerdrWorktree>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HerdrWorktree {
    pub repo_key: String,
    pub repo_name: String,
    pub repo_root: String,
    pub checkout_path: String,
    pub is_linked_worktree: bool,
}

#[derive(Debug, Deserialize)]
struct ApiResponse {
    result: ApiResult,
}

#[derive(Debug, Deserialize)]
struct ApiResult {
    snapshot: Snapshot,
}

#[derive(Debug, Deserialize)]
struct Snapshot {
    agents: Vec<AgentInfo>,
    tabs: Vec<TabInfo>,
    workspaces: Vec<WorkspaceInfo>,
}

#[derive(Debug, Deserialize)]
struct AgentInfo {
    agent: Option<String>,
    agent_session: Option<AgentSession>,
    agent_status: String,
    cwd: Option<String>,
    foreground_cwd: Option<String>,
    pane_id: String,
    tab_id: String,
    workspace_id: String,
}

#[derive(Debug, Deserialize)]
struct AgentSession {
    agent: String,
    kind: String,
    source: String,
    value: String,
}

#[derive(Debug, Deserialize)]
struct TabInfo {
    tab_id: String,
    label: String,
}

#[derive(Debug, Deserialize)]
struct WorkspaceInfo {
    workspace_id: String,
    label: String,
    worktree: Option<HerdrWorktree>,
}

pub fn augment_discovery(
    assignments: Vec<Assignment>,
    include_all: bool,
    herdr_session: Option<&str>,
) -> Vec<DiscoveredAssignment> {
    if assignments.is_empty()
        || (herdr_session.is_none()
            && (!herdr_environment()
                || !assignments
                    .iter()
                    .any(|assignment| session_files(assignment).next().is_some())))
    {
        return base_records(assignments);
    }

    match load_snapshot(herdr_session) {
        Ok(snapshot) => {
            let records = join_snapshot(assignments, snapshot, Utc::now());
            if include_all {
                records
            } else {
                records
                    .into_iter()
                    .filter(|record| record.runtime.is_some())
                    .collect()
            }
        }
        Err(error) => {
            eprintln!("agent-id: unable to enrich discover from Herdr: {error:#}");
            base_records(assignments)
        }
    }
}

pub fn base_records(assignments: Vec<Assignment>) -> Vec<DiscoveredAssignment> {
    assignments
        .into_iter()
        .map(|assignment| DiscoveredAssignment {
            assignment,
            runtime: None,
            rex: None,
        })
        .collect()
}

fn herdr_environment() -> bool {
    env::var_os("HERDR_ENV").as_deref() == Some(std::ffi::OsStr::new("1"))
        && env::var_os("HERDR_SOCKET_PATH").is_some_and(|value| !value.is_empty())
}

fn herdr_binary() -> OsString {
    env::var_os("HERDR_BIN_PATH")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| OsString::from("herdr"))
}

fn load_snapshot(session: Option<&str>) -> Result<Snapshot> {
    let mut command = Command::new(herdr_binary());
    if let Some(session) = session {
        command.args(["--session", session]);
        // Explicit targeting must not depend on the invoking pane's socket.
        command.env_remove("HERDR_SOCKET_PATH");
    }
    command
        .args(["api", "snapshot"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let deadline = Instant::now() + SNAPSHOT_TIMEOUT;
    let mut child = command.spawn().context("run Herdr session snapshot")?;
    // Drain both pipes concurrently so a large snapshot cannot block the child.
    let stdout = capture_output(child.stdout.take().unwrap(), SNAPSHOT_OUTPUT_LIMIT);
    let stderr = capture_output(child.stderr.take().unwrap(), SNAPSHOT_ERROR_LIMIT);
    let result = (|| {
        let status = loop {
            if let Some(status) = child
                .try_wait()
                .context("wait for Herdr session snapshot")?
            {
                break status;
            }
            if Instant::now() >= deadline {
                bail!("Herdr session snapshot timed out after 2000 ms");
            }
            thread::sleep(Duration::from_millis(5));
        };
        let stdout = receive_output(stdout, deadline)?;
        let stderr = receive_output(stderr, deadline)?;
        if !status.success() {
            let detail = String::from_utf8_lossy(&stderr);
            bail!(
                "Herdr session snapshot failed ({status}): {}",
                detail.trim()
            );
        }
        let response: ApiResponse =
            serde_json::from_slice(&stdout).context("parse Herdr session snapshot")?;
        Ok(response.result.snapshot)
    })();
    if result.is_err() {
        // Kill and reap the direct child, but never join readers: descendants
        // may have inherited its pipes and can keep them open after it exits.
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn capture_output(reader: impl Read + Send + 'static, limit: u64) -> Receiver<Result<Vec<u8>>> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let result = (|| {
            let mut bytes = Vec::new();
            reader
                .take(limit + 1)
                .read_to_end(&mut bytes)
                .context("read Herdr session snapshot output")?;
            if bytes.len() as u64 > limit {
                bail!("Herdr session snapshot output exceeds {limit} bytes");
            }
            Ok(bytes)
        })();
        let _ = sender.send(result);
    });
    receiver
}

fn receive_output(receiver: Receiver<Result<Vec<u8>>>, deadline: Instant) -> Result<Vec<u8>> {
    receiver
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .context("Herdr session snapshot output timed out after 2000 ms")?
}

fn join_snapshot(
    assignments: Vec<Assignment>,
    snapshot: Snapshot,
    observed_at: DateTime<Utc>,
) -> Vec<DiscoveredAssignment> {
    let mut by_session_id = HashMap::new();
    let mut by_session_file = HashMap::new();
    for (index, assignment) in assignments.iter().enumerate() {
        by_session_id.insert(assignment.session_id.as_str(), index);
        let mut seen_session_files = HashSet::new();
        for session_file in session_files(assignment) {
            if !seen_session_files.insert(session_file) {
                continue;
            }
            by_session_file
                .entry(session_file)
                .and_modify(|index: &mut Option<usize>| *index = None)
                .or_insert(Some(index));
        }
    }

    let tabs: HashMap<_, _> = snapshot
        .tabs
        .into_iter()
        .map(|tab| (tab.tab_id, tab.label))
        .collect();
    let workspaces: HashMap<_, _> = snapshot
        .workspaces
        .into_iter()
        .map(|workspace| {
            (
                workspace.workspace_id,
                (workspace.label, workspace.worktree),
            )
        })
        .collect();
    let mut locations = vec![Vec::new(); assignments.len()];

    for agent in snapshot.agents {
        let Some(session) = agent.agent_session.as_ref() else {
            continue;
        };
        // Host-neutral correlation: the pane occupant, the session owner, and
        // the session source must name the same non-empty host.
        let Some(host) = agent.agent.as_deref().filter(|host| !host.is_empty()) else {
            continue;
        };
        if session.agent != host || session.source != format!("herdr:{host}") {
            continue;
        }
        let index = match session.kind.as_str() {
            "id" => by_session_id.get(session.value.as_str()).copied(),
            "path" => by_session_file
                .get(session.value.as_str())
                .copied()
                .flatten(),
            _ => None,
        };
        let Some(index) = index else {
            continue;
        };
        let (workspace_label, worktree) = workspaces
            .get(&agent.workspace_id)
            .map(|(label, worktree)| (Some(label.clone()), worktree.clone()))
            .unwrap_or((None, None));
        locations[index].push(HerdrLocation {
            agent_status: agent.agent_status,
            pane_id: agent.pane_id,
            tab_label: tabs.get(&agent.tab_id).cloned(),
            tab_id: agent.tab_id,
            workspace_label,
            workspace_id: agent.workspace_id,
            cwd: agent.cwd,
            foreground_cwd: agent.foreground_cwd,
            worktree,
        });
    }

    assignments
        .into_iter()
        .zip(locations)
        .map(|(mut assignment, mut locations)| {
            locations.sort_by(|left, right| {
                (&left.workspace_id, &left.tab_id, &left.pane_id).cmp(&(
                    &right.workspace_id,
                    &right.tab_id,
                    &right.pane_id,
                ))
            });
            let runtime = (!locations.is_empty()).then(|| {
                let state = locations[0].agent_status.clone();
                assignment.state = ActivityState::from_external(&state, observed_at);
                RuntimeProjection {
                    provider: "herdr",
                    state,
                    observed_at,
                    locations,
                }
            });
            DiscoveredAssignment {
                assignment,
                runtime,
                rex: None,
            }
        })
        .collect()
}

fn session_files(assignment: &Assignment) -> impl Iterator<Item = &str> {
    SESSION_FILE_OWNERS.into_iter().filter_map(|owner| {
        assignment
            .extensions
            .get(owner)?
            .data
            .get("session_file")?
            .as_str()
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use chrono::TimeZone;
    use serde_json::json;

    use super::*;
    use crate::registry::ExtensionMetadata;

    fn assignment(session_id: &str, session_file: Option<&str>) -> Assignment {
        assignment_with_owner(session_id, session_file, "pi")
    }

    fn assignment_with_owner(
        session_id: &str,
        session_file: Option<&str>,
        owner: &str,
    ) -> Assignment {
        let now = Utc.timestamp_opt(0, 0).single().unwrap();
        let mut extensions = BTreeMap::new();
        if let Some(session_file) = session_file {
            extensions.insert(
                owner.to_string(),
                ExtensionMetadata {
                    data: json!({ "session_file": session_file }),
                    updated_at: now,
                },
            );
        }
        Assignment {
            version: 1,
            session_id: session_id.to_string(),
            name: format!("{session_id} Agent of Test"),
            slug: format!("{session_id}-agent-test"),
            first_name: session_id.to_string(),
            family_name: "Agent".to_string(),
            realm: "Test".to_string(),
            summary: None,
            state: ActivityState::unknown(now),
            cwd: None,
            extensions,
            created_at: now,
            updated_at: now,
        }
    }

    fn agent(kind: &str, value: &str, pane_id: &str) -> AgentInfo {
        host_agent("omp", "omp", "herdr:omp", kind, value, pane_id)
    }

    fn host_agent(
        pane_host: &str,
        session_host: &str,
        source: &str,
        kind: &str,
        value: &str,
        pane_id: &str,
    ) -> AgentInfo {
        AgentInfo {
            agent: Some(pane_host.to_string()),
            agent_session: Some(AgentSession {
                agent: session_host.to_string(),
                kind: kind.to_string(),
                source: source.to_string(),
                value: value.to_string(),
            }),
            agent_status: "working".to_string(),
            cwd: Some("/work".to_string()),
            foreground_cwd: Some("/work".to_string()),
            pane_id: pane_id.to_string(),
            tab_id: "w1:t1".to_string(),
            workspace_id: "w1".to_string(),
        }
    }

    #[test]
    fn joins_path_and_id_references_without_guessing() {
        let now = Utc.timestamp_opt(1, 0).single().unwrap();
        let assignments = vec![
            assignment("path-session", Some("/tmp/path-session.jsonl")),
            assignment("id-session", None),
        ];
        let snapshot = Snapshot {
            agents: vec![
                agent("path", "/tmp/path-session.jsonl", "w1:p1"),
                agent("id", "id-session", "w1:p2"),
                agent("path", "/tmp/unmatched.jsonl", "w1:p3"),
            ],
            tabs: vec![TabInfo {
                tab_id: "w1:t1".to_string(),
                label: "agents".to_string(),
            }],
            workspaces: vec![WorkspaceInfo {
                workspace_id: "w1".to_string(),
                label: "project".to_string(),
                worktree: None,
            }],
        };

        let records = join_snapshot(assignments, snapshot, now);

        assert_eq!(
            records[0].runtime.as_ref().unwrap().locations[0].pane_id,
            "w1:p1"
        );
        assert_eq!(records[0].runtime.as_ref().unwrap().state, "working");
        assert_eq!(records[0].assignment.state.value.to_string(), "working");
        assert_eq!(records[0].assignment.state.updated_at, now);
        assert_eq!(
            records[1].runtime.as_ref().unwrap().locations[0].pane_id,
            "w1:p2"
        );
        assert_eq!(records[0].runtime.as_ref().unwrap().observed_at, now);
    }

    fn snapshot(agents: Vec<AgentInfo>) -> Snapshot {
        Snapshot {
            agents,
            tabs: Vec::new(),
            workspaces: Vec::new(),
        }
    }

    fn panes(record: &DiscoveredAssignment) -> Vec<&str> {
        record
            .runtime
            .as_ref()
            .map(|runtime| {
                runtime
                    .locations
                    .iter()
                    .map(|location| location.pane_id.as_str())
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn joins_any_host_whose_pane_session_and_source_agree() {
        let now = Utc.timestamp_opt(2, 0).single().unwrap();
        let assignments = vec![
            assignment_with_owner("omp-session", Some("/tmp/omp.jsonl"), "omp"),
            assignment_with_owner("pi-session", Some("/tmp/pi.jsonl"), "pi"),
            assignment("other-session", None),
        ];
        let records = join_snapshot(
            assignments,
            snapshot(vec![
                host_agent("omp", "omp", "herdr:omp", "path", "/tmp/omp.jsonl", "w1:p1"),
                host_agent("pi", "pi", "herdr:pi", "path", "/tmp/pi.jsonl", "w1:p2"),
                host_agent(
                    "otherhost",
                    "otherhost",
                    "herdr:otherhost",
                    "id",
                    "other-session",
                    "w1:p3",
                ),
            ]),
            now,
        );

        assert_eq!(panes(&records[0]), vec!["w1:p1"]);
        assert_eq!(panes(&records[1]), vec!["w1:p2"]);
        assert_eq!(panes(&records[2]), vec!["w1:p3"]);
    }

    #[test]
    fn rejects_inconsistent_or_empty_host_labels() {
        let now = Utc.timestamp_opt(3, 0).single().unwrap();
        let assignments = vec![assignment("session", Some("/tmp/session.jsonl"))];
        let mut empty_host =
            host_agent("", "pi", "herdr:pi", "path", "/tmp/session.jsonl", "w1:p4");
        let mut missing_host = host_agent(
            "pi",
            "pi",
            "herdr:pi",
            "path",
            "/tmp/session.jsonl",
            "w1:p5",
        );
        missing_host.agent = None;
        empty_host.agent = Some(String::new());
        let records = join_snapshot(
            assignments,
            snapshot(vec![
                // pane host disagrees with the session host
                host_agent(
                    "pi",
                    "omp",
                    "herdr:omp",
                    "path",
                    "/tmp/session.jsonl",
                    "w1:p1",
                ),
                // source names a different host
                host_agent(
                    "pi",
                    "pi",
                    "herdr:omp",
                    "path",
                    "/tmp/session.jsonl",
                    "w1:p2",
                ),
                // source lacks the herdr prefix
                host_agent("pi", "pi", "pi", "id", "session", "w1:p3"),
                empty_host,
                missing_host,
            ]),
            now,
        );

        assert!(records[0].runtime.is_none());
        assert_eq!(records[0].assignment.state.value.to_string(), "unknown");
    }

    #[test]
    fn rejects_duplicate_session_paths_without_guessing() {
        let now = Utc.timestamp_opt(4, 0).single().unwrap();
        let assignments = vec![
            assignment("first", Some("/tmp/shared.jsonl")),
            assignment("second", Some("/tmp/shared.jsonl")),
        ];
        let records = join_snapshot(
            assignments,
            snapshot(vec![
                host_agent("pi", "pi", "herdr:pi", "path", "/tmp/shared.jsonl", "w1:p1"),
                host_agent("pi", "pi", "herdr:pi", "id", "second", "w1:p2"),
            ]),
            now,
        );

        assert!(records[0].runtime.is_none());
        assert_eq!(panes(&records[1]), vec!["w1:p2"]);
    }
}
