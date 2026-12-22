//! Read-only projection of comparison results. Never creates an executable plan.
use crate::{
    egui,
    sample::{Tab, Totals},
};
use cleansync_api::{
    Action, CancellationToken, ComparisonReport, ConflictReason, Difference, EntryKey, EntryKind,
    Plan, PlanOptions, ScanOutcome, Side, SyncError, SyncMode,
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

fn classify(diff: Difference, mode: SyncMode) -> Kind {
    use Difference::*;
    match diff {
        Protected => Kind::Ignored,
        Identical => Kind::Same,
        _ if matches!(mode, SyncMode::TwoWay | SyncMode::Custom) => Kind::Conflict,
        SourceOnly => Kind::Create,
        DestinationOnly if mode == SyncMode::Mirror => Kind::Delete,
        DestinationOnly => Kind::Keep,
        Changed { newer } if mode == SyncMode::Mirror || newer == Some(Side::Left) => Kind::Update,
        Changed {
            newer: Some(Side::Right),
        } => Kind::Keep,
        _ => Kind::Conflict,
    }
}

#[derive(Clone, Copy)]
pub struct Node {
    pub kind: Kind,
    pub diff: Difference,
    pub parent: usize,
    pub branch: bool,
}

pub struct Review {
    pub report: ComparisonReport,
    pub nodes: Vec<Vec<Node>>,
    pub totals: Totals,
    pub per_pair: Vec<Totals>,
    pub numbers: Vec<usize>,
    errors: Option<String>,
}

impl Review {
    fn new(
        report: ComparisonReport,
        numbers: Vec<usize>,
        token: &CancellationToken,
    ) -> Result<Self, SyncError> {
        let mode = report.scan().profile().mode;
        let mut totals = Totals::default();
        let mut per_pair = Vec::new();
        let mut nodes = Vec::new();
        for (pair, differences) in report.pairs() {
            let mut list: Vec<Node> = Vec::with_capacity(pair.entries.len());
            let mut dirs = HashMap::new();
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
                list.push(Node {
                    parent,
                    kind: classify(diff, mode),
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
                        t.bytes = t.bytes.saturating_add(size(&row.left).unwrap_or_default());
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

#[derive(Clone, Default)]
pub struct Query {
    pub search: String,
    pub filter: Option<Kind>,
    pub sort: Sort,
    pub descending: bool,
    pub folded: HashSet<(usize, usize)>,
}

type Pages = [Vec<Index>; 4];

impl Query {
    fn build(&self, data: &Review, token: &CancellationToken) -> Result<Pages, SyncError> {
        let mut pages = Pages::default();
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
                    for (tab, mask) in [(Tab::Changes, CHANGE), (Tab::All, ALL)] {
                        if masks[j] & mask != 0 {
                            pages[tab as usize].push(Index::Entry(i, j));
                        }
                    }
                    if self.folded.contains(&(i, j)) {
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
        Ok(pages)
    }
}

struct Rebuild {
    token: CancellationToken,
    worker: JoinHandle<Result<Pages, SyncError>>,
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
    pages: Pages,
    dirty: bool,
    task: Option<Rebuild>,
}

impl ScanView {
    pub fn new(
        report: ComparisonReport,
        numbers: Vec<usize>,
        token: &CancellationToken,
    ) -> Result<Self, SyncError> {
        let data = Arc::new(Review::new(report, numbers, token)?);
        let query = Query::default();
        let pages = query.build(&data, token)?;
        Ok(Self {
            data,
            query,
            skipped: HashSet::new(),
            pages,
            task: None,
            dirty: false,
        })
    }

    pub fn effective_totals(&self) -> Totals {
        if self.skipped.is_empty() {
            return self.data.totals;
        }
        let mut t = self.data.totals;
        for &(i, j) in &self.skipped {
            let node = self.data.nodes[i][j];
            let row = &self.data.report.scan().pairs()[i].entries[j];
            match node.kind {
                Kind::Create => {
                    t.new = t.new.saturating_sub(1);
                    t.bytes = t.bytes.saturating_sub(size(&row.left).unwrap_or_default());
                }
                Kind::Update => {
                    t.updates = t.updates.saturating_sub(1);
                    t.bytes = t.bytes.saturating_sub(size(&row.left).unwrap_or_default());
                }
                Kind::Delete => t.deletes = t.deletes.saturating_sub(1),
                _ => {}
            }
        }
        t
    }

    pub fn can_plan(&self) -> bool {
        let mode = self.data.report.scan().profile().mode;
        matches!(mode, SyncMode::Update | SyncMode::Mirror)
            && self.data.report.scan().require_complete().is_ok()
            && self.effective_totals().count(Tab::Changes) > 0
    }

    pub fn build_plan(&self, options: PlanOptions) -> Result<Plan, SyncError> {
        let base = self.data.report.plan(options)?;
        if self.skipped.is_empty() {
            return Ok(base);
        }
        let overrides: Vec<(EntryKey, Action)> = self
            .skipped
            .iter()
            .map(|&(i, j)| {
                (
                    self.data.report.scan().pairs()[i].entries[j].key.clone(),
                    Action::Skip,
                )
            })
            .collect();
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
                self.pages = result.map_err(|e| e.to_string())?;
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
