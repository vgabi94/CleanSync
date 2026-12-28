//! Pair-scoped filtering for traversal and point explanations.
mod git;
mod rules;

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{
    BypassScope, EntryKind, ErrorCode, ErrorLocation, Exclusion, FileBypass, Filters, FolderPair,
    PairId, RelativePath, Side, SyncError, SyncMode,
};
pub(crate) use git::is_link;
use git::{GitTree, Selection};
use ignore::Match;
use rules::Rules;

/// App defaults and temporary overrides never become saved profile data.
#[derive(Clone, Debug)]
pub struct FilterOptions {
    /// Active portable data directory. This is application state, never a profile override.
    pub data_dir: Option<PathBuf>,
    pub default_respect_gitignore: bool,
    pub respect_gitignore: Option<bool>,
    /// Optional explicit source for global excludes. Otherwise use Git's global configuration.
    pub global_excludes_file: Option<PathBuf>,
    /// Temporary one-run file-scoped rule bypasses (never persisted into saved profiles).
    pub bypasses: Vec<FileBypass>,
}

impl Default for FilterOptions {
    fn default() -> Self {
        Self {
            data_dir: None,
            default_respect_gitignore: true,
            respect_gitignore: None,
            global_excludes_file: None,
            bypasses: Vec::new(),
        }
    }
}

/// Normalize a rule origin path relative to its pair side root so bypasses remain
/// portable across pair reordering while distinguishing nested and parent rule files.
pub fn canonical_rule_source(pair_root: &Path, source: &Path) -> String {
    if source == Path::new("filters.exclude") || source == Path::new("filters.include") {
        return source.to_string_lossy().replace('\\', "/");
    }
    if let Ok(rel) = source.strip_prefix(pair_root) {
        let norm = rel.to_string_lossy().replace('\\', "/");
        if !norm.is_empty() {
            return norm;
        }
    }
    if let Ok(canon_root) = fs::canonicalize(pair_root)
        && let Ok(canon_src) = fs::canonicalize(source)
        && let Ok(rel) = canon_src.strip_prefix(&canon_root)
    {
        let norm = rel.to_string_lossy().replace('\\', "/");
        if !norm.is_empty() {
            return norm;
        }
    }
    source.to_string_lossy().replace('\\', "/")
}

impl Filters {
    pub fn respects_gitignore(&self, options: &FilterOptions) -> bool {
        options
            .respect_gitignore
            .or(self.respect_gitignore)
            .unwrap_or(options.default_respect_gitignore)
    }

