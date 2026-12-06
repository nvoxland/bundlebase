//! Optional, self-validating caches of a manifest prefix. Original commits remain authoritative.
use super::checkpoint_edits::{self, Replacement};
use super::commit::{manifest_version, BundleCommit};
use super::init::InitCommit;
use super::operation::AnyOperation;
use super::{resolve_attach_sidecars, Bundle, BundleBuilder, BundleSchema, META_DIR};
use crate::io::{read_yaml, IOReadWriteDir};
use crate::BundlebaseError;
use bundlebase_common::checkpoint_config::CheckpointConfig;
use bundlebase_common::file_info::FileInfo;
use chrono::{DateTime, Utc};
use futures::{StreamExt, TryStreamExt};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::Duration;

pub(crate) const DIRECTORY: &str = "checkpoints";

/// Covered commits whose attach sidecars load at the same time when opening.
const SIDECAR_CONCURRENCY: usize = 16;

#[derive(Debug)]
pub(crate) struct ReplayError(String);
impl std::fmt::Display for ReplayError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}
impl std::error::Error for ReplayError {}
pub(crate) fn replay_error(error: BundlebaseError) -> BundlebaseError {
    Box::new(ReplayError(error.to_string()))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct CoveredCommit {
    pub file: String,
    pub commit: BundleCommit,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Checkpoint {
    format: u32,
    dependency: String,
    pub covers: Vec<String>,
    pub version: String,
    pub history: Vec<CoveredCommit>,
    /// Compacted edit runs, as ranges of the flattened history operations.
    pub replacements: Vec<Replacement>,
    pub min_version: Option<String>,
    pub max_version: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct CheckpointFile {
    checkpoint: Checkpoint,
    checksum: String,
}

fn digest<T: Serialize>(value: &T) -> Result<String, BundlebaseError> {
    // serde_json's default map representation sorts keys, including operation maps.
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(
        &serde_json::to_value(value)?,
    )?)))
}

pub(crate) fn dependency(init: &InitCommit, parent_head: &str) -> Result<String, BundlebaseError> {
    digest(&(init, parent_head))
}

fn filename(covers: &[String], dependency: &str) -> Result<String, BundlebaseError> {
    let last = covers
        .last()
        .ok_or("Cannot checkpoint an empty manifest prefix")?;
    Ok(format!(
        "{:05}{}.yaml",
        manifest_version(last),
        &digest(&(covers, dependency))?[..12]
    ))
}

/// Checkpoint files, newest first by filename.
fn checkpoint_files(listing: &[FileInfo], manifest_dir: &dyn IOReadWriteDir) -> Vec<FileInfo> {
    let prefix = format!(
        "{}/{DIRECTORY}/",
        manifest_dir.url().as_str().trim_end_matches('/')
    );
    let mut files: Vec<_> = listing
        .iter()
        .filter(|file| {
            file.url
                .as_str()
                .strip_prefix(&prefix)
                .is_some_and(|relative| !relative.contains('/') && is_checkpoint_name(relative))
        })
        .cloned()
        .collect();
    files.sort_by(|a, b| b.filename().cmp(&a.filename()));
    files
}

fn is_checkpoint_name(name: &str) -> bool {
    name.len() == 22
        && name.ends_with(".yaml")
        && name.as_bytes()[..5].iter().all(u8::is_ascii_digit)
        && name.as_bytes()[5..17].iter().all(u8::is_ascii_hexdigit)
}

/// The number of listed manifests the newest checkpoint filename claims to
/// cover. Scheduling uses only names: reading a checkpoint costs in proportion
/// to history, and a stale or invalid file only delays the next one.
fn covered_by_name(
    listing: &[FileInfo],
    manifests: &[FileInfo],
    manifest_dir: &dyn IOReadWriteDir,
) -> usize {
    let Some(last) = checkpoint_files(listing, manifest_dir)
        .first()
        .and_then(FileInfo::filename)
        .map(manifest_version)
    else {
        return 0;
    };
    manifests
        .iter()
        .take_while(|file| file.filename().map(manifest_version).unwrap_or(u32::MAX) <= last)
        .count()
}

