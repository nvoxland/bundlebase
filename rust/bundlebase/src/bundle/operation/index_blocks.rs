use crate::bundle::DataBlock;
use crate::bundle::bundle_schema;
use crate::bundle::operation::{AnyOperation, Operation, resolve_cast_ops};
use crate::data::{BlockId, ObjectId, ObjectIdAlias, RowId, VersionedBlockId};
use crate::index::{
    BTreeIndex, DEFAULT_MEMORY_LIMIT_BYTES, ExternalSortConfig, ExternalSortWriter, IndexType,
    IndexedValue, TempDirManager, TextIndexBuilder, TokenizerConfig,
};
use crate::object_id::ColumnId;
use crate::progress::ProgressScope;
use crate::{Bundle, BundleBuilder, BundleFacade, BundlebaseError};
use arrow::array::Array;
use arrow::compute::{CastOptions, cast_with_options};
use arrow::record_batch::RecordBatch;
use arrow_schema::{DataType, Field, Schema, SchemaRef};
use bundlebase_common::arrow_types::widen_type;
use bytes::Bytes;
use datafusion::datasource::MemTable;
use datafusion::error::DataFusionError;
use datafusion::prelude::{SessionConfig, SessionContext};
use datafusion::scalar::ScalarValue;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct IndexBlocksOp {
    pub index: ObjectId,
    pub blocks: Vec<VersionedBlockId>,
    pub path: String,
    pub cardinality: u64,
    /// Document count for text indexes (number of rows indexed)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doc_count: Option<u64>,
}

/// Finds a block by ID in the bundle's packs.
fn find_block(bundle: &Bundle, block_id: &BlockId) -> Result<Arc<DataBlock>, BundlebaseError> {
    for pack in bundle.packs().read().values() {
        for block in &pack.blocks() {
            if block.id() == block_id {
                return Ok(block.clone());
            }
        }
    }
    Err(BundlebaseError::from(format!(
        "Block {} not found in bundle",
        block_id
    )))
}

/// Information about a block for index building
struct BlockInfo {
    block: Arc<DataBlock>,
    col_idx: usize,
    data_type: DataType,
}

/// Validates and prepares blocks for index building.
///
/// This helper function extracts the common pattern of:
/// - Finding blocks in the bundle
/// - Validating column existence
/// - Optionally validating data type consistency or specific types
///
/// # Arguments
/// * `blocks` - Block IDs and versions to validate
/// * `bundle` - Bundle containing the blocks
/// * `column` - Column name to index
/// * `data_type_validator` - Optional validator for data type requirements
fn prepare_blocks_for_indexing<F>(
    blocks: &[(BlockId, String)],
    bundle: &Bundle,
    column: &str,
    data_type_validator: F,
) -> Result<Vec<BlockInfo>, BundlebaseError>
where
    F: Fn(&DataType, &BlockId) -> Result<(), BundlebaseError>,
{
    let mut block_infos = Vec::with_capacity(blocks.len());

    for (block_id, _version) in blocks.iter() {
        // Get the block from packs
        let block = find_block(bundle, block_id).map_err(|e| {
            BundlebaseError::from(format!(
                "Failed to find block {} for indexing: {}",
                block_id, e
            ))
        })?;

        // Get schema to find column index and data type
        let schema = block.schema();
        let (col_idx, field) = schema.column_with_name(column).ok_or_else(|| {
            BundlebaseError::from(format!(
                "Column '{}' not found in block {}",
                column, block_id,
            ))
        })?;

        let data_type = field.data_type().clone();

        // Validate data type
        data_type_validator(&data_type, block_id)?;

        block_infos.push(BlockInfo {
            block,
            col_idx,
            data_type,
        });
    }

    Ok(block_infos)
}

/// Iterates through blocks and calls the processor for each batch.
///
/// This helper extracts the common streaming pattern used in both column and text index building.
/// Each block is assigned a sequential ObjectIdAlias for compact RowId encoding.
///
/// # Arguments
/// * `block_infos` - Prepared block information
/// * `bundle` - Bundle for context
/// * `progress` - Progress scope for tracking
/// * `processor` - Callback for each (batch, row_ids) pair
async fn iterate_blocks<F>(
    block_infos: &[BlockInfo],
    bundle: &Bundle,
    progress: &ProgressScope,
    target_type: Option<&DataType>,
    mut processor: F,
) -> Result<(), BundlebaseError>
where
    F: FnMut(&RecordBatch, &[RowId]) -> Result<(), BundlebaseError>,
{
    for (idx, block_info) in block_infos.iter().enumerate() {
        let projection = Some(vec![block_info.col_idx]);
        let reader = block_info.block.reader();
        // Assign a sequential ObjectIdAlias to each block for compact RowId encoding
        let block_ref = ObjectIdAlias::from(idx as u16);
        let mut rowid_stream = reader
            .extract_rowids_stream(block_ref, bundle.ctx(), projection.as_deref())
            .await
            .map_err(|e| {
                BundlebaseError::from(format!(
                    "Failed to stream data from block for indexing: {}",
                    e
                ))
            })?;

        while let Some(batch_result) = rowid_stream.next().await {
            let rowid_batch = batch_result.map_err(|e| {
                BundlebaseError::from(format!("Failed to read row batch from block: {}", e))
            })?;

            // When the indexer chose a widened common type, cast this block's
            // column to it. The single-column projection means we only need
            // to convert column 0.
            let batch_for_processor = match target_type {
                Some(target) if rowid_batch.batch.column(0).data_type() != target => {
                    cast_batch_column(&rowid_batch.batch, 0, target)?
                }
                _ => rowid_batch.batch.clone(),
            };

            processor(&batch_for_processor, &rowid_batch.row_ids)?;
        }

        // Update progress after each block
        let msg = format!("Block {}/{}", idx + 1, block_infos.len());
        progress.update((idx + 1) as u64, Some(&msg));
    }

    Ok(())
}

