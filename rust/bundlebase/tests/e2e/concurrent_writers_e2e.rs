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

use crate::common;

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

fn dir_url(path: &std::path::Path) -> String {
    format!("file://{}/", path.to_str().expect("utf8 path"))
}

/// Copy the contents of `from` into `into`, keeping file times (a file's
/// version is derived from them). With `overwrite` false, existing files stay.
fn copy_tree(from: &std::path::Path, into: &std::path::Path, overwrite: bool) {
    let flags = if overwrite { "-Rp" } else { "-Rpn" };
    let status = std::process::Command::new("cp")
        .arg(flags)
        .arg(format!("{}/.", from.to_str().expect("utf8 path")))
        .arg(into)
        .status()
        .expect("run cp");
    // `cp -n` exits non-zero on some systems when it skips a file.
    assert!(status.success() || !overwrite, "cp failed");
}

/// Two writers that open the same committed version and cannot see each
/// other's commits, as when both commit at the same moment. A works in the
/// bundle's folder, B in a copy of it. `finish` copies B's new files into the
/// bundle's folder, as if both had written to one store.
struct Race {
    dir: tempfile::TempDir,
    copy: tempfile::TempDir,
}

impl Race {
    fn new(dir: tempfile::TempDir) -> Self {
        let copy = tempfile::tempdir().expect("tempdir");
        copy_tree(dir.path(), copy.path(), true);
        Self { dir, copy }
    }

    async fn writers(
        &self,
    ) -> Result<
        (
            Arc<bundlebase::BundleBuilder>,
            Arc<bundlebase::BundleBuilder>,
        ),
        BundlebaseError,
    > {
        let a = bundlebase::Bundle::open(&dir_url(self.dir.path()), None)
            .await?
            .extend(None)
            .await?;
        let b = bundlebase::Bundle::open(&dir_url(self.copy.path()), None)
            .await?
            .extend(None)
            .await?;
        Ok((a, b))
    }

    fn finish(&self) {
        copy_tree(self.copy.path(), self.dir.path(), false);
    }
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
    let dir = tempfile::tempdir().expect("tempdir");
    let url = dir_url(dir.path());
    two_block_bundle(&url).await?;
    let race = Race::new(dir);
    let (a, b) = race.writers().await?;

    a.create_view("chile", "select * from bundle where Country = 'Chile'")
        .await?;
    a.commit("A creates view").await?;
    b.create_view("chile", "select * from bundle where Country = 'Peru'")
        .await?;
    b.commit("B creates view with the same name").await?;

    race.finish();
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
    let dir = tempfile::tempdir().expect("tempdir");
    let url = dir_url(dir.path());
    two_block_bundle(&url).await?;
    let race = Race::new(dir);
    let (a, b) = race.writers().await?;

    a.create_index(&["Email"], IndexType::BTree, None).await?;
    a.commit("A indexes Email").await?;
    b.create_index(&["Email"], IndexType::BTree, None).await?;
    b.commit("B indexes Email").await?;

    race.finish();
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
    let dir = tempfile::tempdir().expect("tempdir");
    let url = dir_url(dir.path());
    two_block_bundle(&url).await?;
    let race = Race::new(dir);
    let (a, b) = race.writers().await?;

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

    race.finish();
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
    let dir = tempfile::tempdir().expect("tempdir");
    let url = dir_url(dir.path());
    let builder = bundlebase::BundleBuilder::create(&url, None).await?;
    builder.attach(test_datafile(FIRST), None).await?;
    builder
        .create_index(&["Email"], IndexType::BTree, None)
        .await?;
    builder.commit("one block, indexed").await?;
    let race = Race::new(dir);
    let (a, b) = race.writers().await?;

    a.drop_index("Email").await?;
    a.commit("A drops the index").await?;
    // B attaches a block; auto-reindex records an index build for it.
    b.attach(test_datafile(SECOND), None).await?;
    b.commit("B attaches and indexes a block").await?;

    race.finish();
    let reopened = bundlebase::Bundle::open(&url, None).await?;
    assert_eq!(
        count(reopened.as_ref(), "SELECT COUNT(*) FROM bundle").await?,
        150
    );
    Ok(())
}