/// Why a candidate was not used. A stale file is normal after another commit or
/// a parent change; an invalid file points at corruption or a writer bug.
enum Rejection {
    Stale(String),
    Invalid(String),
}

impl From<BundlebaseError> for Rejection {
    fn from(error: BundlebaseError) -> Self {
        Rejection::Invalid(error.to_string())
    }
}

impl From<&str> for Rejection {
    fn from(reason: &str) -> Self {
        Rejection::Invalid(reason.to_string())
    }
}

/// The newest checkpoint that is valid for `expected_dependency` and the exact
/// listed manifest prefix it covers.
pub(crate) async fn select(
    listing: &[FileInfo],
    manifests: &[FileInfo],
    manifest_dir: &dyn IOReadWriteDir,
    expected_dependency: &str,
) -> Option<Checkpoint> {
    for file in checkpoint_files(listing, manifest_dir) {
        match validate(&file, manifests, manifest_dir, expected_dependency).await {
            Ok(cp) => {
                log::debug!("Using checkpoint {}", file.url);
                return Some(cp);
            }
            Err(Rejection::Stale(reason)) => {
                log::debug!("Ignoring checkpoint {}: {reason}", file.url)
            }
            Err(Rejection::Invalid(reason)) => {
                log::warn!("Ignoring invalid checkpoint {}: {reason}", file.url)
            }
        }
    }
    None
}

async fn validate(
    file: &FileInfo,
    manifests: &[FileInfo],
    manifest_dir: &dyn IOReadWriteDir,
    expected_dependency: &str,
) -> Result<Checkpoint, Rejection> {
    let name = file.filename().ok_or("Missing checkpoint filename")?;
    let Some(stored) =
        read_yaml::<CheckpointFile>(manifest_dir.file(&format!("{DIRECTORY}/{name}"))?.as_ref())
            .await?
    else {
        return Err(Rejection::Stale("checkpoint disappeared".into()));
    };
    let cp = stored.checkpoint;
    if cp.format != 1 || digest(&cp)? != stored.checksum {
        return Err(Rejection::Invalid("format or checksum mismatch".into()));
    }
    if cp.covers.is_empty()
        || cp.covers.len() != cp.history.len()
        || cp.covers.windows(2).any(|pair| pair[0] >= pair[1])
        || cp
            .history
            .iter()
            .zip(&cp.covers)
            .any(|(entry, file)| &entry.file != file)
        || filename(&cp.covers, &cp.dependency)? != name
        || !hex::decode(&cp.version).is_ok_and(|head| head.len() == 32)
    {
        return Err(Rejection::Invalid(
            "inconsistent coverage or version head".into(),
        ));
    }
    checkpoint_edits::check_replacements(&cp.original_operations(), &cp.replacements)?;
    if cp.dependency != expected_dependency {
        return Err(Rejection::Stale("parent or init dependency changed".into()));
    }
    let floor = cp.covers.last().ok_or("Empty checkpoint")?;
    let prefix: Vec<_> = manifests
        .iter()
        .filter_map(FileInfo::filename)
        .take_while(|file| *file <= floor.as_str())
        .collect();
    if prefix != cp.covers.iter().map(String::as_str).collect::<Vec<_>>() {
        return Err(Rejection::Stale(
            "listed manifests differ from the covered prefix".into(),
        ));
    }
    Ok(cp)
}

impl Checkpoint {
    /// Every original operation of the covered commits, in replay order.
    fn original_operations(&self) -> Vec<AnyOperation> {
        self.history
            .iter()
            .flat_map(|entry| entry.commit.operations())
            .collect()
    }

