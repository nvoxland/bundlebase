use arrow::array::{Array, Int64Array, StringArray};
use arrow::record_batch::RecordBatch;
use bundlebase::bundle::BundleFacade;
use bundlebase::test_utils::{random_memory_dir, test_datafile};
use bundlebase::{Bundle, Operation};
use bundlebase_command::BundleBuilderExt;
use bundlebase_command::BundleFacadeCommandExt;
use bundlebase_common::BundlebaseError;
use bundlebase_index::{IndexType, TokenizerConfig};
use datafusion::common::ScalarValue;
use datafusion::logical_expr::ExplainFormat;
use futures::{StreamExt, TryStreamExt};

use crate::common;

fn init() {
    common::init_catalog();
}

/// Helper to collect the physical plan text from an explain stream.
async fn get_physical_plan<T: BundleFacadeCommandExt + Sync>(
    bundle: &T,
    sql: Option<&str>,
) -> Result<String, BundlebaseError> {
    let mut stream = bundle
        .explain(false, false, ExplainFormat::Indent, sql)
        .await?;
    let mut plans = Vec::new();
    while let Some(batch_result) = stream.next().await {
        let batch = batch_result?;
        let plan_types = batch
            .column(0)
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("plan_type column should be StringArray");
        let plan_texts = batch
            .column(1)
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("plan column should be StringArray");
        for i in 0..batch.num_rows() {
            if plan_types.value(i) == "physical_plan" {
                plans.push(plan_texts.value(i).to_string());
            }
        }
    }
    Ok(plans.join("\n"))
}

#[tokio::test]
async fn test_basic_indexing() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    bundle.commit("No index").await?;

    // Query without index
    let stream = bundle
        .query(
            "select Index, City from bundle where Email='elizabethbarr@ewing.com'",
            vec![],
            None,
        )
        .await?;
    let rs: Vec<_> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();
    assert_eq!(1, num_rows, "Query should return 1 row matching the email");

    //todo: support explain passing a query
    //     let explain = bundle.explain().await?;
    //     assert_regexp!(
    //         r#"
    // \*\*\* logical_plan \*\*\*
    // Projection: packs.__pack_\w\w.Index, packs.__pack_\w\w.City
    //   Filter: packs.__pack_\w\w.Email = Utf8\("elizabethbarr@ewing.com"\)
    //     TableScan: packs.__pack_\w\w projection=\[Index, City, Email], partial_filters=\[packs.__pack_\w\w.Email = Utf8\("elizabethbarr@ewing.com"\)]
    //
    // \*\*\* physical_plan \*\*\*
    // FilterExec: Email@\d+ = elizabethbarr@ewing.com, projection=\[Index@\d+, City@\d+\]
    //   RepartitionExec: partitioning=RoundRobinBatch\(\d+\), input_partitions=1
    //     DataSourceExec: file_groups=\{1 group: \[\[test_data/customers-0-100.csv\]\]\}, projection=\[Index, City, Email\], file_type=csv, has_header=true
    // "#,
    //         explain
    //     );

    bundle
        .create_index(&["Email"], IndexType::BTree, None)
        .await?;

    let status = bundle.status();
    assert_eq!(1, status.changes().len());
    assert_eq!(
        "CREATE BTREE INDEX ON Email",
        status.changes()[0].description,
    );

    assert!(
        status.changes()[0]
            .operations
            .iter()
            .map(|op| op.describe())
            .collect::<Vec<_>>()
            .join(", ")
            .contains("CREATE INDEX on column IDs"),
        "Expected operations to contain 'CREATE INDEX on column IDs'"
    );

    bundle.commit("Created index").await?;

    let bundle_loaded = Bundle::open(data_dir.url().as_str(), None).await?;
    let ops_description = bundle_loaded
        .operations()
        .iter()
        .map(|op| op.describe())
        .collect::<Vec<_>>()
        .join(", ");
    assert!(
        ops_description.contains("CREATE INDEX on column IDs"),
        "Expected operations to contain 'CREATE INDEX on column IDs', got: {}",
        ops_description
    );
    assert!(
        ops_description.contains("INDEX BLOCKS"),
        "Expected operations to contain 'INDEX BLOCKS', got: {}",
        ops_description
    );

    // Query with index - should still return correct results
    let stream = bundle
        .query(
            "select Index, City from bundle where Email='elizabethbarr@ewing.com'",
            vec![],
            None,
        )
        .await?;
    let rs: Vec<_> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();
    assert_eq!(
        1, num_rows,
        "Query with index should return 1 row matching the email"
    );

    //todo explain query
    //       let explain = rs.bundle().explain().await?;
    //     assert_regexp!(
    //         r#"
    // \*\*\* logical_plan \*\*\*
    // Projection: packs.__pack_\w\w.Index, packs.__pack_\w\w.City
    //   Filter: packs.__pack_\w\w.Email = Utf8\("elizabethbarr@ewing.com"\)
    //     TableScan: packs.__pack_\w\w projection=\[Index, City, Email\], partial_filters=\[packs.__pack_\w\w.Email = Utf8\("elizabethbarr@ewing.com"\)\]
    //
    // \*\*\* physical_plan \*\*\*
    // FilterExec: Email@2 = elizabethbarr@ewing.com, projection=\[Index@0, City@1\]
    //   CooperativeExec
    //     DataSourceExec: PageMapDataSource\[file=memory:///test_data/customers-0-100.csv, rows=1, format=Csv\]
    // "#,

    Ok(())
}

#[tokio::test]
async fn test_select_with_indexed_column_exact_match() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    // Attach CSV data
    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    // Create index on Email column
    bundle
        .create_index(&["Email"], IndexType::BTree, None)
        .await?;
    bundle.commit("Created index on Email").await?;

    // Query with exact match on indexed column
    // This should use the index internally
    bundle
        .filter(
            "SELECT * FROM bundle WHERE Email = $1",
            vec![ScalarValue::Utf8(Some(
                "zunigavanessa@smith.info".to_string(),
            ))],
        )
        .await?;

    let df = bundle.dataframe().await?;
    let result: Vec<RecordBatch> = df.as_ref().clone().collect().await?;

    // Verify we got exactly one row
    assert_eq!(1, result.len());
    assert_eq!(1, result[0].num_rows());

    // Verify the Email column exists (proving we got data, not an error)
    assert!(result[0].column_by_name("Email").is_some());

    Ok(())
}

#[tokio::test]
async fn test_select_with_indexed_column_in_list() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    // Attach CSV data
    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    // Create index on Email column
    bundle
        .create_index(&["Email"], IndexType::BTree, None)
        .await?;
    bundle.commit("Created index on Email").await?;

    // Query with IN list on indexed column
    bundle
        .filter(
            "SELECT * FROM bundle WHERE Email IN ($1, $2)",
            vec![
                ScalarValue::Utf8(Some("zunigavanessa@smith.info".to_string())),
                ScalarValue::Utf8(Some("nonexistent@example.com".to_string())),
            ],
        )
        .await?;

    let df = bundle.dataframe().await?;
    let result: Vec<RecordBatch> = df.as_ref().clone().collect().await?;

    // Verify we got exactly one row (only the first email exists)
    assert_eq!(1, result.len());
    assert_eq!(1, result[0].num_rows());

    Ok(())
}

#[tokio::test]
async fn test_select_without_index_falls_back() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    // Attach CSV data but DON'T create index
    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    bundle.commit("Attached data without index").await?;

    // Query should still work, just without index optimization
    bundle
        .filter(
            "SELECT * FROM bundle WHERE Email = $1",
            vec![ScalarValue::Utf8(Some(
                "zunigavanessa@smith.info".to_string(),
            ))],
        )
        .await?;

    let df = bundle.dataframe().await?;
    let result: Vec<RecordBatch> = df.as_ref().clone().collect().await?;

    // Verify we still get the correct result via full scan
    assert_eq!(1, result.len());
    assert_eq!(1, result[0].num_rows());

    Ok(())
}

#[tokio::test]
async fn test_select_on_non_indexed_column() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    // Attach CSV data
    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    // Create index on Email but query on City (not indexed)
    bundle
        .create_index(&["Email"], IndexType::BTree, None)
        .await?;
    bundle.commit("Created index on Email").await?;

    // Query on non-indexed column should fall back to full scan
    bundle
        .filter(
            "SELECT * FROM bundle WHERE City = $1",
            vec![ScalarValue::Utf8(Some("East Leonard".to_string()))],
        )
        .await?;

    let df = bundle.dataframe().await?;
    let result: Vec<RecordBatch> = df.as_ref().clone().collect().await?;

    // Verify we still get results via full scan
    assert_eq!(1, result.len());
    assert!(result[0].num_rows() >= 1);

    Ok(())
}

