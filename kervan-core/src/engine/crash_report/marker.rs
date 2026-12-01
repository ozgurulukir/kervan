//! The `.reported.json` marker: the names previous boots announced.
//!
//! Read on every scan, written only by a boot that had news. A torn marker
//! would read as "nothing was ever announced" and re-announce the whole
//! history, so the write is temp-plus-rename.

use std::io::Read;
use std::path::Path;

/// Marker file name (never read as an artifact — it fails the name check).
pub(super) const MARKER_FILE: &str = ".reported.json";

/// Bound on the marker read. A genuine marker is a few KiB (at most
/// `MAX_REMEMBERED` names); anything larger is corrupt or hand-edited and must
/// not allocate without bound on the boot path.
const MAX_MARKER_BYTES: u64 = 64 * 1024;

pub(super) fn read(path: &Path) -> Vec<String> {
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let mut bytes = Vec::new();
    if file.take(MAX_MARKER_BYTES).read_to_end(&mut bytes).is_err() {
        return Vec::new();
    }
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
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
