use crate::common;
use bundlebase::Bundle;
use bundlebase::bundle::{BundleBuilder, BundleFacade};
use bundlebase::test_utils::{random_memory_url, test_datafile};
use bundlebase_command::BundleBuilderExt;
use bundlebase_index::IndexType;
use tempfile::TempDir;

fn init() {
    common::init_catalog();
}

/// Tests exporting a bundle to tar and reopening it
#[tokio::test]
async fn test_export_and_reopen_tar() {
    init();
    let temp_dir = TempDir::new().unwrap();
    let tar_path = temp_dir.path().join("test.tar");

    // Create bundle in memory
    let bundle = BundleBuilder::create(random_memory_url().as_str(), None)
        .await
        .unwrap();
    bundle
        .attach(test_datafile("userdata.parquet"), None)
        .await
        .unwrap();
    bundle.commit("Initial data").await.unwrap();

    // Export to tar
    bundle
        .export_tar(tar_path.to_str().unwrap(), false)
        .await
        .unwrap();

    // Verify tar file exists
    assert!(tar_path.exists(), "Tar file should be created");

    // Open from tar
    let tar_bundle = Bundle::open(&format!("tar+file://{}", tar_path.display()), None)
        .await
        .unwrap();
    let tar_history = tar_bundle.history();
    assert_eq!(tar_history.len(), 1, "Should have 1 commit in history");

    // Verify data can be queried
    let count = tar_bundle.num_rows().await.unwrap();
    assert!(count > 0, "Should be able to query data from tar bundle");
}

/// Tests committing to a tar bundle (append mode)
#[tokio::test]
async fn test_commit_to_tar() {
    init();
    let temp_dir = TempDir::new().unwrap();
    let tar_path = temp_dir.path().join("appendable.tar");

    // Create and export
    let bundle = BundleBuilder::create(random_memory_url().as_str(), None)
        .await
        .unwrap();
    bundle
        .attach(test_datafile("userdata.parquet"), None)
        .await
        .unwrap();
    bundle.commit("v1").await.unwrap();
    bundle
        .export_tar(tar_path.to_str().unwrap(), false)
        .await
        .unwrap();

    // Open tar and make changes
    let opened_bundle = Bundle::open(&format!("tar+file://{}", tar_path.display()), None)
        .await
        .unwrap();
    let tar_builder = BundleBuilder::extend(opened_bundle, None).await.unwrap();
    tar_builder.filter("id > 100", vec![]).await.unwrap();
    tar_builder.commit("v2 - filtered").await.unwrap();

    // Reopen and verify both commits exist
    let reopened = Bundle::open(&format!("tar+file://{}", tar_path.display()), None)
        .await
        .unwrap();
    let reopened_history = reopened.history();
    assert_eq!(
        reopened_history.len(),
        2,
        "Should have 2 commits in history"
    );
    assert_eq!(reopened_history[0].message, "v1");
    assert_eq!(reopened_history[1].message, "v2 - filtered");
}

/// Tests multiple commits to tar bundle
#[tokio::test]
async fn test_multiple_commits_to_tar() {
    init();
    let temp_dir = TempDir::new().unwrap();
    let tar_path = temp_dir.path().join("multi_commit.tar");

    // Create initial bundle and export
    let bundle = BundleBuilder::create(random_memory_url().as_str(), None)
        .await
        .unwrap();
    bundle
        .attach(test_datafile("userdata.parquet"), None)
        .await
        .unwrap();
    bundle.commit("v1").await.unwrap();
    bundle
        .export_tar(tar_path.to_str().unwrap(), false)
        .await
        .unwrap();

    // Make multiple commits to the tar file
    for i in 2..=5 {
        let opened = Bundle::open(&format!("tar+file://{}", tar_path.display()), None)
            .await
            .unwrap();
        let builder = BundleBuilder::extend(opened, None).await.unwrap();
        builder
            .filter(&format!("id > {}", i * 50), vec![])
            .await
            .unwrap();
        builder.commit(&format!("v{}", i)).await.unwrap();
    }

    // Verify all commits exist
    let final_bundle = Bundle::open(&format!("tar+file://{}", tar_path.display()), None)
        .await
        .unwrap();
    let final_history = final_bundle.history();
    assert_eq!(final_history.len(), 5, "Should have 5 commits in history");
}

/// Tests that tar bundle preserves metadata correctly
#[tokio::test]
async fn test_tar_preserves_metadata() {
    init();
    let temp_dir = TempDir::new().unwrap();
    let tar_path = temp_dir.path().join("metadata.tar");

    // Create bundle with metadata
    let bundle = BundleBuilder::create(random_memory_url().as_str(), None)
        .await
        .unwrap();
    bundle.set_name("Test Bundle").await.unwrap();
    bundle
        .set_description("A test bundle for tar export")
        .await
        .unwrap();
    bundle
        .attach(test_datafile("userdata.parquet"), None)
        .await
        .unwrap();
    bundle.commit("Initial commit").await.unwrap();

    // Export to tar
    bundle
        .export_tar(tar_path.to_str().unwrap(), false)
        .await
        .unwrap();

    // Open from tar and verify metadata
    let tar_bundle = Bundle::open(&format!("tar+file://{}", tar_path.display()), None)
        .await
        .unwrap();
    assert_eq!(tar_bundle.name(), Some("Test Bundle".to_string()));
    assert_eq!(
        tar_bundle.description(),
        Some("A test bundle for tar export".to_string())
    );
}