    /// Restore original commits and return the replay operation list.
    ///
    /// Attach sidecars load once per covered commit, a bounded number of
    /// commits at a time. Ordinary UPDATE replay tolerates missing source
    /// overlays, and original edit files keep that rule here. A missing or
    /// corrupt compacted file must instead reject this cache, so the reader
    /// retries the original manifests: validate those files before any replay
    /// mutates bundle state.
    async fn hydrate(
        &mut self,
        data_dir: &dyn IOReadWriteDir,
    ) -> Result<Vec<AnyOperation>, BundlebaseError> {
        let manifest_dir = data_dir.subdir(META_DIR)?;
        for entry in &mut self.history {
            entry.commit.url = Some(manifest_dir.file(&entry.file)?.url().clone());
            entry.commit.data_dir = Some(data_dir.url().clone());
        }
        // Collect first: a lazy `iter_mut().map(..)` held across the await is not `Send`.
        let loads: Vec<_> = self
            .history
            .iter_mut()
            .map(|entry| resolve_attach_sidecars(&mut entry.commit, data_dir))
            .collect();
        futures::stream::iter(loads)
            .buffer_unordered(SIDECAR_CONCURRENCY)
            .try_collect::<()>()
            .await?;
        for op in self
            .replacements
            .iter()
            .flat_map(|replacement| &replacement.operations)
        {
            checkpoint_edits::read_compacted(op, data_dir).await?;
        }
        Ok(checkpoint_edits::replay_operations(
            self.original_operations(),
            &self.replacements,
        ))
    }
}

impl Bundle {
    /// Replay a selected checkpoint, then restore the original history,
    /// operation list and committed version head that full replay would give.
    pub(super) async fn replay_checkpoint(
        &self,
        mut cached: Checkpoint,
        data_dir: &dyn IOReadWriteDir,
    ) -> Result<(), BundlebaseError> {
        let replay = cached.hydrate(data_dir).await.map_err(replay_error)?;
        let start = self.operations.read().len();
        for op in replay {
            if !self.skip_view_operation(&op) {
                self.apply_operation_deferred(op)
                    .await
                    .map_err(replay_error)?;
            }
        }
        // Public operation history remains the original stream, including edit provenance.
        let original: Vec<_> = cached
            .original_operations()
            .into_iter()
            .filter(|op| !self.skip_view_operation(op))
            .collect();
        {
            let mut operations = self.operations.write();
            operations.truncate(start);
            operations.extend(original);
        }
        *self.bundle_schema.write() = BundleSchema::new();
        self.seed_version_head(&cached.version)
            .map_err(replay_error)?;
        *self.last_manifest_version.write() =
            manifest_version(cached.covers.last().ok_or("Empty checkpoint")?);
        self.commits
            .write()
            .extend(cached.history.into_iter().map(|entry| entry.commit));
        Ok(())
    }
}

/// Full committed head of the bundle this one replays on top of.
async fn parent_head(
    data_dir: &dyn IOReadWriteDir,
    init: &InitCommit,
    config: &crate::BundleConfig,
) -> Result<String, BundlebaseError> {
    match super::parent_url(init, data_dir)? {
        Some(url) => Ok(Box::pin(Bundle::open(
            url.as_str(),
            Some(config.passed_config().as_ref().clone()),
        ))
        .await?
        .version_head()),
        None => Ok("00".repeat(32)),
    }
}

/// Read a manifest with its attach sidecars, which operation versions need.
async fn read_commit(
    file: &FileInfo,
    data_dir: &dyn IOReadWriteDir,
) -> Result<BundleCommit, BundlebaseError> {
    let mut commit = read_manifest(file, data_dir).await?;
    commit.url = Some(file.url.clone());
    commit.data_dir = Some(data_dir.url().clone());
    resolve_attach_sidecars(&mut commit, data_dir).await?;
    Ok(commit)
}

async fn read_manifest(
    file: &FileInfo,
    data_dir: &dyn IOReadWriteDir,
) -> Result<BundleCommit, BundlebaseError> {
    read_yaml(
        data_dir
            .subdir(META_DIR)?
            .file(file.filename().ok_or("Invalid manifest filename")?)?
            .as_ref(),
    )
    .await?
    .ok_or_else(|| "Manifest disappeared while checkpointing".into())
}

fn older_than(timestamp: &str, age: Duration, now: DateTime<Utc>) -> bool {
    DateTime::parse_from_rfc3339(timestamp)
        .ok()
        .is_some_and(|time| {
            now.signed_duration_since(time)
                .to_std()
                .is_ok_and(|elapsed| elapsed >= age)
        })
}

/// Whether automatic maintenance is due. `oldest_uncovered` is the timestamp of
/// the first uncovered commit; callers read it only below the count threshold.
fn due(
    policy: &CheckpointConfig,
    uncovered: usize,
    oldest_uncovered: Option<&str>,
    now: DateTime<Utc>,
) -> bool {
    uncovered > 0
        && (uncovered as u64 >= policy.every
            || oldest_uncovered.is_some_and(|time| older_than(time, policy.max_age, now)))
}

