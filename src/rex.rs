use std::{collections::HashMap, env, process::Command};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{activity::ActivityState, herdr::DiscoveredAssignment};

const REX_OWNER: &str = "rex";
const COMMAND_TIMEOUT: &str = "2s";

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RexProjection {
    pub session_id: String,
    pub host_id: String,
    pub block_id: String,
    pub window_id: String,
    pub window_label: String,
    pub block_label: String,
    pub state: String,
    pub statuses: Vec<Value>,
    pub observed_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
struct RexStatus {
    records: Vec<RexStatusRecord>,
}

#[derive(Debug, Deserialize)]
struct RexStatusRecord {
    state: String,
    updated_at: DateTime<Utc>,
}

pub fn augment_discovery(
    assignments: Vec<DiscoveredAssignment>,
    include_all: bool,
) -> Vec<DiscoveredAssignment> {
    if env::var("REX_BLOCK")
        .ok()
        .filter(|value| !value.is_empty())
        .is_none()
        || !assignments.iter().any(|record| {
            record
                .assignment
                .extensions
                .get(REX_OWNER)
                .is_some_and(|metadata| metadata.data.is_object())
        })
    {
        return assignments;
    }
    match current_session() {
        Ok((session_id, view)) => join_session(assignments, include_all, &session_id, &view),
        Err(error) => {
            eprintln!("agent-id: unable to enrich discover from Rex: {error}");
            assignments
        }
    }
}

fn current_session() -> anyhow::Result<(String, Value)> {
    let view = rex_json(&["session", "inspect", "--json"])?;
    let session_id = view["session_id"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("Rex session inspect omitted session_id"))?;
    Ok((session_id, view))
}

fn join_session(
    mut records: Vec<DiscoveredAssignment>,
    include_all: bool,
    session_id: &str,
    view: &Value,
) -> Vec<DiscoveredAssignment> {
    let mut reference_counts = HashMap::new();
    for record in &records {
        let Some(data) = record
            .assignment
            .extensions
            .get(REX_OWNER)
            .and_then(|metadata| metadata.data.as_object())
        else {
            continue;
        };
        if data.get("session_id").and_then(Value::as_str) == Some(session_id) {
            if let (Some(host_id), Some(block_id)) = (
                data.get("host_id").and_then(Value::as_str),
                data.get("block_id").and_then(Value::as_str),
            ) {
                *reference_counts
                    .entry((host_id.to_string(), block_id.to_string()))
                    .or_insert(0usize) += 1;
            }
        }
    }
    for record in &mut records {
        let Some(data) = record
            .assignment
            .extensions
            .get(REX_OWNER)
            .and_then(|metadata| metadata.data.as_object())
        else {
            continue;
        };
        if data.get("session_id").and_then(Value::as_str) != Some(session_id) {
            continue;
        }
        let (Some(block_id), Some(expected_host)) = (
            data.get("block_id")
                .and_then(Value::as_str)
                .map(str::to_string),
            data.get("host_id")
                .and_then(Value::as_str)
                .map(str::to_string),
        ) else {
            continue;
        };
        if reference_counts.get(&(expected_host.clone(), block_id.clone())) != Some(&1) {
            continue;
        }
        match live_projection(view, session_id, &block_id, &expected_host) {
            Ok(Some((projection, state))) => {
                record.assignment.state = state;
                record.rex = Some(projection);
            }
            Ok(None) => {}
            Err(error) => eprintln!("agent-id: unable to enrich discover from Rex: {error}"),
        }
    }
    if include_all {
        records
    } else {
        records
            .into_iter()
            .filter(|record| record.rex.is_some())
            .collect()
    }
}

fn live_projection(
    view: &Value,
    session_id: &str,
    block_id: &str,
    expected_host: &str,
) -> anyhow::Result<Option<(RexProjection, ActivityState)>> {
    let mut found = None;
    for window in view["windows"].as_array().into_iter().flatten() {
        let window_id = window["window_id"].as_str().unwrap_or_default();
        let window_label = window["label"].as_str().unwrap_or_default();
        for layer in window["layers"].as_array().into_iter().flatten() {
            for block in layer["blocks"].as_array().into_iter().flatten() {
                if block["block_id"].as_str() != Some(block_id) {
                    continue;
                }
                let Some(host_id) = block["host_id"].as_str() else {
                    continue;
                };
                if host_id != expected_host {
                    continue;
                }
                let status_value = rex_json(&[
                    "block",
                    "call",
                    "-s",
                    session_id,
                    "-b",
                    block_id,
                    "program_status",
                ])?;
                let status: RexStatus = serde_json::from_value(status_value.clone())?;
                let observed_at = Utc::now();
                let latest = status
                    .records
                    .into_iter()
                    .max_by_key(|status| status.updated_at);
                let state = latest
                    .as_ref()
                    .map(|status| ActivityState::from_external(&status.state, status.updated_at))
                    .unwrap_or_else(|| ActivityState::unknown(observed_at));
                let projection = RexProjection {
                    session_id: session_id.to_string(),
                    host_id: host_id.to_string(),
                    block_id: block_id.to_string(),
                    window_id: window_id.to_string(),
                    window_label: window_label.to_string(),
                    block_label: block["label"].as_str().unwrap_or_default().to_string(),
                    state: latest
                        .map(|status| status.state)
                        .unwrap_or_else(|| "unknown".to_string()),
                    statuses: status_value["records"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default(),
                    observed_at,
                };
                found = Some((projection, state));
            }
        }
    }
    Ok(found)
}

fn rex_json(args: &[&str]) -> anyhow::Result<Value> {
    let output = Command::new("rex")
        .args(["--timeout", COMMAND_TIMEOUT])
        .args(args)
        .output()?;
    if !output.status.success() {
        anyhow::bail!(
            "rex {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr[..output.stderr.len().min(64 * 1024)]).trim()
        );
    }
    if output.stdout.len() > 16 * 1024 * 1024 {
        anyhow::bail!("rex {} output exceeds 16 MiB", args.join(" "));
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}
