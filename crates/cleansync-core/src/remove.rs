//! Guarded deletion via OS Trash / Recycle Bin or explicitly permitted
//! permanent removal. Never silently falls back to permanent deletion and
//! never performs blind recursive directory removal.

use std::{
    cell::Cell,
    cmp::Reverse,
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{
    Action, ActionEvent, ActionOutcome, CancellationToken, CopyBackend, DeletionPolicy, EntryKey,
    EntryKind, ErrorCode, ErrorLocation, PairId, Plan, ScanOutcome, Side, SyncError,
    VolumeIdentity,
};

#[cfg(windows)]
mod windows_bin;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrashOutcome {
    Recycled,
    /// The OS reported a permanent removal despite the recycling request.
    UnexpectedPermanentDeletion,
}

/// Progress of one entry in `TrashAdapter::recycle_batch`.
#[derive(Clone, Debug)]
pub enum RecycleStep {
    Started,
    Finished(Result<TrashOutcome, SyncError>),
}

/// What an entry looked like when it was checked against the plan.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Seen {
    /// Below the item being recycled. Empty for the item itself.
    relative: PathBuf,
    is_dir: bool,
    size: u64,
    modified: Option<SystemTime>,
}

impl Seen {
    fn new(relative: PathBuf, meta: &fs::Metadata) -> Self {
        let is_dir = meta.is_dir();
        Self {
            relative,
            is_dir,
            // Folders change size and time whenever something inside them moves.
            size: if is_dir { 0 } else { meta.len() },
            modified: meta.modified().ok().filter(|_| !is_dir),
        }
    }
}

/// A file, an empty folder, or a folder whose whole contents were checked.
#[derive(Clone, Debug)]
pub struct RecycleItem {
    path: PathBuf,
    seen: Vec<Seen>,
}

impl RecycleItem {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Nothing was added, removed or edited since the check, at any depth.
    pub fn is_unchanged(&self) -> bool {
        look(&self.path).is_ok_and(|now| now == self.seen)
    }
}

fn look(root: &Path) -> io::Result<Vec<Seen>> {
    let mut seen = Vec::new();
    let mut waiting = vec![(root.to_owned(), PathBuf::new())];
    while let Some((path, relative)) = waiting.pop() {
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() || is_reparse_point(&meta) {
            return Err(io::Error::other("symbolic link or junction"));
        }
        if meta.is_dir() {
            for entry in fs::read_dir(&path)? {
                let name = entry?.file_name();
                waiting.push((path.join(&name), relative.join(&name)));
            }
        }
        seen.push(Seen::new(relative, &meta));
    }
    seen.sort_unstable();
    Ok(seen)
}

/// Pluggable Trash / Recycle Bin adapter. Tests supply a sandboxed adapter
/// so automated runs never touch the real OS Trash.
pub trait TrashAdapter: Send + Sync {
    fn check_root(&self, _root: &Path) -> Result<(), SyncError> {
        Ok(())
    }

    /// Most bytes a folder on this drive may hold to be recycled as one item
    /// without any risk of losing it. `None` recycles every entry separately.
    fn whole_folder_limit(&self, _root: &Path) -> Option<u64> {
        None
    }

    fn move_to_trash(&self, path: &Path) -> Result<TrashOutcome, SyncError>;

    /// Recycle items in order, reporting each by index as it happens. Checks
    /// each again just before moving it. Stops at the first that is not
    /// confirmed, or when cancelled or paused. Items without a `Finished` step
    /// were never touched. No item may contain another.
    fn recycle_batch(
        &self,
        items: &[RecycleItem],
        cancel: &CancellationToken,
        report: &mut dyn FnMut(usize, RecycleStep),
    ) {
        for (index, item) in items.iter().enumerate() {
            if cancel.is_cancelled() || cancel.is_paused() {
                return;
            }
            let outcome = if item.is_unchanged() {
                report(index, RecycleStep::Started);
                self.move_to_trash(&item.path)
            } else {
                Err(changed(&item.path))
            };
            let stop = !matches!(outcome, Ok(TrashOutcome::Recycled));
            report(index, RecycleStep::Finished(outcome));
            if stop {
                return;
            }
        }
    }
}