/// Extend `previous` (or start empty) with the uncovered tail. Only the tail
/// manifests are read. The trailing edit run of `previous` is compacted again
/// with the tail from its original operations, so the result equals a build
/// from scratch. `grace` stops coverage at the first recent commit, keeping a
/// prefix; `None` covers every listed manifest.
async fn build(
    previous: Option<Checkpoint>,
    tail_files: &[FileInfo],
    init: &InitCommit,
    dependency: String,
    base_head: String,
    grace: Option<Duration>,
    data_dir: &dyn IOReadWriteDir,
) -> Result<Option<Checkpoint>, BundlebaseError> {
    let now = Utc::now();
    let mut tail = Vec::new();
    for file in tail_files {
        let commit = read_commit(file, data_dir).await?;
        if grace.is_some_and(|grace| !older_than(&commit.timestamp, grace, now)) {
            break;
        }
        tail.push(CoveredCommit {
            file: file.filename().ok_or("Missing manifest name")?.to_owned(),
            commit,
        });
    }
    if tail.is_empty() {
        return Ok(None);
    }
    let (mut history, mut version, mut min_version, mut max_version, mut replacements) =
        match previous {
            Some(cp) => (
                cp.history,
                cp.version,
                cp.min_version,
                cp.max_version,
                cp.replacements,
            ),
            None => (
                Vec::new(),
                base_head,
                init.min_version.clone(),
                init.max_version.clone(),
                Vec::new(),
            ),
        };
    let mut operations: Vec<AnyOperation> = history
        .iter()
        .flat_map(|entry: &CoveredCommit| entry.commit.operations())
        .collect();
    let run_start = operations
        .iter()
        .rposition(|op| !checkpoint_edits::is_edit(op))
        .map_or(0, |index| index + 1);
    replacements.retain(|replacement| replacement.start < run_start);
    for entry in &tail {
        version = Bundle::advance_manifest_head(&version, &entry.commit)?;
        for op in entry.commit.operations() {
            match &op {
                AnyOperation::SetMinVersion(op) => min_version = Some(op.version.clone()),
                AnyOperation::SetMaxVersion(op) => max_version = Some(op.version.clone()),
                _ => {}
            }
            operations.push(op);
        }
    }
    history.extend(tail);
    replacements.extend(
        checkpoint_edits::consolidate(&operations[run_start..], run_start, data_dir).await?,
    );
    Ok(Some(Checkpoint {
        format: 1,
        dependency,
        covers: history.iter().map(|entry| entry.file.clone()).collect(),
        version,
        history,
        replacements,
        min_version,
        max_version,
    }))
}

/// Write `cp` and prune older files, keeping the one just written.
async fn publish(cp: Checkpoint, data_dir: &dyn IOReadWriteDir) -> Result<(), BundlebaseError> {
    let name = filename(&cp.covers, &cp.dependency)?;
    let checksum = digest(&cp)?;
    let file = CheckpointFile {
        checkpoint: cp,
        checksum,
    };
    // Canonicalize all nested maps before YAML serialization. No writer-specific metadata.
    let yaml = serde_yaml_ng::to_string(&serde_json::to_value(file)?)?;
    data_dir
        .writable_subdir(META_DIR)?
        .writable_subdir(DIRECTORY)?
        .writable_file(&name)?
        .write(bytes::Bytes::from(yaml))
        .await?;
    prune(data_dir, 2, Some(name.as_str())).await
}

impl BundleBuilder {
    /// Create a cache of all currently listed durable manifests. Does not commit pending changes.
    pub async fn checkpoint(&self) -> Result<&Self, BundlebaseError> {
        self.write_checkpoint(true).await?;
        Ok(self)
    }

