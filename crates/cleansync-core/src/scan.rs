mod scanner;
pub(crate) use scanner::listing::{check_dir, modified};
pub use scanner::{
    CompleteScan, ExplainDetails, PairScan, ScanProgress, ScanReport, explain_path,
    explain_path_detailed, scan_folder,
};

use std::{
    num::NonZeroUsize,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{ErrorCode, PairId};

/// Canonical slash-separated wire path, always relative to a folder pair.
/// This lexical check cannot detect symlinks or replace filesystem revalidation.
#[derive(
    Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(try_from = "String")]
pub struct RelativePath(String);

impl RelativePath {
    pub fn from_native(path: &Path) -> Result<Self, &'static str> {
        let path = path.to_str().ok_or("path cannot be represented as UTF-8")?;
        #[cfg(windows)]
        let path = path.replace('\\', "/");
        #[cfg(not(windows))]
        let path = path.to_owned();
        Self::try_from(path)
    }

    pub fn as_path(&self) -> &Path {
        Path::new(&self.0)
    }
}

impl TryFrom<String> for RelativePath {
    type Error = &'static str;

    fn try_from(path: String) -> Result<Self, Self::Error> {
        if path.contains(['\0', '\\'])
            || path.split('/').any(|part| {
                matches!(part, "" | "." | "..")
                    || (part.as_bytes().get(1) == Some(&b':')
                        && part.as_bytes()[0].is_ascii_alphabetic())
            })
        {
            return Err("expected a relative path with normal slash-separated components");
        }
        #[cfg(windows)]
        if path.contains(':') {
            return Err("alternate data streams are unsupported");
        }
        Ok(Self(path))
    }
}

/// A relative filename alone is ambiguous in a multi-pair run.
#[derive(
    Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize, schemars::JsonSchema,
)]
pub struct EntryKey {
    pub pair_id: PairId,
    pub relative_path: RelativePath,
}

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
#[serde(rename_all = "snake_case")]
pub enum Side {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema, Hash)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    File,
    Directory,
    Symlink,
    Other,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FileState {
    pub kind: EntryKind,
    pub size_bytes: u64,
    pub modified_unix_ns: Option<i64>,
    pub blake3: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema, Hash)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum Exclusion {
    Rule {
        pattern: String,
        source: PathBuf,
        line: NonZeroUsize,
    },
    GitMetadata,
    /// CleanSync runtime files and the corresponding paths on the other side.
    RuntimeCache,
    /// An active include list has no matching positive rule.
    NotIncluded,
    Link,
}

/// Missing requires a confirmed absence. An interrupted or pruned scan must
/// never substitute Missing for an unobserved entry.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ScanOutcome {
    Present { state: FileState },
    Missing,
    Excluded { exclusion: Exclusion },
    Unreadable { code: ErrorCode, message: String },
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ScanEntry {
    pub key: EntryKey,
    pub left: ScanOutcome,
    pub right: ScanOutcome,
}