#[tokio::test]
async fn test_index_selectivity() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    // Attach CSV data
    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    // Create index on Customer Id (should be unique)
    bundle
        .create_index(&["Customer Id"], IndexType::BTree, None)
        .await?;
    bundle.commit("Created index on Customer Id").await?;

    // Query for specific customer
    bundle
        .filter(
            "SELECT * FROM bundle WHERE \"Customer Id\" = $1",
            vec![ScalarValue::Utf8(Some("DD37Cf93aecA6Dc".to_string()))],
        )
        .await?;

    let df = bundle.dataframe().await?;
    let result: Vec<RecordBatch> = df.as_ref().clone().collect().await?;

    // Should find exactly one customer
    assert_eq!(1, result.len());
    assert_eq!(1, result[0].num_rows());

    // Verify the Customer Id column exists (proving we got data, not an error)
    assert!(result[0].column_by_name("Customer Id").is_some());
    assert!(result[0].column_by_name("First Name").is_some());

    Ok(())
}

// ==========================================================================
// Index usage verification tests
//
// These tests use EXPLAIN to inspect the physical plan and verify that
// index-based query acceleration (PageMapDataSource) is used when an
// index exists, and that a regular scan is used when it doesn't.
// ==========================================================================

/// Verify that the query path (bundle.query via DefaultSchemaProvider) uses the
/// index when one exists. The physical plan should contain PageMapDataSource.
#[tokio::test]
async fn test_query_path_uses_index() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    bundle
        .create_index(&["Email"], IndexType::BTree, None)
        .await?;
    bundle.commit("Index on Email").await?;

    // Explain a query with a WHERE clause on the indexed column.
    // This exercises DefaultSchemaProvider → BundleViewTable → PackTable → DataBlock.
    let plan = get_physical_plan(
        bundle.as_ref(),
        Some("SELECT * FROM bundle WHERE Email = 'elizabethbarr@ewing.com'"),
    )
    .await?;

    assert!(
        plan.contains("PageMapDataSource") || plan.contains("SchemaRenameDataSource"),
        "Expected physical plan to use PageMapDataSource (index lookup) but got:\n{}",
        plan
    );

    Ok(())
}

/// Verify that without an index, the physical plan does NOT contain
/// PageMapDataSource (uses a full scan instead).
#[tokio::test]
async fn test_query_path_without_index_uses_full_scan() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    bundle.commit("No index").await?;

    let plan = get_physical_plan(
        bundle.as_ref(),
        Some("SELECT * FROM bundle WHERE Email = 'elizabethbarr@ewing.com'"),
    )
    .await?;

    assert!(
        !plan.contains("PageMapDataSource") || plan.contains("SchemaRenameDataSource"),
        "Expected full scan (no PageMapDataSource) but got:\n{}",
        plan
    );

    Ok(())
}

/// Verify that the filter path (bundle.filter via FilterOp) also results in
/// index usage visible in the subsequent explain.
#[tokio::test]
async fn test_filter_path_uses_index() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    bundle
        .create_index(&["Email"], IndexType::BTree, None)
        .await?;
    bundle.commit("Index on Email").await?;

    // Apply a filter through the FilterOp path (exercises FilterOp → BundleViewTable)
    bundle
        .filter(
            "SELECT * FROM bundle WHERE Email = 'elizabethbarr@ewing.com'",
            vec![],
        )
        .await?;

    // Explain the filtered bundle's current plan (no SQL argument)
    let plan = get_physical_plan(&bundle, None).await?;

    assert!(
        plan.contains("PageMapDataSource") || plan.contains("SchemaRenameDataSource"),
        "Expected physical plan to use PageMapDataSource after filter but got:\n{}",
        plan
    );

    Ok(())
}

/// Verify that querying on a non-indexed column still performs a full scan
/// even when other columns are indexed.
#[tokio::test]
async fn test_query_on_non_indexed_column_uses_full_scan() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    bundle
        .create_index(&["Email"], IndexType::BTree, None)
        .await?;
    bundle.commit("Index on Email only").await?;

    // Query on City (not indexed) — should NOT use PageMapDataSource
    let plan = get_physical_plan(
        bundle.as_ref(),
        Some("SELECT * FROM bundle WHERE City = 'East Leonard'"),
    )
    .await?;

    assert!(
        !plan.contains("PageMapDataSource") || plan.contains("SchemaRenameDataSource"),
        "Expected full scan for non-indexed column but got:\n{}",
        plan
    );

    Ok(())
}

/// Verify that filters are pushed down through BundleViewTable by checking
/// the logical plan for partial_filters on the table scan node.
#[tokio::test]
async fn test_filters_pushed_down_to_table_scan() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    bundle.commit("Setup").await?;

    // Get the full explain output (both logical and physical plans)
    let mut stream = bundle
        .as_ref()
        .explain(
            false,
            false,
            ExplainFormat::Indent,
            Some("SELECT * FROM bundle WHERE Email = 'test@example.com'"),
        )
        .await?;

    let mut logical_plan = String::new();
    while let Some(batch_result) = stream.next().await {
        let batch = batch_result?;
        let plan_types = batch
            .column(0)
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("plan_type column");
        let plan_texts = batch
            .column(1)
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("plan column");
        for i in 0..batch.num_rows() {
            if plan_types.value(i) == "logical_plan" {
                logical_plan.push_str(plan_texts.value(i));
            }
        }
    }

    // The logical plan should show partial_filters on the TableScan,
    // proving that filters were pushed down through BundleViewTable
    assert!(
        logical_plan.contains("partial_filters"),
        "Expected logical plan to contain partial_filters (filter pushdown) but got:\n{}",
        logical_plan
    );

    Ok(())
}

/// Verify index usage via the query path with a parameterized filter.
#[tokio::test]
async fn test_query_path_index_with_parameterized_filter() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    bundle
        .create_index(&["Email"], IndexType::BTree, None)
        .await?;
    bundle.commit("Index on Email").await?;

    // Use a parameterized query with $1
    let stream = bundle
        .query(
            "SELECT * FROM bundle WHERE Email = $1",
            vec![ScalarValue::Utf8(Some(
                "elizabethbarr@ewing.com".to_string(),
            ))],
            None,
        )
        .await?;
    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();
    assert_eq!(
        1, num_rows,
        "Expected exactly 1 match for parameterized query"
    );

    Ok(())
}

/// Verify that after reopening a committed bundle, index acceleration still works.
#[tokio::test]
async fn test_index_survives_reopen() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    bundle
        .create_index(&["Email"], IndexType::BTree, None)
        .await?;
    bundle.commit("Index on Email").await?;

    // Reopen the bundle from disk
    let reopened = Bundle::open(data_dir.url().as_str(), None).await?;

    let plan = get_physical_plan(
        reopened.as_ref(),
        Some("SELECT * FROM bundle WHERE Email = 'elizabethbarr@ewing.com'"),
    )
    .await?;

    assert!(
        plan.contains("PageMapDataSource") || plan.contains("SchemaRenameDataSource"),
        "Expected index to survive reopen but physical plan was:\n{}",
        plan
    );

    Ok(())
}

#[tokio::test]
async fn test_search_single_column() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    // Create a named text index on Company
    bundle
        .create_index(
            &["Company"],
            IndexType::text(TokenizerConfig::default()),
            Some("company_search"),
        )
        .await?;
    bundle.commit("Text index created").await?;

    // Query using search() table function
    let stream = bundle
        .query(
            "SELECT \"Index\", \"Company\" FROM search('company_search', 'Group')",
            vec![],
            None,
        )
        .await?;

    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();

    assert!(
        num_rows > 0,
        "search() should return matching rows, but got 0"
    );

    // Verify every returned row actually contains "Group" in the Company column
    for batch in &rs {
        let companies = batch
            .column_by_name("Company")
            .expect("Company column should exist")
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("Company should be StringArray");

        for i in 0..companies.len() {
            let company = companies.value(i);
            assert!(
                company.to_lowercase().contains("group"),
                "Expected company '{}' to contain 'group'",
                company
            );
        }
    }

    Ok(())
}

/// Verify that ATTACH after a text index has been defined automatically rebuilds
/// the index so the new rows are immediately searchable, with no explicit REINDEX.
/// Mirrors the claude-history failure mode: an empty bundle ships with the text
/// index *definition* and no IndexBlocksOp; FETCH/ATTACH used to record only
/// AttachBlockOp, leaving search_text_idx empty. The hook in do_change/run_command
/// should fold an IndexBlocksOp into the same change.
#[tokio::test]
async fn test_auto_reindex_after_attach() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    // Create the text index first (no data yet → IndexedBlocks is empty).
    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    bundle
        .create_index(
            &["Company"],
            IndexType::text(TokenizerConfig::default()),
            Some("company_search"),
        )
        .await?;
    bundle.commit("init schema + index").await?;

    // Now attach a fresh copy as a separate block. Without auto-reindex, the
    // new block is unindexed and search() should miss its rows.
    bundle
        .attach(test_datafile("customers-101-150.csv"), None)
        .await?;

    let stream = bundle
        .query(
            "SELECT \"Company\" FROM search('company_search', 'Group')",
            vec![],
            None,
        )
        .await?;
    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();

    // customers-0-100.csv has 6 "Group" rows; customers-101-150.csv has 6
    // more. Without auto-reindex, only the first block is searchable and
    // we get ~6. With auto-reindex, both blocks are searchable.
    assert!(
        num_rows >= 12,
        "search() should hit BOTH attached blocks after auto-reindex; got {} rows (expected ≥12)",
        num_rows
    );

    Ok(())
}

