mod roots;
pub(crate) use roots::resolved_path;
pub use roots::{resolve_lock_path, resolved_paths_overlap, roots_overlap};

use std::{collections::HashSet, num::NonZeroUsize, path::PathBuf};

use serde::{Deserialize, Deserializer, Serialize, de};
use uuid::Uuid;

use crate::{ErrorCode, RelativePath, Side, SyncError};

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

impl std::fmt::Display for PairId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::str::FromStr for PairId {
    type Err = uuid::Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(value).map(Self)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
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
        if folders.iter().any(|pair| pair.id.0.is_nil()) {
            return Err("nil folder pair ID");
        }
        if folders.iter().any(|pair| !ids.insert(pair.id)) {
            return Err("duplicate folder pair ID");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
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

impl Profile {
    /// Recognize legacy files for migration messages without ever loading them as a runnable profile.
    pub fn legacy_custom_name(text: &str) -> Option<String> {
        let table = toml::from_str::<toml::Table>(text).ok()?;
        let custom = table
            .get("mode")
            .and_then(toml::Value::as_str)
            .is_some_and(|mode| mode.eq_ignore_ascii_case("custom"));
        (custom || table.contains_key("custom_rules")).then(|| {
            table
                .get("name")
                .and_then(toml::Value::as_str)
                .unwrap_or_default()
                .to_owned()
        })
    }

    /// Decode without accessing any endpoint. A removable drive may be offline.
    pub fn from_toml(text: &str) -> Result<Self, SyncError> {
        let profile: Self = toml::from_str(text).map_err(|error: toml::de::Error| {
            if Self::legacy_custom_name(text).is_some() {
                return invalid(
                    "Sync mode \"custom\" and custom_rules are no longer supported. Choose \"update\", \"mirror\" or \"two_way\" and remove the custom_rules section.",
                );
            }
            let line = error
                .span()
                .map(|span| {
                    let n = text
                        .bytes()
                        .take(span.start)
                        .filter(|&b| b == b'\n')
                        .count()
                        + 1;
                    format!(" on line {n}")
                })
                .unwrap_or_default();
            invalid(format!("Invalid profile{line}: {}", error.message()))
        })?;
        profile.validate()?;
        Ok(profile)
    }

    /// Serialize only profile data. Run selections and approvals are separate types.
    pub fn to_toml(&self) -> Result<String, SyncError> {
        self.validate()?;
        toml::to_string_pretty(self).map_err(|error| invalid(error.to_string()))
    }

    /// Validate both imported profiles and edits made directly in memory.
    pub fn validate(&self) -> Result<(), SyncError> {
        if self.name.trim().is_empty() || self.name.contains('\0') {
            return Err(invalid("Expected a nonblank profile name without NUL"));
        }
        FolderPair::check_ids(&self.folders).map_err(invalid)?;
        self.filters.validate()?;
        self.validate_bypasses()?;
        self.check_configured_paths()
    }

    fn validate_bypasses(&self) -> Result<(), SyncError> {
        let pair_ids: HashSet<PairId> = self.folders.iter().map(|p| p.id).collect();
        for bypass in &self.filters.bypasses {
            bypass.validate()?;
            if !pair_ids.contains(&bypass.pair_id) {
                return Err(invalid(format!(
                    "File bypass for {} references unknown folder pair {}",
                    bypass.path.as_path().display(),
                    bypass.pair_id
                )));
            }
        }
        Ok(())
    }

    /// Keep bypasses across pair reordering, but invalidate any bypass whose
    /// folder pair was removed or had either root replaced.
    pub fn prune_bypasses_for_root_changes(&mut self, previous: &[FolderPair]) {
        self.filters.bypasses.retain(|bypass| {
            let Some(curr) = self.folders.iter().find(|p| p.id == bypass.pair_id) else {
                return false;
            };
            let Some(prev) = previous.iter().find(|p| p.id == bypass.pair_id) else {
                return true;
            };
            curr.left == prev.left && curr.right == prev.right
        });
    }
}

fn invalid(message: impl Into<String>) -> SyncError {
    SyncError::new(ErrorCode::InvalidArguments, message)
}

fn read_pairs<'de, D: Deserializer<'de>>(input: D) -> Result<Vec<FolderPair>, D::Error> {
    let folders = Vec::<FolderPair>::deserialize(input)?;
    FolderPair::check_ids(&folders).map_err(de::Error::custom)?;
    Ok(folders)
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SyncMode {
    #[default]
    Update,
    Mirror,
    TwoWay,
}

impl<'de> Deserialize<'de> for SyncMode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        match raw.as_str() {
            "update" => Ok(Self::Update),
            "mirror" => Ok(Self::Mirror),
            "two_way" => Ok(Self::TwoWay),
            "custom" => Err(de::Error::custom(
                "Sync mode \"custom\" is no longer supported; supported modes are \"update\", \"mirror\", and \"two_way\"",
            )),
            other => Err(de::Error::unknown_variant(
                other,
                &["update", "mirror", "two_way"],
            )),
        }
    }
}

#[derive(
    Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Comparison {
    #[default]
    TimeAndSize,
    SizeOnly,
    Blake3,
    ByteByByte,
}

/// Scope of an ignore-rule bypass within one folder pair.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    Eq,
    Hash,
    Ord,
    PartialEq,
    PartialOrd,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum BypassScope {
    /// Bypass the matched rule for `path` only (for a file, only that file;
    /// for a folder, that folder and its descendants while other rules still apply).
    #[default]
    Path = 0,
    /// Bypass the matched `(rule_source, side, pattern)` rule for every matching
    /// file and folder in the pair.
    Rule = 1,
}

impl BypassScope {
    pub fn is_default(&self) -> bool {
        *self == Self::Path
    }
}

/// Exception skipping one matched ignore rule within one pair (either for one
/// file/folder path or for all paths matching that rule in the pair).
#[derive(
    Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct FileBypass {
    pub pair_id: PairId,
    pub path: RelativePath,
    pub rule_source: String,
    #[serde(default = "default_bypass_side")]
    pub side: Side,
    pub pattern: String,
    #[serde(default, skip_serializing_if = "BypassScope::is_default")]
    pub scope: BypassScope,
}

impl FileBypass {
    /// Whether two bypass entries target the exact same rule/path exception.
    pub fn same_target(&self, other: &Self) -> bool {
        if self.pair_id != other.pair_id
            || self.rule_source != other.rule_source
            || self.side != other.side
            || self.pattern != other.pattern
            || self.scope != other.scope
        {
            return false;
        }
        match self.scope {
            BypassScope::Rule => true,
            BypassScope::Path => self.path == other.path,
        }
    }
}

fn default_bypass_side() -> Side {
    Side::Left
}

impl FileBypass {
    pub fn validate(&self) -> Result<(), SyncError> {
        if self.pair_id.0.is_nil() {
            return Err(invalid("File bypass requires a non-nil pair_id"));
        }
        if self.rule_source.trim().is_empty() || self.rule_source.contains('\0') {
            return Err(invalid("File bypass requires a nonblank rule_source"));
        }
        if self.pattern.is_empty()
            || self.pattern.trim().is_empty()
            || self.pattern.contains(['\0', '\n', '\r'])
        {
            return Err(invalid(
                "File bypass requires a single-line nonblank pattern",
            ));
        }
        if self
            .path
            .as_path()
            .iter()
            .any(|part| part.eq_ignore_ascii_case(".git"))
        {
            return Err(invalid("Git metadata (.git) protection cannot be bypassed"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Filters {
    /// Omitted profiles inherit the application preference, which defaults to on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub respect_gitignore: Option<bool>,
    pub read_nested_rules: bool,
    pub inherit_parent_rules: bool,
    pub exclude_git_directory: bool,
    pub use_global_gitignore: bool,
    pub use_git_info_exclude: bool,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bypasses: Vec<FileBypass>,
}

impl Default for Filters {
    fn default() -> Self {
        Self {
            respect_gitignore: None,
            read_nested_rules: true,
            inherit_parent_rules: true,
            exclude_git_directory: true,
            use_global_gitignore: false,
            use_git_info_exclude: false,
            include: Vec::new(),
            exclude: Vec::new(),
            bypasses: Vec::new(),
        }
    }
}

#[derive(
    Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum DeletionPolicy {
    #[default]
    Trash,
    Permanent,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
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

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(
    rename_all = "snake_case",
    expecting = "\"auto\" or a positive integer for copy_concurrency"
)]
pub enum CopyConcurrency {
    Auto,
    #[serde(untagged)]
    Fixed(NonZeroUsize),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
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