fn changed(path: &Path) -> SyncError {
    SyncError::new(
        ErrorCode::SafetyCheckFailed,
        format!(
            "{} changed during synchronization. CleanSync left it alone.",
            path.display()
        ),
    )
}

/// Real platform Trash / Recycle Bin adapter. Fails explicitly on unsupported
/// volumes rather than silently falling back to permanent deletion.
#[derive(Clone, Copy, Debug, Default)]
pub struct OsTrashAdapter;

impl TrashAdapter for OsTrashAdapter {
    #[cfg(windows)]
    fn check_root(&self, root: &Path) -> Result<(), SyncError> {
        windows_bin::check_volume(root)
    }

    fn whole_folder_limit(&self, _root: &Path) -> Option<u64> {
        #[cfg(windows)]
        return windows_bin::whole_folder_limit(_root);
        // Trash folders have no size limit, and a folder moves with one rename.
        #[cfg(unix)]
        Some(u64::MAX)
    }

    fn move_to_trash(&self, path: &Path) -> Result<TrashOutcome, SyncError> {
        #[cfg(windows)]
        return windows_bin::recycle(path);
        #[cfg(unix)]
        os_move_to_trash(path).map(|()| TrashOutcome::Recycled)
    }

    #[cfg(windows)]
    fn recycle_batch(
        &self,
        items: &[RecycleItem],
        cancel: &CancellationToken,
        report: &mut dyn FnMut(usize, RecycleStep),
    ) {
        windows_bin::recycle_batch(items, cancel, report);
    }
}

impl Plan {
    /// Check only sides that actually contain approved trash actions. A removable
    /// source must not prevent copies or recycling on a different, fixed drive.
    pub fn check_recycling(&self, trash: &dyn TrashAdapter) -> Result<(), SyncError> {
        let mut checked = HashSet::new();
        for item in &self.items {
            let Action::Delete {
                target,
                method: DeletionPolicy::Trash,
            } = item.action
            else {
                continue;
            };
            let id = item.expected.key.pair_id;
            if checked.insert((id, target)) {
                let pair = self
                    .profile
                    .folders
                    .iter()
                    .find(|p| p.id == id)
                    .ok_or_else(|| SyncError::new(ErrorCode::StalePlan, "Unknown deletion pair"))?;
                trash
                    .check_root(match target {
                        Side::Left => &pair.left,
                        Side::Right => &pair.right,
                    })
                    .map_err(|mut err| {
                        err.location = Some(ErrorLocation {
                            pair_id: id,
                            side: Some(target),
                            relative_path: None,
                        });
                        err
                    })?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default)]
pub struct RemoveOptions {
    /// Expected destination volume identities captured before execution.
    pub expected_volumes: HashMap<PairId, VolumeIdentity>,
    /// Pairs already halted by a prior copy/verification/volume error;
    /// dependent deletions on halted pairs are blocked.
    pub halted_pairs: HashSet<PairId>,
    /// Explicit permission required before executing any `DeletionPolicy::Permanent` item.
    pub allow_permanent: bool,
}

#[derive(Clone, Debug, Default)]
pub struct RemoveReport {
    pub trashed: Vec<EntryKey>,
    pub permanently_deleted: Vec<EntryKey>,
    pub skipped: Vec<EntryKey>,
    pub failed: Vec<(EntryKey, SyncError)>,
    pub halted_pairs: HashSet<PairId>,
    /// Cancelled part way. Removals listed above already happened.
    pub cancelled: bool,
}

/// Items removed per volume check, and recycled per OS operation.
const REMOVE_BATCH: usize = 100;

/// Execute `Action::Delete` items with live staleness checks, non-empty
/// directory guards, volume identity checks and zero silent fallback from Trash
/// to permanent deletion. Folders that can be recycled whole go first, then
/// files, then directories from the deepest up, so no batch ever contains both a
/// directory and something inside it.
/// `on_event` hears about each removal as it happens.
pub fn execute_deletions(
    plan: &Plan,
    copy_backend: &dyn CopyBackend,
    trash: &dyn TrashAdapter,
    options: &RemoveOptions,
    cancel: &CancellationToken,
    on_event: impl Fn(ActionEvent),
) -> Result<RemoveReport, SyncError> {
    cancel.check()?;
    let _working = cancel.work();
    let mut report = RemoveReport {
        halted_pairs: options.halted_pairs.clone(),
        ..Default::default()
    };
    for pair in &plan.profile.folders {
        for side in [Side::Left, Side::Right] {
            let mut entries: Vec<Deletion> = plan
                .items
                .iter()
                .filter(|item| item.expected.key.pair_id == pair.id)
                .filter_map(|item| match item.action {
                    Action::Delete { target, method } if target == side => {
                        Some(Deletion::new(pair, item, side, method))
                    }
                    _ => None,
                })
                .collect();
            entries.sort_by_key(|d| Reverse(d.rank));
            let mut remover = Remover {
                copy_backend,
                trash,
                options,
                cancel,
                on_event: &on_event,
                report: &mut report,
            };
            let root = if side == Side::Left {
                &pair.left
            } else {
                &pair.right
            };
            let limit = entries
                .iter()
                .any(|d| d.rank != usize::MAX && d.method == DeletionPolicy::Trash)
                .then(|| trash.whole_folder_limit(root))
                .flatten();
            if let Some(limit) = limit
                && !remover.report.halted_pairs.contains(&pair.id)
            {
                remover.delete_all(&whole_folders(&entries, limit, cancel));
            }
            entries.retain(|d| !d.done.get());
            for group in entries.chunk_by(|a, b| a.rank == b.rank && a.method == b.method) {
                let targets: Vec<_> = group.iter().map(Target::single).collect();
                remover.delete_all(&targets);
            }
            if report.cancelled {
                return Ok(report);
            }
        }
    }
    Ok(report)
}

struct Deletion<'a> {
    key: &'a EntryKey,
    side: Side,
    method: DeletionPolicy,
    expected: &'a ScanOutcome,
    root: &'a Path,
    path: PathBuf,
    /// Higher ranks go first: files, then directories by depth.
    rank: usize,
    done: Cell<bool>,
}

/// One item to remove: a single entry, or a folder with everything inside it.
struct Target<'e> {
    entry: &'e Deletion<'e>,
    inside: Vec<&'e Deletion<'e>>,
    /// Set for a whole folder, whose contents were checked while finding it.
    whole: Option<RecycleItem>,
}

