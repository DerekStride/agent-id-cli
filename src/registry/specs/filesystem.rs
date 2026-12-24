use super::super::Registry;
#[path = "behavior.rs"]
mod behavior;
fn test_registry(root: &tempfile::TempDir) -> Registry {
    Registry::new(root.path().to_path_buf())
}
