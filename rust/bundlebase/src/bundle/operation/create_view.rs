use crate::bundle::bundle_schema::BundleSchema;
use crate::bundle::commit::BundleCommit;
use crate::bundle::operation::{AnyOperation, BundleChange, FilterOp, Operation};
use crate::bundle::META_DIR;
use crate::data::ObjectId;
use crate::io::write_yaml;
use crate::{Bundle, BundleBuilder, BundleFacade, BundlebaseError};
use datafusion::common::DataFusionError;
use datafusion::execution::context::SessionContext;
use datafusion::prelude::DataFrame;
use log::debug;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CreateViewOp {
    pub name: String,
    pub id: ObjectId,
    /// The view's filter SQL, persisted on the parent bundle so the view
    /// can be re-materialized on a recipient that received the bundle via
    /// `EXPORT EMPTY` + tar (which strips the per-view sub-bundle dirs).
    /// Empty for manifests written before the field was added; in that
    /// case `Bundle::view()` falls back to opening the on-disk
    /// `view_<id>/` sub-bundle.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sql: String,
}

impl CreateViewOp {
    /// Setup a view from an SQL statement.
    ///
    /// The SQL statement defines the view's query. The view will be stored
    /// in a subdirectory of the parent bundle.
    ///
    /// Returns the CreateViewOp and the view's BundleBuilder.
    pub async fn setup(
        name: &str,
        sql: &str,
        parent_builder: &BundleBuilder,
    ) -> Result<(Self, Arc<BundleBuilder>), BundlebaseError> {
        debug!("Setting up view '{}' with SQL: {}", name, sql);

        // 1. Generate view ID
        let view_id = ObjectId::generate();
        debug!("Generated view ID: {}", view_id);

        // 2. Create a FilterOp from the SQL
        let filter_op = FilterOp::new(sql.to_string(), vec![]);
        let operations: Vec<AnyOperation> = vec![AnyOperation::Filter(filter_op)];
        debug!("Created FilterOp for view");

        // 3. Create view builder by extending parent to view location
        // This handles bundle cloning, config preservation, and directory setup
        let view_dir_path = parent_builder
            .data_dir()
            .writable_subdir(&format!("view_{}", view_id))?
            .url()
            .to_string();

        let view_builder = BundleBuilder::extend(
            Arc::new(parent_builder.bundle().clone()),
            Some(&view_dir_path),
        )
        .await?;

        // Note: We do NOT apply operations to the view bundle during setup.
        // Operations are stored in the commit file and will be applied when
        // the view is opened via Bundle::open().

        // 4. Write view manifest files
        // We manually write init and commit files since we can't access private
        // status/do_change APIs. This follows the same pattern as commit() but
        // simplified for the view creation case.

        // Get timestamp and author
        let now = std::time::SystemTime::now();
        let timestamp = {
            use chrono::DateTime;
            let datetime: DateTime<chrono::Utc> = now.into();
            datetime.format("%Y-%m-%dT%H:%M:%SZ").to_string()
        };

        let author = std::env::var("BUNDLEBASE_AUTHOR")
            .unwrap_or_else(|_| std::env::var("USER").unwrap_or_else(|_| "unknown".to_string()));

        // Create commit structure
        let commit = BundleCommit {
            url: None,
            data_dir: None,
            message: format!("View: {}", name),
            author,
            timestamp,
            changes: vec![BundleChange {
                id: Uuid::new_v4(),
                description: format!("Define view '{}'", name),
                operations: operations.clone(),
                suppress_auto_reindex: false,
            }],
        };

        // Write commit and init files to view manifest directory
        let manifest_dir = view_builder.data_dir().writable_subdir(META_DIR)?;

        // Write commit: 00001{hash}.yaml
        let yaml = serde_yaml_ng::to_string(&commit)?;
        let mut hasher = Sha256::new();
        hasher.update(yaml.as_bytes());
        let hash_bytes = hasher.finalize();
        let hash_hex = hex::encode(hash_bytes);
        let hash_short = &hash_hex[..12];

        let filename = format!("00001{}.yaml", hash_short);
        let data = bytes::Bytes::from(yaml);
        let stream = futures::stream::iter(vec![Ok::<_, std::io::Error>(data)]);
        manifest_dir
            .writable_file(&filename)?
            .write_stream(Box::pin(stream))
            .await?;
        debug!(
            "Wrote view commit: {} with {} operations",
            filename,
            operations.len()
        );

        // Write init commit with VIEW field
        use crate::bundle::init::{InitCommit, INIT_FILENAME};
        let init = InitCommit::new_view(&view_id.to_string());
        write_yaml(manifest_dir.writable_file(INIT_FILENAME)?.as_ref(), &init).await?;
        debug!("Wrote init commit with VIEW={}", view_id);

        debug!("View '{}' created at {}", name, view_dir_path);

        Ok((
            CreateViewOp {
                name: name.to_string(),
                id: view_id,
                sql: sql.to_string(),
            },
            view_builder,
        ))
    }

