use std::{collections::HashSet, num::NonZeroUsize, path::PathBuf};

use serde::{Deserialize, Deserializer, Serialize, de};
use uuid::Uuid;

/// Generated once when a pair is added. Reordering or editing its roots keeps this ID.
#[derive(
    Clone,
    Copy,
    Debug,
    Eq,
    Hash,
    Ord,
    PartialEq,
    PartialOrd,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
)]
#[serde(transparent)]
pub struct PairId(Uuid);

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderPair {
    pub id: PairId,
    pub left: PathBuf,
    pub right: PathBuf,
}

impl FolderPair {
    pub fn new(left: impl Into<PathBuf>, right: impl Into<PathBuf>) -> Self {
        Self {
            id: PairId(Uuid::new_v4()),
            left: left.into(),
            right: right.into(),
        }
    }

    /// Also used for profiles edited directly in memory by the desktop UI.
    pub fn check_ids(folders: &[Self]) -> Result<(), &'static str> {
        if folders.is_empty() {
            return Err("expected at least one folder pair");
        }
        let mut ids = HashSet::with_capacity(folders.len());
        if folders.iter().any(|pair| !ids.insert(pair.id)) {
            return Err("duplicate folder pair ID");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub name: String,
    #[serde(deserialize_with = "read_pairs")]
    pub folders: Vec<FolderPair>,
    #[serde(default)]
    pub mode: SyncMode,
    #[serde(default)]
    pub comparison: Comparison,
    #[serde(default)]
    pub filters: Filters,
    #[serde(default)]
    pub safety: Safety,
    #[serde(default)]
    pub performance: Performance,
}

fn read_pairs<'de, D: Deserializer<'de>>(input: D) -> Result<Vec<FolderPair>, D::Error> {
    let folders = Vec::<FolderPair>::deserialize(input)?;
    FolderPair::check_ids(&folders).map_err(de::Error::custom)?;
    Ok(folders)
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncMode {
    #[default]
    Update,
    Mirror,
    TwoWay,
    Custom,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Comparison {
    #[default]
    TimeAndSize,
    SizeOnly,
    Blake3,
    ByteByByte,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Filters {
    pub respect_gitignore: bool,
    pub inherit_parent_rules: bool,
    pub exclude_git_directory: bool,
    pub use_global_gitignore: bool,
    pub use_git_info_exclude: bool,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
}

impl Default for Filters {
    fn default() -> Self {
        Self {
            respect_gitignore: true,
            inherit_parent_rules: true,
            exclude_git_directory: true,
            use_global_gitignore: false,
            use_git_info_exclude: false,
            include: Vec::new(),
            exclude: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeletionPolicy {
    Trash,
    Permanent,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Safety {
    pub deletion_policy: DeletionPolicy,
    pub confirm_deletions: bool,
    pub verify_after_copy: bool,
}

impl Default for Safety {
    fn default() -> Self {
        Self {
            deletion_policy: DeletionPolicy::Trash,
            confirm_deletions: true,
            verify_after_copy: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CopyConcurrency {
    Auto,
    #[serde(untagged)]
    Fixed(NonZeroUsize),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Performance {
    pub parallel_scanning: bool,
    pub copy_concurrency: CopyConcurrency,
}

impl Default for Performance {
    fn default() -> Self {
        Self {
            parallel_scanning: true,
            copy_concurrency: CopyConcurrency::Auto,
        }
    }
}
