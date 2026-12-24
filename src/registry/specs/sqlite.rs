use super::super::Registry;
#[path = "behavior.rs"]
mod behavior;
fn test_registry(root: &tempfile::TempDir) -> Registry {
    Registry {
        backend: std::sync::Arc::new(super::super::storage::Sqlite(
            root.path().join("registry.sqlite3"),
        )),
    }
}
