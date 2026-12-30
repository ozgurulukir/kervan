//! Fleet-wide catalog status aggregation across all registered workspaces.

mod fleet_status_report;

pub use fleet_status_report::{FleetStatusReport, ProjectFleetStatus};

use futures::stream::{self, StreamExt};
use std::future::Future;
use std::path::PathBuf;

use crate::engine::catalog::entry::IndexEntry;
use crate::engine::catalog::policy::FreshnessStatus;
use crate::engine::catalog::store::{CatalogStore, FleetVisibility};
use crate::engine::catalog::CatalogError;
use crate::engine::projects::ProjectEntry;

use super::FederatedCatalog;

/// Upper bound on concurrent cross-project catalog/memory I/O operations.
pub const FLEET_IO_CONCURRENCY: usize = 8;

struct ReadyProject {
    store: CatalogStore,
    entries: Vec<IndexEntry>,
}

enum ProjectResolution {
    LocalOnly,
    Unavailable,
    Ready(Box<ReadyProject>),
}

struct ProjectSnapshot {
    proj: ProjectEntry,
    slug: String,
    cwd_path: PathBuf,
    resolution: ProjectResolution,
}

struct FreshnessWork {
    project_index: usize,
    entry: IndexEntry,
    cwd_path: PathBuf,
    store: CatalogStore,
}

/// Run fleet-wide checks with a single global bound of `FLEET_IO_CONCURRENCY`
/// in-flight futures, preserving input order so downstream aggregation stays
/// deterministic.
pub async fn bounded_fleet_checks<T, R, F, Fut>(work: Vec<T>, check: F) -> Vec<R>
where
    F: Fn(T) -> Fut,
    Fut: Future<Output = R>,
{
    stream::iter(work)
        .map(|item| {
            let check = &check;
            async move { check(item).await }
        })
        .buffered(FLEET_IO_CONCURRENCY)
        .collect()
        .await
}

fn project_status_without_checks(snap: &ProjectSnapshot, reason: &str) -> ProjectFleetStatus {
    ProjectFleetStatus {
        project_slug: snap.slug.clone(),
        project_id: snap.proj.id.clone(),
        cwd: snap.proj.cwd.clone(),
        description: snap.proj.description.clone(),
        artifact_count: 0,
        fresh_count: 0,
        stale_count: 0,
        stale_reasons: vec![reason.to_string()],
        last_updated: None,
    }
}

/// Query and aggregate fleet-wide deliverable status across all registered projects.
pub async fn aggregate_fleet_status(
    coordinator: &FederatedCatalog,
) -> Result<FleetStatusReport, CatalogError> {
    aggregate_fleet_status_with_check(coordinator, |store, entry, cwd| async move {
        store.check_freshness_local(&entry, &cwd, None).await
    })
    .await
}