#[tokio::test]
async fn replay_skips_are_recorded_on_the_bundle() -> Result<(), BundlebaseError> {
    init();
    let dir = tempfile::tempdir().expect("tempdir");
    let url = dir_url(dir.path());
    two_block_bundle(&url).await?;
    let race = Race::new(dir);
    let (a, b) = race.writers().await?;
    a.detach_block(test_datafile(FIRST)).await?;
    a.commit("A detaches").await?;
    b.detach_block(test_datafile(FIRST)).await?;
    b.commit("B detaches").await?;

    race.finish();
    let reopened = bundlebase::Bundle::open(&url, None).await?;
    let skips = reopened.replay_skips();
    assert_eq!(
        skips.len(),
        1,
        "one skipped operation expected, got {skips:?}"
    );
    assert!(skips[0].reason.contains("already detached"), "{skips:?}");
    assert_eq!(
        count(
            reopened.as_ref(),
            "SELECT COUNT(*) FROM bundle_info.replay_skips"
        )
        .await?,
        1
    );

    // Control: a bundle with no conflict has no skips.
    let url2 = random_memory_dir().url().to_string();
    two_block_bundle(&url2).await?;
    let clean = bundlebase::Bundle::open(&url2, None).await?;
    assert!(clean.replay_skips().is_empty());
    assert_eq!(
        count(
            clean.as_ref(),
            "SELECT COUNT(*) FROM bundle_info.replay_skips"
        )
        .await?,
        0
    );
    Ok(())
}

#[tokio::test]
async fn rename_two_columns_to_same_name_from_two_writers() -> Result<(), BundlebaseError> {
    init();
    let dir = tempfile::tempdir().expect("tempdir");
    let url = dir_url(dir.path());
    two_block_bundle(&url).await?;
    let race = Race::new(dir);
    let (a, b) = race.writers().await?;

    a.rename_column("City", "Place").await?;
    a.commit("A renames City").await?;
    b.rename_column("Country", "Place").await?;
    b.commit("B renames Country to the same name").await?;

    race.finish();
    let reopened = bundlebase::Bundle::open(&url, None).await?;
    // The first rename in replay order wins; the other is skipped, so its
    // column keeps the old name.
    assert_eq!(
        count(reopened.as_ref(), "SELECT COUNT(\"Place\") FROM bundle").await?,
        150
    );
    let city = count(reopened.as_ref(), "SELECT COUNT(\"City\") FROM bundle").await;
    let country = count(reopened.as_ref(), "SELECT COUNT(\"Country\") FROM bundle").await;
    assert!(
        city.is_ok() != country.is_ok(),
        "exactly one of City and Country must remain: {city:?} {country:?}"
    );
    assert_eq!(reopened.replay_skips().len(), 1);
    Ok(())
}

fn source_dir_with(files: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    for f in files {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../test_data")
            .join(f);
        std::fs::copy(&src, dir.path().join(f)).expect("copy fixture");
    }
    dir
}

fn source_args(dir: &std::path::Path) -> std::collections::HashMap<String, String> {
    let mut args = std::collections::HashMap::new();
    args.insert(
        "url".to_string(),
        format!("file://{}/", dir.to_str().expect("utf8 path")),
    );
    args.insert("patterns".to_string(), "**/*.csv".to_string());
    args
}

/// Two scheduled FETCH runs in add mode find the same new file. Each commit
/// attaches it; the data must appear once.
#[tokio::test]
async fn same_new_source_file_fetched_by_two_writers() -> Result<(), BundlebaseError> {
    init();
    let dir = tempfile::tempdir().expect("tempdir");
    let url = dir_url(dir.path());
    let src = source_dir_with(&[FIRST]);
    let builder = bundlebase::BundleBuilder::create(&url, None).await?;
    // SAVE AS REF: the blocks reference the source files. In copy mode both
    // writers would also write the same content-addressed copy (bb-bf2).
    let sql = format!(
        "CREATE SOURCE USING remote_dir WITH (url = '{}', patterns = '**/*.csv') SAVE AS REF",
        source_args(src.path())["url"]
    );
    bundlebase_command::parser::parse_command(&sql)?
        .execute(&builder)
        .await?;
    builder.commit("source with one file").await?;
    assert_eq!(builder.num_rows().await?, 100);

    std::fs::copy(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../test_data")
            .join(SECOND),
        src.path().join(SECOND),
    )
    .expect("copy fixture");

    let race = Race::new(dir);
    let (a, b) = race.writers().await?;
    a.fetch_all(bundlebase::source::SyncMode::Add).await?;
    a.commit("A fetches").await?;
    b.fetch_all(bundlebase::source::SyncMode::Add).await?;
    b.commit("B fetches").await?;

    race.finish();
    let reopened = bundlebase::Bundle::open(&url, None).await?;
    assert_eq!(
        count(reopened.as_ref(), "SELECT COUNT(*) FROM bundle").await?,
        150
    );
    Ok(())
}

