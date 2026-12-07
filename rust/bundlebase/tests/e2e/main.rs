//! The integration tests of the `bundlebase` crate, in one test binary.
//!
//! Each file in `tests/` used to be its own binary, and each linked its own
//! copy of DataFusion (about 670 MB each). One binary links once. A test that
//! changes process-wide state (the memory pool, the block cache budget) or
//! reads the global block cache stays in its own binary in `tests/`.

#[path = "../common/mod.rs"]
mod common;

mod always_rules_scope_e2e;
mod basic_e2e;
mod blocks_e2e;
mod builder_e2e;
mod building_e2e;
mod bundle_schema_e2e;
mod catalog_name_e2e;
mod checkpoint_e2e;
mod concurrent_writers_e2e;
mod describe_column_e2e;
mod edit_keying_e2e;
mod facade_e2e;
mod filters_selects_e2e;
mod function_translate_e2e;
mod git_versioning_e2e;
mod import_connector_e2e;
mod import_join_e2e;
mod index_e2e;
mod join_e2e;
mod manifest_ordering_e2e;
mod operations_e2e;
mod overlay_correctness_e2e;
mod puffin_e2e;
mod query_e2e;
mod remote_store_e2e;
mod schema_e2e;
mod semantic_model_e2e;
mod source_e2e;
mod tar_e2e;
mod update_e2e;
mod version_chain_e2e;
mod version_validation_e2e;
mod views_e2e;
