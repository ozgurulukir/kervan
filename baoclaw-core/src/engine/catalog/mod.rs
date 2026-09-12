pub mod entry;
pub mod naming;
pub mod store;

pub use entry::{IndexCategory, IndexEntry, Provenance};
pub use naming::NamingTemplateEngine;
pub use store::{CatalogEvent, CatalogQuery, CatalogStore};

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

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Serialization error: {0}")]
    Serialization(String),
}
