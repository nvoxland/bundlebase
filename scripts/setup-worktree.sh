#!/bin/sh
# Prepare a linked git worktree for building, from the main worktree:
#
# - Copy .cargo/config.toml. Git ignores it, and it sets VIRTUAL_ENV for
#   pyo3's build script; without the same value, the new worktree rebuilds
#   pyo3, arrow, all of DataFusion and every bundlebase crate.
# - Clone target/ with `cp -c` (an APFS clone: no disk space until a file
#   changes), so the first build compiles only the bundlebase crates.
#
# The post-checkout hook runs this for each new worktree. It is safe to run
# again by hand: it does not overwrite a config or target/ that exists.
set -u

common=$(git rev-parse --path-format=absolute --git-common-dir 2>/dev/null) || exit 0
here=$(git rev-parse --show-toplevel 2>/dev/null) || exit 0
main=$(dirname "$common")
[ "$here" = "$main" ] && exit 0

if [ -f "$main/.cargo/config.toml" ] && [ ! -e "$here/.cargo/config.toml" ]; then
    mkdir -p "$here/.cargo"
    cp -f "$main/.cargo/config.toml" "$here/.cargo/config.toml"
    echo "setup-worktree: copied .cargo/config.toml"
fi

if [ -d "$main/target" ] && [ ! -e "$here/target" ]; then
    if cp -c -R "$main/target" "$here/target" 2>/dev/null; then
        echo "setup-worktree: cloned target/ from $main"
    else
        # Not macOS/APFS (no clone support): build from scratch instead of
        # copying tens of gigabytes.
        rm -rf "$here/target"
        echo "setup-worktree: could not clone target/ (needs APFS); the first build is a full build"
    fi
fi
exit 0