impl<'e> Target<'e> {
    fn single(entry: &'e Deletion<'e>) -> Self {
        Self {
            entry,
            inside: Vec::new(),
            whole: None,
        }
    }
}

/// The largest folders in which everything is approved for deletion and still
/// as planned. A folder holding anything else, such as an ignored or new file,
/// is left out, but folders inside it may qualify.
fn whole_folders<'e>(
    entries: &'e [Deletion<'e>],
    limit: u64,
    cancel: &CancellationToken,
) -> Vec<Target<'e>> {
    let mut survey = Survey {
        children: HashMap::new(),
        limit,
        cancel,
        found: Vec::new(),
    };
    let recycled = || entries.iter().filter(|d| d.method == DeletionPolicy::Trash);
    let folders: HashSet<&Path> = recycled()
        .filter(|d| d.rank != usize::MAX)
        .map(Deletion::relative)
        .collect();
    let mut tops = Vec::new();
    for entry in recycled() {
        match entry.relative().parent() {
            Some(parent) if folders.contains(parent) => {
                survey.children.entry(parent).or_default().push(entry);
            }
            _ if entry.rank != usize::MAX => tops.push(entry),
            _ => {}
        }
    }
    for top in tops {
        if top.check_entry().is_ok()
            && let Some(contents) = survey.contents(top)
        {
            survey.keep(top, contents);
        }
    }
    survey.found
}

/// Checked entries below a folder, with paths relative to the pair root.
#[derive(Default)]
struct Contents<'e> {
    entries: Vec<(&'e Deletion<'e>, Seen)>,
    bytes: u64,
}

struct Survey<'e, 'c> {
    children: HashMap<&'e Path, Vec<&'e Deletion<'e>>>,
    limit: u64,
    cancel: &'c CancellationToken,
    found: Vec<Target<'e>>,
}

