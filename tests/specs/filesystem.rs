use serde_json::Value;
use tempfile::TempDir;

const BACKEND: &str = "filesystem";

#[path = "behavior.rs"]
mod behavior;

fn persisted_record(root: &TempDir, session: &str) -> String {
    assert!(!root.path().join("registry.sqlite3").exists());
    std::fs::read_to_string(root.path().join(format!("by-session/{session}.json"))).unwrap()
}
fn replace_legacy_record(root: &TempDir, persisted: &Value) {
    std::fs::write(
        root.path().join("by-session/legacy-state.json"),
        persisted.to_string(),
    )
    .unwrap();
}
fn assert_released(root: &TempDir, slug: &str) {
    for name in [slug.to_owned(), format!("{slug}.json")] {
        assert!(!root.path().join("by-name").join(name).exists());
    }
}
fn claim_count(root: &TempDir) -> usize {
    std::fs::read_dir(root.path().join("by-name"))
        .unwrap()
        .count()
}
