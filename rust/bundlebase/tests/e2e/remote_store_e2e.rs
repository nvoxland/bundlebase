//! Bundles and data blocks on an object store other than `file://` or
//! `memory://`.
//!
//! `counted://` (from `bundlebase::test_utils::counted_store`) is a local
//! filesystem under another scheme name. DataFusion knows it as little as it
//! knows `s3://`, so a scan through it exercises the same path.
use bundlebase::bundle::BundleFacade;
use bundlebase::test_utils::counted_store::{counted_url, register_counted_scheme};
use bundlebase::test_utils::random_memory_dir;
use bundlebase_command::BundleBuilderExt;
use bundlebase_common::BundlebaseError;
use futures::TryStreamExt;

use crate::common;

fn init() {
    common::init_catalog();
    register_counted_scheme();
}

fn test_data_path(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../test_data")
        .join(name)
        .canonicalize()
        .expect("test data file must exist")
}

async fn scanned_rows(facade: &dyn BundleFacade, sql: &str) -> Result<usize, BundlebaseError> {
    let batches: Vec<_> = facade.query(sql, vec![], None).await?.try_collect().await?;
    Ok(batches.iter().map(|b| b.num_rows()).sum())
}

/// Control: the same file through `file://`.
#[tokio::test]
async fn parquet_block_on_file_scheme_scans() -> Result<(), BundlebaseError> {
    init();
    let bundle =
        bundlebase::BundleBuilder::create(random_memory_dir().url().as_str(), None).await?;
    let url = format!("file://{}", test_data_path("userdata.parquet").display());
    bundle.attach(&url, None).await?;
    // One real column forces a data read; COUNT(*) alone is answered from
    // attach metadata.
    assert_eq!(
        scanned_rows(bundle.as_ref(), "SELECT id FROM bundle").await?,
        1000
    );
    Ok(())
}

#[tokio::test]
async fn parquet_block_on_other_object_store_scans() -> Result<(), BundlebaseError> {
    init();
    let bundle =
        bundlebase::BundleBuilder::create(random_memory_dir().url().as_str(), None).await?;
    bundle
        .attach(&counted_url(&test_data_path("userdata.parquet")), None)
        .await?;
    assert_eq!(
        scanned_rows(bundle.as_ref(), "SELECT id FROM bundle").await?,
        1000
    );
    Ok(())
}

#[tokio::test]
async fn csv_block_on_other_object_store_scans() -> Result<(), BundlebaseError> {
    init();
    let bundle =
        bundlebase::BundleBuilder::create(random_memory_dir().url().as_str(), None).await?;
    bundle
        .attach(&counted_url(&test_data_path("customers-0-100.csv")), None)
        .await?;
    assert_eq!(
        scanned_rows(bundle.as_ref(), "SELECT \"Email\" FROM bundle").await?,
        100
    );
    Ok(())
}

/// A whole bundle on the other store: create, attach a copied-in file, commit,
/// reopen, query.
#[tokio::test]
async fn bundle_on_other_object_store_round_trip() -> Result<(), BundlebaseError> {
    init();
    let tmp = tempfile::tempdir().expect("tempdir");
    let url = format!("{}/", counted_url(tmp.path()));
    let bundle = bundlebase::BundleBuilder::create(&url, None).await?;
    bundle
        .attach(&counted_url(&test_data_path("userdata.parquet")), None)
        .await?;
    bundle.commit("load").await?;

    let reopened = bundlebase::Bundle::open(&url, None).await?;
    assert_eq!(
        scanned_rows(reopened.as_ref(), "SELECT id FROM bundle WHERE id > 500").await?,
        500
    );
    Ok(())
}
