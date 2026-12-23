//! Read-only projection of comparison results. Never creates an executable plan.
use crate::{
    egui,
    sample::{Tab, Totals},
};
use cleansync_api::{
    Action, CancellationToken, ComparisonReport, ConflictReason, CustomAction, CustomRules,
    DeletionPolicy, Difference, EntryKey, EntryKind, PairBaseline, PairId, Plan, PlanOptions,
    ScanEntry, ScanOutcome, Side, SyncError, SyncMode, classify_two_way,
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    thread::{self, JoinHandle},
    time::Duration,
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Kind {
    Folder,
    Create,
    Update,
    Delete,
    Same,
    Keep,
    Conflict,
    Ignored,
}

impl Kind {
    pub fn changes(self) -> bool {
        matches!(self, Self::Create | Self::Update | Self::Delete)
    }
}

pub fn directory(outcome: &ScanOutcome) -> bool {
    matches!(outcome, ScanOutcome::Present { state } if state.kind == EntryKind::Directory)
}

pub fn size(outcome: &ScanOutcome) -> Option<u64> {
    match outcome {
        ScanOutcome::Present { state } if state.kind == EntryKind::File => Some(state.size_bytes),
        _ => None,
    }
}

pub fn bytes(n: u64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let mut value = n as f64;
    for unit in ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"] {
        value /= 1024.;
        if value < 1024. {
            return format!("{value:.1} {unit}");
        }
    }
    unreachable!()
}

pub fn problem(diff: Difference) -> &'static str {
    match diff {
        Difference::Ambiguous {
            reason: ConflictReason::NameCollision,
        } => "Names collide by case or Unicode spelling",
        Difference::Ambiguous {
            reason: ConflictReason::TypeMismatch,
        } => "File and folder share a name",
        Difference::Ambiguous {
            reason: ConflictReason::MissingTimestamp,
        } => "Modification time unavailable",
        Difference::Inaccessible => "Path could not be read",
        Difference::Unknown => "File state is uncertain",
        Difference::Changed { newer: None } => "Different files without a newer copy",
        _ => "Direction needs review",
    }
}

fn classify_node(
    row: &ScanEntry,
    diff: Difference,
    mode: SyncMode,
    policy: DeletionPolicy,
    rules: CustomRules,
    baseline: Option<&cleansync_api::BaselineEntry>,
) -> (Kind, Option<Side>) {
    use Difference::*;
    match diff {
        Protected => return (Kind::Ignored, None),
        Identical => return (Kind::Same, None),
        _ => {}
    }
    let action = match mode {
        SyncMode::TwoWay => classify_two_way(row, diff, baseline, policy),
        SyncMode::Custom => {
            let map = |ca: CustomAction, is_create: bool| match ca {
                CustomAction::CopyToRight => {
                    if is_create {
                        Action::Create {
                            target: Side::Right,
                        }
                    } else {
                        Action::Update {
                            target: Side::Right,
                        }
                    }
                }
                CustomAction::CopyToLeft => {
                    if is_create {
                        Action::Create { target: Side::Left }
                    } else {
                        Action::Update { target: Side::Left }
                    }
                }
                CustomAction::DeleteRight => Action::Delete {
                    target: Side::Right,
                    method: policy,
                },
                CustomAction::DeleteLeft => Action::Delete {
                    target: Side::Left,
                    method: policy,
                },
                CustomAction::Skip => Action::Skip,
                CustomAction::Conflict => Action::Conflict,
            };
            match diff {
                SourceOnly => map(rules.source_only, true),
                DestinationOnly => map(rules.destination_only, true),
                Changed {
                    newer: Some(Side::Left),
                } => map(rules.left_newer, false),
                Changed {
                    newer: Some(Side::Right),
                } => map(rules.right_newer, false),
                Changed { newer: None } => map(rules.equal_time_different, false),
                _ => Action::Conflict,
            }
        }
        SyncMode::Update | SyncMode::Mirror => match diff {
            SourceOnly => Action::Create {
                target: Side::Right,
            },
            DestinationOnly if mode == SyncMode::Mirror => Action::Delete {
                target: Side::Right,
                method: policy,
            },
            DestinationOnly => Action::Skip,
            Changed { newer } if mode == SyncMode::Mirror || newer == Some(Side::Left) => {
                Action::Update {
                    target: Side::Right,
                }
            }
            Changed {
                newer: Some(Side::Right),
            } => Action::Skip,
            _ => Action::Conflict,
        },
    };
    match action {
        Action::Create { target } => (Kind::Create, Some(target)),
        Action::Update { target } => (Kind::Update, Some(target)),
        Action::Delete { target, .. } => (Kind::Delete, Some(target)),
        Action::Unchanged => (Kind::Same, None),
        Action::Skip => (Kind::Keep, None),
        Action::Conflict => (Kind::Conflict, None),
    }
}