impl<'e> Survey<'e, '_> {
    /// Everything in `dir`, or `None` if it cannot go as one item. In that case
    /// the folders inside it that can are already in `found`.
    fn contents(&mut self, dir: &'e Deletion<'e>) -> Option<Contents<'e>> {
        if self.cancel.is_cancelled() {
            return None;
        }
        let planned = self
            .children
            .get(dir.relative())
            .cloned()
            .unwrap_or_default();
        // Each planned entry is looked up below, so equal counts mean that
        // nothing else is here.
        let mut whole = fs::read_dir(&dir.path)
            .and_then(Iterator::collect::<io::Result<Vec<_>>>)
            .is_ok_and(|live| live.len() == planned.len());
        let mut all = Contents::default();
        let mut folders = Vec::new();
        for entry in planned {
            let is_dir = entry.rank != usize::MAX;
            if !whole && !is_dir {
                continue;
            }
            let Ok(seen) = entry.check_entry() else {
                whole = false;
                continue;
            };
            all.bytes = all.bytes.saturating_add(seen.size);
            all.entries.push((entry, seen));
            if is_dir {
                match self.contents(entry) {
                    Some(inner) => {
                        all.bytes = all.bytes.saturating_add(inner.bytes);
                        folders.push((entry, inner));
                    }
                    None => whole = false,
                }
            }
        }
        if !whole || all.bytes > self.limit {
            for (folder, inner) in folders {
                self.keep(folder, inner);
            }
            return None;
        }
        for (_, inner) in folders {
            all.entries.extend(inner.entries);
        }
        Some(all)
    }

    fn keep(&mut self, entry: &'e Deletion<'e>, contents: Contents<'e>) {
        // An empty folder gains nothing here.
        if contents.entries.is_empty() {
            return;
        }
        let mut inside = Vec::with_capacity(contents.entries.len());
        let mut seen = vec![Seen {
            relative: PathBuf::new(),
            is_dir: true,
            size: 0,
            modified: None,
        }];
        for (below, mut state) in contents.entries {
            let relative = below.relative().strip_prefix(entry.relative());
            state.relative = relative.expect("inside the folder").to_owned();
            seen.push(state);
            inside.push(below);
        }
        seen.sort_unstable();
        self.found.push(Target {
            entry,
            inside,
            whole: Some(RecycleItem {
                path: entry.path.clone(),
                seen,
            }),
        });
    }
}

impl<'a> Deletion<'a> {
    fn new(
        pair: &'a crate::FolderPair,
        item: &'a crate::PlanItem,
        side: Side,
        method: DeletionPolicy,
    ) -> Self {
        let (root, expected) = match side {
            Side::Left => (pair.left.as_path(), &item.expected.left),
            Side::Right => (pair.right.as_path(), &item.expected.right),
        };
        let relative = item.expected.key.relative_path.as_path();
        let is_dir = matches!(
            expected,
            ScanOutcome::Present { state } if state.kind == EntryKind::Directory
        );
        Self {
            key: &item.expected.key,
            side,
            method,
            expected,
            root,
            path: root.join(relative),
            rank: if is_dir {
                relative.components().count()
            } else {
                usize::MAX
            },
            done: Cell::new(false),
        }
    }

    fn relative(&self) -> &Path {
        self.key.relative_path.as_path()
    }

    fn error(&self, code: ErrorCode, message: impl Into<String>) -> SyncError {
        SyncError {
            code,
            message: message.into(),
            location: self.location(),
        }
    }

    fn location(&self) -> Option<ErrorLocation> {
        Some(ErrorLocation {
            pair_id: self.key.pair_id,
            side: Some(self.side),
            relative_path: Some(self.key.relative_path.clone()),
        })
    }

