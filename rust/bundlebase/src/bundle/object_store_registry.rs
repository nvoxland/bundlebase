//! The DataFusion object-store registry of a bundle.
//!
//! DataFusion's default registry knows only `file://`. A file scan asks the
//! runtime for the store of its URL, so without this registry a data block on
//! `s3://`, `gs://`, `az://` or a custom scheme cannot be scanned. This registry
//! answers an unknown URL by building the store through `bundlebase-io`, with
//! the bundle's own configuration (credentials, endpoint, region).

use crate::ConfigProvider;
use crate::io::object_store_for_url;
use datafusion::error::{DataFusionError, Result};
use datafusion::execution::object_store::{DefaultObjectStoreRegistry, ObjectStoreRegistry};
use object_store::ObjectStore;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::Arc;
use url::Url;

pub(crate) struct BundleObjectStoreRegistry {
    /// Stores registered by name: `file://`, plus `memory://` and `empty://`.
    registered: DefaultObjectStoreRegistry,
    /// Stores built on demand, by `scheme://authority`.
    resolved: RwLock<HashMap<String, Arc<dyn ObjectStore>>>,
    config: Arc<dyn ConfigProvider>,
}

impl std::fmt::Debug for BundleObjectStoreRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BundleObjectStoreRegistry")
            .field("registered", &self.registered)
            .field("resolved", &self.resolved.read().keys().collect::<Vec<_>>())
            .finish()
    }
}

impl BundleObjectStoreRegistry {
    pub(crate) fn new(config: Arc<dyn ConfigProvider>) -> Self {
        Self {
            registered: DefaultObjectStoreRegistry::new(),
            resolved: RwLock::new(HashMap::new()),
            config,
        }
    }

    /// Forget the stores built on demand, so the next lookup uses the current
    /// configuration. Call this when the configuration changes.
    pub(crate) fn clear_resolved(&self) {
        self.resolved.write().clear();
    }
}

fn store_key(url: &Url) -> String {
    format!("{}://{}", url.scheme(), url.authority())
}

impl ObjectStoreRegistry for BundleObjectStoreRegistry {
    fn register_store(
        &self,
        url: &Url,
        store: Arc<dyn ObjectStore>,
    ) -> Option<Arc<dyn ObjectStore>> {
        self.registered.register_store(url, store)
    }

    fn deregister_store(&self, url: &Url) -> Result<Arc<dyn ObjectStore>> {
        self.registered.deregister_store(url)
    }

    fn get_store(&self, url: &Url) -> Result<Arc<dyn ObjectStore>> {
        if let Ok(store) = self.registered.get_store(url) {
            return Ok(store);
        }
        let key = store_key(url);
        if let Some(store) = self.resolved.read().get(&key) {
            return Ok(Arc::clone(store));
        }
        let store =
            object_store_for_url(url, self.config.as_ref()).map_err(DataFusionError::External)?;
        self.resolved.write().insert(key, Arc::clone(&store));
        Ok(store)
    }
}