/// Tests creating an index in a tar bundle
#[tokio::test]
async fn test_create_index_in_tar() {
    init();
    let temp_dir = TempDir::new().unwrap();
    let tar_path = temp_dir.path().join("with_index.tar");

    // Create bundle and export
    let bundle = BundleBuilder::create(random_memory_url().as_str(), None)
        .await
        .unwrap();
    bundle
        .attach(test_datafile("userdata.parquet"), None)
        .await
        .unwrap();
    bundle.commit("v1").await.unwrap();
    bundle
        .export_tar(tar_path.to_str().unwrap(), false)
        .await
        .unwrap();

    // Open tar and create index
    let opened = Bundle::open(&format!("tar+file://{}", tar_path.display()), None)
        .await
        .unwrap();
    let builder = BundleBuilder::extend(opened, None).await.unwrap();
    builder
        .create_index(&["id"], IndexType::BTree, None)
        .await
        .unwrap();
    builder.commit("v2 - added index").await.unwrap();

    // Reopen and verify index exists
    let final_bundle = Bundle::open(&format!("tar+file://{}", tar_path.display()), None)
        .await
        .unwrap();
    let final_history = final_bundle.history();
    assert_eq!(final_history.len(), 2, "Should have 2 commits in history");

    // Verify we can query data (index should work)
    let final_count = final_bundle.num_rows().await.unwrap();
    assert!(final_count > 0);
}

/// Tests that querying works the same on tar bundles as regular bundles
#[tokio::test]
async fn test_tar_query_equivalence() {
    init();
    let temp_dir = TempDir::new().unwrap();
    let tar_path = temp_dir.path().join("query_test.tar");

    // Create and query memory bundle
    let mem_bundle = BundleBuilder::create(random_memory_url().as_str(), None)
        .await
        .unwrap();
    mem_bundle
        .attach(test_datafile("userdata.parquet"), None)
        .await
        .unwrap();
    mem_bundle
        .filter("SELECT * FROM bundle WHERE id > 100", vec![])
        .await
        .unwrap();
    mem_bundle.commit("filtered").await.unwrap();

    let mem_count = mem_bundle.bundle().num_rows().await.unwrap();

    // Export to tar and query
    mem_bundle
        .export_tar(tar_path.to_str().unwrap(), false)
        .await
        .unwrap();

    let tar_bundle = Bundle::open(&format!("tar+file://{}", tar_path.display()), None)
        .await
        .unwrap();
    let tar_count = tar_bundle.num_rows().await.unwrap();

    // Verify same results
    assert_eq!(
        mem_count, tar_count,
        "Tar bundle should return same query results as memory bundle"
    );
}

/// Tests exporting from a Bundle (read-only) instance
#[tokio::test]
async fn test_export_from_bundle() {
    init();
    let temp_dir = TempDir::new().unwrap();
    let memory_url = random_memory_url();
    let tar_path = temp_dir.path().join("from_bundle.tar");

    // Create and commit a bundle
    let builder = BundleBuilder::create(memory_url.as_str(), None)
        .await
        .unwrap();
    builder
        .attach(test_datafile("userdata.parquet"), None)
        .await
        .unwrap();
    builder.commit("Initial data").await.unwrap();

    // Open as read-only Bundle
    let bundle = Bundle::open(memory_url.as_str(), None).await.unwrap();

    // Export should work from Bundle
    let result = bundle.export_tar(tar_path.to_str().unwrap(), false).await;
    assert!(result.is_ok(), "Should be able to export from Bundle");

    // Verify tar file was created
    assert!(tar_path.exists(), "Tar file should be created");

    // Verify we can reopen it
    let reopened = Bundle::open(&format!("tar+file://{}", tar_path.display()), None)
        .await
        .unwrap();
    assert_eq!(reopened.history().len(), 1);
}

/// Tests exporting from BundleBuilder with no uncommitted changes
#[tokio::test]
async fn test_export_from_builder_no_changes() {
    init();
    let temp_dir = TempDir::new().unwrap();
    let tar_path = temp_dir.path().join("from_builder.tar");

    // Create and commit
    let builder = BundleBuilder::create(random_memory_url().as_str(), None)
        .await
        .unwrap();
    builder
        .attach(test_datafile("userdata.parquet"), None)
        .await
        .unwrap();
    builder.commit("Initial data").await.unwrap();

    // Export should work when there are no uncommitted changes
    let result = builder.export_tar(tar_path.to_str().unwrap(), false).await;
    assert!(
        result.is_ok(),
        "Should be able to export from BundleBuilder with no uncommitted changes"
    );

    // Verify tar file was created
    assert!(tar_path.exists(), "Tar file should be created");
}

