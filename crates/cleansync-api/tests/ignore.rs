use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use cleansync_api::{
    DirectoryFilter, EntryKind, ErrorCode, Exclusion, FilterDecision, FilterOptions, Filters,
    FolderPair, PortableState, Profile, RelativePath, SyncMode,
};
use tempfile::TempDir;

struct Tree {
    temp: TempDir,
    pair: FolderPair,
}

impl Tree {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let pair = FolderPair::new(temp.path().join("source"), temp.path().join("target"));
        fs::create_dir(&pair.left).unwrap();
        fs::create_dir(&pair.right).unwrap();
        fs::write(temp.path().join("sentinel"), b"outside").unwrap();
        Self { temp, pair }
    }
    fn git(&self) -> Command {
        let mut git = Command::new("git");
        git.current_dir(&self.pair.left)
            .env_remove("GIT_DIR")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .env("GIT_CONFIG_COUNT", "0")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.temp.path().join("empty.config"))
            .args(["-c", "core.autocrlf=false"])
            .arg("-c")
            .arg(format!(
                "core.ignoreCase={}",
                cfg!(any(windows, target_os = "macos"))
            ))
            .arg("-c")
            .arg(format!(
                "core.excludesFile={}",
                self.temp.path().join("empty.ignore").display()
            ));
        git
    }
    fn init(&self) {
        let out = self.git().args(["init", "-q"]).output().unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    fn matcher(&self, mode: SyncMode, filters: &Filters) -> DirectoryFilter {
        DirectoryFilter::new(&self.pair, mode, filters, &FilterOptions::default()).unwrap()
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        assert_eq!(
            fs::read(self.temp.path().join("sentinel")).unwrap(),
            b"outside"
        );
    }
}

