# Bundlebase Project Overview

## Purpose

Bundlebase is a high-performance data processing library written in Rust with Python bindings. It provides a flexible, operation-based framework for loading, transforming, and querying data from various sources using Apache Arrow and DataFusion.

## Designed-For Workload

Several clients work against the same bundle on shared storage, one client per machine. Clients are mostly read-only; writes are large, infrequent bulk commits. Concurrent writers are rare but must be safe. Bundlebase is not a general database, and bursts of commits are not a goal. See [ADR-015](decisions/015-workload-model.md).

## Key Technologies

- **Rust**: Core library implementation
- **DataFusion (v53)**: SQL query engine
- **Apache Arrow (v58)**: Columnar data format
- **PyO3 (v0.28)**: Python bindings
- **Tokio**: Async runtime
- **Maturin**: Python wheel builder

## Project Structure

```
├── rust/                               # Cargo workspace crates
│   ├── bundlebase/                     # Core library (bundle, operations)
│   │   └── tests/                      # Rust integration/e2e tests
│   ├── bundlebase-common/              # Shared types (RowId, errors, progress, IO)
│   ├── bundlebase-io/                  # Storage abstraction
│   ├── bundlebase-connector/           # Pluggable data source connectors
│   ├── bundlebase-index/               # BTree/text index implementations
│   ├── bundlebase-data/                # Data source plugins
│   ├── bundlebase-udf/                 # User-defined SQL functions (multi-runtime)
│   ├── bundlebase-catalog/             # Catalog support
│   ├── bundlebase-command/             # Command language (parser, syntax docs)
│   ├── bundlebase-python/              # PyO3 Python bindings
│   ├── bundlebase-cli/                 # CLI (REPL, query, Flight server, MCP)
│   └── bundlebase-report/              # PDF report generation
├── sdk/                                # Rust and Python SDKs
├── python/src/bundlebase/              # Python package
├── python/tests/                       # Python binding tests
├── test_data/                          # Test data files
├── Cargo.toml                          # Workspace manifest
└── pyproject.toml                      # Python package configuration
```

## Core Concepts at a Glance

- **Three-Tier Architecture**: Bundlebase trait, Bundlebase (read-only), BundlebaseBuilder (mutable)
- **Operation Pipeline**: Operations recorded and applied lazily during querying
- **Adapter System**: Plugin architecture for CSV, TSV, JSON, Parquet, and custom functions
- **Function System**: User-defined SQL scalar functions with multi-runtime/multi-platform support
- **Arc-Based Sharing**: Efficient cloning with shared state
- **Manifest-Based Versioning**: Commit history with 'from' chain support


## Quick Start

### Basic Python Usage

```python
import bundlebase

# Create a new container
c = await bundlebase.create("/path/to/container")

# Attach data
await c.attach("data.parquet")

# Transform data (mutations are in-place)
await c.drop_column("unwanted")
await c.filter("active = true")

# Export results
df = await c.to_pandas()

# Commit changes
await c.commit("Data transformation")
```

### Building and Testing

```bash
# Setup
poetry install

# Build Rust extension
./scripts/maturin-dev.sh

# Run tests
cargo test --profile test # Rust tests
poetry run pytest         # Python tests
```

## Current State

**Major Features Implemented:**
- ✅ Three-tier architecture with proper immutability semantics
- ✅ Commit-based versioning with manifest history
- ✅ 'From' chain support for container branching
- ✅ Mutable operations pattern (all operations mutate in place)
- ✅ Three-phase operation system (check/reconfigure/apply)
- ✅ Flexible path handling (file://, memory:///, s3://, custom URLs)
- ✅ User-defined SQL scalar functions (IMPORT FUNCTION) with multi-runtime support
- ✅ Connector system for pluggable data sources (IMPORT CONNECTOR)
- ✅ Multi-format file support (CSV, TSV, JSON, Parquet)
- ✅ Row indexing system for efficient lookups
- ✅ Lazy evaluation with DataFusion integration
- ✅ Joins between bundles (JOIN / IMPORT JOIN)
- ✅ Data modification via UPDATE/DELETE overlays (plus ALWAYS UPDATE/DELETE rules)
- ✅ Views (CREATE VIEW) with parent inheritance
- ✅ SQL queries (including GROUP BY / window functions) via DataFusion
- ✅ Schema tracking through operation pipeline
- ✅ Proper error propagation to Python
- ✅ Async/await support for Python bindings
- ✅ Schema introspection with PySchema, PySchemaField

**Known Limitations:**
- ❌ Limited input validation (some operations don't validate preconditions)
- ❌ Schema mismatch handling in multi-source UNIONs could be improved
- ❌ No open-at-version, push/pull, or diff yet
- ⚠️ Row indexing is lazy and built on first use (not pre-computed)

## Development Guidelines

- Always start with Rust code and ensure it's working and well tested, THEN write Python code
- PyO3 code should only be used in the python module
- Don't create mod.rs files
- The project is not launched, so never need to keep methods purely for compatibility reasons
- Python tests should be E2E tests focusing on the Python binding, not testing underlying business logic
- Only do a git commit when explicitly told to