/// Cast a single column of a RecordBatch to a different DataType, returning a
/// new batch with the same row count. Used by the indexer to coerce blocks to
/// a widened common type before building the index.
fn cast_batch_column(
    batch: &RecordBatch,
    col_idx: usize,
    target: &DataType,
) -> Result<RecordBatch, BundlebaseError> {
    let cast_array = cast_with_options(batch.column(col_idx), target, &CastOptions::default())
        .map_err(|e| {
            BundlebaseError::from(format!(
                "Failed to cast column {} to {:?}: {}",
                col_idx, target, e
            ))
        })?;
    let mut columns: Vec<Arc<dyn Array>> = batch.columns().to_vec();
    columns[col_idx] = cast_array;
    let mut fields: Vec<Arc<Field>> = batch.schema().fields().iter().cloned().collect();
    let old_field = &fields[col_idx];
    fields[col_idx] = Arc::new(Field::new(
        old_field.name(),
        target.clone(),
        old_field.is_nullable(),
    ));
    let new_schema = Arc::new(Schema::new(fields));
    RecordBatch::try_new(new_schema, columns)
        .map_err(|e| BundlebaseError::from(format!("Failed to rebuild batch after cast: {}", e)))
}

impl IndexBlocksOp {
    /// Builds and registers an index across multiple blocks.
    ///
    /// Automatically detects whether columns are physical (from AttachBlock) or
    /// computed (from AddColumn) and uses the appropriate indexing strategy.
    ///
    /// # Arguments
    /// * `index` - Unique identifier for this index operation
    /// * `column_ids` - Column IDs to build index for
    /// * `blocks` - Vec of (block_id, version) tuples to index
    /// * `builder` - BundleBuilder providing block access and index management
    pub async fn setup(
        index: &ObjectId,
        column_ids: Vec<ColumnId>,
        blocks: Vec<(BlockId, String)>,
        builder: &BundleBuilder,
    ) -> Result<Self, BundlebaseError> {
        let bundle = builder.bundle();

        // Validate blocks is non-empty early
        if blocks.is_empty() {
            return Err(BundlebaseError::from("Cannot create index with no blocks"));
        }

        // Look up the index definition to get its type and name
        let (index_type, index_name) = {
            let indexes = bundle.indexes().read();
            let idx = indexes
                .iter()
                .find(|idx| idx.id() == index)
                .ok_or_else(|| {
                    BundlebaseError::from(format!(
                        "Index definition {} not found. CreateIndexOp must be applied first.",
                        index
                    ))
                })?;
            (idx.index_type().clone(), idx.name().to_string())
        };

        // Use bundle's applied operations directly (not builder.operations() which
        // combines committed + pending and can contain duplicates)
        let operations = builder.bundle().operations.read().clone();

        // Check if any indexed column is computed
        let bs = builder.bundle_schema();
        let is_computed = column_ids.iter().any(|id| bs.is_computed(id));

        // Use stable internal names — these match the DataBlock schema
        let columns: Vec<String> = column_ids
            .iter()
            .map(bundle_schema::generate_internal_name)
            .collect();

        // Dispatch to appropriate index building method
        match &index_type {
            IndexType::BTree => {
                let column = columns.first().ok_or_else(|| {
                    BundlebaseError::from("Column index requires at least one column")
                })?;
                if is_computed {
                    Self::build_computed_btree_index(index, column, blocks, bundle, operations)
                        .await
                } else {
                    Self::build_btree_index(index, column, blocks, bundle).await
                }
            }
            IndexType::Inverted { tokenizer, .. } => {
                if is_computed {
                    Self::build_computed_text_index(
                        index,
                        &index_name,
                        &columns,
                        blocks,
                        bundle,
                        tokenizer,
                        operations,
                    )
                    .await
                } else {
                    Self::build_text_index(index, &index_name, &columns, blocks, bundle, tokenizer)
                        .await
                }
            }
        }
    }

