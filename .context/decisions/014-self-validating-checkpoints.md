# ADR-014: Self-Validating Replay Checkpoints

**Status:** Amended December 2026

**Date:** October 2026

## Context

Opening a bundle reads its ordered manifest history and applies its operations.
Long histories add manifest reads and repeated loads of DELETE tombstones and
UPDATE overlays. Replacing history with a reduced operation log would change
public history, version identity, or the state observed by intervening operations.
A checkpoint must remain an optional cache of authoritative manifests.

## Decision

Store checkpoint files separately in `_bundlebase/checkpoints/`. Keep every
original manifest and the complete original commits, changes, and operations in
checkpoint history. Store replay replacements for compacted ranges. Consolidate only
consecutive runs of DELETE and UPDATE operations, combining tombstones and
ordered overlays into content-addressed edit sidecars. Every other operation is
a barrier. Do not blindly deduplicate ATTACH, metadata, configuration, or other
operations: their checks and effects can depend on preceding state.

A checkpoint identifies an exact ordered manifest prefix, including full
filenames and hash suffixes. On open, validate its format, checksum, filename,
coverage/history consistency, and equality with the currently listed prefix.
Include the init commit and the parent's full committed head in the dependency
digest, including the parent dependency of a view. A late manifest inserted
inside the covered range invalidates that checkpoint. Invalid or unusable cache
files fall back to another candidate or ordinary replay.

Versioning folds each original manifest's persisted operation sequence into a
full 32-byte committed digest. The public version is its 12-character hexadecimal
prefix. Checkpoints retain the full head and resume the chain from it; compacted
replay operations never enter the original version chain. Original history is
restored separately from replay state.

The identity is a function of the canonical manifest sequence, ordered by full
filename. Checkpoint files never enter this sequence or its hash. Creating,
deleting, pruning, or replacing checkpoints cannot change the version. A newly
listed manifest inside a covered prefix invalidates that checkpoint; an earlier
checkpoint ending before the insertion may still be used, followed by canonical
tail replay. The added commit changes the commit set and therefore its version,
identically with full replay or any valid checkpoint.

Keep the manifest chain rather than the former flattened-operation SHA-256
stream. A finalized SHA-256 digest cannot resume that original stream: doing so
would require persisting the hasher's internal state or rehashing all covered
operations. The chain restores version state in constant work and hashes only
the tail, without introducing a cryptographic-state serialization format.
Loading original history metadata remains proportional to history size.

Automatic maintenance runs after durable commit publication. The `checkpoint`
configuration scope defaults to `every=50`, `max_age=3d`, `grace=1h`, and
`enabled=true`. A new checkpoint is eligible after the commit-count threshold or
when the oldest uncovered commit reaches `max_age`; automatic coverage stops at
the first commit younger than `grace`. It always covers a prefix. `every=0`
disables automatic creation. Under the [designed-for workload](015-workload-model.md),
commits are often more than `max_age` apart, so almost every commit is eligible
by age; creation must therefore not redo work in proportion to history. Runtime-only `enabled=false` also disables checkpoint
use on open, allowing diagnostic full replay.

`CHECKPOINT` explicitly caches currently durable manifests without committing
pending changes and bypasses automatic interval/grace eligibility. Creation
retains the file it wrote plus the newest other file by descending filename.
`CHECKPOINT PRUNE` retains the checkpoint valid for the current dependency, or
the newest if none is valid. Neither command records an operation. Pruning deletes only recognized
checkpoint files, never manifests or edit sidecars. Automatic maintenance errors
warn after the commit has succeeded; explicit maintenance reports its errors.

## Consequences

Checkpoint loading avoids individual manifest reads for its prefix, and edit-run
consolidation can reduce sidecar loads. Public history still contains the entire
original log, so checkpoint metadata remains proportional to history. Arbitrary
non-edit operations still replay; opening is not guaranteed constant time.

Caches duplicate historical metadata, and compacted sidecars remain after pruning.
Per-manifest hashing changes existing bundles' version strings once, without
rewriting manifests or adding a compatibility path.
Sidecar garbage collection requires a separate reachability design covering
original manifests, checkpoints, branches, and views.

## Decision History

- October 2026: Chose exact-prefix, dependency-validated caches and separate
  original-history/replay lists to preserve observable operation order and
  committed version identity. Limited compaction to consecutive edits rather
  than introducing unproven reductions of arbitrary operations.
- October 2026: Confirmed canonical commit-set identity as the version contract.
  Retained per-manifest hashing for efficient digest resume and added checkpoint
  lifecycle and late-insertion/earlier-checkpoint continuation regressions.
- December 2026: Reviewed against the [designed-for workload](015-workload-model.md).
  Because commits are often more than `max_age` apart, almost every commit was
  eligible and each creation read every manifest again. Changes:
  - The file stores `replacements` (ranges of the flattened original operations
    and their compacted operations) instead of a second, complete operation
    list. Open resolves attach sidecars once and validates only compacted edit
    files; original edit files follow ordinary replay rules.
  - Scheduling reads checkpoint filenames only, never a checkpoint body.
  - Creation extends the newest valid checkpoint with the uncovered tail and
    compacts the trailing edit run again from its original operations, giving
    the same bytes as a build from scratch.
  - Pruning protects the checkpoint in use; filenames that share a manifest
    number order by hash, not by validity.
  - Open reads only `checkpoint.enabled`, so an invalid maintenance setting
    cannot block opening.

## References

- [Commit-based versioning](../versioning.md)
- [Block-level edit representation](009-block-level-edit-representation.md)
- [Puffin deletion vectors](011-puffin-deletion-vectors.md)
