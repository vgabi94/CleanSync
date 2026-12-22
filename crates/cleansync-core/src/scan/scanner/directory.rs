use std::{
    fs, io,
    sync::{Arc, Mutex},
};

use rayon::Scope;

use super::{
    Job, PairScan, ScanProgress,
    listing::{check_dir, io_error, list, require_dir, unreadable},
    located,
};
use crate::{
    DirectoryFilter, EntryKey, EntryKind, Exclusion, FilterDecision, FolderPair, ScanEntry,
    ScanOutcome, Side, SyncError, profile::resolved_path,
};

pub(super) fn check_roots(pair: &FolderPair) -> Result<bool, SyncError> {
    check_dir(&pair.left).map_err(|e| located(e, pair.id, Some(Side::Left), None))?;
    let right = &pair.right;
    let result = match fs::symlink_metadata(right) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // A missing destination is valid only on an accessible volume.
            resolved_path(right, Side::Right).map(|_| false)
        }
        Err(e) => Err(io_error(right, e)),
        Ok(meta) => require_dir(right, &meta).map(|()| true),
    };
    result.map_err(|e| located(e, pair.id, Some(Side::Right), None))
}

pub(super) fn walk(
    job: &Job<'_>,
    pair: &FolderPair,
    filter: DirectoryFilter,
    result: &mut PairScan,
) -> Result<(), SyncError> {
    let walker = Walker {
        job,
        pair,
        destination_exists: result.destination_exists,
        result: Mutex::new(result),
    };
    rayon::scope(|scope| walker.directory(scope, filter, None));
    job.cancel.check()?;
    let result = walker.result.into_inner().unwrap();
    result
        .entries
        .sort_unstable_by(|a, b| a.key.relative_path.cmp(&b.key.relative_path));
    result.errors.sort_by(|a, b| a.message.cmp(&b.message));
    Ok(())
}

struct Walker<'a, 'job> {
    job: &'a Job<'job>,
    pair: &'a FolderPair,
    destination_exists: bool,
    result: Mutex<&'a mut PairScan>,
}

impl Walker<'_, '_> {
    fn directory<'s>(
        &'s self,
        scope: &Scope<'s>,
        filter: DirectoryFilter,
        mut parent: Option<ScanEntry>,
    ) {
        if self.job.cancel.check().is_err() {
            return;
        }
        let pair = self.pair;
        let mut root_left = ScanOutcome::Unknown;
        let mut root_right = if self.destination_exists {
            ScanOutcome::Unknown
        } else {
            ScanOutcome::Missing
        };
        let (path, left, right) = match &mut parent {
            Some(row) => (Some(&row.key.relative_path), &mut row.left, &mut row.right),
            None => (None, &mut root_left, &mut root_right),
        };
        let (source, mut target) = rayon::join(
            || list(self.job, pair.id, Side::Left, &pair.left, path, left),
            || list(self.job, pair.id, Side::Right, &pair.right, path, right),
        );
        let missing_left = source.absent();
        let missing_right = target.absent();
        let mut errors = source.errors;
        errors.append(&mut target.errors);
        let mut rows = Vec::new();
        rows.extend(parent);
        let filter = Arc::new(filter);
        let mut counts = ScanProgress::default();

        let mut visit = |relative_path, left, right| {
            let row = ScanEntry {
                key: EntryKey {
                    pair_id: pair.id,
                    relative_path,
                },
                left,
                right,
            };
            let (left, right) = (kind(&row.left), kind(&row.right));
            if [left, right].contains(&Some(EntryKind::Symlink)) {
                let mut row = row;
                for state in [&mut row.left, &mut row.right] {
                    if kind(state) == Some(EntryKind::Symlink) {
                        counts.skipped_links += 1;
                        *state = ScanOutcome::Excluded {
                            exclusion: Exclusion::Link,
                        };
                    }
                }
                rows.push(row);
            } else if [left, right].contains(&Some(EntryKind::Directory)) {
                let filter = filter.clone();
                scope.spawn(move |scope| self.child(scope, &filter, row));
            } else {
                let mut row = row;
                apply(&filter, &mut row, EntryKind::File, &mut counts, &mut errors);
                rows.push(row);
            }
        };
        for (path, left) in source.entries {
            if self.job.cancel.check().is_err() {
                return;
            }
            let right = target
                .entries
                .remove(&path)
                .unwrap_or_else(|| missing_right.clone());
            visit(path, left, right);
        }
        for (path, right) in target.entries {
            if self.job.cancel.check().is_err() {
                return;
            }
            visit(path, missing_left.clone(), right);
        }
        self.finish(rows, errors, counts);
    }

    fn child<'s>(&'s self, scope: &Scope<'s>, filter: &DirectoryFilter, mut row: ScanEntry) {
        if self.job.cancel.check().is_err() {
            return;
        }
        let mut counts = ScanProgress::default();
        let mut errors = Vec::new();
        // Keep a type conflict as a single row. Never treat its descendants
        // as independently missing on the file side.
        let conflict = [kind(&row.left), kind(&row.right)].contains(&Some(EntryKind::File));
        if let Some(child) = apply(
            filter,
            &mut row,
            EntryKind::Directory,
            &mut counts,
            &mut errors,
        ) && !conflict
        {
            self.directory(scope, child, Some(row));
            return;
        }
        self.finish(vec![row], errors, counts);
    }

    fn finish(&self, mut rows: Vec<ScanEntry>, mut errors: Vec<SyncError>, counts: ScanProgress) {
        if counts != ScanProgress::default() {
            self.job.record(counts);
        }
        let mut result = self.result.lock().unwrap();
        if result.entries.is_empty() {
            result.entries = rows;
        } else {
            result.entries.append(&mut rows);
        }
        result.errors.append(&mut errors);
    }
}

fn kind(state: &ScanOutcome) -> Option<EntryKind> {
    match state {
        ScanOutcome::Present { state } => Some(state.kind),
        _ => None,
    }
}

fn apply(
    filter: &DirectoryFilter,
    row: &mut ScanEntry,
    kind: EntryKind,
    counts: &mut ScanProgress,
    errors: &mut Vec<SyncError>,
) -> Option<DirectoryFilter> {
    if [&row.left, &row.right].iter().any(|outcome| {
        matches!(
            outcome,
            ScanOutcome::Unreadable { .. } | ScanOutcome::Unknown
        )
    }) {
        return None;
    }
    let path = &row.key.relative_path;
    match filter.entry(path, kind) {
        Ok(FilterDecision::Include) => {}
        Ok(FilterDecision::Descend(child)) => return Some(child),
        Ok(FilterDecision::Exclude(exclusion)) => {
            for outcome in [&mut row.left, &mut row.right] {
                if let ScanOutcome::Present { state } = outcome {
                    if state.kind == EntryKind::Directory {
                        counts.pruned_directories += 1;
                    } else {
                        counts.ignored_files += 1;
                    }
                    *outcome = ScanOutcome::Excluded {
                        exclusion: exclusion.clone(),
                    };
                }
            }
        }
        Err(error) => {
            let failed = error.location.as_ref().and_then(|at| at.side);
            for (side, outcome) in [(Side::Left, &mut row.left), (Side::Right, &mut row.right)] {
                if failed.is_none_or(|s| s == side)
                    && matches!(outcome, ScanOutcome::Present { .. })
                {
                    *outcome = unreadable(&error);
                }
            }
            errors.push(located(error, row.key.pair_id, failed, Some(path)));
        }
    }
    None
}
