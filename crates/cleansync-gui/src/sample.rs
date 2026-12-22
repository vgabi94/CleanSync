//! Editable workspace and the synthetic review fixture used by layout tests.
use crate::scan::ScanView;
use cleansync_api::{Filters, FolderPair, PairId, SyncMode};
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Debug)]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "History fixtures until persisted run reports are available"
    )
)]
pub enum Outcome {
    Success,
    Warning,
    Error,
    Never,
}

pub struct Profile {
    #[cfg(test)]
    pub name: &'static str,
    pub age: &'static str,
    pub overdue: bool,
    pub log: Outcome,
}

#[cfg(test)]
pub const PROFILES: [Profile; 8] = {
    use Outcome::*;
    [
        Profile {
            name: "Project backup",
            age: "12 min",
            overdue: false,
            log: Success,
        },
        Profile {
            name: "Documents",
            age: "2 days",
            overdue: false,
            log: Warning,
        },
        Profile {
            name: "Photos",
            age: "4 days",
            overdue: false,
            log: Error,
        },
        Profile {
            name: "Work",
            age: "7 days",
            overdue: false,
            log: Success,
        },
        Profile {
            name: "Archive",
            age: "9 days",
            overdue: true,
            log: Success,
        },
        Profile {
            name: "Music",
            age: "14 days",
            overdue: true,
            log: Warning,
        },
        Profile {
            name: "Video",
            age: "21 days",
            overdue: true,
            log: Error,
        },
        Profile {
            name: "Local export",
            age: "Never",
            overdue: false,
            log: Never,
        },
    ]
};

#[derive(Clone, PartialEq, Eq)]
pub struct Pair {
    pub id: PairId,
    pub source: String,
    pub destination: String,
    pub excluded: bool,
}

impl Default for Pair {
    fn default() -> Self {
        Self {
            id: FolderPair::new("", "").id,
            source: String::new(),
            destination: String::new(),
            excluded: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug)]
pub enum Tab {
    #[default]
    Changes,
    All,
    Conflicts,
    Ignored,
}
pub const TABS: [(Tab, &str); 4] = [
    (Tab::Changes, "Changes"),
    (Tab::All, "All files"),
    (Tab::Conflicts, "Conflicts"),
    (Tab::Ignored, "Ignored"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Folder,
    Create,
    Update,
    Delete,
    Same,
    Conflict,
}
pub struct Entry<'a> {
    pub path: &'a str,
    pub kind: Kind,
    pub left: Option<u32>,
    pub right: Option<u32>,
}
impl<'a> Entry<'a> {
    pub fn new(path: &'a str, kind: Kind, left: Option<u32>, right: Option<u32>) -> Self {
        Self {
            path,
            kind,
            left,
            right,
        }
    }
}

pub const IGNORED: [(&str, &str, &str); 6] = [
    ("frontend/dist/", "dist/", "frontend/.gitignore:8"),
    ("node_modules/", "node_modules/", ".gitignore:3"),
    ("target/", "/target/", ".gitignore:5"),
    (".env", ".env", ".gitignore:12"),
    ("build.tmp", "*.tmp", "Extra exclusions:1"),
    ("desktop.ini", "desktop.ini", "Extra exclusions:3"),
];

pub const MILLION: usize = 1_000_000;

#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct Totals {
    pub new: usize,
    pub updates: usize,
    pub deletes: usize,
    pub kb: usize,
    pub observed: usize,
    pub same: usize,
    pub conflicts: usize,
    pub ignored: usize,
}
impl Totals {
    pub fn count(self, tab: Tab) -> usize {
        let changes = self.new + self.updates + self.deletes;
        match tab {
            Tab::Changes => changes,
            Tab::All => changes + self.same + self.conflicts + self.observed,
            Tab::Conflicts => self.conflicts,
            Tab::Ignored => self.ignored,
        }
    }
}

pub struct Preview {
    pub pairs: Vec<Pair>,
    pub mode: SyncMode,
    pub ready: bool,
    pub large: bool,
    pub tab: Tab,
    pub folded: HashSet<(usize, &'static str)>,
    pub filters: Filters,
    pub scan: Option<ScanView>,
}

impl Preview {
    pub fn empty(respect: bool) -> Self {
        Self {
            pairs: vec![Pair::default()],
            mode: SyncMode::Update,
            ready: false,
            large: false,
            tab: Tab::Changes,
            folded: HashSet::new(),
            filters: Filters {
                respect_gitignore: Some(respect),
                ..Default::default()
            },
            scan: None,
        }
    }

    pub fn invalidate(&mut self) {
        self.ready = false;
        self.large = false;
        self.folded.clear();
        self.scan = None;
    }

    pub fn reset_exclusions(&mut self) {
        for pair in &mut self.pairs {
            pair.excluded = false;
        }
    }

