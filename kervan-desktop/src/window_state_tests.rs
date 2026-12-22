use super::*;

fn sample() -> WindowBounds {
    WindowBounds {
        x: 120,
        y: 80,
        width: 1100,
        height: 800,
        maximized: false,
    }
}

#[test]
fn window_bounds_round_trip_through_a_tempdir_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("nested").join("desktop-window.json");
    save_to(&path, &sample()).expect("save bounds");
    assert_eq!(load_from(&path), Some(sample()));
}

#[test]
fn window_bounds_missing_or_malformed_files_load_as_none() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = dir.path().join("absent.json");
    assert_eq!(load_from(&missing), None);

    let malformed = dir.path().join("bad.json");
    std::fs::write(&malformed, "not json").expect("write malformed");
    assert_eq!(load_from(&malformed), None);

    let zero_sized = dir.path().join("zero.json");
    std::fs::write(&zero_sized, r#"{"x":0,"y":0,"width":0,"height":0}"#).expect("write zero-sized");
    assert_eq!(load_from(&zero_sized), None);
}

#[test]
fn window_bounds_legacy_files_without_maximized_still_load() {
    let dir = tempfile::tempdir().expect("tempdir");
    let legacy = dir.path().join("legacy.json");
    std::fs::write(&legacy, r#"{"x":10,"y":20,"width":900,"height":600}"#).expect("write legacy");
    assert_eq!(
        load_from(&legacy),
        Some(WindowBounds {
            x: 10,
            y: 20,
            width: 900,
            height: 600,
            maximized: false,
        })
    );

    let maximized = dir.path().join("maximized.json");
    std::fs::write(
        &maximized,
        r#"{"x":0,"y":0,"width":1920,"height":1040,"maximized":true}"#,
    )
    .expect("write maximized");
    assert_eq!(
        load_from(&maximized).map(|b| b.maximized),
        Some(true),
        "maximized flag must round-trip"
    );
}

#[test]
fn window_bounds_refuse_the_empty_sentinel_path() {
    let empty = Path::new("");
    assert_eq!(load_from(empty), None);
    assert!(
        save_to(empty, &sample()).is_err(),
        "saving onto the empty sentinel must fail instead of inventing a cwd-relative file"
    );
}