    pub fn validate(&self) -> Result<(), SyncError> {
        Extra::compile(self)?;
        for bypass in &self.bypasses {
            bypass.validate()?;
        }
        Ok(())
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
    runtime: crate::cache::ProtectedPaths,
    read_nested_rules: bool,
    include: Rules,
    exclude: Rules,
    protect_metadata: bool,
}

impl Extra {
    fn compile(filters: &Filters) -> Result<Self, SyncError> {
        Ok(Self {
            runtime: Default::default(),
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
    bypasses: Arc<Vec<FileBypass>>,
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
        let mut extra = Extra::compile(filters)?;
        if let Some(data_dir) = &options.data_dir {
            extra.runtime = crate::cache::ProtectedPaths::new(pair, data_dir)?;
        }
        let mut merged_bypasses: Vec<FileBypass> = filters
            .bypasses
            .iter()
            .chain(&options.bypasses)
            .filter(|b| b.pair_id == pair.id)
            .cloned()
            .collect();
        for b in &merged_bypasses {
            b.validate()?;
        }
        merged_bypasses.sort();
        merged_bypasses.dedup();
        let mut result = Self {
            pair_id: pair.id,
            included: extra.include.empty(),
            extra: Arc::new(extra),
            bypasses: Arc::new(merged_bypasses),
            dir: PathBuf::new(),
            trees: Vec::new(),
            root_exclusion: None,
        };
        if result.extra.runtime.root {
            result.root_exclusion = Some(Exclusion::RuntimeCache);
        } else if filters.exclude_git_directory
            && [&pair.left, &pair.right]
                .iter()
                .any(|root| root.iter().any(|part| part.eq_ignore_ascii_case(".git")))
        {
            result.root_exclusion = Some(Exclusion::GitMetadata);
        } else if filters.respects_gitignore(options) {
            let both = mode == SyncMode::TwoWay;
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
        self.entry_for_sides(path, kind, true, true)
            .map(|(decision, _)| decision)
    }

    /// Scan one direct child with side presence awareness so a file bypass on a
    /// missing side can never authorize deletion of a protected counterpart.
    pub fn entry_for_sides(
        &self,
        path: &RelativePath,
        kind: EntryKind,
        left_present: bool,
        right_present: bool,
    ) -> Result<(FilterDecision, Vec<FileBypass>), SyncError> {
        let rel_path = path.as_path();
        if rel_path.parent() != Some(self.dir.as_path()) {
            return Err(SyncError::new(
                ErrorCode::InvalidArguments,
                "Expected a direct child of the current rule scope",
            ));
        }
        self.classify(
            rel_path.file_name().unwrap().to_str().unwrap(),
            Some(path),
            kind,
            left_present,
            right_present,
        )
    }

    /// Explain an arbitrary relative path without enumerating its siblings.
    /// Walk top-down so a negation can never reopen a pruned parent.
    pub fn exclusion(
        &self,
        path: &RelativePath,
        kind: EntryKind,
    ) -> Result<Option<Exclusion>, SyncError> {
        self.explain_with_bypasses(path, kind)
            .map(|(exclusion, _)| exclusion)
    }

    pub fn explain_with_bypasses(
        &self,
        path: &RelativePath,
        kind: EntryKind,
    ) -> Result<(Option<Exclusion>, Vec<FileBypass>), SyncError> {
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
        let mut built = self.dir.clone();
        let mut all_applied = Vec::new();
        while let Some(part) = parts.next() {
            let is_leaf = parts.peek().is_none();
            let step_kind = if !is_leaf { EntryKind::Directory } else { kind };
            built.push(part);
            let step_rel_owned = if !is_leaf {
                RelativePath::from_native(&built).ok()
            } else {
                None
            };
            let step_rel = if is_leaf {
                Some(path)
            } else {
                step_rel_owned.as_ref()
            };
            let (decision, applied) =
                scope.classify(part.to_str().unwrap(), step_rel, step_kind, true, true)?;
            for b in applied {
                if !all_applied.contains(&b) {
                    all_applied.push(b);
                }
            }
            match decision {
                FilterDecision::Exclude(reason) => return Ok((Some(reason), all_applied)),
                FilterDecision::Descend(child) => scope = child,
                FilterDecision::Include => return Ok((None, all_applied)),
            }
        }
        Ok((None, all_applied))
    }

    fn classify(
        &self,
        name: &str,
        full_rel: Option<&RelativePath>,
        kind: EntryKind,
        left_present: bool,
        right_present: bool,
    ) -> Result<(FilterDecision, Vec<FileBypass>), SyncError> {
        use FilterDecision::*;
        if let Some(reason) = &self.root_exclusion {
            return Ok((Exclude(reason.clone()), Vec::new()));
        }
        if full_rel.is_some_and(|rel| self.extra.runtime.contains(rel.as_path())) {
            return Ok((Exclude(Exclusion::RuntimeCache), Vec::new()));
        }
        if self.extra.protect_metadata && name.eq_ignore_ascii_case(".git") {
            return Ok((Exclude(Exclusion::GitMetadata), Vec::new()));
        }
        let is_dir = kind == EntryKind::Directory;
        let eligible_bypasses: Vec<&FileBypass> = if let Some(rel) = full_rel
            && !self.bypasses.is_empty()
        {
            self.bypasses
                .iter()
                .filter(|b| {
                    let side_ok = match b.side {
                        Side::Left => left_present,
                        Side::Right => right_present,
                    };
                    if !side_ok {
                        return false;
                    }
                    match b.scope {
                        BypassScope::Rule => true,
                        BypassScope::Path => {
                            rel.as_path() == b.path.as_path()
                                || rel.as_path().starts_with(b.path.as_path())
                        }
                    }
                })
                .collect()
        } else {
            Vec::new()
        };

        let mut applied = Vec::new();
        for tree in &self.trees {
            let excluded = if eligible_bypasses.is_empty() {
                tree.check(name, is_dir)
            } else {
                tree.check_with_bypasses(name, is_dir, &eligible_bypasses, &mut applied)
            };
            if let Some(reason) = excluded {
                return Ok((Exclude(reason), applied));
            }
        }
        if !is_dir && self.extra.include.empty() && self.extra.exclude.empty() {
            return Ok((Include, applied));
        }
        let path = self.dir.join(name);
        if let Match::Ignore(reason) = self.extra.exclude.matched(&path, is_dir) {
            if let Exclusion::Rule { ref pattern, .. } = reason
                && !eligible_bypasses.is_empty()
            {
                let matching: Vec<&FileBypass> = eligible_bypasses
                    .iter()
                    .copied()
                    .filter(|b| b.rule_source == "filters.exclude" && b.pattern == *pattern)
                    .collect();
                if !matching.is_empty() {
                    for b in &matching {
                        if !applied.contains(b) {
                            applied.push((*b).clone());
                        }
                    }
                    let skip_patterns: Vec<&str> = eligible_bypasses
                        .iter()
                        .filter(|b| b.rule_source == "filters.exclude")
                        .map(|b| b.pattern.as_str())
                        .collect();
                    if let Match::Ignore(rem) =
                        self.extra
                            .exclude
                            .matched_skipping(&path, is_dir, &skip_patterns)
                    {
                        return Ok((Exclude(rem), applied));
                    }
                } else {
                    return Ok((Exclude(reason), applied));
                }
            } else {
                return Ok((Exclude(reason), applied));
            }
        }
        let included = match self.extra.include.matched(&path, is_dir) {
            Match::None => self.included,
            Match::Ignore(_) => true,
            Match::Whitelist(reason) if !is_dir => return Ok((Exclude(reason), applied)),
            Match::Whitelist(_) => false,
        };
        if !is_dir {
            return Ok((
                if included {
                    Include
                } else {
                    Exclude(Exclusion::NotIncluded)
                },
                applied,
            ));
        }
        let trees = self
            .trees
            .iter()
            .map(|tree| {
                tree.child(name, self.extra.read_nested_rules)
                    .map_err(|e| self.rule_error(e, tree.side, Some(&path)))
            })
            .collect::<Result<_, _>>()?;
        Ok((
            Descend(Self {
                pair_id: self.pair_id,
                trees,
                dir: path,
                included,
                extra: self.extra.clone(),
                bypasses: self.bypasses.clone(),
                root_exclusion: None,
            }),
            applied,
        ))
    }
}
