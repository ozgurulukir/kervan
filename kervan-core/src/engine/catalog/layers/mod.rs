use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use super::entry::{IndexCategory, IndexEntry};
use super::policy::FreshnessStatus;
use super::CatalogError;

pub mod artifacts;
pub mod memory;
pub mod plugins;
pub mod prompts;
pub mod skills;

pub use artifacts::ArtifactLayer;
pub use memory::MemoryLayer;
pub use plugins::PluginMcpLayer;
pub use prompts::PromptDagLayer;
pub use skills::SkillLayer;

/// Pluggable ecosystem adapter interface for catalog indexing,
/// freshness checking, and resource lifecycle management.
#[async_trait]
pub trait IndexLayer: Send + Sync {
    /// Returns the category handled by this layer.
    fn category(&self) -> IndexCategory;

    /// Scan and discover items in the project workspace or user home.
    async fn scan(&self, project_root: &Path) -> Result<Vec<IndexEntry>, CatalogError>;

    /// Evaluate freshness of an entry managed by this layer.
    async fn check_freshness(&self, entry: &IndexEntry, project_root: &Path) -> FreshnessStatus;

    /// Clean up or prune orphaned resources.
    async fn prune(&self, entry: &IndexEntry, project_root: &Path) -> Result<(), CatalogError>;
}

/// Statistics reported after running a synchronization across catalog layers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReport {
    pub scanned: usize,
    pub registered: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub errors: Vec<String>,
}

/// Container and coordinator for all registered catalog layers.
#[derive(Default)]
pub struct LayerRegistry {
    layers: HashMap<IndexCategory, Arc<dyn IndexLayer>>,
}

impl LayerRegistry {
    pub fn new() -> Self {
        Self {
            layers: HashMap::new(),
        }
    }

    /// Register a layer adapter. Replaces any existing layer for the same category.
    pub fn register(&mut self, layer: Arc<dyn IndexLayer>) {
        self.layers.insert(layer.category(), layer);
    }

    /// Get a registered layer by category.
    pub fn get(&self, category: IndexCategory) -> Option<Arc<dyn IndexLayer>> {
        self.layers.get(&category).cloned()
    }

    /// Get all registered layers.
    pub fn all(&self) -> Vec<Arc<dyn IndexLayer>> {
        self.layers.values().cloned().collect()
    }
}

/// Instantiate the full suite of default ecosystem layers.
pub fn default_layers() -> Vec<Arc<dyn IndexLayer>> {
    vec![
        Arc::new(ArtifactLayer::new()),
        Arc::new(SkillLayer::new()),
        Arc::new(PromptDagLayer::new()),
        Arc::new(PluginMcpLayer::new()),
        Arc::new(MemoryLayer::new()),
    ]
}
