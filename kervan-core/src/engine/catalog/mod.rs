pub mod deliverable;
pub mod entry;
pub mod event_bus;
pub mod events;
pub mod export;
pub mod federation;
pub mod freshness;
pub mod history;
pub mod layers;
pub mod naming;
pub mod policy;
pub mod projection;
pub mod search;
pub mod store;

pub use deliverable::{
    reconcile_pointers, reconcile_pointers_async, record_deliverable, record_deliverable_async,
    ConflictPolicy, DeliverableOutcome, DeliverableParams, ReconcileReport,
};
pub use entry::{IndexCategory, IndexEntry, Provenance};
pub use event_bus::{CatalogEventEnvelope, FleetEventBus, FleetEventFilter};
pub use events::{
    spawn_data_version_poller, CatalogEventLog, CatalogEventRecord, Compare, EventWatcher,
    InputRef, Precondition, PreconditionFailed, WatchFilter, DEFAULT_MAX_LAG,
};
pub use federation::{FederatedCatalog, FleetStatusReport, ProjectFleetStatus};
pub use freshness::FreshnessEngine;
pub use layers::{default_layers, IndexLayer, LayerRegistry, SyncReport};
pub use naming::{ArtifactRetention, NamingTemplateEngine};
pub use policy::{FreshnessPolicy, FreshnessStatus, StalenessReason};
pub use search::CatalogSearchEngine;
pub use store::{CatalogEvent, CatalogQuery, CatalogStore, FleetVisibility};

/// Errors encountered in catalog operations.
#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error("Invalid URN: {0}")]
    InvalidUrn(String),

    #[error("Unknown category: {0}")]
    UnknownCategory(String),

    #[error("Catalog entry not found: {0}")]
    NotFound(String),

    #[error("Invalid path: {0}")]
    InvalidPath(String),

    #[error("Storage error: {0}")]
    Storage(String),

    #[error("Dependency cycle detected: {0}")]
    DependencyCycle(String),

    #[error(transparent)]
    PreconditionFailed(#[from] events::PreconditionFailed),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Serialization error: {0}")]
    Serialization(String),
}
