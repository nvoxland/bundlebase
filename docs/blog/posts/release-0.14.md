---
date: 2026-12-05
categories:
  - Releases
---

# Bundlebase 0.14.0

0.14 makes large bundles open faster with replay checkpoints, moves the semantic model onto Apache Ossie's document format like I said it would last release, and adds a standard Arrow reader so DuckDB and friends can query a bundle directly.

Two things change on disk, so read "Breaking changes" before upgrading.

<!-- more -->

## Replay checkpoints

Opening a bundle used to mean reading every manifest in its history and replaying it. That cost keeps growing as a bundle collects commits, and every DELETE or UPDATE added its own file to read.

Now bundlebase writes checkpoints to `_bundlebase/checkpoints/` after a commit. A checkpoint covers an exact run of manifests, with runs of DELETEs and UPDATEs compacted into one file each, so open reads the checkpoint plus whatever came after it.

- They're a cache, not a new source of truth. The original manifests stay, and a checkpoint that doesn't match them exactly (wrong prefix, different parent, bad checksum) is ignored in favor of a full replay.
- A new one is written once 50 commits aren't covered, or the oldest uncovered commit is more than 3 days old. Commits from the last hour are left out, since another client on shared storage could still be writing one. All of that is tunable with `checkpoint.every`, `checkpoint.max_age` and `checkpoint.grace`.
- Each new checkpoint builds on the previous one and reads only the newer manifests.
- `CHECKPOINT` builds one right away and `CHECKPOINT PRUNE` deletes old ones. In Python, those are `checkpoint()` and `checkpoint_prune()`.

They help open time, not commit time: committing many small changes in a row costs more with checkpoints on. That's not what bundlebase is built for (ADR-015 writes down the workload I'm designing for), but it's on the list. Compacted edit files also aren't cleaned up yet.

See [maintenance](../../guide/maintenance.md) and ADR-014.

## Semantic model, now Ossie-shaped

- `SHOW SEMANTIC MODEL` returns the model as an [Apache Ossie](https://github.com/apache/ossie) document. `EXPORT SEMANTIC MODEL TO 'sales.yaml'` and `IMPORT SEMANTIC MODEL FROM 'sales.yaml' [MERGE|REPLACE]` move it in and out as JSON or YAML.
- New property commands: `ALTER COLUMN amount SET LABEL ...`, `ALTER DATASET bundle SET DESCRIPTION ...`, `ALTER METRIC ... SET EXPRESSION ...`, and a matching `DROP` for each.
- AI context can go on the model, the dataset, a column or a metric, either as a string or as an object with `instructions`, `synonyms`, `examples`, or your own members.
- `DECLARE PRIMARY KEY (order_id)` and `DECLARE UNIQUE KEY (...)` record the grain. They don't scan or enforce anything.
- In Python: `semantic_model()`, `apply_semantic_model()`, `preview_semantic_model()`, `import_semantic_model()` / `export_semantic_model()`, and direct setters like `set_column_label()` and `set_ai_context()`. The MCP tools use the same model.

See the [semantic model guide](../../guide/semantic-model.md) and ADR-012.

## Arrow readers and DuckDB

`arrow_reader()` on a bundle, builder, or query result returns a standard `pyarrow.RecordBatchReader` that streams batches without holding the GIL while it waits:

```python
reader = bundle.query("SELECT region, amount FROM bundle WHERE year = $1", [2026]).arrow_reader()
con.register("recent_sales", reader)
```

DuckDB doesn't push filters back into bundlebase through this, so do the filtering in the `query()` call. I tried, and the interfaces available today can't do it correctly. See the [DuckDB guide](../../guide/duckdb.md) and ADR-013.

## Other changes

- DELETEs are now stored as Apache Iceberg Puffin deletion vectors (ADR-011).
- A bundle attached from another bundle (`bundle+...`) can be refreshed with `REPLACE 'bundle+X' WITH 'bundle+X'`, and `VERIFY DATA` checks it by the source bundle's version. Both used to fail with a "file not found" style error.
- The attaching guide used to say an attached bundle shows the source's data at read time. It doesn't: once the source commits again, queries fail with a version mismatch until you run that `REPLACE`. The docs say that now.
- Index changes in an extended bundle no longer leak into the bundle it was extended from, or into another builder.
- Converting an empty result to pandas or polars keeps its columns.

## Breaking changes

- **Version strings change once.** A bundle's version is now built one commit at a time so a checkpoint can resume it, which means every existing bundle shows a new version string the first time 0.14 opens it. The commits themselves don't change. If you attached one bundle into another, queries on it will fail with a version mismatch. Fix it with `REPLACE 'bundle+X' WITH 'bundle+X'` and a commit. Details are in the [maintenance guide](../../guide/maintenance.md#version-strings-change-once).
- **The DELETE tombstone format changed again.** Bundles with DELETEs committed by 0.13 can't be read by 0.14, and it fails with an error instead of bringing deleted rows back. Same as last time, no migration. Let me know if that's a problem for you.

## Installation

**Python package:**

```
pip install bundlebase==0.14.0
```

**CLI binaries** (macOS arm64, Linux x86_64, Windows x86_64) are on the
[releases page](https://github.com/nvoxland/bundlebase/releases).

Let me know if you run into issues.
