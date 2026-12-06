use crate::bundle::bundle_schema::BundleSchema;
use crate::bundle::operation::Operation;
use crate::bundle::BundleFacade;
use crate::object_id::ColumnId;
use crate::{Bundle, BundlebaseError};
use datafusion::common::DataFusionError;
use datafusion::dataframe::DataFrame;
use datafusion::prelude::SessionContext;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RenameColumnOp {
    pub id: ColumnId,
    pub new_name: String,
}

impl RenameColumnOp {
    pub fn setup(id: ColumnId, new_name: &str) -> Self {
        Self {
            id,
            new_name: new_name.to_string(),
        }
    }
}

impl Operation for RenameColumnOp {
    fn replay_conflict(&self, bundle: &Bundle) -> Option<String> {
        if bundle.column_name(&self.id).is_none() {
            return Some(format!("column {} no longer exists", self.id));
        }
        bundle
            .bundle_schema()
            .column_id(&self.new_name)
            .is_some()
            .then(|| format!("a column named '{}' already exists", self.new_name))
    }

    async fn check(&self, bundle: &Bundle) -> Result<(), BundlebaseError> {
        bundle.column_name(&self.id).ok_or_else(|| {
            BundlebaseError::from(format!("Column with ID '{}' not found", self.id))
        })?;

        // Check that the new name doesn't conflict with an existing column
        let bs = bundle.bundle_schema();
        if bs.column_id(&self.new_name).is_some() {
            return Err(format!("Column '{}' already exists in the schema", self.new_name).into());
        }

        Ok(())
    }

    async fn apply(&self, _bundle: &Bundle) -> Result<(), DataFusionError> {
        Ok(())
    }

    async fn apply_dataframe(
        &self,
        df: DataFrame,
        _ctx: Arc<SessionContext>,
        bundle_schema: &mut BundleSchema,
    ) -> Result<DataFrame, BundlebaseError> {
        // Metadata-only: update the name map for the final rename step.
        // The DataFrame columns stay as internal names throughout the pipeline.
        bundle_schema.insert(self.id, self.new_name.clone());
        Ok(df)
    }

    fn describe(&self) -> String {
        format!("RENAME COLUMN: {} to {}", self.id, self.new_name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_describe() {
        let op = RenameColumnOp::setup(ColumnId::generate(), "fname");
        assert!(op.describe().contains("to fname"));
    }

    #[test]
    fn test_config_serialization() {
        let op = RenameColumnOp::setup(ColumnId::generate(), "fname");

        let serialized = serde_yaml_ng::to_string(&op).expect("Failed to serialize");
        assert!(serialized.starts_with("id: "));
        assert!(serialized.contains("newName: fname"));
    }

    #[test]
    fn test_version_exact_value() {
        let op = RenameColumnOp::setup(ColumnId::generate(), "fname");
        let version = op.version();

        // Version now includes column id so it varies per invocation
        assert!(!version.is_empty());
        assert_eq!(version.len(), 12);
    }
}