    /// Build a column index (B-tree style for equality/range queries)
    ///
    /// Uses streaming external sort to build indexes larger than available RAM.
    /// The process:
    /// 1. Stream through all blocks, adding (value, rowid) pairs to external sorter
    /// 2. External sorter flushes sorted runs to disk when memory limit exceeded
    /// 3. K-way merge produces sorted stream of entries
    /// 4. Build index incrementally from sorted stream
    async fn build_btree_index(
        index: &ObjectId,
        column: &str,
        blocks: Vec<(BlockId, String)>,
        bundle: &Bundle,
    ) -> Result<Self, BundlebaseError> {
        // Prepare blocks first to get all data types
        let block_infos = prepare_blocks_for_indexing(
            &blocks,
            bundle,
            column,
            |_data_type, _block_id| Ok(()), // Initial validation - just check column exists
        )?;

        // Compute the widened common type across all blocks. Different blocks
        // may legitimately use different-but-compatible physical types
        // (e.g. one parquet writer chose Utf8, another Utf8View) — pick the
        // widest losslessly-compatible representation and cast each block's
        // column to it during iteration. If two types can't be widened
        // (e.g. Utf8 vs Int64), `widen_type` falls back to the first type
        // and the cast attempt below will surface a clear error.
        let mut data_type = block_infos
            .first()
            .map(|bi| bi.data_type.clone())
            .ok_or_else(|| BundlebaseError::from("No blocks to index"))?;
        for info in block_infos.iter().skip(1) {
            data_type = widen_type(&data_type, &info.data_type);
        }
        for (idx, info) in block_infos.iter().enumerate() {
            if !arrow::compute::can_cast_types(&info.data_type, &data_type) {
                return Err(BundlebaseError::from(format!(
                    "Data type mismatch for column '{}': cannot widen {:?} (block {}) to {:?} (common type)",
                    column, info.data_type, idx, data_type
                )));
            }
        }

        // Create progress scope for tracking
        let progress = ProgressScope::new(
            &format!("Indexing column '{}'", column),
            Some(blocks.len() as u64),
        );

        // Create temp directory for external sort
        let temp_manager = TempDirManager::new(&bundle.data_dir(), "btree_index")?;

        let sort_config =
            ExternalSortConfig::new(DEFAULT_MEMORY_LIMIT_BYTES, temp_manager.path().clone());
        let mut sorter = ExternalSortWriter::new(sort_config)?;

        // Stream entries to sorter (replaces HashMap accumulation)
        iterate_blocks(
            &block_infos,
            bundle,
            &progress,
            Some(&data_type),
            |batch, row_ids| {
                let array = batch.column(0);

                for (row, row_id) in row_ids.iter().enumerate() {
                    let scalar = ScalarValue::try_from_array(array, row)?;
                    let indexed_value = IndexedValue::from_scalar(&scalar)?;
                    sorter.add(indexed_value, *row_id)?;
                }
                Ok(())
            },
        )
        .await?;

        // Build index from sorted stream
        let sorted_iter = sorter.finish()?;
        let btree_index = BTreeIndex::build_streaming(
            column,
            &data_type,
            sorted_iter.map(|r| r.map(|e| (e.value, e.row_id))),
        )
        .map_err(|e| {
            BundlebaseError::from(format!(
                "Failed to build index for column '{}': {}",
                column, e
            ))
        })?;

        let total_cardinality = btree_index.cardinality();

        // Serialize and save the index
        let serialized = btree_index.serialize().map_err(|e| {
            BundlebaseError::from(format!(
                "Failed to serialize index for column '{}': {}",
                column, e
            ))
        })?;

        let address = bundlebase_common::ContentAddress::with_sub_type(
            bundlebase_common::ContentCategory::Index,
            "btree",
            bundlebase_common::ContentFormat::Rowmap,
        )?;
        let rel_path = Self::save_index_bytes(bundle, serialized, &address, column).await?;

        log::debug!(
            "Successfully created column index for '{}' at {}",
            column,
            rel_path
        );

        Ok(Self {
            index: *index,
            blocks: blocks
                .into_iter()
                .map(|(block, version)| VersionedBlockId { block, version })
                .collect(),
            path: rel_path,
            cardinality: total_cardinality,
            doc_count: None,
        })
    }

    /// Save serialized index bytes to storage and return the relative path
    async fn save_index_bytes(
        bundle: &Bundle,
        serialized: Bytes,
        address: &bundlebase_common::ContentAddress,
        column: &str,
    ) -> Result<String, BundlebaseError> {
        let stream = futures::stream::once(async move { Ok::<_, std::io::Error>(serialized) });
        let boxed_stream: futures::stream::BoxStream<'static, Result<Bytes, std::io::Error>> =
            Box::pin(stream);

        let data_dir = bundle.data_dir();
        let write_result = data_dir
            .write_stream(boxed_stream, address)
            .await
            .map_err(|e| {
                BundlebaseError::from(format!(
                    "Failed to save index for column '{}': {}",
                    column, e
                ))
            })?;

        data_dir.relative_path(write_result.file.as_ref())
    }