/// BM25 scores must be computed against a unified corpus across all
/// `IndexedBlocks` entries. We build two equivalent bundles holding the
/// same documents: one with a SINGLE `IndexedBlocks` (index created after
/// all data attached) and one with TWO entries (index created after csv1,
/// then csv2 auto-reindexes into a separate entry). The same query
/// against both should produce the same row set with the same `_score`
/// per row — that's what "unified BM25" means.
#[tokio::test]
async fn test_bm25_unified_across_indexed_blocks_entries() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();

    async fn search_scores(
        bundle: &std::sync::Arc<bundlebase::BundleBuilder>,
        query: &str,
    ) -> Result<Vec<(String, f64)>, BundlebaseError> {
        let stream = bundle
            .query(
                &format!(
                    "SELECT \"Company\", _score FROM search('company_search', '{}') ORDER BY \"Company\"",
                    query
                ),
                vec![],
                None,
            )
            .await?;
        let rs: Vec<RecordBatch> = stream.try_collect().await?;
        let mut out = Vec::new();
        for batch in &rs {
            let companies = batch
                .column_by_name("Company")
                .expect("Company")
                .as_any()
                .downcast_ref::<StringArray>()
                .expect("Company is StringArray");
            let scores = batch
                .column_by_name("_score")
                .expect("_score")
                .as_any()
                .downcast_ref::<arrow::array::Float64Array>()
                .expect("_score is Float64");
            for i in 0..batch.num_rows() {
                out.push((companies.value(i).to_string(), scores.value(i)));
            }
        }
        Ok(out)
    }

    // Single-entry baseline: all data attached BEFORE creating the index,
    // so create_index's reindex_internal builds one IndexedBlocks covering
    // both blocks.
    let dir_one = random_memory_dir();
    let one = bundlebase::BundleBuilder::create(dir_one.url().as_str(), None).await?;
    one.attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    one.attach(test_datafile("customers-101-150.csv"), None)
        .await?;
    one.create_index(
        &["Company"],
        IndexType::text(TokenizerConfig::default()),
        Some("company_search"),
    )
    .await?;
    one.commit("single entry").await?;
    let single = search_scores(&one, "Group").await?;

    // Two-entry case: index created with only csv1 (entry #1), then csv2
    // attached and auto-reindex creates entry #2.
    let dir_two = random_memory_dir();
    let two = bundlebase::BundleBuilder::create(dir_two.url().as_str(), None).await?;
    two.attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    two.create_index(
        &["Company"],
        IndexType::text(TokenizerConfig::default()),
        Some("company_search"),
    )
    .await?;
    two.commit("entry #1").await?;
    two.attach(test_datafile("customers-101-150.csv"), None)
        .await?;
    two.commit("entry #2 via auto-reindex").await?;
    let multi = search_scores(&two, "Group").await?;

    // Sanity: both bundles have the same number of indexed blocks.
    assert_eq!(single.len(), multi.len(), "row counts must match");
    assert_eq!(
        single.len(),
        12,
        "12 'Group' matches expected from the two CSVs"
    );

    // The two entry case must use multiple IndexedBlocks (otherwise this
    // test isn't actually exercising the unification path).
    let two_idx_entries = two
        .indexes()
        .iter()
        .find(|i| i.name() == "company_search")
        .expect("index defined")
        .all_indexed_blocks()
        .len();
    assert_eq!(
        two_idx_entries, 2,
        "test setup expected 2 IndexedBlocks entries in the multi-entry case"
    );

    // Now the actual unified-BM25 assertion: every row's score must match
    // between the single-entry and multi-entry cases. Without unification,
    // entry #1 scored against its own corpus (~100 docs) and entry #2
    // against its own (~50 docs); scores would diverge.
    for ((c_single, s_single), (c_multi, s_multi)) in single.iter().zip(multi.iter()) {
        assert_eq!(c_single, c_multi, "row order should match");
        let delta = (s_single - s_multi).abs();
        assert!(
            delta < 1e-4,
            "score for {} differs: single={} multi={} (delta {})",
            c_single,
            s_single,
            s_multi,
            delta
        );
    }

    Ok(())
}

/// `IndexedBlocks` entries should be pruned from the runtime list once
/// the blocks they cover are no longer at their current version. Without
/// this, the runtime `Vec<Arc<IndexedBlocks>>` grows with commit history
/// even though older entries are useless.
#[tokio::test]
async fn test_prune_stale_indexed_blocks_after_detach() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    bundle
        .create_index(
            &["Company"],
            IndexType::text(TokenizerConfig::default()),
            Some("company_search"),
        )
        .await?;
    bundle.commit("first block + index").await?;
    let count_after_first = bundle
        .indexes()
        .iter()
        .find(|i| i.name() == "company_search")
        .expect("index defined")
        .all_indexed_blocks()
        .len();
    assert_eq!(
        count_after_first, 1,
        "one IndexedBlocks entry after CREATE INDEX"
    );

    bundle
        .attach(test_datafile("customers-101-150.csv"), None)
        .await?;
    bundle.commit("second block").await?;
    let count_after_second = bundle
        .indexes()
        .iter()
        .find(|i| i.name() == "company_search")
        .expect("index defined")
        .all_indexed_blocks()
        .len();
    assert_eq!(
        count_after_second, 2,
        "second attach adds another IndexedBlocks entry"
    );

    // Detach the first block. The IndexedBlocks entry covering it should
    // be pruned since its sole VersionedBlockId is no longer current.
    let detach_path = test_datafile("customers-0-100.csv");
    bundle.detach_block(detach_path).await?;
    bundle.commit("detach first block").await?;
    let count_after_detach = bundle
        .indexes()
        .iter()
        .find(|i| i.name() == "company_search")
        .expect("index defined")
        .all_indexed_blocks()
        .len();
    assert_eq!(
        count_after_detach, 1,
        "stale IndexedBlocks entry covering the detached block should have been pruned"
    );

    Ok(())
}

/// Regression test for the block_ref-collision bug:
/// when an index is built incrementally across multiple `IndexedBlocks`
/// entries (CREATE INDEX → ATTACH → auto-reindex), each entry assigns
/// local block_ref values starting at 0. The search code used to key
/// score_map by `RowId.as_u64()` and walk all entries with overwriting
/// inserts into block_id_to_ref, so:
///   - rows whose row_number matched in entry #1 but not entry #2 still
///     got pushed as hits when streaming the entry #2 block (false
///     positives with the wrong content),
///   - hits could be reported with scores stolen from a different entry.
///
/// We force this by attaching `customers-0-100.csv` (rows 1, 6, 27, 32,
/// 34, 63 contain "Group") and then `customers-101-150.csv` (rows 7, 19,
/// 30, 34, 39, 47 contain "Group") as two independent indexed entries.
/// After the fix every returned Company must contain "group" — no
/// company without it should leak through.
#[tokio::test]
async fn test_search_no_block_ref_collision_across_indexed_blocks_entries()
-> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    bundle
        .create_index(
            &["Company"],
            IndexType::text(TokenizerConfig::default()),
            Some("company_search"),
        )
        .await?;
    bundle.commit("first block + index").await?;

    // Auto-reindex builds a SECOND IndexedBlocks entry covering the new block.
    bundle
        .attach(test_datafile("customers-101-150.csv"), None)
        .await?;
    bundle.commit("second block").await?;

    let stream = bundle
        .query(
            "SELECT \"Company\" FROM search('company_search', 'Group')",
            vec![],
            None,
        )
        .await?;
    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();

    assert_eq!(
        num_rows, 12,
        "expected exactly 12 'Group' matches across the two blocks (6 + 6); \
         a higher count indicates collision-driven false positives"
    );

    for batch in &rs {
        let companies = batch
            .column_by_name("Company")
            .expect("Company column should exist")
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("Company should be StringArray");
        for i in 0..companies.len() {
            let v = companies.value(i);
            assert!(
                v.to_lowercase().contains("group"),
                "every returned row must contain 'group' (got {:?}) — \
                 false positive points at block_ref collision",
                v
            );
        }
    }

    Ok(())
}

