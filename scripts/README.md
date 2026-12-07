# Development Scripts

This directory contains helper scripts for building and developing bundlebase.

## Python Package Build Scripts

### `maturin-dev.sh`

Builds the Python package in development mode using maturin with a separate target directory.

**Usage:**
```bash
./scripts/maturin-dev.sh
```

**Why?** This script uses `target/maturin` instead of `target/debug`, which prevents full rebuilds when switching between maturin and cargo builds. The two build tools use different feature flags (`extension-module`) that would normally invalidate all build artifacts.

**Benefits:**
- ✅ No full rebuilds when switching between IDE/cargo and maturin
- ✅ Fast iteration on both Rust and Python code
- ✅ Parallel build artifacts (~2x disk space, but instant switching)

### `maturin-build.sh`

Builds release wheels for the Python package using maturin with a separate target directory.

**Usage:**
```bash
./scripts/maturin-build.sh [--release]
```

**Example:**
```bash
# Development build
./scripts/maturin-build.sh

# Release build
./scripts/maturin-build.sh --release
```

## Documentation Scripts

### `build_docs.sh`

Builds the project documentation.

**Usage:**
```bash
./scripts/build_docs.sh
```

## Worktree Scripts

### `setup-worktree.sh`

Prepares a new linked git worktree for building. It copies the main
worktree's `.cargo/config.toml`, which git ignores, and clones its
`target/` with `cp -c`. On APFS the clone takes about 10 seconds and uses no
disk space until a file changes, so the first build compiles only the
bundlebase crates. Without the config, the different `VIRTUAL_ENV` value
makes pyo3, arrow and all of DataFusion rebuild. On other file systems it
skips the clone, and the first build is a full build. It never overwrites a
config or `target/` that exists, so you can run it again by hand from inside
a worktree.

The `post-checkout` hook runs it for each new worktree (`git worktree add`).
The hook is local: `core.hooksPath` is `.beads/hooks/`, which git ignores.
If `bd hooks install` rewrites `.beads/hooks/post-checkout`, add this block
again, outside the beads markers:

```sh
# --- BEGIN WORKTREE SETUP ---
case "$1" in
  *[!0]*) ;;
  *) if [ "${3:-}" = "1" ]; then
       _wt_main=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir 2>/dev/null)")
       if [ -x "$_wt_main/scripts/setup-worktree.sh" ]; then
         "$_wt_main/scripts/setup-worktree.sh" || true
       fi
     fi ;;
esac
# --- END WORKTREE SETUP ---
```

## Development Workflow

For Python development:
```bash
# Install Python package in development mode
./scripts/maturin-dev.sh

# Run Python tests (automatically uses same target-dir)
poetry run pytest python/tests/

# Make changes to Rust code, then rebuild
./scripts/maturin-dev.sh  # Fast! No full rebuild
```

**Note:** The test suite automatically uses `target/maturin/` via `CARGO_TARGET_DIR` set in `python/tests/conftest.py`. This ensures `maturin_import_hook` (used by tests for auto-rebuild) uses the same target directory as `maturin-dev.sh`, preventing unnecessary rebuilds.

For Rust development:
```bash
# Build Rust libraries only
cargo test --no-run --profile test

# Run Rust tests
cargo test --profile test

# Build everything (won't trigger maturin rebuild)
cargo  test --no-run --all --all-targets --profile test
```

## Technical Details

The maturin scripts use `--target-dir target/maturin` to keep build artifacts separate from regular cargo builds:

- `target/debug/` - Cargo builds (without extension-module feature)
- `target/maturin/` - Maturin builds (with extension-module feature)

This separation is necessary because:
1. Maturin requires the `pyo3/extension-module` feature for Python extensions
2. Cargo test requires this feature to be **disabled**
3. Switching between these modes would normally trigger a full rebuild of 200+ crates

By using separate target directories, both build modes can coexist without conflicts.