#[derive(Clone, Copy)]
pub struct Node {
    pub kind: Kind,
    pub target: Option<Side>,
    pub diff: Difference,
    pub parent: usize,
    pub branch: bool,
}

pub struct Review {
    pub report: ComparisonReport,
    pub nodes: Vec<Vec<Node>>,
    pub ignored_dirs: HashSet<(usize, usize)>,
    pub totals: Totals,
    pub per_pair: Vec<Totals>,
    pub numbers: Vec<usize>,
    errors: Option<String>,
}

impl Review {
    fn new(
        report: ComparisonReport,
        numbers: Vec<usize>,
        baselines: &HashMap<PairId, PairBaseline>,
        token: &CancellationToken,
    ) -> Result<Self, SyncError> {
        let profile = report.scan().profile();
        let mode = profile.mode;
        let policy = profile.safety.deletion_policy;
        let rules = profile.custom_rules.unwrap_or_default();
        let mut totals = Totals::default();
        let mut per_pair = Vec::new();
        let mut nodes = Vec::new();
        let mut ignored_dirs = HashSet::new();
        for (pair_idx, (pair, differences)) in report.pairs().enumerate() {
            let folder_pair = &profile.folders[pair_idx];
            let mut list: Vec<Node> = Vec::with_capacity(pair.entries.len());
            let mut dirs = HashMap::new();
            let pair_base = baselines.get(&pair.pair_id);
            for (j, (row, &diff)) in pair.entries.iter().zip(differences).enumerate() {
                token.check()?;
                let path = row.key.relative_path.as_path();
                let parent = dirs
                    .get(path.parent().unwrap())
                    .copied()
                    .unwrap_or(pair.entries.len());
                if parent < list.len() {
                    list[parent].branch = true;
                }
                if directory(&row.left) || directory(&row.right) {
                    dirs.insert(path, j);
                }
                let base_entry = pair_base.and_then(|b| b.entries.get(&row.key.relative_path));
                let (kind, target) = classify_node(row, diff, mode, policy, rules, base_entry);
                if kind == Kind::Ignored {
                    let excluded_dir = [&row.left, &row.right]
                        .into_iter()
                        .zip([&folder_pair.left, &folder_pair.right])
                        .any(|(outcome, root)| match outcome {
                            ScanOutcome::Excluded { exclusion } => {
                                let by_meta = std::fs::symlink_metadata(root.join(path))
                                    .is_ok_and(|m| m.is_dir());
                                let by_pattern = matches!(
                                    exclusion,
                                    cleansync_api::Exclusion::Rule { pattern, .. }
                                        if pattern.ends_with('/')
                                );
                                by_meta || by_pattern
                            }
                            _ => false,
                        });
                    if excluded_dir {
                        ignored_dirs.insert((pair_idx, j));
                    }
                }
                list.push(Node {
                    parent,
                    kind,
                    target,
                    diff,
                    branch: false,
                });
            }
            let mut counts = Totals::default();
            if pair.root_exclusion.is_some() {
                counts.ignored += 1;
                totals.ignored += 1;
            }
            for (node, row) in list.iter_mut().zip(&pair.entries) {
                token.check()?;
                // Count an empty, one-sided directory as a change. Other
                // directory rows are structural, including protected parents.
                if (directory(&row.left) || directory(&row.right))
                    && (node.branch || node.kind == Kind::Same)
                    && !matches!(
                        node.diff,
                        Difference::Ambiguous { .. }
                            | Difference::Inaccessible
                            | Difference::Unknown
                    )
                {
                    node.kind = Kind::Folder;
                }
                for t in [&mut counts, &mut totals] {
                    match node.kind {
                        Kind::Create => t.new += 1,
                        Kind::Update => t.updates += 1,
                        Kind::Delete => t.deletes += 1,
                        Kind::Same | Kind::Keep => t.same += 1,
                        Kind::Conflict => t.conflicts += 1,
                        Kind::Ignored => t.ignored += 1,
                        Kind::Folder => continue,
                    }
                    if node.kind != Kind::Ignored {
                        t.observed += 1;
                    }
                    if matches!(node.kind, Kind::Create | Kind::Update) {
                        let src = match node.target {
                            Some(Side::Left) => &row.right,
                            _ => &row.left,
                        };
                        t.bytes = t.bytes.saturating_add(size(src).unwrap_or_default());
                    }
                }
            }
            nodes.push(list);
            per_pair.push(counts);
        }
        let mut errors = report.scan().pairs().iter().flat_map(|p| &p.errors);
        let mut messages: Vec<_> = errors
            .by_ref()
            .take(10)
            .map(|e| e.message.clone())
            .collect();
        let remaining = errors.count();
        if remaining > 0 {
            messages.push(format!("And {remaining} more errors."));
        }
        let errors = (!messages.is_empty()).then(|| {
            format!(
                "Some paths could not be compared. Synchronization is blocked.\n\n{}",
                messages.join("\n")
            )
        });
        Ok(Self {
            report,
            nodes,
            ignored_dirs,
            totals,
            per_pair,
            numbers,
            errors,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Index {
    Group(usize, usize),
    Entry(usize, usize),
    Root(usize),
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Name,
    SourceSize,
    Action,
    DestinationSize,
}

#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct FoldState {
    pub default_folded: bool,
    pub exceptions: HashSet<(usize, usize)>,
}

impl FoldState {
    pub fn is_folded(&self, key: (usize, usize)) -> bool {
        self.default_folded ^ self.exceptions.contains(&key)
    }

    pub fn toggle(&mut self, key: (usize, usize)) {
        if !self.exceptions.remove(&key) {
            self.exceptions.insert(key);
        }
    }

    pub fn expand_all(&mut self) {
        self.default_folded = false;
        self.exceptions.clear();
    }

    pub fn collapse_all(&mut self) {
        self.default_folded = true;
        self.exceptions.clear();
    }
}

#[derive(Clone, Default)]
pub struct Query {
    pub search: String,
    pub filter: Option<Kind>,
    pub sort: Sort,
    pub descending: bool,
    pub folds: FoldState,
}

type Pages = [Vec<Index>; 4];

struct BuiltPages {
    pages: Pages,
    has_branches: [bool; 2],
}

impl Query {
    fn build(&self, data: &Review, token: &CancellationToken) -> Result<BuiltPages, SyncError> {
        let mut pages = Pages::default();
        let mut has_branches = [false; 2];
        let search = self.search.trim().to_lowercase();
        let pairs = data.report.scan().pairs();
        for (i, pair) in pairs.iter().enumerate() {
            token.check()?;
            let start = pages.each_ref().map(Vec::len);
            let counts = data.per_pair[i];
            if pairs.len() > 1 {
                for (tab, _) in crate::sample::TABS {
                    pages[tab as usize].push(Index::Group(i, counts.count(tab)));
                }
            }
            if pair.root_exclusion.is_some() {
                let root = &data.report.scan().profile().folders[i];
                if search.is_empty()
                    || [&root.left, &root.right]
                        .iter()
                        .any(|p| p.to_string_lossy().to_lowercase().contains(&search))
                {
                    pages[Tab::Ignored as usize].push(Index::Root(i));
                }
            }
            let entries = &pair.entries;
            let nodes = &data.nodes[i];
            let n = nodes.len();
            let mut children = vec![Vec::new(); n + 1];
            let mut masks = vec![0u8; n + 1];
            const CHANGE: u8 = 1;
            const ALL: u8 = 2;
            for (j, node) in nodes.iter().enumerate().rev() {
                token.check()?;
                let path = entries[j].key.relative_path.as_path();
                if search.is_empty() || path.to_string_lossy().to_lowercase().contains(&search) {
                    if node.kind == Kind::Ignored {
                        pages[Tab::Ignored as usize].push(Index::Entry(i, j));
                    } else {
                        if node.kind == Kind::Conflict {
                            pages[Tab::Conflicts as usize].push(Index::Entry(i, j));
                        }
                        if !(node.kind == Kind::Folder && node.branch)
                            && self.filter.is_none_or(|k| k == node.kind)
                        {
                            masks[j] |= ALL;
                            if node.kind.changes() {
                                masks[j] |= CHANGE;
                            }
                        }
                    }
                }
                if masks[j] != 0 {
                    masks[node.parent] |= masks[j];
                    children[node.parent].push(j);
                }
            }
            let compare = |&a: &usize, &b: &usize| {
                let size_key = |j: usize| match self.sort {
                    Sort::SourceSize => size(&entries[j].left),
                    Sort::DestinationSize => size(&entries[j].right),
                    _ => None,
                };
                let order = match self.sort {
                    Sort::Action => nodes[a].kind.cmp(&nodes[b].kind),
                    _ => size_key(a).cmp(&size_key(b)),
                }
                .then(a.cmp(&b));
                if self.descending {
                    order.reverse()
                } else {
                    order
                }
            };
            let mut stack = vec![n];
            while let Some(j) = stack.pop() {
                token.check()?;
                if j != n {
                    let is_branch = nodes[j].kind == Kind::Folder && nodes[j].branch;
                    for (tab, mask) in [(Tab::Changes, CHANGE), (Tab::All, ALL)] {
                        if masks[j] & mask != 0 {
                            pages[tab as usize].push(Index::Entry(i, j));
                            if is_branch {
                                has_branches[tab as usize] = true;
                            }
                        }
                    }
                    if self.folds.is_folded((i, j)) {
                        continue;
                    }
                }
                let siblings = &mut children[j];
                siblings.sort_unstable_by(|a, b| {
                    let folder = |j: usize| nodes[j].kind == Kind::Folder;
                    folder(*a).cmp(&folder(*b)).then_with(|| compare(b, a))
                });
                stack.append(siblings);
            }
            for tab in [Tab::Conflicts, Tab::Ignored] {
                let k = tab as usize;
                if !self.descending {
                    pages[k][start[k] + usize::from(pairs.len() > 1)..].reverse();
                }
            }
            if pairs.len() > 1 {
                for (page, before) in pages.iter_mut().zip(start) {
                    if page.len() == before + 1 {
                        page.pop();
                    }
                }
            }
        }
        Ok(BuiltPages {
            pages,
            has_branches,
        })
    }
}

struct Rebuild {
    token: CancellationToken,
    worker: JoinHandle<Result<BuiltPages, SyncError>>,
}

impl Drop for ScanView {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.token.cancel();
        }
    }
}

pub struct ScanView {
    pub data: Arc<Review>,
    pub query: Query,
    pub skipped: HashSet<(usize, usize)>,
    pub resolutions: HashMap<(usize, usize), Action>,
    baselines: HashMap<PairId, PairBaseline>,
    pages: Pages,
    has_branches: [bool; 2],
    generation: u64,
    dirty: bool,
    task: Option<Rebuild>,
}

impl ScanView {
    pub fn new(
        report: ComparisonReport,
        numbers: Vec<usize>,
        baselines: HashMap<PairId, PairBaseline>,
        token: &CancellationToken,
    ) -> Result<Self, SyncError> {
        let data = Arc::new(Review::new(report, numbers, &baselines, token)?);
        let query = Query::default();
        let built = query.build(&data, token)?;
        Ok(Self {
            data,
            query,
            skipped: HashSet::new(),
            resolutions: HashMap::new(),
            baselines,
            pages: built.pages,
            has_branches: built.has_branches,
            generation: 0,
            task: None,
            dirty: false,
        })
    }