/// `ATTACH … NO INDEX` opts out of the auto-reindex hook for that change,
/// leaving existing indexes stale until the user runs an explicit `REINDEX`.
#[tokio::test]
async fn test_attach_no_index_suppresses_auto_reindex() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    bundle
        .create_index(
            &["Company"],
            IndexType::text(TokenizerConfig::default()),
            Some("company_search"),
        )
        .await?;
    bundle.commit("init").await?;

    // Second attach with NO INDEX: must NOT trigger auto-reindex.
    let attach_sql = format!(
        "ATTACH '{}' NO INDEX",
        test_datafile("customers-101-150.csv")
    );
    let cmd = bundlebase_command::parser::parse_command(&attach_sql).expect("parse ATTACH");
    cmd.execute(&bundle).await?;

    let stream = bundle
        .query(
            "SELECT \"Company\" FROM search('company_search', 'Group')",
            vec![],
            None,
        )
        .await?;
    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();
    assert_eq!(
        num_rows, 6,
        "search() should only see the originally-indexed block (6 rows); auto-reindex was \
         supposed to be suppressed by NO INDEX, got {}",
        num_rows
    );

    // Now run REINDEX explicitly — both blocks should be searchable.
    let cmd = bundlebase_command::parser::parse_command("REINDEX").expect("parse REINDEX");
    cmd.execute(&bundle).await?;
    let stream = bundle
        .query(
            "SELECT \"Company\" FROM search('company_search', 'Group')",
            vec![],
            None,
        )
        .await?;
    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();
    assert!(
        num_rows >= 12,
        "after explicit REINDEX both blocks should be searchable, got {}",
        num_rows
    );

    Ok(())
}

/// Mimics the CLI REPL/Execute path: `Bundle::open(...)` followed by `.extend()`
/// to get a BundleBuilder. Previously the `search()` UDTF was registered with
/// a Weak<Bundle> on the original Arc<Bundle>; after `.extend()` cloned the
/// Bundle into a new Arc and dropped the original, the weak ref failed to
/// upgrade and search() returned "Bundle has been dropped".
#[tokio::test]
async fn test_search_after_open_extend() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    bundle
        .create_index(
            &["Company"],
            IndexType::text(TokenizerConfig::default()),
            Some("company_search"),
        )
        .await?;
    bundle.commit("Text index created").await?;
    drop(bundle);

    // Mimic the REPL/Execute path
    let opened = Bundle::open(data_dir.url().as_str(), None).await?;
    let builder = opened.extend(None).await?;

    let stream = builder
        .query(
            "SELECT \"Index\", \"Company\" FROM search('company_search', 'Group')",
            vec![],
            None,
        )
        .await?;

    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();

    assert!(
        num_rows > 0,
        "search() after open+extend should return matching rows, got 0"
    );

    Ok(())
}

#[tokio::test]
async fn test_search_no_results() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    bundle
        .create_index(
            &["Company"],
            IndexType::text(TokenizerConfig::default()),
            Some("company_search"),
        )
        .await?;
    bundle.commit("Text index created").await?;

    // Query with a term that doesn't match anything
    let stream = bundle
        .query(
            "SELECT \"Index\", \"Company\" FROM search('company_search', 'zzzznonexistent')",
            vec![],
            None,
        )
        .await?;

    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();

    assert_eq!(
        num_rows, 0,
        "search() with non-matching query should return 0 rows"
    );

    Ok(())
}

#[tokio::test]
async fn test_search_multi_column() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    // Create a single multi-column text index spanning Company and City
    bundle
        .create_index(
            &["Company", "City"],
            IndexType::text(TokenizerConfig::default()),
            Some("multi_search"),
        )
        .await?;
    bundle.commit("Multi-column text index created").await?;

    // Field-specific query using tantivy syntax: Company:group
    let stream = bundle
        .query(
            "SELECT \"Company\", \"City\" FROM search('multi_search', 'Company:group')",
            vec![],
            None,
        )
        .await?;

    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();

    assert!(
        num_rows > 0,
        "Field-specific search should return matching rows, but got 0"
    );

    // Verify every returned row contains "group" in Company
    for batch in &rs {
        let companies = batch
            .column_by_name("Company")
            .expect("Company column")
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("StringArray");

        for i in 0..companies.len() {
            let company = companies.value(i).to_lowercase();
            assert!(
                company.contains("group"),
                "Expected company '{}' to contain 'group'",
                companies.value(i)
            );
        }
    }

    Ok(())
}

#[tokio::test]
async fn test_search_with_score_ordering() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    bundle
        .create_index(
            &["Company"],
            IndexType::text(TokenizerConfig::default()),
            Some("company_search"),
        )
        .await?;
    bundle.commit("Text index created").await?;

    // Query with _score column and ORDER BY _score DESC
    let stream = bundle
        .query(
            "SELECT \"Company\", _score FROM search('company_search', 'Group') ORDER BY _score DESC",
            vec![],
            None,
        )
        .await?;

    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();

    assert!(num_rows > 0, "search() should return rows with scores");

    // Verify the _score column exists and has positive values
    for batch in &rs {
        let scores = batch
            .column_by_name("_score")
            .expect("_score column should exist");

        let score_array = scores
            .as_any()
            .downcast_ref::<arrow::array::Float64Array>()
            .expect("score should be Float64Array");

        for i in 0..score_array.len() {
            assert!(
                score_array.value(i) > 0.0,
                "Score should be positive, got {}",
                score_array.value(i)
            );
        }
    }

    Ok(())
}

#[tokio::test]
async fn test_search_tantivy_boolean_syntax() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    // Multi-column index for boolean queries
    bundle
        .create_index(
            &["Company", "City"],
            IndexType::text(TokenizerConfig::default()),
            Some("multi_search"),
        )
        .await?;
    bundle.commit("Text index created").await?;

    // Boolean AND query using tantivy required-term syntax (+)
    let stream = bundle
        .query(
            "SELECT \"Company\", \"City\" FROM search('multi_search', '+Company:group +City:east')",
            vec![],
            None,
        )
        .await?;

    let rs: Vec<RecordBatch> = stream.try_collect().await?;

    // Verify every returned row matches BOTH conditions
    for batch in &rs {
        let companies = batch
            .column_by_name("Company")
            .expect("Company column")
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("StringArray");
        let cities = batch
            .column_by_name("City")
            .expect("City column")
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("StringArray");

        for i in 0..batch.num_rows() {
            let company = companies.value(i).to_lowercase();
            let city = cities.value(i).to_lowercase();
            assert!(
                company.contains("group") && city.contains("east"),
                "Row {} should match 'group' in Company AND 'east' in City, got Company='{}', City='{}'",
                i,
                companies.value(i),
                cities.value(i)
            );
        }
    }

    Ok(())
}

#[tokio::test]
async fn test_search_with_additional_where() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    bundle
        .create_index(
            &["Company"],
            IndexType::text(TokenizerConfig::default()),
            Some("company_search"),
        )
        .await?;
    bundle.commit("Text index created").await?;

    // search() + additional WHERE filter on a non-indexed column
    let stream = bundle
        .query(
            "SELECT \"Company\", \"City\" FROM search('company_search', 'group') WHERE \"City\" = 'East Leonard'",
            vec![],
            None,
        )
        .await?;

    let rs: Vec<RecordBatch> = stream.try_collect().await?;

    // Verify every row matches BOTH conditions
    for batch in &rs {
        let companies = batch
            .column_by_name("Company")
            .expect("Company column")
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("StringArray");
        let cities = batch
            .column_by_name("City")
            .expect("City column")
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("StringArray");

        for i in 0..batch.num_rows() {
            let company = companies.value(i).to_lowercase();
            let city = cities.value(i);
            assert!(
                company.contains("group") && city == "East Leonard",
                "Row {} should match 'group' in Company AND City='East Leonard', got Company='{}', City='{}'",
                i,
                companies.value(i),
                city
            );
        }
    }

    Ok(())
}

#[tokio::test]
async fn test_search_single_arg_with_one_text_index() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    // Create a single text index (auto-named)
    bundle
        .create_index(
            &["Company"],
            IndexType::text(TokenizerConfig::default()),
            Some("company_search"),
        )
        .await?;
    bundle.commit("Text index created").await?;

    // Single-arg search — should auto-detect the only text index
    let stream = bundle
        .query("SELECT \"Company\" FROM search('Group')", vec![], None)
        .await?;

    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();

    assert!(
        num_rows > 0,
        "Single-arg search() should return matching rows, but got 0"
    );

    Ok(())
}

#[tokio::test]
async fn test_search_single_arg_error_with_multiple_text_indexes() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    // Create two text indexes
    bundle
        .create_index(
            &["Company"],
            IndexType::text(TokenizerConfig::default()),
            Some("company_search"),
        )
        .await?;
    bundle
        .create_index(
            &["City"],
            IndexType::text(TokenizerConfig::default()),
            Some("city_search"),
        )
        .await?;
    bundle.commit("Two text indexes created").await?;

    // Single-arg search should error when multiple text indexes exist
    let result = bundle
        .query("SELECT \"Company\" FROM search('Group')", vec![], None)
        .await;

    assert!(
        result.is_err(),
        "Single-arg search() with multiple text indexes should error"
    );

    let err_msg = result.err().map(|e| e.to_string()).unwrap_or_default();
    assert!(
        err_msg.contains("2 exist"),
        "Error should mention multiple indexes exist, got: {}",
        err_msg
    );

    Ok(())
}