    /// Build a text index (BM25 full-text search)
    ///
    /// Indexes one or more text columns into a single searchable index.
    /// Uses streaming to collect documents, then builds via Tantivy's streaming builder.
    /// Tantivy's internal 50MB heap handles batching during index construction.
    async fn build_text_index(
        index: &ObjectId,
        index_name: &str,
        text_columns: &[String],
        blocks: Vec<(BlockId, String)>,
        bundle: &Bundle,
        tokenizer_config: &TokenizerConfig,
    ) -> Result<Self, BundlebaseError> {
        // Create progress scope for tracking
        let progress = ProgressScope::new(
            &format!("Building text index for '{}'", index_name),
            Some(blocks.len() as u64),
        );

        // Build the text index incrementally — documents are fed directly to Tantivy
        // via TextIndexBuilder instead of buffering the entire corpus in memory.
        let mut builder = TextIndexBuilder::new(index_name, text_columns, tokenizer_config)
            .map_err(|e| {
                BundlebaseError::from(format!(
                    "Failed to create text index builder for '{}': {}",
                    index_name, e
                ))
            })?;
        let num_columns = text_columns.len();

        // For each block, project all text columns, extract values, and build documents
        for (block_idx, (block_id, _version)) in blocks.iter().enumerate() {
            let block = find_block(bundle, block_id)?;
            let schema = block.schema();

            // Find column indices for all text columns
            let mut col_indices = Vec::new();
            for internal_name in text_columns {
                let (col_idx, field) = schema.column_with_name(internal_name).ok_or_else(|| {
                    BundlebaseError::from(format!(
                        "Column '{}' not found in block {}",
                        internal_name, block_id,
                    ))
                })?;

                // Validate string type
                match field.data_type() {
                    DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View => {}
                    other => {
                        return Err(BundlebaseError::from(format!(
                            "Text index requires string column, but '{}' in block {} has type {:?}",
                            internal_name, block_id, other
                        )));
                    }
                }

                col_indices.push(col_idx);
            }

            // Project all text columns
            let projection: Vec<usize> = col_indices.clone();
            let reader = block.reader();
            let block_ref = ObjectIdAlias::from(block_idx as u16);
            let mut rowid_stream = reader
                .extract_rowids_stream(block_ref, bundle.ctx(), Some(&projection))
                .await
                .map_err(|e| {
                    BundlebaseError::from(format!(
                        "Failed to stream data from block for indexing: {}",
                        e
                    ))
                })?;

            while let Some(batch_result) = rowid_stream.next().await {
                let rowid_batch = batch_result.map_err(|e| {
                    BundlebaseError::from(format!("Failed to read row batch from block: {}", e))
                })?;

                let batch = &rowid_batch.batch;
                let row_ids = &rowid_batch.row_ids;

                for (row, row_id) in row_ids.iter().enumerate() {
                    let mut column_values: Vec<Option<String>> = Vec::with_capacity(num_columns);
                    let mut has_any_value = false;

                    for proj_idx in 0..num_columns {
                        let array = batch.column(proj_idx);
                        let scalar = ScalarValue::try_from_array(array, row)?;

                        let text_value = match &scalar {
                            ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => {
                                Some(s.clone())
                            }
                            ScalarValue::Utf8View(Some(s)) => Some(s.to_string()),
                            _ => None, // Null for this column
                        };

                        if text_value.is_some() {
                            has_any_value = true;
                        }
                        column_values.push(text_value);
                    }

                    // Only add document if at least one column has a value
                    if has_any_value {
                        builder.add_document(&column_values, *row_id)?;
                    }
                }
            }

            // Update progress after each block
            let msg = format!("Block {}/{}", block_idx + 1, blocks.len());
            progress.update((block_idx + 1) as u64, Some(&msg));
        }

        // Finalize the text index
        let text_index = builder.finish().map_err(|e| {
            BundlebaseError::from(format!(
                "Failed to finalize text index for '{}': {}",
                index_name, e
            ))
        })?;

        let doc_count = text_index.doc_count();

        // Serialize and save the index
        let serialized = text_index.serialize().map_err(|e| {
            BundlebaseError::from(format!(
                "Failed to serialize text index for '{}': {}",
                index_name, e
            ))
        })?;

        let rel_path = {
            let address = bundlebase_common::ContentAddress::with_sub_type(
                bundlebase_common::ContentCategory::Index,
                "inverted",
                bundlebase_common::ContentFormat::Tar,
            )?;
            Self::save_index_bytes(bundle, serialized, &address, index_name).await?
        };

        log::debug!(
            "Successfully created text index '{}' for columns [{}] at {} ({} documents)",
            index_name,
            text_columns.join(", "),
            rel_path,
            doc_count
        );

        Ok(Self {
            index: *index,
            blocks: blocks
                .into_iter()
                .map(|(block, version)| VersionedBlockId { block, version })
                .collect(),
            path: rel_path,
            cardinality: doc_count,
            doc_count: Some(doc_count),
        })
    }