fn write_csv(dir: &std::path::Path, name: &str, header: &str, rows: &[&str]) -> String {
    let path = dir.join(name);
    let mut text = format!("{header}\n");
    for r in rows {
        text.push_str(r);
        text.push('\n');
    }
    std::fs::write(&path, text).expect("write csv");
    format!("file://{}", path.to_str().expect("utf8 path"))
}

/// Two writers attach files that both add a column named `extra`. The bundle
/// must have one column `extra` holding the values of both files.
#[tokio::test]
async fn same_new_column_from_two_writers_attach() -> Result<(), BundlebaseError> {
    init();
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tempfile::tempdir().expect("tempdir");
    let url = dir_url(dir.path());
    let builder = bundlebase::BundleBuilder::create(&url, None).await?;
    builder
        .attach(
            &write_csv(tmp.path(), "base.csv", "id,name", &["1,a", "2,b"]),
            None,
        )
        .await?;
    builder.commit("base").await?;

    let race = Race::new(dir);
    let (a, b) = race.writers().await?;
    a.attach(
        &write_csv(tmp.path(), "a.csv", "id,name,extra", &["3,c,x"]),
        None,
    )
    .await?;
    a.commit("A adds extra").await?;
    b.attach(
        &write_csv(tmp.path(), "b.csv", "id,name,extra", &["4,d,y"]),
        None,
    )
    .await?;
    b.commit("B adds extra").await?;

    race.finish();
    let reopened = bundlebase::Bundle::open(&url, None).await?;
    assert_eq!(
        count(reopened.as_ref(), "SELECT COUNT(*) FROM bundle").await?,
        4
    );
    assert_eq!(
        count(reopened.as_ref(), "SELECT COUNT(\"extra\") FROM bundle").await?,
        2
    );
    Ok(())
}

/// Two writers add a computed column with the same name.
#[tokio::test]
async fn same_computed_column_from_two_writers() -> Result<(), BundlebaseError> {
    init();
    let dir = tempfile::tempdir().expect("tempdir");
    let url = dir_url(dir.path());
    two_block_bundle(&url).await?;
    let race = Race::new(dir);
    let (a, b) = race.writers().await?;
    a.add_column("flag", "1").await?;
    a.commit("A adds flag").await?;
    b.add_column("flag", "2").await?;
    b.commit("B adds flag").await?;

    race.finish();
    let reopened = bundlebase::Bundle::open(&url, None).await?;
    // The first in replay order wins: every row has the same value.
    let ones = count(
        reopened.as_ref(),
        "SELECT COUNT(*) FROM bundle WHERE flag = 1",
    )
    .await?;
    let twos = count(
        reopened.as_ref(),
        "SELECT COUNT(*) FROM bundle WHERE flag = 2",
    )
    .await?;
    assert!(
        (ones, twos) == (150, 0) || (ones, twos) == (0, 150),
        "{ones} {twos}"
    );
    Ok(())
}

/// Column ids are derived from the bundle id and the column name. A column
/// that is dropped and later added again must get a new id, or the old
/// blocks' values would show in the new column.
#[tokio::test]
async fn dropped_then_readded_column_does_not_show_old_values() -> Result<(), BundlebaseError> {
    init();
    let tmp = tempfile::tempdir().expect("tempdir");
    let url = random_memory_dir().url().to_string();
    let builder = bundlebase::BundleBuilder::create(&url, None).await?;
    builder
        .attach(
            &write_csv(tmp.path(), "old.csv", "id,extra", &["1,old", "2,old"]),
            None,
        )
        .await?;
    builder.drop_column("extra").await?;
    builder.commit("attach and drop extra").await?;
    builder
        .attach(
            &write_csv(tmp.path(), "new.csv", "id,extra", &["3,new"]),
            None,
        )
        .await?;
    builder.commit("attach with extra again").await?;

    let reopened = bundlebase::Bundle::open(&url, None).await?;
    assert_eq!(
        count(reopened.as_ref(), "SELECT COUNT(*) FROM bundle").await?,
        3
    );
    assert_eq!(
        count(reopened.as_ref(), "SELECT COUNT(\"extra\") FROM bundle").await?,
        1
    );
    Ok(())
}

