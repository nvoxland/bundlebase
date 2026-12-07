//! `system.catalog_name`: the name of the catalog that holds a bundle's tables.
use bundlebase::bundle::BundleFacade;
use bundlebase::bundle_config::{PassedBundleConfig, Scope};
use bundlebase::test_utils::{random_memory_url, test_datafile};
use bundlebase_command::BundleBuilderExt;
use bundlebase_common::BundlebaseError;
use futures::TryStreamExt;

use crate::common;

fn system() -> Scope {
    Scope::try_from("system").expect("system scope")
}

fn named(catalog: &str) -> PassedBundleConfig {
    let mut config = PassedBundleConfig::new();
    config.set(&system(), "catalog_name", catalog);
    config
}

async fn rows(facade: &dyn BundleFacade, sql: &str) -> Result<usize, BundlebaseError> {
    let batches: Vec<_> = facade.query(sql, vec![], None).await?.try_collect().await?;
    Ok(batches.iter().map(|b| b.num_rows()).sum())
}

#[tokio::test]
async fn default_catalog_name_is_bundlebase() -> Result<(), BundlebaseError> {
    common::init_catalog();
    let bundle = bundlebase::BundleBuilder::create(random_memory_url().as_str(), None).await?;
    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    assert_eq!(bundle.catalog_name(), "bundlebase");
    assert_eq!(
        rows(bundle.as_ref(), "SELECT * FROM bundlebase.default.bundle").await?,
        100
    );
    Ok(())
}

#[tokio::test]
async fn passed_catalog_name_names_the_catalog() -> Result<(), BundlebaseError> {
    common::init_catalog();
    let url = random_memory_url();
    let bundle = bundlebase::BundleBuilder::create(url.as_str(), Some(named("sales"))).await?;
    bundle
        .attach(test_datafile("customers-0-100.csv"), None)
        .await?;
    assert_eq!(bundle.catalog_name(), "sales");
    assert_eq!(
        rows(bundle.as_ref(), "SELECT * FROM sales.default.bundle").await?,
        100
    );
    assert_eq!(rows(bundle.as_ref(), "SELECT * FROM bundle").await?, 100);
    assert_eq!(
        rows(bundle.as_ref(), "SELECT * FROM bundle_info.blocks").await?,
        1
    );
    assert!(
        rows(bundle.as_ref(), "SELECT * FROM bundlebase.default.bundle")
            .await
            .is_err()
    );
    bundle.commit("attach").await?;

    let reopened = bundlebase::Bundle::open(url.as_str(), Some(named("sales"))).await?;
    assert_eq!(
        rows(reopened.as_ref(), "SELECT * FROM sales.default.bundle").await?,
        100
    );
    let extended = reopened.extend(None).await?;
    assert_eq!(
        rows(extended.as_ref(), "SELECT * FROM sales.default.bundle").await?,
        100
    );
    Ok(())
}

#[tokio::test]
async fn catalog_name_cannot_change_on_an_open_bundle() -> Result<(), BundlebaseError> {
    common::init_catalog();
    let bundle = bundlebase::BundleBuilder::create(random_memory_url().as_str(), None).await?;
    let err = bundle
        .set_config(&system(), "catalog_name", "other")
        .await
        .err()
        .ok_or("SET CONFIG of system.catalog_name must fail on an open bundle")?;
    assert!(
        err.to_string().contains("catalog_name"),
        "unexpected error: {err}"
    );
    assert_eq!(bundle.catalog_name(), "bundlebase");
    Ok(())
}

#[tokio::test]
async fn invalid_catalog_name_is_rejected() -> Result<(), BundlebaseError> {
    common::init_catalog();
    for bad in ["", "has space", "1abc", "a.b"] {
        assert!(
            bundlebase::BundleBuilder::create(random_memory_url().as_str(), Some(named(bad)))
                .await
                .is_err(),
            "{bad:?} must be rejected"
        );
    }
    Ok(())
}