    /// Keep one checkpoint: the one that is valid for the current parent, if
    /// any, else the newest. Manifests and edit sidecars are never removed.
    pub async fn checkpoint_prune(&self) -> Result<&Self, BundlebaseError> {
        let data_dir = self.bundle().data_dir();
        let manifest_dir = data_dir.writable_subdir(META_DIR)?;
        let listing = manifest_dir.list_files().await?;
        let manifests = super::commit::manifest_files_from_listing(&listing, manifest_dir.as_ref());
        let init: Option<InitCommit> =
            read_yaml(manifest_dir.file(super::INIT_FILENAME)?.as_ref()).await?;
        let protect = match init {
            Some(init) if !manifests.is_empty() => {
                let head =
                    parent_head(data_dir.as_ref(), &init, self.bundle().config().as_ref()).await?;
                select(
                    &listing,
                    &manifests,
                    manifest_dir.as_ref(),
                    &dependency(&init, &head)?,
                )
                .await
                .map(|cp| filename(&cp.covers, &cp.dependency))
                .transpose()?
            }
            _ => None,
        };
        prune(data_dir.as_ref(), 1, protect.as_deref()).await?;
        Ok(self)
    }

    pub(crate) async fn maybe_checkpoint(&self) {
        if let Err(error) = self.write_checkpoint(false).await {
            // Manifest publication already succeeded. A cache failure cannot undo that commit.
            log::warn!("Commit succeeded, but checkpoint maintenance failed: {error}");
        }
    }

    /// `force` (explicit `CHECKPOINT`) skips the schedule and the grace period.
    async fn write_checkpoint(&self, force: bool) -> Result<(), BundlebaseError> {
        let config = self.bundle().config();
        let policy = CheckpointConfig::from_provider(config.as_ref())?;
        if !force && (!policy.enabled || policy.every == 0) {
            return Ok(());
        }
        let data_dir = self.bundle().data_dir();
        let manifest_dir = data_dir.writable_subdir(META_DIR)?;
        let listing = manifest_dir.list_files().await?;
        let manifests = super::commit::manifest_files_from_listing(&listing, manifest_dir.as_ref());
        if manifests.is_empty() {
            return if force {
                Err("Cannot checkpoint a bundle before its first commit".into())
            } else {
                Ok(())
            };
        }
        if !force {
            // Names alone decide whether maintenance is due, without opening the
            // parent or reading any checkpoint. The checkpoint validated below
            // covers at most what the newest name claims, so it is due as well.
            let covered = covered_by_name(&listing, &manifests, manifest_dir.as_ref());
            let uncovered = manifests.len() - covered;
            let oldest = if uncovered > 0 && (uncovered as u64) < policy.every {
                Some(
                    read_manifest(&manifests[covered], data_dir.as_ref())
                        .await?
                        .timestamp,
                )
            } else {
                None
            };
            if !due(&policy, uncovered, oldest.as_deref(), Utc::now()) {
                return Ok(());
            }
        }
        let init: InitCommit = read_yaml(manifest_dir.file(super::INIT_FILENAME)?.as_ref())
            .await?
            .ok_or("Cannot checkpoint an uncommitted bundle")?;
        let base_head = parent_head(data_dir.as_ref(), &init, config.as_ref()).await?;
        let dependency = dependency(&init, &base_head)?;
        let previous = select(&listing, &manifests, manifest_dir.as_ref(), &dependency).await;
        let covered = previous.as_ref().map_or(0, |cp| cp.covers.len());
        let grace = (!force).then_some(policy.grace);
        match build(
            previous,
            &manifests[covered..],
            &init,
            dependency,
            base_head,
            grace,
            data_dir.as_ref(),
        )
        .await?
        {
            Some(cp) => publish(cp, data_dir.as_ref()).await,
            None => Ok(()),
        }
    }
}