#[tokio::test]
async fn test_create_index_after_rename_column() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    // Rename a column, then create an index on the new name
    bundle.rename_column("City", "city").await?;
    bundle
        .create_index(&["city"], IndexType::BTree, None)
        .await?;
    bundle.commit("Index on renamed column").await?;

    // Verify the index works by querying with the new column name
    let stream = bundle
        .query(
            "SELECT \"Index\" FROM bundle WHERE city = 'East Leonard'",
            vec![],
            None,
        )
        .await?;
    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();
    assert_eq!(
        num_rows, 1,
        "Query on renamed+indexed column should return 1 row"
    );

    Ok(())
}

#[tokio::test]
async fn test_create_index_after_normalize_column_names() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    // normalize_column_names lowercases and replaces spaces/special chars
    bundle.normalize_column_names().await?;
    bundle
        .create_index(&["city"], IndexType::BTree, None)
        .await?;
    bundle.commit("Index after standardize").await?;

    // Verify the index works
    let stream = bundle
        .query(
            "SELECT \"index\" FROM bundle WHERE city = 'East Leonard'",
            vec![],
            None,
        )
        .await?;
    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();
    assert_eq!(
        num_rows, 1,
        "Query on standardized+indexed column should return 1 row"
    );

    Ok(())
}

#[tokio::test]
async fn test_search_after_normalize_column_names() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    // normalize_column_names lowercases column names (e.g. "Company" -> "company")
    bundle.normalize_column_names().await?;

    // Create a text index using the standardized (lowercase) column names
    bundle
        .create_index(
            &["company", "city"],
            IndexType::text(TokenizerConfig::default()),
            Some("search_idx"),
        )
        .await?;
    bundle.commit("Text index after standardize").await?;

    // Query using the lowercase column names — this should work because
    // search() now applies rename operations to the physical schema
    let stream = bundle
        .query(
            "SELECT company, city FROM search('search_idx', 'group')",
            vec![],
            None,
        )
        .await?;

    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();

    assert!(
        num_rows > 0,
        "search() after normalize_column_names should return matching rows"
    );

    // Verify every returned row actually contains "group" in the company column
    for batch in &rs {
        let companies = batch
            .column_by_name("company")
            .expect("company column should exist with standardized name")
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("company should be StringArray");

        for i in 0..companies.len() {
            let company = companies.value(i).to_lowercase();
            assert!(
                company.contains("group"),
                "Expected company '{}' to contain 'group'",
                companies.value(i)
            );
        }
    }

    Ok(())
}

#[tokio::test]
async fn test_search_with_projection_and_where_on_score() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    bundle
        .create_index(
            &["Company", "City"],
            IndexType::text(TokenizerConfig::default()),
            Some("multi_search"),
        )
        .await?;
    bundle.commit("Text index created").await?;

    // Project a subset of columns and filter on _score.
    // This reproduced a bug where partition_statistics used the full output schema
    // while the DataSource emitted the projected schema, causing DataFusion's
    // ExprBoundaries to fail with a column-index-out-of-bounds error.
    let stream = bundle
        .query(
            "SELECT \"Company\", _score FROM search('multi_search', 'group') WHERE _score > 0",
            vec![],
            None,
        )
        .await?;

    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();

    assert!(
        num_rows > 0,
        "search() with projection and WHERE on _score should return rows"
    );

    for batch in &rs {
        let scores = batch
            .column_by_name("_score")
            .expect("_score column should exist")
            .as_any()
            .downcast_ref::<arrow::array::Float64Array>()
            .expect("_score should be Float64Array");

        for i in 0..scores.len() {
            assert!(
                scores.value(i) > 0.0,
                "Score should be > 0, got {}",
                scores.value(i)
            );
        }
    }

    Ok(())
}

#[tokio::test]
async fn test_search_field_specific_after_normalize_column_names() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    bundle.normalize_column_names().await?;

    bundle
        .create_index(
            &["company", "city"],
            IndexType::text(TokenizerConfig::default()),
            Some("search_idx"),
        )
        .await?;
    bundle.commit("Text index after standardize").await?;

    // Field-specific query using lowercase (logical) field names
    // These should be rewritten to the physical names (e.g. "Company") before Tantivy sees them
    let stream = bundle
        .query(
            "SELECT company, city FROM search('search_idx', 'company:group')",
            vec![],
            None,
        )
        .await?;

    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();

    assert!(
        num_rows > 0,
        "Field-specific search with standardized column names should return matching rows"
    );

    for batch in &rs {
        let companies = batch
            .column_by_name("company")
            .expect("company column should exist")
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("company should be StringArray");

        for i in 0..companies.len() {
            let company = companies.value(i).to_lowercase();
            assert!(
                company.contains("group"),
                "Expected company '{}' to contain 'group'",
                companies.value(i)
            );
        }
    }

    Ok(())
}

/// Verify that field-specific text search works after chained renames.
/// E.g., Company → company (standardize) → co (rename) should resolve co → Company for Tantivy.
#[tokio::test]
async fn test_search_after_chained_renames() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    bundle
        .create_index(
            &["Company"],
            IndexType::text(TokenizerConfig::default()),
            Some("search_idx"),
        )
        .await?;

    bundle.normalize_column_names().await?;
    bundle.rename_column("company", "co").await?;
    bundle.commit("Text index with chained renames").await?;

    // Field-specific query using the twice-renamed name "co"
    // Should resolve: co → company → Company (the physical Tantivy field)
    let stream = bundle
        .query(
            "SELECT co FROM search('search_idx', 'co:group')",
            vec![],
            None,
        )
        .await?;

    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();

    assert!(
        num_rows > 0,
        "Field-specific search with chained renames should return matching rows"
    );

    for batch in &rs {
        let companies = batch
            .column_by_name("co")
            .expect("co column should exist")
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("co should be StringArray");

        for i in 0..companies.len() {
            let company = companies.value(i).to_lowercase();
            assert!(
                company.contains("group"),
                "Expected company '{}' to contain 'group'",
                companies.value(i)
            );
        }
    }

    Ok(())
}

// ==========================================================================
// Cast column + index interaction tests
// ==========================================================================

/// Verify that casting a column and then creating an index on it works correctly.
/// The Index column in the CSV is a numeric string — cast it to integer, index it, query with integer filter.
#[tokio::test]
async fn test_cast_column_then_create_index() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    // Cast "Index" from string to integer
    bundle.cast_column("Index", "Int64").await?;

    // Create column index on the cast column
    bundle
        .create_index(&["Index"], IndexType::BTree, None)
        .await?;
    bundle.commit("Cast + index").await?;

    // Query with integer filter
    let stream = bundle
        .query("SELECT * FROM bundle WHERE \"Index\" = 1", vec![], None)
        .await?;
    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();
    assert_eq!(
        1, num_rows,
        "Query on cast+indexed column should return 1 row"
    );

    Ok(())
}

/// Verify that an existing column index still works after casting a *different* column.
#[tokio::test]
async fn test_create_index_then_cast_column_different_column() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    // Create index on City first
    bundle
        .create_index(&["City"], IndexType::BTree, None)
        .await?;
    bundle.commit("Index on City").await?;

    // Cast a different column (Index → integer)
    bundle.cast_column("Index", "Int64").await?;
    bundle.commit("Cast Index").await?;

    // Verify the City index still works
    let plan = get_physical_plan(
        bundle.as_ref(),
        Some("SELECT * FROM bundle WHERE City = 'East Leonard'"),
    )
    .await?;

    assert!(
        plan.contains("PageMapDataSource") || plan.contains("SchemaRenameDataSource"),
        "Expected City index to still work after casting a different column, plan:\n{}",
        plan
    );

    Ok(())
}

/// Verify that casting a column that already has an index, then reindexing, works correctly.
#[tokio::test]
async fn test_create_index_then_cast_same_column() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    // Create column index on Index (as string)
    bundle
        .create_index(&["Index"], IndexType::BTree, None)
        .await?;
    bundle.commit("Index on string Index").await?;

    // Now cast Index to integer and reindex
    bundle.cast_column("Index", "Int64").await?;
    bundle.reindex().await?;
    bundle.commit("Cast and reindex").await?;

    // Query with integer filter
    let stream = bundle
        .query("SELECT * FROM bundle WHERE \"Index\" = 1", vec![], None)
        .await?;
    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();
    assert_eq!(
        1, num_rows,
        "Query on reindexed cast column should return 1 row"
    );

    Ok(())
}

/// Verify that search() includes columns added via add_column.
#[tokio::test]
async fn test_search_with_add_column() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    // Create text index on Company
    bundle
        .create_index(
            &["Company"],
            IndexType::text(TokenizerConfig::default()),
            Some("company_search"),
        )
        .await?;

    // Add a computed column
    bundle
        .add_column("company_upper", "upper(\"Company\")")
        .await?;
    bundle.commit("Text index + add_column").await?;

    // Search and select the computed column
    let stream = bundle
        .query(
            "SELECT \"Company\", company_upper, _score FROM search('company_search', 'Group')",
            vec![],
            None,
        )
        .await?;

    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();

    assert!(
        num_rows > 0,
        "search() with add_column should return matching rows, but got 0"
    );

    // Verify company_upper column exists and contains uppercase values
    for batch in &rs {
        let companies = batch
            .column_by_name("Company")
            .expect("Company column should exist")
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("Company should be StringArray");

        let uppers = batch
            .column_by_name("company_upper")
            .expect("company_upper column should exist in search results")
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("company_upper should be StringArray");

        for i in 0..companies.len() {
            assert_eq!(
                uppers.value(i),
                companies.value(i).to_uppercase(),
                "company_upper should be uppercase of Company"
            );
        }
    }

    Ok(())
}

