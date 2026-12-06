//! `system.max_memory`: the memory limit for query execution.
//!
//! The limit belongs to one memory pool that every bundle in the process
//! shares, so these tests live in their own test binary (their own process)
//! and run one at a time.
use bundlebase::bundle::BundleFacade;
use bundlebase::bundle_config::{PassedBundleConfig, Scope};
use bundlebase::test_utils::random_memory_url;
use bundlebase_command::BundleBuilderExt;
use bundlebase_common::BundlebaseError;
use futures::TryStreamExt;
use std::sync::Arc;

mod common;

/// Serializes the tests in this file: they change the process-wide limit.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A hash join cannot spill its build side: with a small limit it must fail.
const UNSPILLABLE: &str = "SELECT COUNT(*) FROM range(0, 2000000) a \
     JOIN range(0, 2000000) b ON a.value = b.value";

/// A sort spills to disk when it runs out of memory. About 96 MB of values
/// against a 48 MB limit. The limit must leave room for DataFusion's
/// sort-spill reservation (10 MB by default), or the sort cannot spill.
const SPILLABLE: &str = "SELECT value FROM range(0, 12000000) ORDER BY value DESC";

fn system() -> Scope {
    Scope::try_from("system").expect("system scope")
}

fn passed(max_memory: &str) -> PassedBundleConfig {
    let mut config = PassedBundleConfig::new();
    config.set(&system(), "max_memory", max_memory);
    config
}

async fn create(
    config: Option<PassedBundleConfig>,
) -> Result<Arc<bundlebase::BundleBuilder>, BundlebaseError> {
    common::init_catalog();
    bundlebase::BundleBuilder::create(random_memory_url().as_str(), config).await
}

async fn rows(facade: &dyn BundleFacade, sql: &str) -> Result<usize, BundlebaseError> {
    let batches: Vec<_> = facade.query(sql, vec![], None).await?.try_collect().await?;
    Ok(batches.iter().map(|b| b.num_rows()).sum())
}

fn is_resources_exhausted(err: &BundlebaseError) -> bool {
    let text = err.to_string();
    text.contains("Resources exhausted") || text.contains("ResourcesExhausted")
}

async fn config_value(facade: &dyn BundleFacade) -> Result<String, BundlebaseError> {
    let batches: Vec<_> = facade
        .query(
            "SELECT value FROM bundle_info.config \
             WHERE scope = 'system' AND key = 'max_memory' AND active",
            vec![],
            None,
        )
        .await?
        .try_collect()
        .await?;
    let batch = batches
        .iter()
        .find(|b| b.num_rows() > 0)
        .ok_or("no active system.max_memory row in bundle_info.config")?;
    let col = batch
        .column(0)
        .as_any()
        .downcast_ref::<arrow::array::StringArray>()
        .ok_or("value column is not Utf8")?;
    Ok(col.value(0).to_string())
}

#[tokio::test]
async fn small_limit_from_passed_config_stops_unspillable_query() -> Result<(), BundlebaseError> {
    let _serial = SERIAL.lock().await;

    // Control: the default limit (half of system memory) runs the join.
    let default = create(None).await?;
    assert_eq!(rows(default.as_ref(), UNSPILLABLE).await?, 1);

    let small = create(Some(passed("4MB"))).await?;
    let err = rows(small.as_ref(), UNSPILLABLE)
        .await
        .err()
        .ok_or("the join must fail with a 4MB limit")?;
    assert!(is_resources_exhausted(&err), "unexpected error: {err}");

    // Put the default back for the next test.
    create(Some(passed("50%"))).await?;
    Ok(())
}

#[tokio::test]
async fn small_limit_lets_a_sort_spill() -> Result<(), BundlebaseError> {
    let _serial = SERIAL.lock().await;
    let small = create(Some(passed("48MB"))).await?;
    assert_eq!(rows(small.as_ref(), SPILLABLE).await?, 12_000_000);
    create(Some(passed("50%"))).await?;
    Ok(())
}

#[tokio::test]
async fn set_config_changes_the_limit() -> Result<(), BundlebaseError> {
    let _serial = SERIAL.lock().await;
    let bundle = create(None).await?;
    assert_eq!(rows(bundle.as_ref(), UNSPILLABLE).await?, 1);

    bundle.set_config(&system(), "max_memory", "4M").await?;
    let err = rows(bundle.as_ref(), UNSPILLABLE)
        .await
        .err()
        .ok_or("the join must fail after SET CONFIG lowers the limit")?;
    assert!(is_resources_exhausted(&err), "unexpected error: {err}");
    assert_eq!(config_value(bundle.as_ref()).await?, "4M");

    bundle.set_config(&system(), "max_memory", "50%").await?;
    assert_eq!(rows(bundle.as_ref(), UNSPILLABLE).await?, 1);
    Ok(())
}