    pub fn has_folders(&self, tab: Tab) -> bool {
        match tab {
            Tab::Changes => self.has_branches[0],
            Tab::All => self.has_branches[1],
            Tab::Conflicts | Tab::Ignored => false,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn expand_all(&mut self) {
        self.query.folds.expand_all();
        self.refresh();
    }

    pub fn collapse_all(&mut self) {
        self.query.folds.collapse_all();
        self.refresh();
    }

    pub fn toggle_folder(&mut self, pair_idx: usize, entry_idx: usize) {
        self.query.folds.toggle((pair_idx, entry_idx));
        self.refresh();
    }

    pub fn effective_totals(&self) -> Totals {
        if self.skipped.is_empty() && self.resolutions.is_empty() {
            return self.data.totals;
        }
        let mut t = self.data.totals;
        for &(i, j) in &self.skipped {
            let node = self.data.nodes[i][j];
            let row = &self.data.report.scan().pairs()[i].entries[j];
            let src = match node.target {
                Some(Side::Left) => &row.right,
                _ => &row.left,
            };
            match node.kind {
                Kind::Create => {
                    t.new = t.new.saturating_sub(1);
                    t.bytes = t.bytes.saturating_sub(size(src).unwrap_or_default());
                }
                Kind::Update => {
                    t.updates = t.updates.saturating_sub(1);
                    t.bytes = t.bytes.saturating_sub(size(src).unwrap_or_default());
                }
                Kind::Delete => t.deletes = t.deletes.saturating_sub(1),
                _ => {}
            }
        }
        for (&(i, j), &action) in &self.resolutions {
            let node = self.data.nodes[i][j];
            let row = &self.data.report.scan().pairs()[i].entries[j];
            if node.kind == Kind::Conflict {
                t.conflicts = t.conflicts.saturating_sub(1);
                match action {
                    Action::Create { target } => {
                        t.new += 1;
                        let src = match target {
                            Side::Right => &row.left,
                            Side::Left => &row.right,
                        };
                        t.bytes = t.bytes.saturating_add(size(src).unwrap_or_default());
                    }
                    Action::Update { target } => {
                        t.updates += 1;
                        let src = match target {
                            Side::Right => &row.left,
                            Side::Left => &row.right,
                        };
                        t.bytes = t.bytes.saturating_add(size(src).unwrap_or_default());
                    }
                    Action::Delete { .. } => t.deletes += 1,
                    _ => {}
                }
            }
        }
        t
    }

    pub fn can_plan(&self) -> bool {
        self.data.report.scan().require_complete().is_ok()
            && self.effective_totals().count(Tab::Changes) > 0
    }

    pub fn build_plan(&self, options: PlanOptions) -> Result<Plan, SyncError> {
        let base = self
            .data
            .report
            .plan_with_baselines(options, &self.baselines)?;
        if self.skipped.is_empty() && self.resolutions.is_empty() {
            return Ok(base);
        }
        let mut overrides: Vec<(EntryKey, Action)> = self
            .skipped
            .iter()
            .map(|&(i, j)| {
                (
                    self.data.report.scan().pairs()[i].entries[j].key.clone(),
                    Action::Skip,
                )
            })
            .collect();
        for (&(i, j), &action) in &self.resolutions {
            let key = self.data.report.scan().pairs()[i].entries[j].key.clone();
            overrides.push((key, action));
        }
        base.with_overrides(&overrides, options)
    }

    pub fn rows(&self, tab: Tab) -> &[Index] {
        &self.pages[tab as usize]
    }
    pub fn errors(&self) -> Option<&str> {
        self.data.errors.as_deref()
    }

    pub fn refresh(&mut self) {
        if let Some(task) = &self.task {
            task.token.cancel();
        }
        self.dirty = true;
    }

    pub fn busy(&self) -> bool {
        self.dirty || self.task.is_some()
    }

    // Coalesce rapid search edits. At most one background indexer runs for a
    // view, and an obsolete result can never replace a newer query.
    pub fn poll(&mut self, ctx: &egui::Context) -> Result<(), String> {
        if self.task.as_ref().is_some_and(|t| t.worker.is_finished()) {
            let result = self
                .task
                .take()
                .unwrap()
                .worker
                .join()
                .map_err(|_| "Result worker stopped")?;
            if !self.dirty {
                let built = result.map_err(|e| e.to_string())?;
                self.pages = built.pages;
                self.has_branches = built.has_branches;
                self.generation = self.generation.wrapping_add(1);
            }
        }
        if self.dirty && self.task.is_none() {
            self.dirty = false;
            let data = self.data.clone();
            let query = self.query.clone();
            let token = CancellationToken::default();
            let cancel = token.clone();
            let worker = thread::Builder::new()
                .name("review-index".into())
                .spawn(move || query.build(&data, &cancel))
                .map_err(|e| e.to_string())?;
            self.task = Some(Rebuild { token, worker });
        }
        if self.busy() {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        Ok(())
    }
}