/// After `extra` is renamed, a new attach with a column `extra` gets that
/// name; the renamed column keeps its new name.
#[tokio::test]
async fn renamed_then_readded_column_name() -> Result<(), BundlebaseError> {
    init();
    let tmp = tempfile::tempdir().expect("tempdir");
    let url = random_memory_dir().url().to_string();
    let builder = bundlebase::BundleBuilder::create(&url, None).await?;
    builder
        .attach(
            &write_csv(tmp.path(), "old.csv", "id,extra", &["1,old", "2,old"]),
            None,
        )
        .await?;
    builder.rename_column("extra", "legacy").await?;
    builder.commit("attach and rename extra").await?;
    builder
        .attach(
            &write_csv(tmp.path(), "new.csv", "id,extra", &["3,new"]),
            None,
        )
        .await?;
    builder.commit("attach with extra again").await?;

    let reopened = bundlebase::Bundle::open(&url, None).await?;
    assert_eq!(
        count(reopened.as_ref(), "SELECT COUNT(\"extra\") FROM bundle").await?,
        1
    );
    assert_eq!(
        count(reopened.as_ref(), "SELECT COUNT(\"legacy\") FROM bundle").await?,
        2
    );
    Ok(())
}

fn copy_of(name: &str, dir: &std::path::Path) -> String {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../test_data")
        .join(name);
    let dest = dir.join(format!("copy-{name}"));
    std::fs::copy(&src, &dest).expect("copy fixture");
    format!("file://{}", dest.to_str().expect("utf8 path"))
}

/// B deletes rows of a block version that A replaced. Replay would drop B's
/// delete without a word, so B's commit must fail with a conflict and keep
/// B's pending change.
#[tokio::test]
async fn commit_rejects_delete_on_block_another_writer_replaced() -> Result<(), BundlebaseError> {
    init();
    let tmp = tempfile::tempdir().expect("tempdir");
    let url = random_memory_dir().url().to_string();
    two_block_bundle(&url).await?;
    let (a, b) = two_writers(&url).await?;

    a.replace_block(test_datafile(SECOND), &copy_of(SECOND, tmp.path()))
        .await?;
    a.commit("A replaces the second block").await?;

    assert_eq!(b.delete("CAST(\"Index\" AS BIGINT) > 140").await?, 10);
    let err = b
        .commit("B deletes rows of the replaced block")
        .await
        .err()
        .ok_or("B's commit must fail")?;
    assert!(
        err.to_string().contains("conflict"),
        "unexpected error: {err}"
    );
    assert!(!b.status().is_empty(), "B's pending change must be kept");

    let reopened = bundlebase::Bundle::open(&url, None).await?;
    assert_eq!(
        count(reopened.as_ref(), "SELECT COUNT(*) FROM bundle").await?,
        150
    );
    Ok(())
}

/// B renames a column that A dropped.
#[tokio::test]
async fn commit_rejects_rename_of_column_another_writer_dropped() -> Result<(), BundlebaseError> {
    init();
    let url = random_memory_dir().url().to_string();
    two_block_bundle(&url).await?;
    let (a, b) = two_writers(&url).await?;

    a.drop_column("City").await?;
    a.commit("A drops City").await?;
    b.rename_column("City", "Town").await?;
    let err = b
        .commit("B renames City")
        .await
        .err()
        .ok_or("B's commit must fail")?;
    assert!(
        err.to_string().contains("conflict"),
        "unexpected error: {err}"
    );
    Ok(())
}

/// Control: changes that do not conflict both commit, and both show.
#[tokio::test]
async fn commit_accepts_unrelated_change_from_another_writer() -> Result<(), BundlebaseError> {
    init();
    let url = random_memory_dir().url().to_string();
    two_block_bundle(&url).await?;
    let (a, b) = two_writers(&url).await?;

    a.set_name("named by A").await?;
    a.commit("A names the bundle").await?;
    assert_eq!(b.delete("CAST(\"Index\" AS BIGINT) > 140").await?, 10);
    b.commit("B deletes rows").await?;

    let reopened = bundlebase::Bundle::open(&url, None).await?;
    assert_eq!(
        count(reopened.as_ref(), "SELECT COUNT(*) FROM bundle").await?,
        140
    );
    assert_eq!(reopened.name().as_deref(), Some("named by A"));
    Ok(())
}
