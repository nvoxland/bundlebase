//! Two writers open the same committed version, each makes a change that is
//! valid on its own, and both commit. There is no lock and no compare-and-swap
//! (ADR-015), so the second writer does not see the first commit. Replay must
//! still open the bundle, the same way on every client: an operation whose
//! target an earlier commit already removed or created is skipped.
use bundlebase::bundle::BundleFacade;
use bundlebase::test_utils::{random_memory_dir, test_datafile};
use bundlebase_command::BundleBuilderExt;
use bundlebase_common::BundlebaseError;
use bundlebase_index::IndexType;
use futures::TryStreamExt;
use std::sync::Arc;

mod common;

const FIRST: &str = "customers-0-100.csv"; // Index 1..=100
const SECOND: &str = "customers-101-150.csv"; // Index 101..=150

fn init() {
    common::init_catalog();
}

async fn count(facade: &dyn BundleFacade, sql: &str) -> Result<i64, BundlebaseError> {
    let batches: Vec<_> = facade.query(sql, vec![], None).await?.try_collect().await?;
    let batch = batches
        .iter()
        .find(|b| b.num_rows() > 0)
        .ok_or("count query returned no rows")?;
    Ok(batch
        .column(0)
        .as_any()
        .downcast_ref::<arrow::array::Int64Array>()
        .ok_or("expected Int64 count")?
        .value(0))
}

async fn two_block_bundle(url: &str) -> Result<(), BundlebaseError> {
    let builder = bundlebase::BundleBuilder::create(url, None).await?;
    builder.attach(test_datafile(FIRST), None).await?;
    builder.attach(test_datafile(SECOND), None).await?;
    builder.commit("two blocks").await?;
    Ok(())
}

/// Two builders opened on the same committed version.
async fn two_writers(
    url: &str,
) -> Result<
    (
        Arc<bundlebase::BundleBuilder>,
        Arc<bundlebase::BundleBuilder>,
    ),
    BundlebaseError,
> {
    let a = bundlebase::Bundle::open(url, None)
        .await?
        .extend(None)
        .await?;
    let b = bundlebase::Bundle::open(url, None)
        .await?
        .extend(None)
        .await?;
    Ok((a, b))
}

#[tokio::test]
async fn same_view_name_from_two_writers() -> Result<(), BundlebaseError> {
    init();
    let url = random_memory_dir().url().to_string();
    two_block_bundle(&url).await?;
    let (a, b) = two_writers(&url).await?;

    a.create_view("chile", "select * from bundle where Country = 'Chile'")
        .await?;
    a.commit("A creates view").await?;
    b.create_view("chile", "select * from bundle where Country = 'Peru'")
        .await?;
    b.commit("B creates view with the same name").await?;

    let reopened = bundlebase::Bundle::open(&url, None).await?;
    assert_eq!(
        count(reopened.as_ref(), "SELECT COUNT(*) FROM bundle").await?,
        150
    );
    // The first commit in replay order wins.
    assert!(reopened.view("chile").await.is_ok());
    Ok(())
}

#[tokio::test]
async fn same_index_from_two_writers() -> Result<(), BundlebaseError> {
    init();
    let url = random_memory_dir().url().to_string();
    two_block_bundle(&url).await?;
    let (a, b) = two_writers(&url).await?;

    a.create_index(&["Email"], IndexType::BTree, None).await?;
    a.commit("A indexes Email").await?;
    b.create_index(&["Email"], IndexType::BTree, None).await?;
    b.commit("B indexes Email").await?;

    let reopened = bundlebase::Bundle::open(&url, None).await?;
    assert_eq!(
        count(
            reopened.as_ref(),
            "SELECT COUNT(*) FROM bundle WHERE Email = 'elizabethbarr@ewing.com'"
        )
        .await?,
        1
    );
    Ok(())
}

#[tokio::test]
async fn replace_of_a_block_another_writer_detached() -> Result<(), BundlebaseError> {
    init();
    let url = random_memory_dir().url().to_string();
    two_block_bundle(&url).await?;
    let (a, b) = two_writers(&url).await?;

    let tmp = tempfile::tempdir().expect("tempdir");
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../test_data")
        .join(SECOND);
    let copy = tmp.path().join("replacement.csv");
    std::fs::copy(&src, &copy).expect("copy fixture");
    let copy_url = format!("file://{}", copy.to_str().expect("utf8 path"));

    a.detach_block(test_datafile(SECOND)).await?;
    a.commit("A detaches the second block").await?;
    b.replace_block(test_datafile(SECOND), &copy_url).await?;
    b.commit("B replaces the second block").await?;

    let reopened = bundlebase::Bundle::open(&url, None).await?;
    assert_eq!(
        count(reopened.as_ref(), "SELECT COUNT(*) FROM bundle").await?,
        100
    );
    Ok(())
}

#[tokio::test]
async fn index_build_after_another_writer_dropped_the_index() -> Result<(), BundlebaseError> {
    init();
    let url = random_memory_dir().url().to_string();
    let builder = bundlebase::BundleBuilder::create(&url, None).await?;
    builder.attach(test_datafile(FIRST), None).await?;
    builder
        .create_index(&["Email"], IndexType::BTree, None)
        .await?;
    builder.commit("one block, indexed").await?;
    let (a, b) = two_writers(&url).await?;

    a.drop_index("Email").await?;
    a.commit("A drops the index").await?;
    // B attaches a block; auto-reindex records an index build for it.
    b.attach(test_datafile(SECOND), None).await?;
    b.commit("B attaches and indexes a block").await?;

    let reopened = bundlebase::Bundle::open(&url, None).await?;
    assert_eq!(
        count(reopened.as_ref(), "SELECT COUNT(*) FROM bundle").await?,
        150
    );
    Ok(())
}