#[tokio::test]
async fn environment_variable_sets_the_limit() -> Result<(), BundlebaseError> {
    let _serial = SERIAL.lock().await;
    // SAFETY: every test in this binary holds SERIAL while it runs, so no
    // other test reads or writes the environment during this change.
    unsafe { std::env::set_var("BB_SYSTEM_MAX_MEMORY", "4MB") };
    let result = async {
        let bundle = create(None).await?;
        rows(bundle.as_ref(), UNSPILLABLE).await
    }
    .await;
    // SAFETY: as above; SERIAL is still held.
    unsafe { std::env::remove_var("BB_SYSTEM_MAX_MEMORY") };
    let err = result
        .err()
        .ok_or("the join must fail with BB_SYSTEM_MAX_MEMORY=4MB")?;
    assert!(is_resources_exhausted(&err), "unexpected error: {err}");
    create(Some(passed("50%"))).await?;
    Ok(())
}

#[tokio::test]
async fn invalid_value_is_rejected_when_set() -> Result<(), BundlebaseError> {
    let _serial = SERIAL.lock().await;
    assert!(create(Some(passed("lots"))).await.is_err());
    let bundle = create(None).await?;
    assert!(
        bundle
            .set_config(&system(), "max_memory", "lots")
            .await
            .is_err()
    );
    assert!(
        bundle
            .set_config(&system(), "max_memory", "150%")
            .await
            .is_err()
    );
    assert!(
        bundle
            .set_config(&system(), "max_memory", "0")
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn show_config_shows_the_default() -> Result<(), BundlebaseError> {
    let _serial = SERIAL.lock().await;
    let bundle = create(None).await?;
    assert_eq!(config_value(bundle.as_ref()).await?, "50%");
    Ok(())
}

#[tokio::test]
async fn save_config_is_rejected() -> Result<(), BundlebaseError> {
    let _serial = SERIAL.lock().await;
    let bundle = create(None).await?;
    let err = bundle
        .save_config(&system(), "max_memory", "1GB")
        .await
        .err()
        .ok_or("SAVE CONFIG of system.max_memory must fail")?;
    assert!(
        err.to_string().contains("cannot be saved"),
        "unexpected error: {err}"
    );
    Ok(())
}

/// A manifest written before `system.max_memory` became runtime-only can hold
/// a SAVE CONFIG for it. The bundle must still open, and the stored value
/// must not set the limit.
#[tokio::test]
async fn old_stored_value_is_skipped_on_open() -> Result<(), BundlebaseError> {
    let _serial = SERIAL.lock().await;
    common::init_catalog();
    let dir = tempfile::tempdir().expect("tempdir");
    let url = format!("file://{}/", dir.path().to_str().expect("utf8 path"));
    let bundle = bundlebase::BundleBuilder::create(&url, None).await?;
    // Write a stored value for another key, then turn it into max_memory, as
    // an older client would have written it.
    let s3 = Scope::try_from("s3").expect("s3 scope");
    bundle.save_config(&s3, "region", "MARKER").await?;
    bundle.commit("save a config value").await?;
    let manifest = std::fs::read_dir(dir.path().join("_bundlebase"))
        .expect("manifest dir")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".yaml") && !n.starts_with("00000000000000000"))
        })
        .max()
        .expect("one manifest");
    let text = std::fs::read_to_string(&manifest).expect("read manifest");
    assert!(text.contains("MARKER") && text.contains("region"), "{text}");
    let text = text
        .replace("MARKER", "4MB")
        .replace("region", "max_memory")
        .replace("scope: s3", "scope: system");
    std::fs::write(&manifest, text).expect("write manifest");

    let reopened = bundlebase::Bundle::open(&url, None).await?;
    assert_eq!(reopened.replay_skips().len(), 1);
    assert_eq!(rows(reopened.as_ref(), UNSPILLABLE).await?, 1);
    Ok(())
}

#[tokio::test]
async fn block_cache_size_comes_from_config() -> Result<(), BundlebaseError> {
    use bundlebase::bundle::block_cache::GLOBAL_BLOCK_CACHE;
    let _serial = SERIAL.lock().await;

    let mut config = PassedBundleConfig::new();
    config.set(&system(), "block_cache_size", "64M");
    let bundle = create(Some(config)).await?;
    assert_eq!(GLOBAL_BLOCK_CACHE.budget_bytes(), 64 * 1024 * 1024);

    bundle
        .set_config(&system(), "block_cache_size", "1GB")
        .await?;
    assert_eq!(GLOBAL_BLOCK_CACHE.budget_bytes(), 1024 * 1024 * 1024);
    assert!(
        bundle
            .set_config(&system(), "block_cache_size", "lots")
            .await
            .is_err()
    );
    assert_eq!(GLOBAL_BLOCK_CACHE.budget_bytes(), 1024 * 1024 * 1024);
    assert!(
        bundle
            .save_config(&system(), "block_cache_size", "1GB")
            .await
            .is_err()
    );

    bundle
        .set_config(&system(), "block_cache_size", "500M")
        .await?;
    Ok(())
}
