// Mesh state paths helper (split from mesh.rs).
use super::*;

pub(crate) fn get_state_paths(shared: &SharedState) -> (std::path::PathBuf, std::path::PathBuf) {
    let cfg = shared.config().mesh;
    let state_dir = kervan_core::mesh::resolve_mesh_state_dir(Some(&cfg));
    kervan_core::mesh::mesh_state_paths(&state_dir)
}