    /// Compare the live entry with the approved plan. For a folder, the caller
    /// must also deal with what is inside.
    fn check_entry(&self) -> Result<Seen, SyncError> {
        let name = self.key.relative_path.as_path().display();
        let meta = fs::symlink_metadata(&self.path).map_err(|err| match err.kind() {
            io::ErrorKind::NotFound => self.error(
                ErrorCode::StalePlan,
                format!("Planned deletion target {name} no longer exists"),
            ),
            io::ErrorKind::PermissionDenied => {
                self.error(ErrorCode::PermissionDenied, err.to_string())
            }
            _ => self.error(ErrorCode::PathUnavailable, err.to_string()),
        })?;
        if meta.file_type().is_symlink() || is_reparse_point(&meta) {
            return Err(self.error(
                ErrorCode::SafetyCheckFailed,
                format!("Refusing to delete symbolic link or junction {name}"),
            ));
        }
        let ScanOutcome::Present { state: expected } = self.expected else {
            return Err(self.error(
                ErrorCode::StalePlan,
                "Planned deletion entry has no expected target state",
            ));
        };
        let kind = if meta.is_dir() {
            EntryKind::Directory
        } else if meta.is_file() {
            EntryKind::File
        } else {
            EntryKind::Other
        };
        if kind != expected.kind {
            return Err(self.error(
                ErrorCode::StalePlan,
                format!("Target {name} changed type since planning"),
            ));
        }
        if kind == EntryKind::File {
            let modified = meta.modified().ok().and_then(|t| {
                t.duration_since(UNIX_EPOCH)
                    .ok()
                    .and_then(|d| i64::try_from(d.as_nanos()).ok())
            });
            if meta.len() != expected.size_bytes
                || (expected.modified_unix_ns.is_some() && modified != expected.modified_unix_ns)
            {
                return Err(self.error(
                    ErrorCode::StalePlan,
                    format!("Target file {name} changed since planning; refusing deletion"),
                ));
            }
        }
        Ok(Seen::new(PathBuf::new(), &meta))
    }

    /// Check a single entry just before removal.
    fn check_unchanged(&self) -> Result<Seen, SyncError> {
        let seen = self.check_entry()?;
        if seen.is_dir {
            let name = self.key.relative_path.as_path().display();
            // Never recursively delete a non-empty directory — a protected or newly
            // added descendant must never be removed!
            let mut entries = fs::read_dir(&self.path)
                .map_err(|err| self.error(ErrorCode::PermissionDenied, err.to_string()))?;
            if entries.next().is_some() {
                return Err(self.error(
                    ErrorCode::SafetyCheckFailed,
                    format!(
                        "Directory {name} is not empty (may contain protected or new files); refusing removal"
                    ),
                ));
            }
        }
        Ok(seen)
    }
}

struct Remover<'a> {
    copy_backend: &'a dyn CopyBackend,
    trash: &'a dyn TrashAdapter,
    options: &'a RemoveOptions,
    cancel: &'a CancellationToken,
    on_event: &'a dyn Fn(ActionEvent),
    report: &'a mut RemoveReport,
}

