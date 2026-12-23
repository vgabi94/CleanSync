use std::{
    fs, io,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use ignore::{Match, gitignore::gitconfig_excludes_path};

use super::{FilterOptions, Rules, canonical_rule_source};
use crate::{ErrorCode, Exclusion, FileBypass, Filters, Side, SyncError, profile::resolved_path};

#[derive(Debug)]
struct Layer {
    base: PathBuf,
    rules: Rules,
}

pub(super) enum Selection {
    Active(GitTree),
    Protected(Exclusion),
}

/// One side's Git rules, ordered from lowest to highest priority.
#[derive(Clone, Debug)]
pub(super) struct GitTree {
    pub side: Side,
    selection_root: PathBuf,
    dir: PathBuf,
    layers: Vec<Arc<Layer>>,
    // The counterpart can be absent, a file or a link. Keep applying its
    // inherited patterns, but never probe through it for nested rule files.
    can_descend: bool,
}

impl GitTree {
    pub fn load(
        root: &Path,
        side: Side,
        filters: &Filters,
        options: &FilterOptions,
    ) -> Result<Selection, SyncError> {
        if !root.is_absolute() {
            return Err(SyncError::new(
                ErrorCode::InvalidArguments,
                "Resolve the folder pair before loading ignore rules",
            ));
        }
        // A path like sub/sibling/../chosen must not inherit sibling's rules
        // or lose anchored matches. Resolve through the filesystem across links.
        let resolved;
        let root = if root.components().any(|c| c == Component::ParentDir) {
            resolved = resolved_path(root, side)?;
            resolved.as_path()
        } else {
            root
        };
        let mut repo = None;
        if filters.inherit_parent_rules
            || filters.use_git_info_exclude
            || filters.use_global_gitignore
        {
            for ancestor in root.ancestors() {
                if metadata(&ancestor.join(".git"))?.is_some() {
                    repo = Some(ancestor);
                    break;
                }
            }
        }
        let base = repo.unwrap_or(root);
        let mut tree = Self {
            side,
            selection_root: root.to_owned(),
            dir: base.to_owned(),
            layers: Vec::new(),
            can_descend: true,
        };
        if filters.use_global_gitignore
            && let Some(file) = options
                .global_excludes_file
                .clone()
                .or_else(gitconfig_excludes_path)
        {
            if !file.is_absolute() {
                return Err(SyncError::new(
                    ErrorCode::InvalidArguments,
                    "Expected an absolute global Git excludes path",
                ));
            }
            tree.add(&file)?;
        }
        if filters.use_git_info_exclude
            && let Some(repo) = repo
        {
            tree.add(&info_exclude(repo)?)?;
        }
        // Walk from the repository root to the selection in Git's traversal
        // order. Once a directory is ignored its own rules cannot rescue it.
        for dir in root
            .ancestors()
            .take_while(|p| *p != base)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            if filters.inherit_parent_rules {
                tree.local_rules()?;
            }
            if let Some(reason) = tree.exclusion(dir, true) {
                return Ok(Selection::Protected(reason));
            }
            tree.dir = dir.to_owned();
        }
        tree.local_rules()?;
        Ok(Selection::Active(tree))
    }

    fn local_rules(&mut self) -> Result<(), SyncError> {
        if !self.can_descend {
            return Ok(());
        }
        self.can_descend = metadata(&self.dir)?.is_some_and(|m| m.is_dir() && !is_link(&m));
        if self.can_descend {
            self.add(&self.dir.join(".gitignore"))?;
        }
        Ok(())
    }

    fn add(&mut self, path: &Path) -> Result<(), SyncError> {
        let Some(meta) = metadata(path)? else {
            return Ok(());
        };
        if is_link(&meta) {
            return Ok(());
        }
        let text = read_regular(path, &meta)?;
        let rules = Rules::compile(path, text.trim_start_matches('\u{feff}').lines(), false)?;
        if !rules.empty() {
            self.layers.push(Arc::new(Layer {
                base: self.dir.clone(),
                rules,
            }));
        }
        Ok(())
    }

    fn exclusion(&self, path: &Path, is_dir: bool) -> Option<Exclusion> {
        for layer in self.layers.iter().rev() {
            let relative = path
                .strip_prefix(&layer.base)
                .expect("rule scope is an ancestor");
            match layer.rules.matched(relative, is_dir) {
                Match::Ignore(reason) => return Some(reason),
                Match::Whitelist(_) => return None,
                Match::None => {}
            }
        }
        None
    }

    pub fn check(&self, name: &str, is_dir: bool) -> Option<Exclusion> {
        if self.layers.is_empty() {
            return None;
        }
        self.exclusion(&self.dir.join(name), is_dir)
    }

    pub fn check_with_bypasses(
        &self,
        name: &str,
        is_dir: bool,
        bypasses: &[&FileBypass],
        applied: &mut Vec<FileBypass>,
    ) -> Option<Exclusion> {
        if self.layers.is_empty() {
            return None;
        }
        let path = self.dir.join(name);
        if is_dir || bypasses.is_empty() {
            return self.exclusion(&path, is_dir);
        }
        for layer in self.layers.iter().rev() {
            let relative = path
                .strip_prefix(&layer.base)
                .expect("rule scope is an ancestor");
            match layer.rules.matched(relative, false) {
                Match::Ignore(reason) => {
                    if let Exclusion::Rule { ref pattern, .. } = reason {
                        let source_id =
                            canonical_rule_source(&self.selection_root, layer.rules.source());
                        let matching: Vec<&FileBypass> = bypasses
                            .iter()
                            .copied()
                            .filter(|b| {
                                b.side == self.side
                                    && b.rule_source == source_id
                                    && b.pattern == *pattern
                            })
                            .collect();
                        if !matching.is_empty() {
                            for b in &matching {
                                if !applied.contains(b) {
                                    applied.push((*b).clone());
                                }
                            }
                            let skip_patterns: Vec<&str> = bypasses
                                .iter()
                                .filter(|b| b.side == self.side && b.rule_source == source_id)
                                .map(|b| b.pattern.as_str())
                                .collect();
                            match layer
                                .rules
                                .matched_skipping(relative, false, &skip_patterns)
                            {
                                Match::Ignore(rem) => return Some(rem),
                                Match::Whitelist(_) => return None,
                                Match::None => continue,
                            }
                        }
                    }
                    return Some(reason);
                }
                Match::Whitelist(_) => return None,
                Match::None => {}
            }
        }
        None
    }

    pub fn child(&self, name: &str, read_nested_rules: bool) -> Result<Self, SyncError> {
        let mut child = self.clone();
        child.dir.push(name);
        if read_nested_rules {
            child.local_rules()?;
        }
        Ok(child)
    }
}

