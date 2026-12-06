//! System scope configuration constants.
//!
//! These are bundlebase-level settings not specific to any storage provider.

use crate::config::{ConfigKey, ConfigScope};
use crate::{config_keys, config_scopes, BundlebaseError, ConfigProvider};

config_scopes!(system_scopes, {
    pub const SYSTEM_SCOPE: ConfigScope = ConfigScope::new("system");
});

// `max_memory`: memory limit for query execution in this process, as a size
// (`4GB`, `512M`, a byte count) or a percent of system memory (`50%`). It is a
// property of the client machine, so it cannot be saved in a bundle.
// `catalog_name`: name of the catalog that holds the bundle's tables. Read when
// the bundle's query context is built, so it cannot change on an open bundle.
// `block_cache_size`: budget of the process-wide cache of decoded blocks, as a
// size; `0` turns the cache off. Also a property of the client machine.
config_keys!(system_keys, {
    pub const MAX_MEMORY_CFG: ConfigKey = SYSTEM_SCOPE
        .define("max_memory")
        .runtime_only()
        .with_default("50%");
    pub const BLOCK_CACHE_SIZE_CFG: ConfigKey = SYSTEM_SCOPE
        .define("block_cache_size")
        .runtime_only()
        .with_default("500M");
    pub const CATALOG_NAME_CFG: ConfigKey = SYSTEM_SCOPE
        .define("catalog_name")
        .runtime_only()
        .with_default("bundlebase");
    pub const ALLOW_EXTERNAL_CODE_CFG: ConfigKey = SYSTEM_SCOPE
        .define("allow_external_code")
        .runtime_only()
        .with_default("false");
    pub const GIT_VERSIONING_CFG: ConfigKey = SYSTEM_SCOPE
        .define("git_versioning")
        .stored_only()
        .with_default("false");
});

/// Returns `true` if the `system.allow_external_code` config is set to `"true"`.
pub fn is_external_code_allowed(config: &dyn ConfigProvider) -> Result<bool, BundlebaseError> {
    let value = config.get(&ALLOW_EXTERNAL_CODE_CFG)?;
    Ok(value.as_deref() == Some("true"))
}
