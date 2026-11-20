use kervan_core::engine::spec_engine::{
    validate_feature_name, SpecEngine, SpecError, SpecType, SpecWorkflow, TaskStatus,
};
use tempfile::tempdir;

#[test]
fn test_validate_feature_name() {
    // Valid feature names
    assert!(validate_feature_name("my-feature").is_ok());
    assert!(validate_feature_name("feature_123").is_ok());
    assert!(validate_feature_name("SimpleFeature").is_ok());

    // Invalid feature names
    assert!(matches!(
        validate_feature_name(""),
        Err(SpecError::InvalidFeatureName(_))
    ));
    assert!(matches!(
        validate_feature_name("../traversal"),
        Err(SpecError::InvalidFeatureName(_))
    ));
    assert!(matches!(
        validate_feature_name("foo/bar"),
        Err(SpecError::InvalidFeatureName(_))
    ));
    assert!(matches!(
        validate_feature_name("foo\\bar"),
        Err(SpecError::InvalidFeatureName(_))
    ));
    assert!(matches!(
        validate_feature_name("has space"),
        Err(SpecError::InvalidFeatureName(_))
    ));
    assert!(matches!(
        validate_feature_name(".hidden"),
        Err(SpecError::InvalidFeatureName(_))
    ));
}

#[test]
fn test_spec_engine_traversal_rejection() {
    let tmp = tempdir().unwrap();
    let engine = SpecEngine::new(tmp.path().to_path_buf());

    let res = engine.create_spec(
        "../../etc/passwd",
        SpecWorkflow::RequirementsFirst,
        SpecType::Feature,
    );
    assert!(matches!(res, Err(SpecError::InvalidFeatureName(_))));

    let res = engine.get_spec("../bad");
    assert!(matches!(res, Err(SpecError::InvalidFeatureName(_))));

    let res = engine.get_task("../bad", "1.1");
    assert!(matches!(res, Err(SpecError::InvalidFeatureName(_))));
}

#[test]
fn test_spec_engine_get_task_and_not_found() {
    let tmp = tempdir().unwrap();
    let engine = SpecEngine::new(tmp.path().to_path_buf());

    engine
        .create_spec(
            "auth-feature",
            SpecWorkflow::RequirementsFirst,
            SpecType::Feature,
        )
        .unwrap();

    let tasks_md = r#"# Tasks: auth-feature

- [ ] 1. Core Authentication
  - [ ] 1.1 Implement password hash _Requirements: 1.1_
  - [x] 1.2 Implement session token _Requirements: 1.2_
- [ ] 2. UI Pages
  - [ ] 2.1 Login form
"#;

    engine
        .write_phase_doc("auth-feature", "tasks", tasks_md)
        .unwrap();

    // Query existing task 1.1
    let task = engine.get_task("auth-feature", "1.1").unwrap();
    assert_eq!(task.id, "1.1");
    assert_eq!(
        task.description,
        "Implement password hash _Requirements: 1.1_"
    );
    assert_eq!(task.status, TaskStatus::NotStarted);

    // Query completed task 1.2
    let task = engine.get_task("auth-feature", "1.2").unwrap();
    assert_eq!(task.id, "1.2");
    assert_eq!(task.status, TaskStatus::Completed);

    // Query non-existent task 9.9
    let err = engine.get_task("auth-feature", "9.9").unwrap_err();
    assert!(matches!(err, SpecError::TaskNotFound(id) if id == "9.9"));
}