fn read_error(path: &Path, error: io::Error) -> SyncError {
    let code = if error.kind() == io::ErrorKind::PermissionDenied {
        ErrorCode::PermissionDenied
    } else {
        ErrorCode::SafetyCheckFailed
    };
    SyncError::new(
        code,
        format!("Cannot read Git rules at {}: {error}", path.display()),
    )
}

fn metadata(path: &Path) -> Result<Option<fs::Metadata>, SyncError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(read_error(path, error)),
    }
}

pub(crate) fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

fn read_regular(path: &Path, meta: &fs::Metadata) -> Result<String, SyncError> {
    if !meta.is_file() || is_link(meta) {
        return Err(SyncError::new(
            ErrorCode::SafetyCheckFailed,
            format!("Expected a regular file at {}", path.display()),
        ));
    }
    fs::read_to_string(path).map_err(|error| read_error(path, error))
}

// A linked worktree stores a .git file and shares info/exclude with the main repo.
fn info_exclude(repo: &Path) -> Result<PathBuf, SyncError> {
    let marker = repo.join(".git");
    let meta = fs::symlink_metadata(&marker).map_err(|error| read_error(&marker, error))?;
    let mut dir = if meta.is_dir() && !is_link(&meta) {
        marker
    } else {
        let text = read_regular(&marker, &meta)?;
        let path = text
            .trim_end()
            .strip_prefix("gitdir: ")
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                SyncError::new(
                    ErrorCode::SafetyCheckFailed,
                    format!("Invalid gitdir in {}", marker.display()),
                )
            })?;
        repo.join(path)
    };
    let common = dir.join("commondir");
    if let Some(meta) = metadata(&common)? {
        dir = dir.join(read_regular(&common, &meta)?.trim_end());
    }
    Ok(dir.join("info/exclude"))
}