    #[cfg(test)]
    pub fn fixture() -> Self {
        let mut p = Self::empty(true);
        p.pairs = ["Projects", "Docs"]
            .map(|name| Pair {
                source: format!("D:/{name}"),
                destination: format!("E:/Backup/{name}"),
                excluded: name == "Docs",
                ..Default::default()
            })
            .into();
        p.ready = true;
        p.mode = SyncMode::Mirror;
        p.filters
            .set_extra_exclusions("*.tmp\nThumbs.db\ndesktop.ini")
            .unwrap();
        p
    }
}

pub enum Row {
    Group(usize),
    File(usize, Entry<'static>),
    Ignored(usize, usize),
}

/// Only the small tree is materialized. The stress fixture is a range, even
/// when scrolled to its last page.
#[derive(Default)]
pub struct Rows {
    pub scanned: usize,
    pub items: Vec<Row>,
    pub totals: Totals,
    pub large: bool,
}

impl Rows {
    pub fn len(&self) -> usize {
        if self.large {
            MILLION
        } else {
            self.items.len() + self.scanned
        }
    }
}

impl Preview {
    pub fn included(&self) -> usize {
        self.pairs.iter().filter(|p| !p.excluded).count()
    }
    pub fn rows(&self) -> Rows {
        use Kind::*;
        let included = self.included();
        if !self.ready || included == 0 {
            return Rows::default();
        }
        if let Some(view) = &self.scan {
            return Rows {
                scanned: view.rows(self.tab).len(),
                totals: view.totals,
                ..Default::default()
            };
        }
        if self.large {
            return Rows {
                large: matches!(self.tab, Tab::All | Tab::Changes),
                totals: Totals {
                    new: MILLION,
                    kb: MILLION,
                    ..Default::default()
                },
                ..Default::default()
            };
        }
        let mut rows = Rows::default();
        for (pair, _) in self
            .pairs
            .iter()
            .enumerate()
            .filter(|(_, pair)| !pair.excluded)
        {
            let start = rows.items.len();
            for (i, (_, rule, _)) in IGNORED.iter().enumerate() {
                let enabled = if i < 4 {
                    self.filters.respect_gitignore.unwrap_or(true)
                } else {
                    self.filters.exclude.iter().any(|e| e == rule)
                };
                if enabled {
                    rows.totals.ignored += 1;
                    if self.tab == Tab::Ignored {
                        rows.items.push(Row::Ignored(pair, i));
                    }
                }
            }
            // None on one side of a conflict represents a directory.
            let tree = [
                ("src", Folder, None, None),
                ("src/lib.rs", Same, Some(6), Some(6)),
                ("src/main.rs", Update, Some(12), Some(10)),
                ("src/config.rs", Create, Some(4), None),
                ("src/types.rs", Same, Some(3), Some(3)),
                ("src/scan.rs", Update, Some(11), Some(9)),
                ("src/ui", Folder, None, None),
                ("src/ui/components", Folder, None, None),
                ("src/ui/components/table.rs", Create, Some(8), None),
                ("src/api.rs", Same, Some(17), Some(17)),
                ("tests", Folder, None, None),
                ("tests/ignore.rs", Create, Some(7), None),
                ("README.md", Same, Some(2), Some(2)),
                ("Cargo.toml", Update, Some(3), Some(1)),
                ("legacy", Folder, None, None),
                ("legacy/cache.db", Delete, None, Some(66)),
                ("old-notes.txt", Delete, None, Some(7)),
                ("assets", Conflict, None, Some(6)),
                ("docs", Conflict, Some(9), None),
            ];
            for (path, mut kind, left, right) in tree {
                if self.mode != SyncMode::Mirror {
                    if path == "legacy" && self.tab != Tab::All {
                        continue;
                    }
                    if kind == Delete {
                        kind = Same;
                    }
                }
                let t = &mut rows.totals;
                match kind {
                    Create => t.new += 1,
                    Update => t.updates += 1,
                    Delete => t.deletes += 1,
                    Same => t.same += 1,
                    Conflict => t.conflicts += 1,
                    Folder => {}
                }
                if matches!(kind, Create | Update) {
                    t.kb += left.unwrap() as usize;
                }
                let visible = match self.tab {
                    Tab::Changes => !matches!(kind, Same | Conflict),
                    Tab::All => true,
                    Tab::Conflicts => kind == Conflict,
                    Tab::Ignored => false,
                };
                if visible
                    && !path
                        .match_indices('/')
                        .any(|(i, _)| self.folded.contains(&(pair, &path[..i])))
                {
                    rows.items
                        .push(Row::File(pair, Entry::new(path, kind, left, right)));
                }
            }
            if included > 1 && rows.items.len() > start {
                rows.items.insert(start, Row::Group(pair));
            }
        }
        rows
    }
}