impl Remover<'_> {
    fn delete_all(&mut self, targets: &[Target]) {
        for batch in targets.chunks(REMOVE_BATCH) {
            let mut batch: Vec<_> = batch.iter().collect();
            // A pause ends a batch early. Checking again after it also covers
            // anything edited in the meantime.
            while let Some(first) = batch.first() {
                if self.cancel.is_paused() {
                    (self.on_event)(ActionEvent::Next {
                        key: first.entry.key,
                        side: first.entry.side,
                    });
                }
                if self.cancel.check().is_err() {
                    self.report.cancelled = true;
                    return;
                }
                batch = self.delete_batch(&batch);
            }
        }
    }

    fn finish_all(&mut self, target: &Target, outcome: ActionOutcome) {
        for entry in &target.inside {
            self.finish(entry, outcome);
        }
        self.finish(target.entry, outcome);
    }

    fn started(&self, entry: &Deletion) {
        (self.on_event)(ActionEvent::Started {
            key: entry.key,
            side: entry.side,
        });
    }

    fn finish(&mut self, entry: &Deletion, outcome: ActionOutcome) {
        (self.on_event)(ActionEvent::Finished {
            key: entry.key,
            side: entry.side,
            outcome,
        });
        entry.done.set(true);
        let key = entry.key.clone();
        match outcome {
            ActionOutcome::Recycled => self.report.trashed.push(key),
            ActionOutcome::PermanentlyDeleted => self.report.permanently_deleted.push(key),
            ActionOutcome::LostInsteadOfRecycled(err) => {
                self.report.permanently_deleted.push(key.clone());
                self.report.failed.push((key, err.clone()));
            }
            ActionOutcome::Failed(err) => self.report.failed.push((key, err.clone())),
            ActionOutcome::Skipped => self.report.skipped.push(key),
            ActionOutcome::Copied { .. } | ActionOutcome::CreatedFolder => {
                unreachable!("not a removal")
            }
        }
    }

    /// Every target shares a pair, side and method. None contains another.
    /// Returns the targets a pause or cancellation left untouched.
    fn delete_batch<'t, 'e>(&mut self, batch: &[&'t Target<'e>]) -> Vec<&'t Target<'e>> {
        let first = batch[0].entry;
        let pair_id = first.key.pair_id;
        if self.report.halted_pairs.contains(&pair_id) {
            for target in batch {
                self.finish_all(target, ActionOutcome::Skipped);
            }
            return Vec::new();
        }

        // 1. Confirm the destination volume and any special permission.
        if let Some(err) = self.blocked(first) {
            self.report.halted_pairs.insert(pair_id);
            self.finish(first, ActionOutcome::Failed(&err));
            for entry in &batch[0].inside {
                self.finish(entry, ActionOutcome::Skipped);
            }
            for target in &batch[1..] {
                self.finish_all(target, ActionOutcome::Skipped);
            }
            return Vec::new();
        }

        // 2. Perform the approved removal method. NEVER silently fall back!
        if first.method == DeletionPolicy::Permanent {
            for (index, target) in batch.iter().enumerate() {
                if self.cancel.is_cancelled() || self.cancel.is_paused() {
                    return batch[index..].to_vec();
                }
                self.delete_permanently(target.entry);
            }
            return Vec::new();
        }

        // Drop single entries that no longer match the plan.
        let mut ready = Vec::with_capacity(batch.len());
        let mut items = Vec::with_capacity(batch.len());
        for &target in batch {
            let item = match &target.whole {
                Some(item) => Ok(item.clone()),
                None => target.entry.check_unchanged().map(|seen| RecycleItem {
                    path: target.entry.path.clone(),
                    seen: vec![seen],
                }),
            };
            match item {
                Ok(item) => {
                    ready.push(target);
                    items.push(item);
                }
                Err(err) => self.finish(target.entry, ActionOutcome::Failed(&err)),
            }
        }
        self.recycle(&ready, &items)
    }

    /// This cannot be undone, so each entry is checked right before it goes.
    fn delete_permanently(&mut self, entry: &Deletion) {
        let seen = match entry.check_unchanged() {
            Ok(seen) => seen,
            Err(err) => return self.finish(entry, ActionOutcome::Failed(&err)),
        };
        self.started(entry);
        let removed = if seen.is_dir {
            fs::remove_dir(&entry.path)
        } else {
            fs::remove_file(&entry.path)
        };
        match removed {
            Ok(()) => self.finish(entry, ActionOutcome::PermanentlyDeleted),
            Err(err) => {
                let code = if err.kind() == io::ErrorKind::PermissionDenied {
                    ErrorCode::PermissionDenied
                } else {
                    ErrorCode::Unexpected
                };
                let err = entry.error(code, err.to_string());
                self.finish(entry, ActionOutcome::Failed(&err));
            }
        }
    }

    fn recycle<'t, 'e>(
        &mut self,
        ready: &[&'t Target<'e>],
        items: &[RecycleItem],
    ) -> Vec<&'t Target<'e>> {
        if ready.is_empty() {
            return Vec::new();
        }
        let mut done = vec![false; ready.len()];
        let (trash, cancel) = (self.trash, self.cancel);
        trash.recycle_batch(items, cancel, &mut |index, step| {
            let target = ready[index];
            let entry = target.entry;
            let outcome = match step {
                RecycleStep::Started => return self.started(entry),
                RecycleStep::Finished(outcome) => outcome,
            };
            if std::mem::replace(&mut done[index], true) {
                return;
            }
            // Anything but a confirmed recycling blocks the rest of the pair.
            match outcome {
                Ok(TrashOutcome::Recycled) => {
                    return self.finish_all(target, ActionOutcome::Recycled);
                }
                Ok(TrashOutcome::UnexpectedPermanentDeletion) => {
                    let err = entry.error(
                        ErrorCode::SafetyCheckFailed,
                        "Windows permanently deleted this item instead of recycling it. Further deletions for this pair stopped.",
                    );
                    self.finish_all(target, ActionOutcome::LostInsteadOfRecycled(&err));
                }
                // One open file is enough to refuse a folder. It is still in
                // place, so its entries go one by one later.
                Err(_) if target.whole.is_some() && entry.path.exists() => return,
                Err(mut err) => {
                    err.location = entry.location();
                    self.finish_all(target, ActionOutcome::Failed(&err));
                }
            }
            self.report.halted_pairs.insert(entry.key.pair_id);
        });
        let untouched = ready
            .iter()
            .zip(done)
            .filter(|(_, done)| !done)
            .map(|(target, _)| *target);
        if self
            .report
            .halted_pairs
            .contains(&ready[0].entry.key.pair_id)
        {
            for target in untouched {
                self.finish_all(target, ActionOutcome::Skipped);
            }
            return Vec::new();
        }
        untouched.collect()
    }

    /// Why nothing in this batch may be removed, if anything.
    fn blocked(&self, first: &Deletion) -> Option<SyncError> {
        let expected_volume = self
            .options
            .expected_volumes
            .get(&first.key.pair_id)
            .filter(|_| first.side == Side::Right);
        match expected_volume.map(|v| (v, self.copy_backend.volume_identity(first.root))) {
            Some((expected, Ok(current))) if current != *expected => Some(first.error(
                ErrorCode::SafetyCheckFailed,
                format!(
                    "Destination volume identity changed for {}; blocking deletions.",
                    first.root.display()
                ),
            )),
            Some((_, Err(mut err))) => {
                err.location = first.location();
                Some(err)
            }
            _ if first.method == DeletionPolicy::Permanent && !self.options.allow_permanent => {
                Some(first.error(
                    ErrorCode::PermissionDenied,
                    format!(
                        "Permanent deletion of {} requires explicit permission",
                        first.key.relative_path.as_path().display()
                    ),
                ))
            }
            _ => None,
        }
    }
}