    /// Write the view sub-bundle's `_bundlebase/init.yaml` +
    /// `_bundlebase/00001<hash>.yaml` files into the parent bundle's
    /// `view_<id>/` subdir from a stored SQL string. Used as a
    /// lazy-materialization fallback in `Bundle::view()` when a
    /// recipient received the parent via `EXPORT EMPTY` + tar (which
    /// strips the per-view directories) and the view's `CreateViewOp`
    /// is the only surviving record of the view's SQL.
    ///
    /// Mirrors the file-writing tail of `setup()` exactly; the only
    /// difference is the source of the writable data-dir (parent
    /// bundle vs. parent builder).
    pub async fn materialize_view_dir(
        name: &str,
        view_id: ObjectId,
        sql: &str,
        parent: &Bundle,
    ) -> Result<(), BundlebaseError> {
        debug!(
            "Materializing missing view sub-bundle '{}' ({}) with SQL: {}",
            name, view_id, sql
        );

        let view_dir = parent
            .data_dir()
            .writable_subdir(&format!("view_{}", view_id))?;
        let manifest_dir = view_dir.writable_subdir(META_DIR)?;

        let filter_op = FilterOp::new(sql.to_string(), vec![]);
        let operations: Vec<AnyOperation> = vec![AnyOperation::Filter(filter_op)];

        // Deterministic content: fixed timestamp + author + UUID derived
        // from (view_id, sql). Two recipients lazy-materializing the same
        // view get byte-identical commit YAML, so the hashed filename
        // matches and concurrent calls write the same bytes (race-safe).
        let timestamp = "1970-01-01T00:00:00Z".to_string();
        let author = "bundlebase".to_string();
        let mut id_hasher = Sha256::new();
        id_hasher.update(b"bundlebase-view-materialize-v1");
        id_hasher.update(view_id.to_string().as_bytes());
        id_hasher.update(sql.as_bytes());
        let id_bytes = id_hasher.finalize();
        let mut uuid_bytes = [0u8; 16];
        uuid_bytes.copy_from_slice(&id_bytes[..16]);
        let change_id = Uuid::from_bytes(uuid_bytes);

        let commit = BundleCommit {
            url: None,
            data_dir: None,
            message: format!("View: {}", name),
            author,
            timestamp,
            changes: vec![BundleChange {
                id: change_id,
                description: format!("Define view '{}'", name),
                operations: operations.clone(),
                suppress_auto_reindex: false,
            }],
        };

        let yaml = serde_yaml_ng::to_string(&commit)?;
        let mut hasher = Sha256::new();
        hasher.update(yaml.as_bytes());
        let hash_hex = hex::encode(hasher.finalize());
        let hash_short = &hash_hex[..12];
        let filename = format!("00001{}.yaml", hash_short);
        let data = bytes::Bytes::from(yaml);
        let stream = futures::stream::iter(vec![Ok::<_, std::io::Error>(data)]);
        manifest_dir
            .writable_file(&filename)?
            .write_stream(Box::pin(stream))
            .await?;

        use crate::bundle::init::{InitCommit, INIT_FILENAME};
        let init = InitCommit::new_view(&view_id.to_string());
        write_yaml(manifest_dir.writable_file(INIT_FILENAME)?.as_ref(), &init).await?;

        Ok(())
    }
}

impl Operation for CreateViewOp {
    fn describe(&self) -> String {
        format!("CREATE VIEW: '{}'", self.name)
    }

    fn replay_conflict(&self, bundle: &Bundle) -> Option<String> {
        bundle
            .views
            .read()
            .contains_key(&self.name)
            .then(|| format!("a view named '{}' already exists", self.name))
    }

    async fn check(&self, bundle: &Bundle) -> Result<(), BundlebaseError> {
        // Check view name doesn't already exist
        let views = bundle.views.read();
        debug!(
            "Checking if view '{}' exists. Current views: {:?}",
            self.name,
            views.keys().collect::<Vec<_>>()
        );
        if views.contains_key(&self.name) {
            return Err(format!("View '{}' already exists", self.name).into());
        }
        Ok(())
    }

    fn allowed_on_view(&self) -> bool {
        false
    }

    async fn apply(&self, bundle: &Bundle) -> Result<(), DataFusionError> {
        // Store view name->id mapping
        bundle.views.write().insert(self.name.clone(), self.id);
        // Cache the SQL for lazy materialization in `Bundle::view()`. Older
        // manifests that don't carry SQL store an empty string here, which
        // signals "fall back to opening the on-disk view_<id>/ subdir."
        if !self.sql.is_empty() {
            bundle.view_sql.write().insert(self.id, self.sql.clone());
        }
        Ok(())
    }

    async fn apply_dataframe(
        &self,
        df: DataFrame,
        _ctx: Arc<SessionContext>,
        _bundle_schema: &mut BundleSchema,
    ) -> Result<DataFrame, BundlebaseError> {
        // CreateViewOp doesn't modify the dataframe
        Ok(df)
    }

    fn version(&self) -> String {
        // Compute version hash based on the operation's content
        let mut hasher = Sha256::new();
        hasher.update(self.name.as_bytes());
        hasher.update(self.id.to_string().as_bytes());
        let hash_bytes = hasher.finalize();
        hex::encode(hash_bytes)
    }
}