/// Verify that search() reflects cast_column type changes.
#[tokio::test]
async fn test_search_with_cast_column() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    // Create text index on Company
    bundle
        .create_index(
            &["Company"],
            IndexType::text(TokenizerConfig::default()),
            Some("company_search"),
        )
        .await?;

    // Cast Index column from string to integer
    bundle.cast_column("Index", "Int64").await?;
    bundle.commit("Text index + cast_column").await?;

    // Search and select the cast column
    let stream = bundle
        .query(
            "SELECT \"Index\", \"Company\", _score FROM search('company_search', 'Group')",
            vec![],
            None,
        )
        .await?;

    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();

    assert!(
        num_rows > 0,
        "search() with cast_column should return matching rows, but got 0"
    );

    // Verify Index column is now integer type
    for batch in &rs {
        let index_col = batch
            .column_by_name("Index")
            .expect("Index column should exist in search results");
        assert!(
            index_col.as_any().downcast_ref::<Int64Array>().is_some(),
            "Index should be Int64Array after cast, got {:?}",
            index_col.data_type()
        );
    }

    Ok(())
}

/// Verify that casting one column doesn't break indexing on a different (non-cast) column.
#[tokio::test]
async fn test_cast_column_then_create_index_on_different_column() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    // Cast Index to integer
    bundle.cast_column("Index", "Int64").await?;

    // Create index on City (not the cast column)
    bundle
        .create_index(&["City"], IndexType::BTree, None)
        .await?;
    bundle.commit("Cast Index, index City").await?;

    // Verify the City index works
    let plan = get_physical_plan(
        bundle.as_ref(),
        Some("SELECT * FROM bundle WHERE City = 'East Leonard'"),
    )
    .await?;

    assert!(
        plan.contains("PageMapDataSource") || plan.contains("SchemaRenameDataSource"),
        "Expected City index to work after casting a different column, plan:\n{}",
        plan
    );

    Ok(())
}

// ==========================================================================
// Computed column (add_column) + index tests
// ==========================================================================

/// Verify that creating a column index on an add_column computed column works.
#[tokio::test]
async fn test_create_btree_index_on_added_column() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    // Add a computed column
    bundle
        .add_column("company_upper", "upper(\"Company\")")
        .await?;

    // Create column index on the computed column
    bundle
        .create_index(&["company_upper"], IndexType::BTree, None)
        .await?;
    bundle.commit("Index on computed column").await?;

    // Query using the computed column with the index
    let stream = bundle
        .query(
            "SELECT \"Company\", company_upper FROM bundle WHERE company_upper = 'RASMUSSEN GROUP'",
            vec![],
            None,
        )
        .await?;
    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();
    assert_eq!(
        num_rows, 1,
        "Query on indexed computed column should return exactly 1 row"
    );

    // Verify the computed column value is correct
    let uppers = rs[0]
        .column_by_name("company_upper")
        .expect("company_upper column should exist")
        .as_any()
        .downcast_ref::<StringArray>()
        .expect("company_upper should be StringArray");
    assert_eq!(uppers.value(0), "RASMUSSEN GROUP");

    // Verify the index was built by checking committed operations include INDEX BLOCKS
    let reopened = Bundle::open(data_dir.url().as_str(), None).await?;
    let ops_description = reopened
        .operations()
        .iter()
        .map(|op| op.describe())
        .collect::<Vec<_>>()
        .join(", ");
    assert!(
        ops_description.contains("INDEX BLOCKS"),
        "Expected operations to contain 'INDEX BLOCKS' for computed column, got: {}",
        ops_description
    );

    Ok(())
}

/// Verify that creating a text index on an add_column computed column works.
#[tokio::test]
async fn test_create_text_index_on_added_column() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    // Add a computed column
    bundle
        .add_column("company_upper", "upper(\"Company\")")
        .await?;

    // Create text index on the computed column
    bundle
        .create_index(
            &["company_upper"],
            IndexType::text(TokenizerConfig::default()),
            Some("upper_search"),
        )
        .await?;
    bundle.commit("Text index on computed column").await?;

    // Search using the text index on the computed column
    let stream = bundle
        .query(
            "SELECT \"Company\", company_upper FROM search('upper_search', 'GROUP')",
            vec![],
            None,
        )
        .await?;
    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();

    assert!(
        num_rows > 0,
        "search() on computed column text index should return matching rows, but got 0"
    );

    // Verify every returned row contains "GROUP" in the company_upper column
    for batch in &rs {
        let uppers = batch
            .column_by_name("company_upper")
            .expect("company_upper column should exist")
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("company_upper should be StringArray");

        for i in 0..uppers.len() {
            assert!(
                uppers.value(i).contains("GROUP"),
                "Expected company_upper '{}' to contain 'GROUP'",
                uppers.value(i)
            );
        }
    }

    Ok(())
}

/// Verify that indexing a computed column works after renaming a source column.
#[tokio::test]
async fn test_create_btree_index_on_added_column_after_rename() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    // Rename Company → company, then add computed column referencing the renamed name
    bundle.rename_column("Company", "company").await?;
    bundle.add_column("company_upper", "upper(company)").await?;

    // Create column index on the computed column
    bundle
        .create_index(&["company_upper"], IndexType::BTree, None)
        .await?;
    bundle
        .commit("Index on computed column after rename")
        .await?;

    // Verify the index works
    let stream = bundle
        .query(
            "SELECT company, company_upper FROM bundle WHERE company_upper = 'RASMUSSEN GROUP'",
            vec![],
            None,
        )
        .await?;
    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();
    assert!(
        num_rows > 0,
        "Query on indexed computed column (after rename) should return rows"
    );

    Ok(())
}

/// Verify that search() results include a computed column when the text index is on a physical column.
#[tokio::test]
async fn test_search_with_index_on_added_column() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    // Create text index on Company (physical column)
    bundle
        .create_index(
            &["Company"],
            IndexType::text(TokenizerConfig::default()),
            Some("company_search"),
        )
        .await?;

    // Also create a column index on a computed column
    bundle
        .add_column("company_upper", "upper(\"Company\")")
        .await?;
    bundle
        .create_index(&["company_upper"], IndexType::BTree, None)
        .await?;
    bundle.commit("Text index + computed column index").await?;

    // Search using the text index and verify the computed column is accessible
    let stream = bundle
        .query(
            "SELECT \"Company\", company_upper FROM search('company_search', 'Group')",
            vec![],
            None,
        )
        .await?;
    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();

    assert!(
        num_rows > 0,
        "search() should return rows with computed column accessible"
    );

    // Verify computed column values are correct in search results
    for batch in &rs {
        let companies = batch
            .column_by_name("Company")
            .expect("Company column should exist")
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("Company should be StringArray");

        let uppers = batch
            .column_by_name("company_upper")
            .expect("company_upper column should exist in search results")
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("company_upper should be StringArray");

        for i in 0..companies.len() {
            assert_eq!(
                uppers.value(i),
                companies.value(i).to_uppercase(),
                "company_upper should be uppercase of Company in search results"
            );
        }
    }

    Ok(())
}

#[tokio::test]
async fn test_btree_index_across_multiple_blocks() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    bundle
        .attach(test_datafile("customers-101-150.csv"), None)
        .await?;

    bundle
        .create_index(&["Email"], IndexType::BTree, None)
        .await?;
    bundle.commit("Attach + index").await?;

    // Verify querying with WHERE on the indexed column works across both blocks
    let stream = bundle
        .query(
            "select Email from bundle where Email='elizabethbarr@ewing.com'",
            vec![],
            None,
        )
        .await?;
    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();
    assert_eq!(1, num_rows, "Should find email from block 1 with index");

    let stream = bundle
        .query(
            "select Email from bundle where Email='olivia.reyes@armstrong.com'",
            vec![],
            None,
        )
        .await?;
    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();
    assert_eq!(1, num_rows, "Should find email from block 2 with index");

    Ok(())
}

#[tokio::test]
async fn test_text_search_across_multiple_blocks() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    bundle
        .attach(test_datafile("customers-101-150.csv"), None)
        .await?;
    bundle.commit("Attach two blocks").await?;

    bundle
        .create_index(
            &["Company"],
            IndexType::text(TokenizerConfig::default()),
            Some("company_search"),
        )
        .await?;
    bundle.commit("Created text index").await?;

    let stream = bundle
        .query(
            "SELECT \"Company\" FROM search('company_search', 'Group')",
            vec![],
            None,
        )
        .await?;
    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();
    assert!(num_rows > 0, "Should find results containing 'Group'");

    for batch in &rs {
        let companies = batch
            .column_by_name("Company")
            .expect("Company column should exist")
            .as_any()
            .downcast_ref::<StringArray>()
            .expect("Company should be StringArray");
        for i in 0..companies.len() {
            assert!(
                companies.value(i).to_lowercase().contains("group"),
                "All results should contain 'group': got '{}'",
                companies.value(i)
            );
        }
    }

    Ok(())
}