/// Tests that exporting from BundleBuilder with uncommitted changes fails
#[tokio::test]
async fn test_export_from_builder_with_uncommitted_changes() {
    init();
    let temp_dir = TempDir::new().unwrap();
    let tar_path = temp_dir.path().join("should_fail.tar");

    // Create bundle with uncommitted changes
    let builder = BundleBuilder::create(random_memory_url().as_str(), None)
        .await
        .unwrap();
    builder
        .attach(test_datafile("userdata.parquet"), None)
        .await
        .unwrap();
    // Note: NOT committing here

    // Export should fail with uncommitted changes
    let result = builder.export_tar(tar_path.to_str().unwrap(), false).await;
    assert!(
        result.is_err(),
        "Should NOT be able to export with uncommitted changes"
    );

    // Verify error message
    let err_msg = result.unwrap_err().to_string();
    assert!(
        err_msg.contains("uncommitted changes"),
        "Error should mention uncommitted changes, got: {}",
        err_msg
    );

    // Verify tar file was NOT created
    assert!(!tar_path.exists(), "Tar file should not be created");
}

/// Tests that file listing works correctly on tar bundles
#[tokio::test]
async fn test_tar_file_listing() {
    init();
    let temp_dir = TempDir::new().unwrap();
    let tar_path = temp_dir.path().join("listing.tar");

    // Create bundle with data
    let bundle = BundleBuilder::create(random_memory_url().as_str(), None)
        .await
        .unwrap();
    bundle
        .attach(test_datafile("userdata.parquet"), None)
        .await
        .unwrap();
    bundle.commit("v1").await.unwrap();

    // Export to tar
    bundle
        .export_tar(tar_path.to_str().unwrap(), false)
        .await
        .unwrap();

    // Open tar and list files
    let tar_bundle = Bundle::open(&format!("tar+file://{}", tar_path.display()), None)
        .await
        .unwrap();

    // Verify we can access data_dir and list files
    let files = tar_bundle.data_dir().list_files().await.unwrap();
    assert!(
        !files.is_empty(),
        "Should be able to list files in tar bundle"
    );

    // Verify _bundlebase directory exists
    let manifest_count = files
        .iter()
        .filter(|f| f.url.as_str().contains("_bundlebase"))
        .count();
    assert!(
        manifest_count > 0,
        "Should have manifest files in _bundlebase directory"
    );
}

/// Round-trip test that the bytes written into the tar archive for each data
/// file exactly match the bytes of the source file. This guards the streamed
/// (non-buffered) per-file write path: a size mismatch or truncated stream
/// would corrupt the archive, which this comparison would catch.
#[tokio::test]
async fn test_export_tar_bytes_match_source() {
    use std::io::Read;

    init();
    let temp_dir = TempDir::new().unwrap();
    let tar_path = temp_dir.path().join("roundtrip.tar");

    let bundle = BundleBuilder::create(random_memory_url().as_str(), None)
        .await
        .unwrap();
    bundle
        .attach(test_datafile("userdata.parquet"), None)
        .await
        .unwrap();
    bundle.commit("v1").await.unwrap();

    // Snapshot source file bytes (relative_path -> bytes) before export.
    let data_dir = bundle.data_dir();
    let base_url = data_dir.url().clone();
    let files = data_dir.list_files().await.unwrap();
    let mut source_bytes: std::collections::HashMap<String, Vec<u8>> =
        std::collections::HashMap::new();
    for file in &files {
        let rel = file.url.as_str()[base_url.as_str().len()..]
            .trim_start_matches('/')
            .to_string();
        let io_file = data_dir.file(&rel).unwrap();
        let bytes = io_file.read_bytes().await.unwrap().unwrap();
        source_bytes.insert(rel, bytes.to_vec());
    }
    assert!(!source_bytes.is_empty(), "bundle should have data files");

    bundle
        .export_tar(tar_path.to_str().unwrap(), false)
        .await
        .unwrap();

    // Read the tar back and compare each non-manifest entry's bytes.
    let tar_file = std::fs::File::open(&tar_path).unwrap();
    let mut archive = tar::Archive::new(tar_file);
    let mut checked = 0;
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        let path = entry.path().unwrap().to_string_lossy().to_string();
        if path == "_bundlebase_manifest.json" {
            continue;
        }
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf).unwrap();
        let expected = source_bytes
            .get(&path)
            .unwrap_or_else(|| panic!("tar entry '{}' has no matching source file", path));
        assert_eq!(
            &buf,
            expected,
            "tar entry '{}' bytes ({}) must exactly match source ({})",
            path,
            buf.len(),
            expected.len()
        );
        checked += 1;
    }
    assert!(checked > 0, "should have checked at least one data file");

    // And the bundle still re-opens from the archive.
    let tar_bundle = Bundle::open(&format!("tar+file://{}", tar_path.display()), None)
        .await
        .unwrap();
    assert!(tar_bundle.num_rows().await.unwrap() > 0);
}