fn is_reparse_point(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x0400 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

#[cfg(unix)]
fn os_move_to_trash(path: &Path) -> Result<(), SyncError> {
    use std::io::Write;
    let home = std::env::var_os("HOME").ok_or_else(|| {
        SyncError::new(
            ErrorCode::SafetyCheckFailed,
            "Trash directory is unavailable (HOME unset); refusing permanent deletion",
        )
    })?;
    let trash_files = if cfg!(target_os = "macos") {
        Path::new(&home).join(".Trash")
    } else {
        let base = std::env::var_os("XDG_DATA_HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| Path::new(&home).join(".local/share"));
        base.join("Trash/files")
    };
    fs::create_dir_all(&trash_files).map_err(|e| {
        SyncError::new(
            ErrorCode::SafetyCheckFailed,
            format!("Trash directory unavailable: {e}; refusing permanent deletion"),
        )
    })?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("entry");
    let unique = format!("{name}.{}", uuid::Uuid::new_v4().simple());
    let dest = trash_files.join(&unique);
    if !cfg!(target_os = "macos") {
        let info_dir = trash_files.parent().unwrap().join("info");
        fs::create_dir_all(&info_dir)
            .map_err(|e| SyncError::new(ErrorCode::SafetyCheckFailed, e.to_string()))?;
        let info_path = info_dir.join(format!("{unique}.trashinfo"));
        let mut f = fs::File::create(&info_path)
            .map_err(|e| SyncError::new(ErrorCode::SafetyCheckFailed, e.to_string()))?;
        let _ = writeln!(f, "[Trash Info]\nPath={}", path.display());
    }
    fs::rename(path, &dest).map_err(|e| {
        SyncError::new(
            ErrorCode::SafetyCheckFailed,
            format!(
                "Cannot move {} to Trash on this volume ({e}); refusing permanent deletion",
                path.display()
            ),
        )
    })
}
