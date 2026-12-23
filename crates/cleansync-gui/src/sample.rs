//! Editable session state and comparison counts.
use crate::review::ScanView;
use cleansync_api::{CustomRules, Filters, FolderPair, PairId, SyncMode};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Outcome {
    Success,
    Warning,
    Error,
    Cancelled,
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

#[cfg(test)]
pub const MILLION: usize = 1_000_000;

#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct Totals {
    pub new: usize,
    pub updates: usize,
    pub deletes: usize,
    pub bytes: u64,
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
            Tab::All => self.observed,
            Tab::Conflicts => self.conflicts,
            Tab::Ignored => self.ignored,
        }
    }
}

pub struct Preview {
    pub pairs: Vec<Pair>,
    pub mode: SyncMode,
    pub custom_rules: CustomRules,
    pub safety: cleansync_api::Safety,
    pub ready: bool,
    #[cfg(test)]
    pub large: bool,
    pub comparison: cleansync_api::Comparison,
    pub tab: Tab,

    pub filters: Filters,
    /// Temporary one-run file bypasses; never persisted into saved profiles.
    pub temp_bypasses: Vec<cleansync_api::FileBypass>,
    pub scan: Option<ScanView>,
}

impl Preview {
    pub fn empty(respect: bool) -> Self {
        Self {
            pairs: vec![Pair::default()],
            mode: SyncMode::Update,
            custom_rules: CustomRules::default(),
            safety: cleansync_api::Safety::default(),
            ready: false,
            #[cfg(test)]
            large: false,
            comparison: Default::default(),
            tab: Tab::Changes,

            filters: Filters {
                respect_gitignore: Some(respect),
                ..Default::default()
            },
            temp_bypasses: Vec::new(),
            scan: None,
        }
    }

    pub fn invalidate(&mut self) {
        self.ready = false;
        #[cfg(test)]
        {
            self.large = false;
        }
        self.scan = None;
    }

    pub fn reset_exclusions(&mut self) {
        for pair in &mut self.pairs {
            pair.excluded = false;
        }
    }

    pub fn clear_temp_bypasses(&mut self) {
        self.temp_bypasses.clear();
    }

    pub fn from_profile(profile: &cleansync_api::Profile, default_respect: bool) -> Self {
        let mut filters = profile.filters.clone();
        if filters.respect_gitignore.is_none() {
            filters.respect_gitignore = Some(default_respect);
        }
        Self {
            pairs: profile
                .folders
                .iter()
                .map(|p| Pair {
                    id: p.id,
                    source: p.left.display().to_string(),
                    destination: p.right.display().to_string(),
                    excluded: false,
                })
                .collect(),
            mode: profile.mode,
            custom_rules: profile.custom_rules.unwrap_or_default(),
            safety: profile.safety.clone(),
            ready: false,
            #[cfg(test)]
            large: false,
            comparison: profile.comparison,
            tab: Tab::Changes,
            filters,
            temp_bypasses: Vec::new(),
            scan: None,
        }
    }

    pub fn to_profile(&self, name: String) -> cleansync_api::Profile {
        cleansync_api::Profile {
            name,
            folders: self
                .pairs
                .iter()
                .map(|p| FolderPair {
                    id: p.id,
                    left: p.source.clone().into(),
                    right: p.destination.clone().into(),
                })
                .collect(),
            mode: self.mode,
            comparison: self.comparison,
            filters: self.filters.clone(),
            safety: self.safety.clone(),
            performance: Default::default(),
            custom_rules: (self.mode == SyncMode::Custom).then_some(self.custom_rules),
        }
    }

    #[cfg(test)]
    pub fn fixture() -> Self {
        let mut p = Self::empty(true);
        p.pairs = ["Projects", "Docs"]
            .map(|name| Pair {
                source: name.into(),
                destination: format!("Backup/{name}"),
                excluded: name == "Docs",
                ..Default::default()
            })
            .into();

        p.mode = SyncMode::Mirror;
        p.filters
            .set_extra_exclusions("*.tmp\nThumbs.db\ndesktop.ini")
            .unwrap();
        p
    }
}

impl Preview {
    pub fn included(&self) -> usize {
        self.pairs.iter().filter(|p| !p.excluded).count()
    }
    pub fn totals(&self) -> Totals {
        #[cfg(test)]
        if self.large {
            return Totals {
                new: MILLION,
                observed: MILLION,
                ..Default::default()
            };
        }
        self.scan
            .as_ref()
            .map_or_else(Totals::default, |view| view.effective_totals())
    }
    pub fn row_count(&self) -> usize {
        #[cfg(test)]
        if self.large {
            return self.totals().count(self.tab);
        }
        self.scan
            .as_ref()
            .map_or(0, |view| view.rows(self.tab).len())
    }
}
