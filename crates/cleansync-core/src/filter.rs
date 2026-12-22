//! Pair-scoped filtering for traversal and point explanations.
mod git;
mod rules;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{
    EntryKind, ErrorCode, ErrorLocation, Exclusion, Filters, FolderPair, PairId, RelativePath,
    Side, SyncError, SyncMode,
};
pub(crate) use git::is_link;
use git::{GitTree, Selection};
use ignore::Match;
use rules::Rules;

/// App defaults and temporary overrides never become saved profile data.
#[derive(Clone, Debug)]
pub struct FilterOptions {
    pub default_respect_gitignore: bool,
    pub respect_gitignore: Option<bool>,
    /// Optional explicit source for global excludes. Otherwise use Git's global configuration.
    pub global_excludes_file: Option<PathBuf>,
}

impl Default for FilterOptions {
    fn default() -> Self {
        Self {
            default_respect_gitignore: true,
            respect_gitignore: None,
            global_excludes_file: None,
        }
    }
}

impl Filters {
    pub fn respects_gitignore(&self, options: &FilterOptions) -> bool {
        options
            .respect_gitignore
            .or(self.respect_gitignore)
            .unwrap_or(options.default_respect_gitignore)
    }

    pub fn validate(&self) -> Result<(), SyncError> {
        Extra::compile(self).map(|_| ())
    }

    /// Keep empty lines for stable explanations. Invalid edits leave the old list intact.
    pub fn set_extra_exclusions(&mut self, text: &str) -> Result<(), SyncError> {
        Rules::compile(Path::new("filters.exclude"), text.lines(), true)?;
        self.exclude = text.lines().map(str::to_owned).collect();
        Ok(())
    }
}

#[derive(Debug)]
struct Extra {
    read_nested_rules: bool,
    include: Rules,
    exclude: Rules,
    protect_metadata: bool,
}

impl Extra {
    fn compile(filters: &Filters) -> Result<Self, SyncError> {
        Ok(Self {
            read_nested_rules: filters.read_nested_rules,
            include: Rules::compile(
                Path::new("filters.include"),
                filters.include.iter().map(String::as_str),
                true,
            )?,
            exclude: Rules::compile(
                Path::new("filters.exclude"),
                filters.exclude.iter().map(String::as_str),
                true,
            )?,
            protect_metadata: filters.exclude_git_directory,
        })
    }
}

/// A worker can share this immutable context across siblings. Only an included
/// directory loads new rules, and only its descendants see them.
#[derive(Clone, Debug)]
pub struct DirectoryFilter {
    pair_id: PairId,
    extra: Arc<Extra>,
    dir: PathBuf,
    trees: Vec<GitTree>,
    root_exclusion: Option<Exclusion>,
    included: bool,
}

#[derive(Debug)]
pub enum FilterDecision {
    Include,
    Exclude(Exclusion),
    Descend(DirectoryFilter),
}

impl DirectoryFilter {
    pub fn new(
        pair: &FolderPair,
        mode: SyncMode,
        filters: &Filters,
        options: &FilterOptions,
    ) -> Result<Self, SyncError> {
        let extra = Extra::compile(filters)?;
        let mut result = Self {
            pair_id: pair.id,
            included: extra.include.empty(),
            extra: Arc::new(extra),
            dir: PathBuf::new(),
            trees: Vec::new(),
            root_exclusion: None,
        };
        if filters.exclude_git_directory
            && [&pair.left, &pair.right]
                .iter()
                .any(|root| root.iter().any(|part| part.eq_ignore_ascii_case(".git")))
        {
            result.root_exclusion = Some(Exclusion::GitMetadata);
        } else if filters.respects_gitignore(options) {
            let both = matches!(mode, SyncMode::TwoWay | SyncMode::Custom);
            for (root, side) in [(&pair.left, Side::Left), (&pair.right, Side::Right)]
                .into_iter()
                .take(if both { 2 } else { 1 })
            {
                match GitTree::load(root, side, filters, options)
                    .map_err(|e| result.rule_error(e, side, None))?
                {
                    Selection::Active(tree) => result.trees.push(tree),
                    Selection::Protected(reason) => {
                        result.root_exclusion = Some(reason);
                        break;
                    }
                }
            }
        }
        Ok(result)
    }

