//! VerifyData command implementation.

use crate::BundleBuilderCommand;
use crate::{CommandParsing, Rule};
use bundlebase::bundle::operation::UpdateVersionOp;
use bundlebase::BundleBuilder;
use bundlebase::BundleFacade;
use bundlebase_common::BundlebaseError;
use bundlebase_data::BlockId;
use std::collections::HashMap;
use std::sync::Arc;

// Re-export verification types from core
pub use bundlebase::bundle::verification::{FileVerificationResult, VerificationResults};

// ============================================================================
// VerifyDataCommand
// ============================================================================

/// Command to verify the integrity of bundle data files.
#[derive(Debug, Clone)]
pub struct VerifyDataCommand {
    /// Whether to update versions for changed files
    pub update_versions: bool,
}

impl VerifyDataCommand {
    /// Create a new VerifyDataCommand.
    pub fn new(update_versions: bool) -> Self {
        Self { update_versions }
    }
}

impl CommandParsing for VerifyDataCommand {
    fn rule() -> Rule {
        Rule::verify_data_stmt
    }

    fn from_statement(pair: pest::iterators::Pair<Rule>) -> Result<Self, BundlebaseError> {
        // Check if UPDATE keyword is present
        let raw = pair.as_str().to_uppercase();
        let update_versions = raw.contains("UPDATE");

        Ok(VerifyDataCommand::new(update_versions))
    }

    fn to_statement(&self) -> String {
        if self.update_versions {
            "VERIFY DATA UPDATE".to_string()
        } else {
            "VERIFY DATA".to_string()
        }
    }
}

impl BundleBuilderCommand for VerifyDataCommand {
    type Output = VerificationResults;

    async fn execute(
        self: Box<Self>,
        builder: &BundleBuilder,
    ) -> Result<VerificationResults, BundlebaseError> {
        let results = builder.bundle().verify_data().await?;
        if !self.update_versions {
            return Ok(results);
        }

        // Blocks by the location verification reported, with their recorded version.
        let block_locations = builder.bundle().build_block_location_map();
        let mut blocks: HashMap<String, (BlockId, String)> = HashMap::new();
        for pack in builder.packs().values() {
            for block in pack.blocks() {
                let location = block_locations
                    .get(block.id())
                    .cloned()
                    .unwrap_or_else(|| block.reader().url().to_string());
                blocks.insert(location, (*block.id(), block.version()));
            }
        }

        let mut files = results.files;
        for file in files
            .iter_mut()
            .filter(|file| file.file_type == "data" && file.passed)
        {
            let Some((block_id, current_version)) = blocks.get(&file.location) else {
                continue;
            };
            file.version_updated =
                update_version(builder, &file.location, *block_id, current_version).await;
        }
        Ok(VerificationResults::from_files(files))
    }
}

/// Record the file's current version on a block whose content hash still matches.
/// Returns whether the version changed.
async fn update_version(
    builder: &BundleBuilder,
    location: &str,
    block_id: BlockId,
    current_version: &str,
) -> bool {
    let factory = Arc::clone(&builder.bundle().reader_factory);
    let Ok(reader) = factory
        .detect(location, &BlockId::generate(), builder)
        .await
    else {
        return false;
    };
    let Ok(file_version) = reader.read_version().await else {
        return false;
    };
    if file_version == current_version {
        return false;
    }
    let op = UpdateVersionOp::setup(block_id, file_version);
    builder
        .do_change(&format!("Update version for block {}", block_id), |b| {
            let op = op.clone();
            Box::pin(async move {
                b.apply_operation(op.into()).await?;
                Ok(())
            })
        })
        .await
        .is_ok()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // Test setup and assertions may panic on failure.
mod parsing_tests {
    use super::*;
    use crate::parser::parse_command;
    use crate::BundleCommand;
    use crate::CommandParsing;

    #[test]
    fn test_parse_verify_data() {
        let input = "VERIFY DATA";
        let cmd = parse_command(input).unwrap();
        match cmd {
            BundleCommand::VerifyData(c) => {
                assert!(!c.update_versions);
            }
            _ => panic!("Expected VerifyData variant"),
        }
    }

    #[test]
    fn test_parse_verify_data_update() {
        let input = "VERIFY DATA UPDATE";
        let cmd = parse_command(input).unwrap();
        match cmd {
            BundleCommand::VerifyData(c) => {
                assert!(c.update_versions);
            }
            _ => panic!("Expected VerifyData variant"),
        }
    }

    #[test]
    fn test_round_trip() {
        let cmd = VerifyDataCommand::new(false);
        let statement = cmd.to_statement();
        assert_eq!(statement, "VERIFY DATA");

        let parsed = parse_command(&statement).unwrap();
        match parsed {
            BundleCommand::VerifyData(c) => {
                assert!(!c.update_versions);
            }
            _ => panic!("Expected VerifyData variant"),
        }
    }

    #[test]
    fn test_round_trip_update() {
        let cmd = VerifyDataCommand::new(true);
        let statement = cmd.to_statement();
        assert_eq!(statement, "VERIFY DATA UPDATE");

        let parsed = parse_command(&statement).unwrap();
        match parsed {
            BundleCommand::VerifyData(c) => {
                assert!(c.update_versions);
            }
            _ => panic!("Expected VerifyData variant"),
        }
    }
}