/// Same aggregation as `aggregate_fleet_status`, with an injectable freshness
/// check so concurrency and ordering can be pinned hermetically.
pub async fn aggregate_fleet_status_with_check<F, Fut>(
    coordinator: &FederatedCatalog,
    check: F,
) -> Result<FleetStatusReport, CatalogError>
where
    F: Fn(CatalogStore, IndexEntry, PathBuf) -> Fut,
    Fut: Future<Output = FreshnessStatus>,
{
    let projects = coordinator.registry().list().await;

    // Phase 1: resolve stores and snapshot entries in registry order.
    let snapshots = stream::iter(projects)
        .map(|proj| async move {
            let cwd_path = PathBuf::from(&proj.cwd);
            let slug = proj
                .cwd
                .trim_end_matches(['/', '\\'])
                .rsplit(['/', '\\'])
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or(&proj.id)
                .to_string();

            let store_res = if let (Some(local_slug), Some(local_store)) =
                (coordinator.local_slug(), coordinator.local_store())
            {
                if local_slug.eq_ignore_ascii_case(&slug)
                    || local_slug.eq_ignore_ascii_case(&proj.id)
                {
                    Ok(local_store.clone())
                } else {
                    coordinator.get_store_for_project(&proj.id).await
                }
            } else {
                coordinator.get_store_for_project(&proj.id).await
            };

            let resolution = match store_res {
                Ok(store) => {
                    // #208 W7: a local-only workspace never leaks entries into
                    // fleet aggregates — it reports as fleet-absent.
                    if store.fleet_visibility() == FleetVisibility::LocalOnly {
                        ProjectResolution::LocalOnly
                    } else {
                        ProjectResolution::Ready(Box::new(ReadyProject {
                            entries: store.list_all().await,
                            store,
                        }))
                    }
                }
                Err(_) => ProjectResolution::Unavailable,
            };

            ProjectSnapshot {
                proj,
                slug,
                cwd_path,
                resolution,
            }
        })
        .buffered(FLEET_IO_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;

    // Phase 2: flatten every project's entries into one globally bounded stream.
    let work = snapshots
        .iter()
        .enumerate()
        .flat_map(|(project_index, snap)| match &snap.resolution {
            ProjectResolution::Ready(ready) => ready
                .entries
                .iter()
                .map(move |entry| FreshnessWork {
                    project_index,
                    entry: entry.clone(),
                    cwd_path: snap.cwd_path.clone(),
                    store: ready.store.clone(),
                })
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        })
        .collect::<Vec<_>>();

    let checks = bounded_fleet_checks(work, |item| {
        let check = &check;
        async move {
            let status = check(item.store, item.entry.clone(), item.cwd_path).await;
            (item.project_index, item.entry, status)
        }
    })
    .await;

    let mut per_project: Vec<Vec<(IndexEntry, FreshnessStatus)>> =
        (0..snapshots.len()).map(|_| Vec::new()).collect();
    for (project_index, entry, status) in checks {
        per_project[project_index].push((entry, status));
    }

    // Phase 3: fold ordered results into the final report.
    let statuses = snapshots
        .into_iter()
        .zip(per_project)
        .map(|(snap, checks)| match &snap.resolution {
            ProjectResolution::LocalOnly => {
                project_status_without_checks(&snap, "Fleet visibility: local-only")
            }
            ProjectResolution::Unavailable => {
                project_status_without_checks(&snap, "Catalog not initialized")
            }
            ProjectResolution::Ready(ready) => {
                let artifact_count = ready.entries.len();
                let mut fresh_count = 0;
                let mut stale_count = 0;
                let mut stale_reasons = Vec::new();
                let mut last_updated = None;

                for (entry, status) in checks {
                    if last_updated.is_none() || Some(entry.updated_at.to_rfc3339()) > last_updated
                    {
                        last_updated = Some(entry.updated_at.to_rfc3339());
                    }

                    if status.is_fresh() {
                        fresh_count += 1;
                    } else {
                        stale_count += 1;
                        match status {
                            FreshnessStatus::Stale(reason) => {
                                stale_reasons.push(format!("{}: {:?}", entry.urn, reason));
                            }
                            FreshnessStatus::Expired {
                                elapsed_secs,
                                ttl_secs,
                            } => {
                                stale_reasons.push(format!(
                                    "{}: expired ({}s > {}s)",
                                    entry.urn, elapsed_secs, ttl_secs
                                ));
                            }
                            FreshnessStatus::Dirty { upstream_urns } => {
                                stale_reasons.push(format!(
                                    "{}: dirty upstream ({})",
                                    entry.urn,
                                    upstream_urns.join(", ")
                                ));
                            }
                            FreshnessStatus::Missing => {
                                stale_reasons
                                    .push(format!("{}: file missing from disk", entry.urn));
                            }
                            FreshnessStatus::Fresh => {}
                        }
                    }
                }

                ProjectFleetStatus {
                    project_slug: snap.slug,
                    project_id: snap.proj.id,
                    cwd: snap.proj.cwd,
                    description: snap.proj.description,
                    artifact_count,
                    fresh_count,
                    stale_count,
                    stale_reasons,
                    last_updated,
                }
            }
        })
        .collect();

    let mut report = FleetStatusReport::new(statuses);
    // #208 W5: the fleet fold's sha-deduped artifact count rides the
    // report so operators see the fleet-wide logical total, not just the
    // per-workspace sums (which double-count transferred artifacts).
    report.total_logical_artifacts = coordinator.fleet_fold_len();
    Ok(report)
}