    fn rule_error(&self, mut error: SyncError, side: Side, path: Option<&Path>) -> SyncError {
        error.location = Some(ErrorLocation {
            pair_id: self.pair_id,
            side: Some(side),
            relative_path: path.and_then(|p| RelativePath::from_native(p).ok()),
        });
        error
    }

    /// An inherited exclusion can protect the selected folder itself.
    pub fn root_exclusion(&self) -> Option<&Exclusion> {
        self.root_exclusion.as_ref()
    }

    /// Scan one direct child, using its full path relative to the pair.
    pub fn entry(&self, path: &RelativePath, kind: EntryKind) -> Result<FilterDecision, SyncError> {
        let path = path.as_path();
        if path.parent() != Some(self.dir.as_path()) {
            return Err(SyncError::new(
                ErrorCode::InvalidArguments,
                "Expected a direct child of the current rule scope",
            ));
        }
        self.classify(path.file_name().unwrap().to_str().unwrap(), kind)
    }

    /// Explain an arbitrary relative path without enumerating its siblings.
    /// Walk top-down so a negation can never reopen a pruned parent.
    pub fn exclusion(
        &self,
        path: &RelativePath,
        kind: EntryKind,
    ) -> Result<Option<Exclusion>, SyncError> {
        let relative = path
            .as_path()
            .strip_prefix(&self.dir)
            .ok()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| {
                SyncError::new(
                    ErrorCode::InvalidArguments,
                    "Path is outside the current rule scope",
                )
            })?;
        let mut scope = self.clone();
        let mut parts = relative.iter().peekable();
        while let Some(part) = parts.next() {
            let kind = if parts.peek().is_some() {
                EntryKind::Directory
            } else {
                kind
            };
            match scope.classify(part.to_str().unwrap(), kind)? {
                FilterDecision::Exclude(reason) => return Ok(Some(reason)),
                FilterDecision::Descend(child) => scope = child,
                FilterDecision::Include => break,
            }
        }
        Ok(None)
    }

    fn classify(&self, name: &str, kind: EntryKind) -> Result<FilterDecision, SyncError> {
        use FilterDecision::*;
        if let Some(reason) = &self.root_exclusion {
            return Ok(Exclude(reason.clone()));
        }
        if self.extra.protect_metadata && name.eq_ignore_ascii_case(".git") {
            return Ok(Exclude(Exclusion::GitMetadata));
        }
        let is_dir = kind == EntryKind::Directory;
        for tree in &self.trees {
            if let Some(reason) = tree.check(name, is_dir) {
                return Ok(Exclude(reason));
            }
        }
        if !is_dir && self.extra.include.empty() && self.extra.exclude.empty() {
            return Ok(Include);
        }
        let path = self.dir.join(name);
        if let Match::Ignore(reason) = self.extra.exclude.matched(&path, is_dir) {
            return Ok(Exclude(reason));
        }
        let included = match self.extra.include.matched(&path, is_dir) {
            Match::None => self.included,
            Match::Ignore(_) => true,
            Match::Whitelist(reason) if !is_dir => return Ok(Exclude(reason)),
            Match::Whitelist(_) => false,
        };
        if !is_dir {
            return Ok(if included {
                Include
            } else {
                Exclude(Exclusion::NotIncluded)
            });
        }
        let trees = self
            .trees
            .iter()
            .map(|tree| {
                tree.child(name, self.extra.read_nested_rules)
                    .map_err(|e| self.rule_error(e, tree.side, Some(&path)))
            })
            .collect::<Result<_, _>>()?;
        Ok(Descend(Self {
            pair_id: self.pair_id,
            trees,
            dir: path,
            included,
            extra: self.extra.clone(),
            root_exclusion: None,
        }))
    }
}
