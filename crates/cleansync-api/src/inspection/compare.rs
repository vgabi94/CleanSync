use std::{
    collections::BTreeSet,
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    MAX_BYTES, Observation, Overrides, absolute, bounded, invalid, page::Page, single_error,
    unavailable,
};
use crate::{
    CancellationToken, CompareOptions, Comparison, ComparisonReport, Difference, Exclusion,
    FilterOptions, Filters, FolderPair, PairId, Performance, Profile, RelativePath, RunRequest,
    SCHEMA_VERSION, Safety, ScanOutcome, SyncError, SyncMode,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CompareFilter {
    /// Any non-identical, non-protected path (source_only, destination_only, changed, ambiguous).
    Differences,
    SourceOnly,
    DestinationOnly,
    Changed,
    Identical,
    Protected,
    Ambiguous,
}

impl CompareFilter {
    fn matches(self, diff: Difference) -> bool {
        use Difference::*;
        match self {
            Self::Differences => matches!(
                diff,
                SourceOnly | DestinationOnly | Changed { .. } | Ambiguous { .. }
            ),
            Self::SourceOnly => matches!(diff, SourceOnly),
            Self::DestinationOnly => matches!(diff, DestinationOnly),
            Self::Changed => matches!(diff, Changed { .. }),
            Self::Identical => matches!(diff, Identical),
            Self::Protected => matches!(diff, Protected),
            Self::Ambiguous => matches!(diff, Ambiguous { .. }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VerifyMethod {
    #[default]
    Blake3,
    ByteByByte,
}

impl From<VerifyMethod> for Comparison {
    fn from(method: VerifyMethod) -> Self {
        match method {
            VerifyMethod::Blake3 => Self::Blake3,
            VerifyMethod::ByteByByte => Self::ByteByByte,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompareInput {
    /// Source folder. Supply left and right together, or profile.
    pub left: Option<PathBuf>,
    /// Destination folder. Supply left and right together, or profile.
    pub right: Option<PathBuf>,
    /// TOML profile file. Relative pairs resolve beside the file.
    pub profile: Option<PathBuf>,
    /// Skip these profile pair IDs before accessing their folders.
    #[serde(default)]
    pub exclude_pairs: BTreeSet<PairId>,
    /// Override comparison method (time_and_size, size_only, blake3, byte_by_byte).
    pub method: Option<Comparison>,
    /// Filter paginated entries to one category. Omit for all entries.
    pub filter: Option<CompareFilter>,
    /// Omit for totals only. Supply 1 to 200 for a page of entries.
    #[schemars(range(min = 1, max = 200))]
    pub limit: Option<u16>,
    /// Resume with next_cursor and the same inputs, including a limit.
    pub cursor: Option<String>,
    #[serde(flatten)]
    pub overrides: Overrides,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifyInput {
    /// Source folder. Supply left and right together, or profile.
    pub left: Option<PathBuf>,
    /// Destination folder. Supply left and right together, or profile.
    pub right: Option<PathBuf>,
    /// TOML profile file. Relative pairs resolve beside the file.
    pub profile: Option<PathBuf>,
    /// Skip these profile pair IDs before accessing their folders.
    #[serde(default)]
    pub exclude_pairs: BTreeSet<PairId>,
    /// Content verification method (blake3 or byte_by_byte). Defaults to blake3.
    #[serde(default)]
    pub method: VerifyMethod,
    /// Omit for totals only. Supply 1 to 200 for a page of mismatched entries.
    #[schemars(range(min = 1, max = 200))]
    pub limit: Option<u16>,
    /// Resume with next_cursor and the same inputs, including a limit.
    pub cursor: Option<String>,
    #[serde(flatten)]
    pub overrides: Overrides,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, JsonSchema)]
pub struct ComparisonCounts {
    pub source_only: usize,
    pub destination_only: usize,
    pub changed: usize,
    pub identical: usize,
    pub protected: usize,
    pub ambiguous: usize,
}

impl ComparisonCounts {
    fn record(&mut self, diff: Difference) {
        match diff {
            Difference::SourceOnly => self.source_only += 1,
            Difference::DestinationOnly => self.destination_only += 1,
            Difference::Changed { .. } => self.changed += 1,
            Difference::Identical => self.identical += 1,
            Difference::Protected => self.protected += 1,
            Difference::Ambiguous { .. } => self.ambiguous += 1,
            Difference::Inaccessible | Difference::Unknown => {}
        }
    }

    pub fn mismatches(self) -> usize {
        self.source_only + self.destination_only + self.changed + self.ambiguous
    }

    fn total(self) -> usize {
        self.mismatches() + self.identical + self.protected
    }
}

#[derive(Serialize, JsonSchema, Hash)]
pub struct CompareRootSummary {
    pub pair_id: Option<PairId>,
    pub destination_exists: bool,
    pub root_exclusion: Option<Exclusion>,
    pub rows: usize,
    pub counts: ComparisonCounts,
}

#[derive(Serialize, JsonSchema)]
pub struct CompareItem {
    pub pair_id: Option<PairId>,
    pub path: RelativePath,
    pub difference: Difference,
    pub left: Observation,
    pub right: Observation,
}

#[derive(Serialize, JsonSchema)]
pub struct CompareResult {
    #[schemars(extend("const" = SCHEMA_VERSION))]
    pub schema_version: u8,
    pub method: Comparison,
    pub respect_gitignore: bool,
    pub bytes_read: u64,
    pub counts: ComparisonCounts,
    pub roots: Vec<CompareRootSummary>,
    pub total_rows: usize,
    pub matching_rows: usize,
    pub entries: Vec<CompareItem>,
    pub next_cursor: Option<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct VerifyResult {
    #[schemars(extend("const" = SCHEMA_VERSION))]
    pub schema_version: u8,
    pub verified: bool,
    pub method: VerifyMethod,
    pub respect_gitignore: bool,
    pub bytes_read: u64,
    pub counts: ComparisonCounts,
    pub mismatches: usize,
    pub roots: Vec<CompareRootSummary>,
    pub total_rows: usize,
    pub entries: Vec<CompareItem>,
    pub next_cursor: Option<String>,
}

struct Target {
    report: ComparisonReport,
    source_key: Vec<PathBuf>,
    has_profile: bool,
    respect_gitignore: bool,
}

struct CompareSpec {
    left: Option<PathBuf>,
    right: Option<PathBuf>,
    profile: Option<PathBuf>,
    exclude_pairs: BTreeSet<PairId>,
    method: Option<Comparison>,
    overrides: Overrides,
}

fn run_comparison(
    data_dir: Option<&Path>,
    spec: CompareSpec,
    mut options: FilterOptions,
    cancel: &CancellationToken,
) -> Result<Target, SyncError> {
    if let Some(dir) = data_dir {
        options.data_dir = Some(dir.to_owned());
    }
    match (spec.left, spec.right, spec.profile) {
        (Some(left), Some(right), None) if spec.exclude_pairs.is_empty() => {
            let left = absolute(&left)?;
            let right = absolute(&right)?;
            let base = left.parent().unwrap_or(&left).to_path_buf();
            let mut profile = Profile {
                name: "compare".into(),
                folders: vec![FolderPair::new(left.clone(), right.clone())],
                mode: SyncMode::Update,
                comparison: spec.method.unwrap_or_default(),
                filters: Filters::default(),
                safety: Safety::default(),
                performance: Performance::default(),
            };
            spec.overrides
                .apply_for_pairs(&profile.folders, &mut options, &mut profile.filters)
                .map_err(single_error)?;
            profile.validate().map_err(single_error)?;
            let respect = profile.filters.respects_gitignore(&options);
            let request = RunRequest {
                profile,
                excluded_pairs: BTreeSet::new(),
            };
            let scan = request
                .scan(&base, &options, cancel, |_| {})
                .map_err(single_error)?;
            let report = scan
                .compare(CompareOptions::default(), cancel, |_| {})
                .map_err(single_error)?;
            report.scan().require_complete().map_err(single_error)?;
            Ok(Target {
                report,
                source_key: vec![left, right],
                has_profile: false,
                respect_gitignore: respect,
            })
        }
        (None, None, Some(file)) => {
            let file = match data_dir {
                Some(dir) => crate::ProfileStore::resolve_arg(dir, &file)?.0,
                None => absolute(&file)?,
            };
            let base = file
                .parent()
                .ok_or_else(|| invalid("Expected a profile file"))?;
            if !fs::metadata(&file).map_err(unavailable)?.is_file() {
                return Err(invalid("Expected a regular TOML profile file"));
            }
            let mut profile = Profile::from_toml(&fs::read_to_string(&file).map_err(unavailable)?)?;
            if let Some(method) = spec.method {
                profile.comparison = method;
            }
            spec.overrides
                .apply_for_pairs(&profile.folders, &mut options, &mut profile.filters)?;
            let respect = profile.filters.respects_gitignore(&options);
            let request = RunRequest {
                profile,
                excluded_pairs: spec.exclude_pairs,
            };
            let scan = request.scan(base, &options, cancel, |_| {})?;
            let report = scan.compare(CompareOptions::default(), cancel, |_| {})?;
            report.scan().require_complete()?;
            Ok(Target {
                report,
                source_key: vec![file],
                has_profile: true,
                respect_gitignore: respect,
            })
        }
        (Some(_), Some(_), None) => Err(invalid("Pair exclusions require a profile")),
        _ => Err(invalid(
            "Supply either source and destination folders or a TOML profile",
        )),
    }
}

fn outcome_fingerprint(value: &ScanOutcome, hash: &mut DefaultHasher) {
    std::mem::discriminant(value).hash(hash);
    match value {
        ScanOutcome::Present { state } => (
            state.kind,
            state.size_bytes,
            state.modified_unix_ns,
            state.blake3.as_deref(),
        )
            .hash(hash),
        ScanOutcome::Excluded { exclusion } => exclusion.hash(hash),
        _ => {}
    }
}

fn summarize(target: &Target) -> (ComparisonCounts, Vec<CompareRootSummary>) {
    let mut totals = ComparisonCounts::default();
    let mut roots = Vec::with_capacity(target.report.pairs().len());
    for (pair, diffs) in target.report.pairs() {
        let mut counts = ComparisonCounts::default();
        for &diff in diffs {
            counts.record(diff);
            totals.record(diff);
        }
        roots.push(CompareRootSummary {
            pair_id: target.has_profile.then_some(pair.pair_id),
            destination_exists: pair.destination_exists,
            root_exclusion: pair.root_exclusion.clone(),
            rows: pair.entries.len(),
            counts,
        });
    }
    (totals, roots)
}

struct Paginated {
    matching_rows: usize,
    entries: Vec<CompareItem>,
    next_cursor: Option<String>,
}

fn paginate_comparison(
    domain: &'static str,
    target: &Target,
    roots: &[CompareRootSummary],
    filter: Option<CompareFilter>,
    page: Page,
    envelope_bytes: usize,
    cancel: &CancellationToken,
) -> Result<Paginated, SyncError> {
    let matching_rows: usize = target
        .report
        .pairs()
        .flat_map(|(_, diffs)| diffs.iter().copied())
        .filter(|&diff| filter.is_none_or(|f| f.matches(diff)))
        .count();
    cancel.check()?;
    if page.limit == 0 {
        return Ok(Paginated {
            matching_rows,
            entries: Vec::new(),
            next_cursor: None,
        });
    }
    let mut hash = DefaultHasher::new();
    domain.hash(&mut hash);
    target.source_key.hash(&mut hash);
    target.report.scan().profile().comparison.hash(&mut hash);
    target.respect_gitignore.hash(&mut hash);
    filter.hash(&mut hash);
    roots.hash(&mut hash);
    if target.has_profile {
        for pair in &target.report.scan().profile().folders {
            pair.left.hash(&mut hash);
            pair.right.hash(&mut hash);
        }
    }
    let mut space = MAX_BYTES.saturating_sub(envelope_bytes + 64);
    let mut entries = Vec::new();
    let mut matched = 0usize;
    for (root, (pair, diffs)) in roots.iter().zip(target.report.pairs()) {
        for (row, &diff) in pair.entries.iter().zip(diffs) {
            cancel.check()?;
            // Fingerprint every observed entry so any visible change invalidates cursors.
            row.key.relative_path.hash(&mut hash);
            diff.hash(&mut hash);
            outcome_fingerprint(&row.left, &mut hash);
            outcome_fingerprint(&row.right, &mut hash);
            if !filter.is_none_or(|f| f.matches(diff)) {
                continue;
            }
            let current = matched;
            matched += 1;
            if current != page.offset + entries.len() || entries.len() == page.limit {
                continue;
            }
            let item = CompareItem {
                pair_id: root.pair_id,
                path: row.key.relative_path.clone(),
                difference: diff,
                left: Observation::from_outcome(&row.left)?,
                right: Observation::from_outcome(&row.right)?,
            };
            let bytes = serde_json::to_vec(&item)
                .map_err(|e| invalid(e.to_string()))?
                .len()
                + 1;
            if bytes <= space {
                space -= bytes;
                entries.push(item);
            } else if entries.is_empty() {
                return Err(invalid(
                    "A single comparison entry exceeds the response budget",
                ));
            }
        }
    }
    let stamp = hash.finish();
    if page
        .stamp
        .is_some_and(|expected| stamp != expected || page.offset >= matched)
    {
        return Err(invalid(format!(
            "{domain} cursor is stale. Restart without a cursor."
        )));
    }
    let end = page.offset + entries.len();
    let next_cursor = (end < matched).then(|| format!("{stamp:016x}-{end}"));
    Ok(Paginated {
        matching_rows,
        entries,
        next_cursor,
    })
}

impl CompareInput {
    pub fn execute(
        self,
        options: FilterOptions,
        cancel: &CancellationToken,
    ) -> Result<CompareResult, SyncError> {
        self.execute_in(None, options, cancel)
    }

    pub fn execute_in(
        self,
        data_dir: Option<&Path>,
        options: FilterOptions,
        cancel: &CancellationToken,
    ) -> Result<CompareResult, SyncError> {
        cancel.check()?;
        let page = Page::new(self.limit, self.cursor)?;
        let target = run_comparison(
            data_dir,
            CompareSpec {
                left: self.left,
                right: self.right,
                profile: self.profile,
                exclude_pairs: self.exclude_pairs,
                method: self.method,
                overrides: self.overrides,
            },
            options,
            cancel,
        )?;
        let (counts, roots) = summarize(&target);
        let mut result = CompareResult {
            schema_version: SCHEMA_VERSION,
            method: target.report.scan().profile().comparison,
            respect_gitignore: target.respect_gitignore,
            bytes_read: target.report.progress().bytes_read,
            counts,
            total_rows: counts.total(),
            matching_rows: 0,
            roots,
            entries: Vec::new(),
            next_cursor: None,
        };
        let envelope_bytes = serde_json::to_vec(&result)
            .map_err(|e| invalid(e.to_string()))?
            .len();
        let paginated = paginate_comparison(
            "Comparison",
            &target,
            &result.roots,
            self.filter,
            page,
            envelope_bytes,
            cancel,
        )?;
        result.matching_rows = paginated.matching_rows;
        result.entries = paginated.entries;
        result.next_cursor = paginated.next_cursor;
        bounded(result)
    }
}

impl VerifyInput {
    pub fn execute(
        self,
        options: FilterOptions,
        cancel: &CancellationToken,
    ) -> Result<VerifyResult, SyncError> {
        self.execute_in(None, options, cancel)
    }

    pub fn execute_in(
        self,
        data_dir: Option<&Path>,
        options: FilterOptions,
        cancel: &CancellationToken,
    ) -> Result<VerifyResult, SyncError> {
        cancel.check()?;
        let page = Page::new(self.limit, self.cursor)?;
        let method = self.method;
        let target = run_comparison(
            data_dir,
            CompareSpec {
                left: self.left,
                right: self.right,
                profile: self.profile,
                exclude_pairs: self.exclude_pairs,
                method: Some(method.into()),
                overrides: self.overrides,
            },
            options,
            cancel,
        )?;
        let (counts, roots) = summarize(&target);
        let mismatches = counts.mismatches();
        let verified = mismatches == 0
            && roots
                .iter()
                .all(|r| r.destination_exists || r.root_exclusion.is_some());
        let mut result = VerifyResult {
            schema_version: SCHEMA_VERSION,
            verified,
            method,
            respect_gitignore: target.respect_gitignore,
            bytes_read: target.report.progress().bytes_read,
            counts,
            mismatches,
            total_rows: counts.total(),
            roots,
            entries: Vec::new(),
            next_cursor: None,
        };
        let envelope_bytes = serde_json::to_vec(&result)
            .map_err(|e| invalid(e.to_string()))?
            .len();
        let paginated = paginate_comparison(
            "Verification",
            &target,
            &result.roots,
            Some(CompareFilter::Differences),
            page,
            envelope_bytes,
            cancel,
        )?;
        result.entries = paginated.entries;
        result.next_cursor = paginated.next_cursor;
        bounded(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn compare_byte_budget_splits_pages_without_dropping_long_paths() {
        let dir = tempfile::tempdir().unwrap();
        let left = dir.path().join("left");
        let right = dir.path().join("right");
        fs::create_dir_all(&left).unwrap();
        fs::create_dir_all(&right).unwrap();
        for i in 0..200 {
            fs::write(left.join(format!("item-{i:03}.txt")), b"a").unwrap();
        }
        // Construct a long exclusion rule so every item carries ~850 bytes without
        // exceeding host path length limits.
        let rule = format!("item-{}.txt", "*".repeat(700));
        let get = |cursor| {
            CompareInput {
                left: Some(left.clone()),
                right: Some(right.clone()),
                profile: None,
                exclude_pairs: BTreeSet::new(),
                method: Some(Comparison::TimeAndSize),
                filter: Some(CompareFilter::Protected),
                limit: Some(200),
                cursor,
                overrides: Overrides {
                    exclude: vec![rule.clone()],
                    ..Default::default()
                },
            }
            .execute(FilterOptions::default(), &CancellationToken::default())
            .unwrap()
        };
        let mut seen = Vec::new();
        let mut cursor = None;
        let mut pages = 0;
        loop {
            let page = get(cursor);
            assert!(serde_json::to_vec(&page).unwrap().len() <= MAX_BYTES);
            seen.extend(page.entries.into_iter().map(|e| e.path));
            pages += 1;
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        assert!(
            pages >= 2,
            "expected byte budget to split into multiple pages"
        );
        assert_eq!(seen.len(), 200);
        assert!(seen.windows(2).all(|w| w[0] < w[1]));
    }
}
