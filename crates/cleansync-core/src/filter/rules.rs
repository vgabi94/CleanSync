use std::{
    collections::HashMap,
    num::NonZeroUsize,
    path::{Path, PathBuf},
};

use ignore::{
    Match,
    gitignore::{Gitignore, GitignoreBuilder},
};

use crate::{ErrorCode, Exclusion, SyncError};

/// One compiled glob set per rule file or profile list. The ignore crate
/// exposes the winning pattern but not its original line number.
#[derive(Debug)]
pub(super) struct Rules {
    source: PathBuf,
    profile: bool,
    matcher: Gitignore,
    origins: HashMap<String, (NonZeroUsize, String)>,
    lines: Vec<(NonZeroUsize, String)>,
}

impl Rules {
    pub fn compile<'a>(
        source: &Path,
        lines: impl Iterator<Item = &'a str>,
        profile: bool,
    ) -> Result<Self, SyncError> {
        let mut builder = GitignoreBuilder::new(".");
        builder.allow_unclosed_class(!profile);
        let mut origins = HashMap::new();
        let mut raw_lines = Vec::new();
        let code = if profile {
            ErrorCode::InvalidArguments
        } else {
            ErrorCode::SafetyCheckFailed
        };
        builder
            .case_insensitive(cfg!(any(windows, target_os = "macos")))
            .map_err(|error| SyncError::new(code, error.to_string()))?;
        for (index, line) in lines.enumerate() {
            let number = NonZeroUsize::new(index + 1).unwrap();
            let invalid = |reason: &str| {
                SyncError::new(
                    code,
                    format!("{} line {number}: {reason}", source.display()),
                )
            };
            if line.contains(['\0', '\n', '\r']) {
                return Err(invalid("Expected one pattern without NUL"));
            }
            if line.starts_with('#') || line.is_empty() || (profile && line.trim().is_empty()) {
                continue;
            }
            // globset supports brace alternatives, but Git treats braces literally.
            let pattern = escape_braces(line);
            builder
                .add_line(None, &pattern)
                .map_err(|e| invalid(&e.to_string()))?;
            // A repeated pattern always resolves to its final occurrence.
            origins.insert(
                pattern.trim_end_matches(' ').to_owned(),
                (number, line.to_owned()),
            );
            raw_lines.push((number, line.to_owned()));
        }
        let matcher = builder
            .build()
            .map_err(|e| SyncError::new(code, format!("{}: {e}", source.display())))?;
        Ok(Self {
            source: source.to_owned(),
            profile,
            matcher,
            origins,
            lines: raw_lines,
        })
    }

    pub fn source(&self) -> &Path {
        &self.source
    }

    pub fn empty(&self) -> bool {
        self.matcher.is_empty()
    }

    /// A matching negation is distinct from no match. It terminates the search
    /// through lower-priority rule files.
    pub fn matched(&self, path: &Path, is_dir: bool) -> Match<Exclusion> {
        let found = self.matcher.matched(path, is_dir);
        let Some(glob) = found.inner() else {
            return Match::None;
        };
        let (line, pattern) = &self.origins[glob.original().trim_end_matches(' ')];
        let reason = Exclusion::Rule {
            pattern: pattern.clone(),
            source: self.source.clone(),
            line: *line,
        };
        if found.is_ignore() {
            Match::Ignore(reason)
        } else {
            Match::Whitelist(reason)
        }
    }

    /// Re-evaluate this rule list while omitting only exact bypassed patterns,
    /// preserving original 1-based line numbers and Git evaluation order.
    pub fn matched_skipping(
        &self,
        path: &Path,
        is_dir: bool,
        skip_patterns: &[&str],
    ) -> Match<Exclusion> {
        if skip_patterns.is_empty() {
            return self.matched(path, is_dir);
        }
        let mut builder = GitignoreBuilder::new(".");
        builder.allow_unclosed_class(!self.profile);
        let _ = builder.case_insensitive(cfg!(any(windows, target_os = "macos")));
        let mut origins = HashMap::new();
        for (number, line) in &self.lines {
            if skip_patterns.contains(&line.as_str()) {
                continue;
            }
            let pattern = escape_braces(line);
            if builder.add_line(None, &pattern).is_ok() {
                origins.insert(
                    pattern.trim_end_matches(' ').to_owned(),
                    (*number, line.clone()),
                );
            }
        }
        let Ok(matcher) = builder.build() else {
            return self.matched(path, is_dir);
        };
        let found = matcher.matched(path, is_dir);
        let Some(glob) = found.inner() else {
            return Match::None;
        };
        let (line, pattern) = &origins[glob.original().trim_end_matches(' ')];
        let reason = Exclusion::Rule {
            pattern: pattern.clone(),
            source: self.source.clone(),
            line: *line,
        };
        if found.is_ignore() {
            Match::Ignore(reason)
        } else {
            Match::Whitelist(reason)
        }
    }
}

fn escape_braces(line: &str) -> String {
    let mut pattern = String::with_capacity(line.len());
    let mut escaped = false;
    for ch in line.chars() {
        if matches!(ch, '{' | '}') && !escaped {
            pattern.push('\\');
        }
        pattern.push(ch);
        escaped = ch == '\\' && !escaped;
    }
    pattern
}