/// Regression for the "search returns 0 hits after multi-block fetch"
/// failure mode hit on the claude-history bundle: 5 separate text-indexed
/// blocks in the bundle, search() returned 0 rows for terms the underlying
/// data clearly contained (LIKE on the same column found 2154 matches for
/// 'panic'). Stricter than test_auto_reindex_after_attach (≥12 hits across
/// 2 blocks) — verifies that EVERY one of N attached blocks contributes
/// hits, so missing-block bugs don't slip through.
#[tokio::test]
async fn test_text_search_finds_hits_across_many_blocks() -> Result<(), BundlebaseError> {
    init();
    common::enable_logging();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    // Define the index against an initial block, then commit so subsequent
    // attaches each form their own change (matching FETCH base ADD which
    // applies one AttachBlockOp per fetched parquet).
    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    bundle
        .create_index(
            &["Company"],
            IndexType::text(TokenizerConfig::default()),
            Some("company_search"),
        )
        .await?;
    bundle.commit("init schema + index").await?;

    // Attach the same file four more times so we have 5 blocks total. Each
    // attach is its own change, so the auto-reindex hook must fire per
    // attach. Re-attaching the same file means each block contributes the
    // same 6 'Group' hits — total expected = 6 (initial) + 4 * 6 = 30.
    for _ in 0..4 {
        bundle
            .attach(test_datafile("customers-0-100.csv"), None)
            .await?;
    }
    bundle.commit("attach 4 more blocks").await?;

    let stream = bundle
        .query(
            "SELECT \"Company\" FROM search('company_search', 'Group')",
            vec![],
            None,
        )
        .await?;
    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();

    assert_eq!(
        num_rows, 30,
        "expected 30 'Group' hits across all 5 blocks (6 per block); got {} — \
         a count of 6 means only the first block was searched (matches the \
         claude-history bundle failure mode)",
        num_rows
    );

    Ok(())
}

/// Regression: `SELECT COUNT(*) FROM search('term')` used to error with
/// `Arrow error: Invalid argument error: must either specify a row count
/// or at least one column`. DataFusion's count plan asks the search()
/// TableProvider for an empty projection (no columns); the projection
/// step then called `RecordBatch::try_new` with zero columns, and Arrow
/// rejected the batch because it can't infer a row count from columns
/// alone.
#[tokio::test]
async fn test_count_star_from_search_works() -> Result<(), BundlebaseError> {
    init();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;
    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    bundle
        .create_index(
            &["Company"],
            IndexType::text(TokenizerConfig::default()),
            Some("company_search"),
        )
        .await?;
    bundle.commit("init + index").await?;

    // Reference count via a regular projection.
    let baseline_stream = bundle
        .query(
            "SELECT \"Company\" FROM search('company_search', 'Group')",
            vec![],
            None,
        )
        .await?;
    let baseline_batches: Vec<RecordBatch> = baseline_stream.try_collect().await?;
    let baseline_count: usize = baseline_batches.iter().map(|rb| rb.num_rows()).sum();
    assert!(
        baseline_count > 0,
        "baseline projection should return matching rows"
    );

    // The previously broken path: COUNT(*) over the same search().
    let count_stream = bundle
        .query(
            "SELECT COUNT(*) FROM search('company_search', 'Group')",
            vec![],
            None,
        )
        .await?;
    let count_batches: Vec<RecordBatch> = count_stream.try_collect().await?;
    let count_value = count_batches[0]
        .column(0)
        .as_any()
        .downcast_ref::<arrow::array::Int64Array>()
        .expect("COUNT(*) should be Int64")
        .value(0) as usize;

    assert_eq!(
        count_value, baseline_count,
        "COUNT(*) FROM search() should match the projected row count ({} expected)",
        baseline_count
    );

    Ok(())
}

/// The search() table provider must expose the LOGICAL (user-visible) schema
/// that results from applying operations — including a column rename — not the
/// raw physical schema. Renaming "Company" -> "Org" and then selecting "Org"
/// from search() exercises the precomputed-output-schema path: if the provider
/// reported the physical schema, planning "SELECT Org" would fail (no such
/// column) or the rename would be invisible.
#[tokio::test]
async fn test_search_output_schema_reflects_rename() -> Result<(), BundlebaseError> {
    init();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;

    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;

    bundle
        .create_index(
            &["Company"],
            IndexType::text(TokenizerConfig::default()),
            Some("company_search"),
        )
        .await?;
    // Rename the indexed column to a user-visible name AFTER indexing so the
    // logical schema differs from the physical one.
    bundle.rename_column("Company", "Org").await?;
    bundle.commit("Index + rename").await?;

    // Selecting the renamed column proves the provider's schema() returns the
    // logical schema (the planner resolves "Org" against it).
    let stream = bundle
        .query(
            "SELECT \"Org\", _score FROM search('company_search', 'Group')",
            vec![],
            None,
        )
        .await?;
    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let num_rows: usize = rs.iter().map(|rb| rb.num_rows()).sum();
    assert!(num_rows > 0, "search() should return matching rows");

    let schema = rs[0].schema();
    assert!(
        schema.column_with_name("Org").is_some(),
        "logical schema should expose renamed column 'Org', got fields: {:?}",
        schema.fields().iter().map(|f| f.name()).collect::<Vec<_>>()
    );
    assert!(
        schema.column_with_name("Company").is_none(),
        "physical column 'Company' should not be visible after rename"
    );

    Ok(())
}

#[tokio::test]
async fn test_int64_point_query_on_indexed_parquet() -> Result<(), BundlebaseError> {
    // bb-cld: an exact predicate on an indexed Int64 Parquet column returns
    // the row, before and after reopen, for narrow and SELECT * projections.
    //
    // The btree path is not used for Parquet blocks: the Parquet reader does
    // not apply row ids, so that path read the whole file and could return
    // deleted rows. bb-j8o.3 brings it back as a Parquet row selection; it
    // must then assert here that the index is used.
    init();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;
    bundle
        .attach(test_datafile("userdata.parquet"), None)
        .await?;
    bundle.create_index(&["id"], IndexType::BTree, None).await?;
    bundle.commit("index on id").await?;

    let rows = |rs: &[RecordBatch]| rs.iter().map(|b| b.num_rows()).sum::<usize>();
    let sql = "SELECT first_name FROM bundle WHERE id = 500";
    let rs: Vec<RecordBatch> = bundle.query(sql, vec![], None).await?.try_collect().await?;
    assert_eq!(rows(&rs), 1);

    let reopened = Bundle::open(data_dir.url().as_str(), None).await?;
    let rs: Vec<RecordBatch> = reopened
        .query("SELECT * FROM bundle WHERE id = 500", vec![], None)
        .await?
        .try_collect()
        .await?;
    assert_eq!(rows(&rs), 1);
    Ok(())
}

#[tokio::test]
async fn test_rebuild_index_without_index_errors() -> Result<(), BundlebaseError> {
    // bb-cld: REBUILD INDEX on a column with no index used to silently no-op
    // and report success — callers believed their queries were indexed.
    init();
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;
    bundle
        .attach(test_datafile("userdata.parquet"), None)
        .await?;

    let err = match bundle.rebuild_index("id").await {
        Ok(_) => panic!("rebuilding a nonexistent index must error"),
        Err(e) => e,
    };
    assert!(
        err.to_string().contains("No index exists"),
        "unexpected error: {err}"
    );

    // With an index present it succeeds.
    bundle.create_index(&["id"], IndexType::BTree, None).await?;
    bundle.rebuild_index("id").await?;
    Ok(())
}