/// Keep `keep` checkpoint files: `protect` when it is present, then the newest by
/// filename. Files that share a manifest number order by hash, which says nothing
/// about validity, so the caller protects the file it knows to be valid.
async fn prune(
    data_dir: &dyn IOReadWriteDir,
    keep: usize,
    protect: Option<&str>,
) -> Result<(), BundlebaseError> {
    let manifest_dir = data_dir.writable_subdir(META_DIR)?;
    let mut files = checkpoint_files(&manifest_dir.list_files().await?, manifest_dir.as_ref());
    if let Some(index) =
        protect.and_then(|name| files.iter().position(|file| file.filename() == Some(name)))
    {
        let protected = files.remove(index);
        files.insert(0, protected);
    }
    for file in files.into_iter().skip(keep) {
        manifest_dir
            .writable_file(&format!(
                "{DIRECTORY}/{}",
                file.filename().ok_or("Missing checkpoint filename")?
            ))?
            .delete()
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::operation::SetNameOp;
    use crate::bundle_config::{PassedBundleConfig, Scope};
    use crate::test_utils::random_memory_dir;
    use crate::BundleFacade;
    use bundlebase_common::checkpoint_config::{EVERY_CFG, GRACE_CFG};

    async fn commit_name(builder: &BundleBuilder, name: &str) -> Result<(), BundlebaseError> {
        let name = name.to_owned();
        builder
            .do_change("set name", move |bundle| {
                Box::pin(
                    async move { bundle.apply_operation(SetNameOp::setup(&name).into()).await },
                )
            })
            .await?;
        builder.commit("metadata change").await?;
        Ok(())
    }

    #[test]
    fn due_by_count_or_by_the_age_of_the_oldest_uncovered_commit() {
        let policy = CheckpointConfig {
            every: 3,
            max_age: Duration::from_secs(3600),
            grace: Duration::ZERO,
            enabled: true,
        };
        let now = Utc::now();
        let old = (now - chrono::Duration::hours(2)).to_rfc3339();
        let recent = (now - chrono::Duration::minutes(5)).to_rfc3339();
        assert!(!due(&policy, 0, Some(&old), now), "nothing uncovered");
        assert!(due(&policy, 3, None, now), "count threshold");
        assert!(!due(&policy, 2, None, now), "below the count, age unknown");
        assert!(
            !due(&policy, 2, Some(&recent), now),
            "below the count, recent"
        );
        assert!(
            due(&policy, 1, Some(&old), now),
            "below the count, old enough"
        );
        assert!(
            !due(&policy, 1, Some("not a time"), now),
            "unparseable time"
        );
    }

    #[tokio::test]
    async fn ineligible_maintenance_does_not_read_parent_after_previous_checkpoint(
    ) -> Result<(), BundlebaseError> {
        let parent_dir = random_memory_dir();
        let child_dir = random_memory_dir();
        let mut config = PassedBundleConfig::new();
        let scope = Scope::try_from("checkpoint")?;
        config.set(&scope, EVERY_CFG.key, "3");
        config.set(&scope, GRACE_CFG.key, "0s");
        let parent = BundleBuilder::create(parent_dir.url().as_str(), Some(config)).await?;
        commit_name(&parent, "parent").await?;
        let child = parent.extend(Some(child_dir.url().as_str())).await?;
        for name in ["one", "two", "three"] {
            commit_name(&child, name).await?;
        }
        let meta = child_dir.writable_subdir(META_DIR)?;
        assert_eq!(
            checkpoint_files(&meta.list_files().await?, meta.as_ref()).len(),
            1
        );

        // An unavailable parent makes any attempted reopen observable as an error.
        parent_dir
            .writable_subdir(META_DIR)?
            .writable_file(super::super::INIT_FILENAME)?
            .delete()
            .await?;
        for name in ["four", "five"] {
            commit_name(&child, name).await?;
            child.write_checkpoint(false).await?;
        }
        assert!(child.write_checkpoint(true).await.is_err());

        // Age eligibility must resolve the parent even below the count threshold.
        let listing = meta.list_files().await?;
        let manifests = super::super::commit::manifest_files_from_listing(&listing, meta.as_ref());
        let tail = manifests[3].filename().ok_or("Missing tail filename")?;
        let file = meta.writable_file(tail)?;
        let mut commit: BundleCommit = read_yaml(file.as_ref()).await?.ok_or("Missing tail")?;
        commit.timestamp = "2000-01-01T00:00:00Z".into();
        file.write(bytes::Bytes::from(serde_yaml_ng::to_string(&commit)?))
            .await?;
        assert!(child.write_checkpoint(false).await.is_err());

        commit.timestamp = Utc::now().to_rfc3339();
        file.write(bytes::Bytes::from(serde_yaml_ng::to_string(&commit)?))
            .await?;
        commit_name(&child, "six").await?;
        assert!(child.write_checkpoint(false).await.is_err());
        Ok(())
    }
}