    /// Infer the data type of a computed column by planning an empty query.
    ///
    /// Reuses the same pattern as `search_table_fn::infer_add_column_field()`.
    async fn infer_computed_column_type(
        column: &str,
        operations: &[AnyOperation],
        base_schema: &SchemaRef,
    ) -> Result<DataType, BundlebaseError> {
        let result: Result<DataType, DataFusionError> = async {
            let mut config = SessionConfig::new();
            config.options_mut().sql_parser.enable_ident_normalization = false;
            let ctx = SessionContext::new_with_config(config);
            let empty_batch = RecordBatch::new_empty(base_schema.clone());
            ctx.register_batch("bundle", empty_batch)
                .map_err(|e| DataFusionError::External(Box::new(e)))?;
            let mut df = ctx.table("bundle").await?;

            let mut bundle_schema = bundle_schema::BundleSchema::initial(operations);
            for op in operations.iter() {
                df = op
                    .apply_dataframe(df, ctx.clone().into(), &mut bundle_schema)
                    .await
                    .map_err(DataFusionError::External)?;
            }

            let schema = df.schema();
            let field = schema
                .fields()
                .iter()
                .find(|f| f.name() == column)
                .ok_or_else(|| {
                    DataFusionError::Internal(format!(
                        "Computed column '{}' not found after applying operations",
                        column
                    ))
                })?;
            Ok(field.data_type().clone())
        }
        .await;

        result.map_err(|e| {
            BundlebaseError::from(format!(
                "Failed to infer type for computed column '{}': {}",
                column, e
            ))
        })
    }

    /// Apply all operations to a raw batch and extract the computed column values.
    ///
    /// Returns the result batches containing only the target column.
    /// The input batch has physical column names; this method renames to internal names
    /// before applying operations.
    async fn apply_ops_to_batch(
        batch: &RecordBatch,
        column: &str,
        operations: &[AnyOperation],
        ctx: &SessionContext,
        column_ids: &[ColumnId],
    ) -> Result<Vec<RecordBatch>, BundlebaseError> {
        // Rename batch columns from physical names to internal names
        let schema = batch.schema();
        let id_fields: Vec<std::sync::Arc<arrow_schema::Field>> = schema
            .fields()
            .iter()
            .zip(column_ids.iter())
            .map(|(field, col_id)| {
                std::sync::Arc::new(
                    field
                        .as_ref()
                        .clone()
                        .with_name(bundle_schema::generate_internal_name(col_id)),
                )
            })
            .collect();
        let id_schema = std::sync::Arc::new(arrow_schema::Schema::new_with_metadata(
            id_fields,
            schema.metadata().clone(),
        ));
        let batch = RecordBatch::try_new(id_schema, batch.columns().to_vec())
            .map_err(|e| BundlebaseError::from(format!("Failed to rename batch schema: {}", e)))?;

        let mut config = SessionConfig::new();
        config.options_mut().sql_parser.enable_ident_normalization = false;
        let op_ctx = SessionContext::new_with_config_rt(config, ctx.runtime_env());

        let mem_table = MemTable::try_new(batch.schema(), vec![vec![batch.clone()]])
            .map_err(|e| BundlebaseError::from(format!("Failed to create MemTable: {}", e)))?;
        op_ctx
            .register_table("bundle", Arc::new(mem_table))
            .map_err(|e| BundlebaseError::from(format!("Failed to register table: {}", e)))?;
        let mut df = op_ctx
            .table("bundle")
            .await
            .map_err(|e| BundlebaseError::from(format!("Failed to get table: {}", e)))?;

        let mut bundle_schema = bundle_schema::BundleSchema::initial(operations);
        let cast_active = resolve_cast_ops(operations);
        for (op, active) in operations.iter().zip(cast_active.iter()) {
            if *active {
                df = op
                    .apply_dataframe(df, op_ctx.clone().into(), &mut bundle_schema)
                    .await?;
            }
        }

        // .collect() is acceptable here: operates on a single block's batch, not the full dataset
        df.select_columns(&[column])
            .map_err(|e| {
                BundlebaseError::from(format!("Failed to select column '{}': {}", column, e))
            })?
            .collect()
            .await
            .map_err(|e| {
                BundlebaseError::from(format!(
                    "Failed to collect computed column '{}': {}",
                    column, e
                ))
            })
    }

