//! The `.reported.json` marker: the names previous boots announced.
//!
//! Read on every scan, written only by a boot that had news. A torn marker
//! would read as "nothing was ever announced" and re-announce the whole
//! history, so the write is temp-plus-rename.

use std::path::Path;

/// Marker file name (never read as an artifact — it fails the name check).
pub(super) const MARKER_FILE: &str = ".reported.json";

pub(super) fn read(path: &Path) -> Vec<String> {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|value| {
            value
                .get("reported")
                .and_then(|list| list.as_array())
                .map(|list| {
                    list.iter()
                        .filter_map(|item| item.as_str().map(str::to_string))
                        .collect()
                })
        })
        .unwrap_or_default()
}

/// Write the marker atomically: a crash mid-write must not leave a torn file
/// that reads as "nothing has been reported" and re-announces everything.
pub(super) fn write(marker: &Path, names: &[String]) {
    let Ok(bytes) = serde_json::to_vec_pretty(&serde_json::json!({ "reported": names })) else {
        return;
    };
    let tmp = marker.with_extension(format!("tmp-{}", std::process::id()));
    if std::fs::write(&tmp, &bytes).is_err() {
        return;
    }
    let _ = crate::platform::perms::secure_file(&tmp);
    if std::fs::rename(&tmp, marker).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}