fn file(base: &Path, path: &str, text: &str) {
    let path = base.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn relative(path: &str) -> RelativePath {
    RelativePath::try_from(path.to_owned()).unwrap()
}

fn reason(filter: &DirectoryFilter, path: &str) -> Option<Exclusion> {
    filter.exclusion(&relative(path), EntryKind::File).unwrap()
}

fn rule(source: impl Into<PathBuf>, line: usize, pattern: &str) -> Option<Exclusion> {
    Some(Exclusion::Rule {
        source: source.into(),
        line: line.try_into().unwrap(),
        pattern: pattern.into(),
    })
}

#[test]
fn decisions_and_origins_match_git_even_for_tracked_paths() -> io::Result<()> {
    let tree = Tree::new();
    tree.init();
    let base = &tree.pair.left;
    file(base, "tracked.tmp", "tracked before the rules");
    let add = tree.git().args(["add", "--", "tracked.tmp"]).output()?;
    assert!(add.status.success(), "{add:?}");
    file(
        base,
        ".gitignore",
        concat!(
            "# comment\n\n*.tmp\n!keep.tmp\n/root.txt\nbuild/\n!build/keep.txt\n",
            "src/**/cache?.[ch]\nassets/**\n!assets/open/\n!assets/open/file.txt\n",
            "\\#literal\n\\!literal\n*.tmp\n!keep.tmp\nliteral{a,b}\n*.log\n",
        ),
    );
    file(
        base,
        "src/.gitignore",
        "!*.tmp\nlocal/\n!keep.log\n/private.txt\n",
    );
    file(base, "src/deep/.gitignore", "again.tmp\n");
    file(base, "build/.gitignore", "!*\n");
    let paths = [
        ".gitignore",
        "root.txt",
        "src/root.txt",
        "tracked.tmp",
        "other.TMP",
        "keep.tmp",
        "src/draft.tmp",
        "src/deep/again.tmp",
        "src/local/data.txt",
        "src/keep.log",
        "src/private.txt",
        "src/deep/private.txt",
        "build/keep.txt",
        "a/build/a",
        "build/other",
        "sub/build",
        "src/cache1.h",
        "src/a/b/cache2.c",
        "src/cache10.c",
        "assets/open/file.txt",
        "assets/other/file.txt",
        "assets/u.txt",
        "#literal",
        "!literal",
        "literala",
        "literal{a,b}",
        "中文/notes.log",
        "plain.txt",
    ];
    let matcher = tree.matcher(SyncMode::Mirror, &Filters::default());
    // NUL framing avoids platform-specific path quoting. --no-index applies
    // patterns to tracked files as well. A verbose '!' record means included.
    let mut child = tree
        .git()
        .args([
            "check-ignore",
            "--no-index",
            "--verbose",
            "--non-matching",
            "-z",
            "--stdin",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{}\0", paths.join("\0")).as_bytes())?;
    let result = child.wait_with_output()?;
    assert!(result.status.success(), "{result:?}");
    let text = String::from_utf8(result.stdout).unwrap();
    let fields: Vec<_> = text.split_terminator('\0').collect();
    assert_eq!(fields.len(), paths.len() * 4);
    for (record, path) in fields.as_chunks::<4>().0.iter().zip(paths) {
        assert_eq!(record[3], path);
        let expected = if record[0].is_empty() || record[2].starts_with('!') {
            None
        } else {
            rule(base.join(record[0]), record[1].parse().unwrap(), record[2])
        };
        assert_eq!(reason(&matcher, path), expected, "{path}");
    }
    assert_eq!(
        reason(&matcher, "tracked.tmp"),
        rule(base.join(".gitignore"), 14, "*.tmp")
    );
    Ok(())
}

#[test]
fn nested_rule_switch_preserves_rules_at_the_selected_root() {
    let tree = Tree::new();
    file(&tree.pair.left, ".gitignore", "*.log\n");
    file(&tree.pair.left, "src/.gitignore", "!open.log\n*.tmp\n");
    let nested = tree.matcher(SyncMode::Mirror, &Filters::default());
    assert_eq!(reason(&nested, "src/open.log"), None);
    assert!(reason(&nested, "src/file.tmp").is_some());
    let mut profile =
        Profile::from_toml(include_str!("../../../fixtures/two-pair-profile.toml")).unwrap();
    profile.filters = Filters {
        read_nested_rules: false,
        ..Default::default()
    };
    let loaded = Profile::from_toml(&profile.to_toml().unwrap()).unwrap();
    let root_only = tree.matcher(SyncMode::Mirror, &loaded.filters);
    assert_eq!(
        reason(&root_only, "src/open.log"),
        rule(tree.pair.left.join(".gitignore"), 1, "*.log")
    );
    assert_eq!(reason(&root_only, "src/file.tmp"), None);
}

#[test]
fn nested_selection_inherits_only_to_nearest_repository() {
    let tree = Tree::new();
    tree.init();
    let root = &tree.pair.left;
    file(tree.temp.path(), ".gitignore", "outside\n");
    file(
        root,
        ".gitignore",
        "/sub/chosen/secret\n*.log\n/sub/blocked/\n",
    );
    file(root, "sub/.gitignore", "!keep.log\n*.tmp\n");
    file(root, "sub/chosen/.gitignore", "!open.tmp\n");
    let mut pair = tree.pair.clone();
    pair.left = root.join("sub/chosen");
    let load = |pair: &FolderPair, inherit_parent_rules| {
        DirectoryFilter::new(
            pair,
            SyncMode::Update,
            &Filters {
                inherit_parent_rules,
                ..Default::default()
            },
            &Default::default(),
        )
        .unwrap()
    };
    let matcher = load(&pair, true);
    assert_eq!(reason(&matcher, "outside"), None);
    assert_eq!(
        reason(&matcher, "secret"),
        rule(root.join(".gitignore"), 1, "/sub/chosen/secret")
    );
    assert_eq!(reason(&matcher, "keep.log"), None);
    assert_eq!(
        reason(&matcher, "x.tmp"),
        rule(root.join("sub/.gitignore"), 2, "*.tmp")
    );
    assert_eq!(reason(&matcher, "open.tmp"), None);
    assert_eq!(reason(&load(&pair, false), "secret"), None);
    file(root, "sub/sibling/.gitignore", "unrelated\n");
    pair.left = root.join("sub/sibling/../chosen");
    let via_parent = load(&pair, true);
    assert!(reason(&via_parent, "secret").is_some());
    assert_eq!(reason(&via_parent, "unrelated"), None);
    file(root, "sub/blocked/.gitignore", "!important.txt\n");
    pair.left = root.join("sub/blocked");
    let blocked = load(&pair, true);
    assert_eq!(
        blocked.root_exclusion(),
        rule(root.join(".gitignore"), 3, "/sub/blocked/").as_ref()
    );
    assert_eq!(
        reason(&blocked, "important.txt").as_ref(),
        blocked.root_exclusion()
    );
}

#[test]
fn plain_folders_protect_destination_only_entries_and_two_way_uses_either_side() {
    let tree = Tree::new();
    let left = &tree.pair.left;
    let right = &tree.pair.right;
    file(left, ".gitignore", "node_modules/\n*.tmp\n!right.tmp\n");
    file(left, "src/.gitignore", "/old.bin\n");
    file(right, ".gitignore", "right.tmp\n!left.tmp\n");
    file(right, "src/old.bin", "destination only");
    file(right, "node_modules/keep", "destination only");
    file(right, "src/.gitignore", "!old.bin\nright-only\n");
    for mode in [
        SyncMode::Mirror,
        SyncMode::Update,
        SyncMode::TwoWay,
        SyncMode::Custom,
    ] {
        let filter = tree.matcher(mode, &Filters::default());
        let both = matches!(mode, SyncMode::TwoWay | SyncMode::Custom);
        assert_eq!(
            reason(&filter, "node_modules/keep"),
            rule(left.join(".gitignore"), 1, "node_modules/")
        );
        assert_eq!(
            reason(&filter, "src/old.bin"),
            rule(left.join("src/.gitignore"), 1, "/old.bin")
        );
        assert_eq!(
            reason(&filter, "left.tmp"),
            rule(left.join(".gitignore"), 2, "*.tmp")
        );
        assert_eq!(reason(&filter, "right.tmp").is_some(), both);
        assert_eq!(reason(&filter, "src/right-only").is_some(), both);
        assert_eq!(reason(&filter, ".gitignore"), None);
        assert_eq!(reason(&filter, "node_modules"), None);
    }
    assert_eq!(
        fs::read(right.join("node_modules/keep")).unwrap(),
        b"destination only"
    );
}

#[test]
fn repository_and_global_excludes_are_opt_in_and_have_lower_precedence() {
    let tree = Tree::new();
    let repo = &tree.pair.left;
    let global = tree.temp.path().join("global.ignore");
    let info = repo.join(".git/info/exclude");
    fs::write(&global, "*.global\n*.shared\n!keep.local\n").unwrap();
    file(
        repo,
        ".git/info/exclude",
        "*.local\n!keep.shared\n!keep.global\n",
    );
    file(repo, ".gitignore", "!public.local\nkeep.shared\n");
    let load = |use_global_gitignore, use_git_info_exclude| {
        DirectoryFilter::new(
            &tree.pair,
            SyncMode::Mirror,
            &Filters {
                use_global_gitignore,
                use_git_info_exclude,
                ..Default::default()
            },
            &FilterOptions {
                global_excludes_file: Some(global.clone()),
                ..Default::default()
            },
        )
        .unwrap()
    };
    let default = load(false, false);
    assert_eq!(reason(&default, "private.global"), None);
    assert_eq!(reason(&default, "private.local"), None);
    assert_eq!(
        reason(&load(true, false), "keep.global"),
        rule(&global, 1, "*.global")
    );
    assert_eq!(reason(&load(false, true), "private.global"), None);
    let all = load(true, true);
    assert_eq!(reason(&all, "keep.global"), None);
    assert_eq!(reason(&all, "keep.local"), rule(&info, 1, "*.local"));
    assert_eq!(reason(&all, "public.local"), None);
    assert_eq!(
        reason(&all, "keep.shared"),
        rule(repo.join(".gitignore"), 2, "keep.shared")
    );
}

#[test]
fn worktree_uses_the_shared_info_file() {
    let tree = Tree::new();
    file(
        &tree.pair.left,
        ".git",
        "gitdir: ../metadata/worktrees/branch\n",
    );
    file(
        tree.temp.path(),
        "metadata/worktrees/branch/commondir",
        "../..\n",
    );
    file(tree.temp.path(), "metadata/info/exclude", "/private\n");
    let filter = tree.matcher(
        SyncMode::Update,
        &Filters {
            use_git_info_exclude: true,
            ..Default::default()
        },
    );
    let Some(Exclusion::Rule { source, .. }) = reason(&filter, "private") else {
        panic!("missing worktree rule")
    };
    assert_eq!(
        source.canonicalize().unwrap(),
        tree.temp
            .path()
            .join("metadata/info/exclude")
            .canonicalize()
            .unwrap()
    );
}

#[test]
fn settings_profile_and_run_overrides_are_independent_of_git_metadata() {
    let tree = Tree::new();
    file(&tree.pair.left, ".gitignore", "*.tmp\n.gitignore\n");
    let data = tree.temp.path().join("data");
    let (state, _) = PortableState::open(data.clone()).unwrap();
    assert!(state.settings.respect_gitignore);
    fs::write(
        data.join("settings.toml"),
        "schema_version = 1\nrespect_gitignore = false\n",
    )
    .unwrap();
    let (state, _) = PortableState::open(data).unwrap();
    let load = |filters: &Filters, run| {
        DirectoryFilter::new(
            &tree.pair,
            SyncMode::Update,
            filters,
            &state.settings.filter_options(run),
        )
        .unwrap()
    };
    let mut profile =
        Profile::from_toml(include_str!("../../../fixtures/two-pair-profile.toml")).unwrap();
    assert_eq!(
        reason(&load(&profile.filters, None), ".gitignore"),
        rule(tree.pair.left.join(".gitignore"), 2, ".gitignore")
    );
    profile.filters = Filters::default();
    let inherited = Profile::from_toml(&profile.to_toml().unwrap()).unwrap();
    assert_eq!(inherited.filters.respect_gitignore, None);
    assert_eq!(reason(&load(&inherited.filters, None), "x.tmp"), None);
    profile.filters.respect_gitignore = Some(true);
    let saved = profile.to_toml().unwrap();
    let enabled = load(&profile.filters, None);
    assert_eq!(
        reason(&enabled, ".gitignore"),
        rule(tree.pair.left.join(".gitignore"), 2, ".gitignore")
    );
    let disabled = load(&profile.filters, Some(false));
    assert_eq!(reason(&disabled, "x.tmp"), None);
    assert_eq!(reason(&disabled, ".gitignore"), None);
    assert_eq!(
        reason(&disabled, "nested/.git/config"),
        Some(Exclusion::GitMetadata)
    );
    assert_eq!(reason(&disabled, ".git"), Some(Exclusion::GitMetadata));
    assert_eq!(profile.to_toml().unwrap(), saved);
    profile.filters.respect_gitignore = Some(false);
    profile.filters.exclude_git_directory = false;
    assert!(reason(&load(&profile.filters, Some(true)), "x.tmp").is_some());
    assert_eq!(reason(&load(&profile.filters, None), ".git/config"), None);
}

#[test]
fn metadata_roots_stay_protected_when_git_matching_is_off() {
    let tree = Tree::new();
    let filters = Filters {
        respect_gitignore: Some(false),
        ..Default::default()
    };
    for source in [true, false] {
        let mut pair = tree.pair.clone();
        let root = if source {
            &mut pair.left
        } else {
            &mut pair.right
        };
        root.push(".git/objects");
        let filter =
            DirectoryFilter::new(&pair, SyncMode::Mirror, &filters, &FilterOptions::default())
                .unwrap();
        assert_eq!(filter.root_exclusion(), Some(&Exclusion::GitMetadata));
        assert_eq!(reason(&filter, "any/file"), Some(Exclusion::GitMetadata));
    }
}

#[test]
fn extra_patterns_preserve_spaces_report_lines_and_cannot_unprotect_git_paths() {
    let tree = Tree::new();
    file(&tree.pair.left, ".gitignore", "secret.txt\n!custom.tmp\n");
    let mut profile =
        Profile::from_toml(include_str!("../../../fixtures/two-pair-profile.toml")).unwrap();
    let filters = &mut profile.filters;
    filters.set_extra_exclusions("*.tmp\r\n\r\n!keep.tmp\r\n# comment\r\n lead.txt\r\ntrailing\\ \r\n!secret.txt\r\n*.bak\r\n*.bak").unwrap();
    assert_eq!(filters.exclude[1], "");
    assert_eq!(filters.exclude[4], " lead.txt");
    let previous = filters.clone();
    let err = filters.set_extra_exclusions("one\n\n[broken").unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidArguments);
    assert!(err.message.contains("filters.exclude line 3"), "{err}");
    assert_eq!(filters, &previous);
    let loaded = Profile::from_toml(&profile.to_toml().unwrap()).unwrap();
    assert_eq!(loaded.filters, previous);
    let json = serde_json::to_string(&loaded.filters).unwrap();
    assert_eq!(serde_json::from_str::<Filters>(&json).unwrap(), previous);
    let filter = tree.matcher(SyncMode::Update, &loaded.filters);
    assert_eq!(
        reason(&filter, "custom.tmp"),
        rule("filters.exclude", 1, "*.tmp")
    );
    assert_eq!(reason(&filter, "keep.tmp"), None);
    assert_eq!(
        reason(&filter, " lead.txt"),
        rule("filters.exclude", 5, " lead.txt")
    );
    assert_eq!(
        reason(&filter, "trailing "),
        rule("filters.exclude", 6, r"trailing\ ")
    );
    assert_eq!(
        reason(&filter, "nested/a.bak"),
        rule("filters.exclude", 9, "*.bak")
    );
    assert_eq!(
        reason(&filter, "secret.txt"),
        rule(tree.pair.left.join(".gitignore"), 1, "secret.txt")
    );
}

#[test]
fn include_lists_keep_ancestors_open_and_exclusions_win() {
    let tree = Tree::new();
    file(&tree.pair.left, ".gitignore", "secret.txt\n");
    let filter = tree.matcher(
        SyncMode::Mirror,
        &Filters {
            include: vec!["**/*.txt".into(), "docs/".into(), "!draft.txt".into()],
            exclude: vec![
                "blocked/".into(),
                "!blocked/keep.txt".into(),
                "skip.txt".into(),
            ],
            ..Default::default()
        },
    );
    assert_eq!(reason(&filter, "src/nested/readme.txt"), None);
    assert_eq!(reason(&filter, "docs/main.rs"), None);
    assert_eq!(
        reason(&filter, "docs/draft.txt"),
        rule("filters.include", 3, "!draft.txt")
    );
    assert_eq!(reason(&filter, "main.rs"), Some(Exclusion::NotIncluded));
    assert_eq!(
        reason(&filter, "secret.txt"),
        rule(tree.pair.left.join(".gitignore"), 1, "secret.txt")
    );
    assert_eq!(
        reason(&filter, "skip.txt"),
        rule("filters.exclude", 3, "skip.txt")
    );
    assert_eq!(
        reason(&filter, "blocked/keep.txt"),
        rule("filters.exclude", 1, "blocked/")
    );
}

#[test]
fn traversal_prunes_ignored_directories_and_never_uses_partial_rules() {
    let tree = Tree::new();
    file(&tree.pair.left, ".gitignore", "\u{feff}ignored/\r\n");
    file(&tree.pair.left, "ignored/.gitignore", "[z-a]");
    file(&tree.pair.left, "visible/.gitignore", "*.tmp\n[z-a]");
    file(&tree.pair.left, "src/.gitignore", "*.rs\n");
    let filter = tree.matcher(SyncMode::Update, &Filters::default());
    assert!(matches!(
        filter.entry(&relative("ignored"), EntryKind::Directory),
        Ok(FilterDecision::Exclude(_))
    ));
    assert_eq!(
        reason(&filter, "ignored/deep/file"),
        rule(tree.pair.left.join(".gitignore"), 1, "ignored/")
    );
    let error = filter
        .entry(&relative("visible"), EntryKind::Directory)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::SafetyCheckFailed);
    assert!(error.message.contains(".gitignore line 2"), "{error}");
    let FilterDecision::Descend(src) = filter
        .entry(&relative("src"), EntryKind::Directory)
        .unwrap()
    else {
        panic!("expected src scope")
    };
    file(&tree.pair.left, "src/.gitignore", "*.md\n");
    assert!(matches!(
        src.entry(&relative("src/main.rs"), EntryKind::File),
        Ok(FilterDecision::Exclude(_))
    ));
    assert!(matches!(
        src.entry(&relative("src/readme.md"), EntryKind::File),
        Ok(FilterDecision::Include)
    ));
    assert!(
        src.entry(&relative("other/main.rs"), EntryKind::File)
            .is_err()
    );
    assert_eq!(reason(&filter, "main.rs"), None);
    fs::write(tree.pair.left.join(".gitignore"), [0xff]).unwrap();
    assert!(
        DirectoryFilter::new(
            &tree.pair,
            SyncMode::Update,
            &Filters::default(),
            &FilterOptions::default()
        )
        .is_err()
    );
    let off = tree.matcher(
        SyncMode::Mirror,
        &Filters {
            respect_gitignore: Some(false),
            exclude: vec!["*.tmp".into()],
            ..Default::default()
        },
    );
    assert_eq!(
        reason(&off, "visible/test.tmp"),
        rule("filters.exclude", 1, "*.tmp")
    );
}