    /// Build a column index on a computed column by applying operations to each batch.
    async fn build_computed_btree_index(
        index: &ObjectId,
        column: &str,
        blocks: Vec<(BlockId, String)>,
        bundle: &Bundle,
        operations: Vec<AnyOperation>,
    ) -> Result<Self, BundlebaseError> {
        // Find block references
        let block_refs: Vec<(Arc<DataBlock>, BlockId, String)> = blocks
            .iter()
            .map(|(block_id, version)| {
                let block = find_block(bundle, block_id)?;
                Ok((block, *block_id, version.clone()))
            })
            .collect::<Result<Vec<_>, BundlebaseError>>()?;

        // Infer data type from the first block's schema + operations
        let base_schema = block_refs
            .first()
            .map(|(b, _, _)| b.schema())
            .ok_or_else(|| BundlebaseError::from("No blocks to index"))?;
        let data_type = Self::infer_computed_column_type(column, &operations, &base_schema).await?;

        let progress = ProgressScope::new(
            &format!("Indexing computed column '{}'", column),
            Some(blocks.len() as u64),
        );

        let temp_manager = TempDirManager::new(&bundle.data_dir(), "btree_index")?;
        let sort_config =
            ExternalSortConfig::new(DEFAULT_MEMORY_LIMIT_BYTES, temp_manager.path().clone());
        let mut sorter = ExternalSortWriter::new(sort_config)?;

        for (idx, (block, _block_id, _version)) in block_refs.iter().enumerate() {
            let block_ref = ObjectIdAlias::from(idx as u16);
            let mut rowid_stream = block
                .reader()
                .extract_rowids_stream(block_ref, bundle.ctx(), None)
                .await
                .map_err(|e| {
                    BundlebaseError::from(format!(
                        "Failed to stream data from block for computed indexing: {}",
                        e
                    ))
                })?;

            while let Some(batch_result) = rowid_stream.next().await {
                let rowid_batch = batch_result.map_err(|e| {
                    BundlebaseError::from(format!("Failed to read row batch from block: {}", e))
                })?;

                let batch = &rowid_batch.batch;
                let row_ids = &rowid_batch.row_ids;

                let result_batches = Self::apply_ops_to_batch(
                    batch,
                    column,
                    &operations,
                    bundle.ctx().as_ref(),
                    block.column_ids(),
                )
                .await?;

                for result_batch in &result_batches {
                    let array = result_batch.column(0);
                    for (row, row_id) in row_ids.iter().enumerate() {
                        if row < array.len() {
                            let scalar = ScalarValue::try_from_array(array, row)?;
                            let indexed_value = IndexedValue::from_scalar(&scalar)?;
                            sorter.add(indexed_value, *row_id)?;
                        }
                    }
                }
            }

            let msg = format!("Block {}/{}", idx + 1, block_refs.len());
            progress.update((idx + 1) as u64, Some(&msg));
        }

        // Build index from sorted stream
        let sorted_iter = sorter.finish()?;
        let btree_index = BTreeIndex::build_streaming(
            column,
            &data_type,
            sorted_iter.map(|r| r.map(|e| (e.value, e.row_id))),
        )
        .map_err(|e| {
            BundlebaseError::from(format!(
                "Failed to build index for computed column '{}': {}",
                column, e
            ))
        })?;

        let total_cardinality = btree_index.cardinality();

        let serialized = btree_index.serialize().map_err(|e| {
            BundlebaseError::from(format!(
                "Failed to serialize index for computed column '{}': {}",
                column, e
            ))
        })?;

        let address = bundlebase_common::ContentAddress::with_sub_type(
            bundlebase_common::ContentCategory::Index,
            "btree",
            bundlebase_common::ContentFormat::Rowmap,
        )?;
        let rel_path = Self::save_index_bytes(bundle, serialized, &address, column).await?;

        log::debug!(
            "Successfully created computed column index for '{}' at {}",
            column,
            rel_path
        );

        Ok(Self {
            index: *index,
            blocks: blocks
                .into_iter()
                .map(|(block, version)| VersionedBlockId { block, version })
                .collect(),
            path: rel_path,
            cardinality: total_cardinality,
            doc_count: None,
        })
    }