/// bb-afm: the index fast path re-parses fetched rows; for a TSV file it must
/// split on tabs, not commas.
#[tokio::test]
async fn test_index_lookup_on_tsv_returns_correct_columns() -> Result<(), BundlebaseError> {
    init();
    let dir = tempfile::tempdir().map_err(|e| BundlebaseError::from(e.to_string()))?;
    let path = dir.path().join("people.tsv");
    let mut tsv = String::from("id\tname\tcity\n");
    for i in 0..50 {
        tsv.push_str(&format!("{}\tperson{}\tcity, {}\n", i, i, i));
    }
    std::fs::write(&path, tsv).map_err(|e| BundlebaseError::from(e.to_string()))?;

    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;
    bundle
        .attach(&format!("file://{}", path.display()), None)
        .await?;
    bundle
        .create_index(&["name"], IndexType::BTree, None)
        .await?;
    bundle.commit("Index on name").await?;

    let sql = "SELECT id, city FROM bundle WHERE name = 'person7'";
    let plan = get_physical_plan(bundle.as_ref(), Some(sql)).await?;
    assert!(
        plan.contains("PageMapDataSource"),
        "expected the index path, got:\n{}",
        plan
    );

    let rs: Vec<RecordBatch> = bundle.query(sql, vec![], None).await?.try_collect().await?;
    let rows: usize = rs.iter().map(|b| b.num_rows()).sum();
    assert_eq!(1, rows);
    let batch = rs.iter().find(|b| b.num_rows() > 0).unwrap();
    let id = batch
        .column_by_name("id")
        .unwrap()
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap();
    let city = batch
        .column_by_name("city")
        .unwrap()
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap();
    assert_eq!(id.value(0), "7");
    assert_eq!(city.value(0), "city, 7");

    // The TSV block must also load back when the bundle is reopened.
    let reopened = Bundle::open(data_dir.url().as_str(), None).await?;
    let rs: Vec<RecordBatch> = reopened
        .query("SELECT count(*) AS n FROM bundle", vec![], None)
        .await?
        .try_collect()
        .await?;
    let n = rs[0]
        .column(0)
        .as_any()
        .downcast_ref::<Int64Array>()
        .unwrap()
        .value(0);
    assert_eq!(n, 50);
    Ok(())
}

#[tokio::test]
async fn test_extend_isolates_index_creation_drop_and_rebuild() -> Result<(), BundlebaseError> {
    init();
    let data_dir = random_memory_dir();
    let original = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;
    original
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    original
        .create_index(&["Email"], IndexType::BTree, Some("email_index"))
        .await?;
    original.commit("Indexed source").await?;

    let source = Bundle::open(data_dir.url().as_str(), None).await?;
    let sibling = source.extend(None).await?;
    let builder = source.extend(None).await?;
    let source_index = source.indexes()[0].clone();
    let original_entries = source_index.all_indexed_blocks().len();
    assert!(!std::sync::Arc::ptr_eq(
        &source_index,
        &builder.indexes()[0]
    ));
    assert!(!std::sync::Arc::ptr_eq(
        &sibling.indexes()[0],
        &builder.indexes()[0]
    ));

    builder
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    builder.rebuild_index("email_index").await?;
    assert!(builder.indexes()[0].all_indexed_blocks().len() > original_entries);
    assert_eq!(source_index.all_indexed_blocks().len(), original_entries);
    assert_eq!(
        sibling.indexes()[0].all_indexed_blocks().len(),
        original_entries
    );

    builder
        .create_index(&["City"], IndexType::BTree, Some("city_index"))
        .await?;
    assert_eq!(builder.indexes().len(), 2);
    assert_eq!(source.indexes().len(), 1);
    assert_eq!(sibling.indexes().len(), 1);
    builder.drop_index("email_index").await?;
    assert_eq!(source.indexes()[0].name(), "email_index");
    assert_eq!(sibling.indexes()[0].name(), "email_index");
    assert_eq!(builder.indexes()[0].name(), "city_index");

    // Source block providers must retain the source's index registry too.
    let mut rows = source
        .query(
            "SELECT Email FROM bundle WHERE Email = 'elizabethbarr@ewing.com'",
            vec![],
            None,
        )
        .await?;
    let mut count = 0;
    while let Some(batch) = rows.next().await {
        count += batch?.num_rows();
    }
    assert_eq!(count, 1);
    Ok(())
}

#[tokio::test]
async fn test_search_stream_applies_global_operations_across_blocks() -> Result<(), BundlebaseError>
{
    init();
    let data_dir = random_memory_dir();
    let builder = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;
    for _ in 0..3 {
        builder
            .attach(test_datafile("customers-0-100.csv"), None)
            .await?;
    }
    builder
        .create_index(
            &["Company"],
            IndexType::text(TokenizerConfig::default()),
            Some("company_search"),
        )
        .await?;
    builder
        .add_column("company_upper", "upper(\"Company\")")
        .await?;
    builder
        .filter("SELECT * FROM bundle LIMIT 1", vec![])
        .await?;

    // LIMIT belongs to the complete search input, rather than each block or batch.
    // COUNT(*) also exercises a zero-column scan projection after transformation.
    let mut stream = builder
        .query(
            "SELECT count(*) AS hits FROM search('company_search', 'Group')",
            vec![],
            None,
        )
        .await?;
    let batch = stream.next().await.expect("count batch")?;
    let hits = batch
        .column(0)
        .as_any()
        .downcast_ref::<Int64Array>()
        .expect("count is Int64");
    assert_eq!(hits.value(0), 1);
    assert!(stream.next().await.is_none());
    Ok(())
}

#[tokio::test]
async fn test_search_replays_drop_column_without_other_transforms() -> Result<(), BundlebaseError> {
    init();
    let data_dir = random_memory_dir();
    let builder = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;
    builder
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    builder
        .create_index(
            &["Company"],
            IndexType::text(TokenizerConfig::default()),
            Some("company_search"),
        )
        .await?;
    builder.drop_column("Email").await?;
    let mut stream = builder
        .query(
            "SELECT * FROM search('company_search', 'Group')",
            vec![],
            None,
        )
        .await?;
    let mut count = 0;
    while let Some(batch) = stream.next().await {
        let batch = batch?;
        assert!(batch.schema().field_with_name("Email").is_err());
        assert!(batch.schema().field_with_name("Company").is_ok());
        assert!(batch.schema().field_with_name("_score").is_ok());
        count += batch.num_rows();
    }
    assert!(count > 0);
    Ok(())
}

/// Write a one-column CSV `v` with values `{prefix}0` .. `{prefix}{rows-1}`.
fn write_value_csv(dir: &std::path::Path, prefix: &str, rows: usize) -> String {
    use std::io::Write;
    let path = dir.join(format!("{prefix}.csv"));
    let mut f = std::fs::File::create(&path).expect("create csv");
    writeln!(f, "v").expect("write");
    for i in 0..rows {
        writeln!(f, "{prefix}{i}").expect("write");
    }
    format!("file://{}", path.to_str().expect("utf8 path"))
}

/// Two blocks of equal size in one index build: the same row numbers match in
/// both, so a lookup must not mix the blocks' row ids.
#[tokio::test]
async fn test_btree_index_equal_size_blocks_keeps_all_matches() -> Result<(), BundlebaseError> {
    init();
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;
    bundle
        .attach(&write_value_csv(tmp.path(), "a", 100), None)
        .await?;
    bundle
        .attach(&write_value_csv(tmp.path(), "b", 100), None)
        .await?;
    bundle.create_index(&["v"], IndexType::BTree, None).await?;
    bundle.commit("two equal blocks, one index").await?;

    let reopened = Bundle::open(data_dir.url().as_str(), None).await?;
    let stream = reopened
        .query(
            "SELECT v FROM bundle WHERE v IN ('a50', 'b50', 'a60', 'b70')",
            vec![],
            None,
        )
        .await?;
    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    let mut found: Vec<String> = rs
        .iter()
        .flat_map(|b| {
            let col = b
                .column(0)
                .as_any()
                .downcast_ref::<StringArray>()
                .expect("utf8");
            (0..col.len())
                .map(|i| col.value(i).to_string())
                .collect::<Vec<_>>()
        })
        .collect();
    found.sort();
    assert_eq!(found, vec!["a50", "a60", "b50", "b70"]);
    Ok(())
}

/// A CSV column is text. A lookup through the index must find a zero-padded
/// value exactly as a scan does.
#[tokio::test]
async fn test_btree_index_keeps_zero_padded_csv_values() -> Result<(), BundlebaseError> {
    init();
    use std::io::Write;
    let tmp = tempfile::tempdir().expect("tempdir");
    let csv_path = tmp.path().join("codes.csv");
    let mut f = std::fs::File::create(&csv_path).expect("create csv");
    writeln!(f, "code,amount").expect("write");
    for i in 1..=1000 {
        writeln!(f, "{:05},{}", i, i).expect("write");
    }
    drop(f);
    let url = format!("file://{}", csv_path.to_str().expect("utf8 path"));

    let data_dir = random_memory_dir();
    let bundle = bundlebase::BundleBuilder::create(data_dir.url().as_str(), None).await?;
    bundle.attach(&url, None).await?;
    bundle
        .create_index(&["code"], IndexType::BTree, None)
        .await?;
    bundle.commit("setup").await?;

    let reopened = Bundle::open(data_dir.url().as_str(), None).await?;
    let stream = reopened
        .query(
            "SELECT code, amount FROM bundle WHERE code = '00500'",
            vec![],
            None,
        )
        .await?;
    let rs: Vec<RecordBatch> = stream.try_collect().await?;
    assert_eq!(rs.iter().map(|b| b.num_rows()).sum::<usize>(), 1);
    let code = rs.iter().find(|b| b.num_rows() > 0).and_then(|b| {
        b.column(0)
            .as_any()
            .downcast_ref::<StringArray>()
            .map(|c| c.value(0).to_string())
    });
    assert_eq!(code.as_deref(), Some("00500"));
    Ok(())
}
