# ADR-015: Designed-For Workload

**Status:** Accepted

**Date:** December 2026

## Context

No document stated what workload Bundlebase is built for. Reviews therefore
had no basis to rate a cost or a race: a review of replay checkpoints rated
per-commit latency under a burst of commits as a release blocker, although
that pattern is not a goal.

Bundlebase is not a general database. It packages data so that it can be
queried with SQL and from Python.

## Decision

Design and review against this workload:

- **Many readers on shared storage.** Several clients can work against the
  same bundle on shared storage at the same time. There is one client per
  machine.
- **Mostly read-only clients.** A client mostly opens and queries a bundle.
- **Large, infrequent bulk commits.** Writes are periodic bulk loads, not a
  stream of small changes. Bursts of commits are not a goal.
- **Concurrent writers are rare but must be safe.** Two clients that commit to
  one bundle at the same time is relatively rare (a rough, unmeasured guess is
  20% of the time). It must never lose or corrupt a commit. There are no
  locks and no compare-and-swap step on any storage backend; manifest naming
  and replay order handle concurrent writers, and replay skips an operation
  whose target an earlier commit already removed or created (see
  [versioning](../versioning.md)).
- **History length is unknown.** Cost that grows in line with history size is
  acceptable for now. When history gets too long for users, a history
  compaction feature is the planned answer.
- **A shared builder is supported, with one limit.** One `BundleBuilder` can be
  shared by several tasks in one process (see
  [ADR-005](005-mutable-operations.md)). Reads and queries from several tasks
  are safe. Write commands on one builder must run one at a time: there is one
  in-progress change, and a command that starts while another is active joins
  that command's change. The builder does not enforce this yet. Flight opens a
  builder per session, so separate Flight clients do not share one.

### Cost priorities

1. Open and query cost.
2. Bulk load throughput.
3. Latency of one commit.

## Consequences

### Positive

- Reviews can rate findings consistently. Cost that grows with commit rate is
  not a defect. Cost that grows with history size on open, or a race between
  clients on shared storage, is.
- Maintenance work (such as checkpoints) can run after a commit, because commits
  are infrequent and large.

### Negative

- High commit rates, such as one commit per small change, are not optimized and
  can be slow.
- Concurrent write commands on one shared builder are not isolated.

### Neutral

- With commits more than a few days apart, time-based maintenance thresholds are
  met at almost every commit. Maintenance must not redo work in proportion to
  history each time.

## Decision History

- December 2026: Recorded the workload as the user described it during the
  checkpoint review: shared storage, mostly read-only clients, large infrequent
  bulk commits, rare but safe concurrent writers, unknown history length, and a
  supported shared builder.

- December 2026: Replay skips operations whose target an earlier commit
  already removed or created, after a review proved that two valid commits
  (two DETACHes of one block) made a bundle impossible to open.

## References

- [Versioning](../versioning.md)
- [ADR-005: Interior mutability](005-mutable-operations.md)
- [ADR-014: Self-validating checkpoints](014-self-validating-checkpoints.md)