    /// Build a text index on a computed column by applying operations to each batch.
    async fn build_computed_text_index(
        index: &ObjectId,
        index_name: &str,
        text_columns: &[String],
        blocks: Vec<(BlockId, String)>,
        bundle: &Bundle,
        tokenizer_config: &TokenizerConfig,
        operations: Vec<AnyOperation>,
    ) -> Result<Self, BundlebaseError> {
        let progress = ProgressScope::new(
            &format!("Building computed text index for '{}'", index_name),
            Some(blocks.len() as u64),
        );

        let mut builder = TextIndexBuilder::new(index_name, text_columns, tokenizer_config)
            .map_err(|e| {
                BundlebaseError::from(format!(
                    "Failed to create text index builder for '{}': {}",
                    index_name, e
                ))
            })?;
        let num_columns = text_columns.len();

        for (block_idx, (block_id, _version)) in blocks.iter().enumerate() {
            let block = find_block(bundle, block_id)?;
            let block_ref = ObjectIdAlias::from(block_idx as u16);
            let mut rowid_stream = block
                .reader()
                .extract_rowids_stream(block_ref, bundle.ctx(), None)
                .await
                .map_err(|e| {
                    BundlebaseError::from(format!(
                        "Failed to stream data from block for computed text indexing: {}",
                        e
                    ))
                })?;

            while let Some(batch_result) = rowid_stream.next().await {
                let rowid_batch = batch_result.map_err(|e| {
                    BundlebaseError::from(format!("Failed to read row batch from block: {}", e))
                })?;

                let batch = &rowid_batch.batch;
                let row_ids = &rowid_batch.row_ids;

                // Rename batch columns from physical names to internal names
                let phys_schema = batch.schema();
                let id_fields: Vec<std::sync::Arc<arrow_schema::Field>> = phys_schema
                    .fields()
                    .iter()
                    .zip(block.column_ids().iter())
                    .map(|(field, col_id)| {
                        std::sync::Arc::new(
                            field
                                .as_ref()
                                .clone()
                                .with_name(bundle_schema::generate_internal_name(col_id)),
                        )
                    })
                    .collect();
                let id_schema = std::sync::Arc::new(arrow_schema::Schema::new_with_metadata(
                    id_fields,
                    phys_schema.metadata().clone(),
                ));
                let renamed_batch = RecordBatch::try_new(id_schema, batch.columns().to_vec())
                    .map_err(|e| {
                        BundlebaseError::from(format!("Failed to rename batch schema: {}", e))
                    })?;

                // Apply operations and select all text columns
                let mut config = SessionConfig::new();
                config.options_mut().sql_parser.enable_ident_normalization = false;
                let op_ctx = SessionContext::new_with_config_rt(config, bundle.ctx().runtime_env());

                let mem_table =
                    MemTable::try_new(renamed_batch.schema(), vec![vec![renamed_batch.clone()]])
                        .map_err(|e| {
                            BundlebaseError::from(format!("Failed to create MemTable: {}", e))
                        })?;
                op_ctx
                    .register_table("bundle", Arc::new(mem_table))
                    .map_err(|e| {
                        BundlebaseError::from(format!("Failed to register table: {}", e))
                    })?;
                let mut df = op_ctx
                    .table("bundle")
                    .await
                    .map_err(|e| BundlebaseError::from(format!("Failed to get table: {}", e)))?;

                let mut bundle_schema = bundle_schema::BundleSchema::initial(&operations);
                let cast_active = resolve_cast_ops(&operations);
                for (op, active) in operations.iter().zip(cast_active.iter()) {
                    if *active {
                        df = op
                            .apply_dataframe(df, op_ctx.clone().into(), &mut bundle_schema)
                            .await?;
                    }
                }

                let col_refs: Vec<&str> = text_columns.iter().map(|s| s.as_str()).collect();
                let result_batches = df
                    .select_columns(&col_refs)
                    .map_err(|e| {
                        BundlebaseError::from(format!("Failed to select text columns: {}", e))
                    })?
                    .collect()
                    .await
                    .map_err(|e| {
                        BundlebaseError::from(format!("Failed to collect text columns: {}", e))
                    })?;

                for result_batch in &result_batches {
                    for (row, row_id) in row_ids.iter().enumerate() {
                        if row >= result_batch.num_rows() {
                            break;
                        }
                        let mut column_values: Vec<Option<String>> =
                            Vec::with_capacity(num_columns);
                        let mut has_any_value = false;

                        for col_idx in 0..num_columns {
                            let array = result_batch.column(col_idx);
                            let scalar = ScalarValue::try_from_array(array, row)?;

                            let text_value = match &scalar {
                                ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => {
                                    Some(s.clone())
                                }
                                ScalarValue::Utf8View(Some(s)) => Some(s.to_string()),
                                _ => None,
                            };

                            if text_value.is_some() {
                                has_any_value = true;
                            }
                            column_values.push(text_value);
                        }

                        if has_any_value {
                            builder.add_document(&column_values, *row_id)?;
                        }
                    }
                }
            }

            let msg = format!("Block {}/{}", block_idx + 1, blocks.len());
            progress.update((block_idx + 1) as u64, Some(&msg));
        }

        let text_index = builder.finish().map_err(|e| {
            BundlebaseError::from(format!(
                "Failed to finalize computed text index for '{}': {}",
                index_name, e
            ))
        })?;

        let doc_count = text_index.doc_count();

        let serialized = text_index.serialize().map_err(|e| {
            BundlebaseError::from(format!(
                "Failed to serialize computed text index for '{}': {}",
                index_name, e
            ))
        })?;

        let rel_path = {
            let address = bundlebase_common::ContentAddress::with_sub_type(
                bundlebase_common::ContentCategory::Index,
                "inverted",
                bundlebase_common::ContentFormat::Tar,
            )?;
            Self::save_index_bytes(bundle, serialized, &address, index_name).await?
        };

        log::debug!(
            "Successfully created computed text index '{}' for columns [{}] at {} ({} documents)",
            index_name,
            text_columns.join(", "),
            rel_path,
            doc_count
        );

        Ok(Self {
            index: *index,
            blocks: blocks
                .into_iter()
                .map(|(block, version)| VersionedBlockId { block, version })
                .collect(),
            path: rel_path,
            cardinality: doc_count,
            doc_count: Some(doc_count),
        })
    }
}

