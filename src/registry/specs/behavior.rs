use super::test_registry;
#[test]
fn generated_identity_has_canonical_parts() {
    let root = tempfile::tempdir().unwrap();
    let registry = test_registry(&root);
    let assignment = registry
        .register("session-1", Some("Oak"), "Darkwood")
        .unwrap();

    assert_eq!(assignment.family_name, "Oak");
    assert_eq!(assignment.realm, "Darkwood");
    assert_eq!(
        assignment.slug,
        format!(
            "{}-oak-darkwood",
            assignment.first_name.to_ascii_lowercase()
        )
    );
    assert_eq!(
        assignment.name,
        format!("{} Oak of Darkwood", assignment.first_name)
    );
}

#[test]
fn unsafe_session_ids_are_rejected() {
    let root = tempfile::tempdir().unwrap();
    let registry = test_registry(&root);
    let error = registry
        .register("../escape", None, "Darkwood")
        .unwrap_err();
    assert!(error.to_string().contains("filename-safe"));
}

#[test]
fn lookup_accepts_session_name_and_slug() {
    let root = tempfile::tempdir().unwrap();
    let registry = test_registry(&root);
    let assignment = registry
        .register("session-lookup", Some("Oak"), "Darkwood")
        .unwrap();

    assert_eq!(registry.lookup(&assignment.session_id).unwrap(), assignment);
    assert_eq!(registry.lookup(&assignment.name).unwrap(), assignment);
    assert_eq!(registry.lookup(&assignment.slug).unwrap(), assignment);
}

#[test]
fn registering_a_session_updates_existing_identity() {
    let root = tempfile::tempdir().unwrap();
    let registry = test_registry(&root);
    let first = registry.register("session-1", None, "Darkwood").unwrap();
    let second = registry.register("session-1", None, "Darkwood").unwrap();

    assert_eq!(second.name, first.name);
    assert_eq!(second.session_id, first.session_id);
    assert_eq!(second.created_at, first.created_at);
    assert!(second.updated_at >= first.updated_at);
}

#[test]
fn lookup_requires_a_registered_session() {
    let root = tempfile::tempdir().unwrap();
    let registry = test_registry(&root);
    let error = registry.lookup("missing").unwrap_err();
    assert!(error.to_string().contains("no identity found"));
}