impl Operation for IndexBlocksOp {
    fn describe(&self) -> String {
        "INDEX BLOCKS".to_string()
    }

    fn to_empty(&self, _context: &super::EmptyContext) -> Option<super::AnyOperation> {
        None
    }

    async fn check(&self, bundle: &Bundle) -> Result<(), BundlebaseError> {
        // Verify all referenced blocks still exist in the bundle
        // This is a lightweight validation that doesn't require schema analysis
        for block_and_version in &self.blocks {
            find_block(bundle, &block_and_version.block).map_err(|_| {
                BundlebaseError::from(format!(
                    "Block {} referenced in index {} not found in bundle",
                    block_and_version, self.index
                ))
            })?;
        }

        // Note: Column existence and schema validation is performed during setup() when the
        // index is first created. We don't re-validate here to avoid expensive schema analysis
        // and because the index structure itself validates data types during build.
        Ok(())
    }

    fn replay_conflict(&self, bundle: &Bundle) -> Option<String> {
        if !bundle
            .indexes
            .read()
            .iter()
            .any(|idx| idx.id() == &self.index)
        {
            return Some(format!("index {} no longer exists", self.index));
        }
        self.blocks
            .iter()
            .find(|vb| find_block(bundle, &vb.block).is_err())
            .map(|vb| format!("block {} is no longer attached", vb))
    }

    async fn apply(&self, bundle: &Bundle) -> Result<(), DataFusionError> {
        // Find the corresponding IndexDefinition by index
        let index_def = {
            let indexes = bundle.indexes.read();
            indexes.iter().find(|idx| idx.id() == &self.index).cloned()
        };

        if let Some(index_def) = index_def {
            // Create IndexedBlocks instance with VersionedBlockId
            let indexed_blocks = Arc::new(crate::bundle::IndexedBlocks::new(
                self.blocks.clone(),
                self.path.clone(),
            ));

            // Add to the IndexDefinition
            index_def.add_indexed_blocks(indexed_blocks);

            log::debug!(
                "Added indexed blocks to index {} (column IDs: {:?}): {} blocks",
                self.index,
                index_def.column_ids(),
                self.blocks.len()
            );

            Ok(())
        } else {
            Err(DataFusionError::Internal(format!(
                "IndexDefinition {} not found when applying IndexBlocksOp. \
                 The index may have been dropped or the manifest may be corrupted.",
                self.index
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_index_blocks_op_serialization() {
        let index_id = ObjectId::generate();
        let block_id1 = BlockId::generate();
        let block_id2 = BlockId::generate();
        let op = IndexBlocksOp {
            index: index_id,
            blocks: vec![
                VersionedBlockId::new(block_id1, "v1".to_string()),
                VersionedBlockId::new(block_id2, "v2".to_string()),
            ],
            path: "ab/cdef0123456789.index.btree.rowmap".to_string(),
            cardinality: 100,
            doc_count: None,
        };

        let json = serde_json::to_string(&op).expect("Serialization should succeed");
        let deserialized: IndexBlocksOp =
            serde_json::from_str(&json).expect("Deserialization should succeed");

        assert_eq!(deserialized, op);
        assert_eq!(deserialized.blocks.len(), 2);
    }

    #[test]
    fn test_index_blocks_op_serialization_with_doc_count() {
        let index_id = ObjectId::generate();
        let block_id = BlockId::generate();
        let op = IndexBlocksOp {
            index: index_id,
            blocks: vec![VersionedBlockId::new(block_id, "v1".to_string())],
            path: "ab/cdef0123456789.text.idx.tar".to_string(),
            cardinality: 50,
            doc_count: Some(150),
        };

        let json = serde_json::to_string(&op).expect("Serialization should succeed");
        assert!(json.contains("\"docCount\":150"));

        let deserialized: IndexBlocksOp =
            serde_json::from_str(&json).expect("Deserialization should succeed");
        assert_eq!(deserialized.doc_count, Some(150));
    }
}
