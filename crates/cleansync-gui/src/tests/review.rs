use super::{
    scanning::{finish, setup},
    *,
};
use crate::review::{Index, Kind, Sort};
use cleansync_api::{Comparison, SyncMode};
use sample::{TABS, Tab};
use std::fs;

fn key(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

fn paths(app: &Desktop, tab: Tab) -> Vec<&str> {
    let v = app.preview.scan.as_ref().unwrap();
    v.rows(tab)
        .iter()
        .filter_map(|index| {
            if let Index::Entry(i, j) = *index {
                Some(
                    v.data.report.scan().pairs()[i].entries[j]
                        .key
                        .relative_path
                        .as_path()
                        .to_str()
                        .unwrap(),
                )
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn comparison_dialog_applies_each_method_and_cancel_keeps_results() {
    let (ctx, mut app, tree) = setup();
    for (root, data) in [("source", "abc"), ("target", "xyz")] {
        fs::create_dir(tree.path().join(root)).unwrap();
        let path = tree.path().join(root).join("file");
        fs::write(&path, data).unwrap();
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1700000000))
            .unwrap();
    }
    app.preview.pairs[0].source = "source".into();
    app.preview.pairs[0].destination = "target".into();
    app.preview.mode = SyncMode::Mirror;
    for (label, method) in [
        ("Size and modification time", Comparison::TimeAndSize),
        ("File size only", Comparison::SizeOnly),
        ("Content hash", Comparison::Blake3),
        ("Byte by byte", Comparison::ByteByByte),
    ] {
        let current = match app.preview.comparison {
            Comparison::TimeAndSize => "Time and size",
            Comparison::SizeOnly => "File size only",
            Comparison::Blake3 => "Content hash",
            Comparison::ByteByByte => "Byte by byte",
        };
        click(&ctx, &mut app, 760., current, 0);
        click(&ctx, &mut app, 760., label, 0);
        click(&ctx, &mut app, 760., "Apply", 0);
        assert!(app.preview.scan.is_none());
        assert_eq!(app.preview.comparison, method);
        click(&ctx, &mut app, 760., "Compare", 0);
        finish(&ctx, &mut app);
        let report = &app.preview.scan.as_ref().unwrap().data.report;
        assert_eq!(report.scan().profile().comparison, method);
        assert_eq!(
            app.preview.totals().updates,
            usize::from(matches!(
                method,
                Comparison::Blake3 | Comparison::ByteByByte
            ))
        );
    }
    click(&ctx, &mut app, 1120., "Byte by byte", 0);
    click(&ctx, &mut app, 1120., "File size only", 0);
    click(&ctx, &mut app, 1120., "Cancel", 0);
    assert_eq!(app.preview.comparison, Comparison::ByteByByte);
    assert_eq!(app.preview.totals().updates, 1);
}

#[test]
fn all_review_tabs_preserve_preview_and_expose_real_details_in_both_layouts() {
    let (ctx, mut app) = desktop();
    let totals = app.preview.totals();
    for width in [1120., 760.] {
        for (tab, name) in TABS {
            click(
                &ctx,
                &mut app,
                width,
                &format!("{name} {}", totals.count(tab)),
                0,
            );
            let output = window(&ctx, &mut app, width, 660., 1., vec![]);
            let nodes = output.platform_output.accesskit_update.unwrap().nodes;
            let labels: Vec<_> = nodes
                .iter()
                .filter_map(|(_, n)| n.label().or(n.value()))
                .collect();
            assert_eq!(app.preview.tab, tab);
            assert_eq!(app.preview.totals(), totals);
            match tab {
                Tab::Changes => {
                    for label in [
                        "Create on destination · src/config.rs",
                        "Update destination · src/main.rs",
                        "Move destination to Trash · legacy/cache.db",
                    ] {
                        assert!(labels.contains(&label), "{label} {labels:?}");
                    }
                }
                Tab::All => assert!(labels.contains(&"No change · src/lib.rs")),
                Tab::Conflicts => {
                    click(&ctx, &mut app, width, "Resolve assets", 0);
                    assert!(
                        matches!(&app.dialog,Some(Dialog::Message(_,m)) if m.contains("Folder") && m.contains("File, 6.0 KiB"))
                    );
                    click(&ctx, &mut app, width, "Done", 0);
                }
                Tab::Ignored => {
                    click(&ctx, &mut app, width, "Explain ignored path build.tmp", 0);
                    assert!(
                        matches!(&app.dialog,Some(Dialog::Ignored(info)) if info.rule=="*.tmp" && info.origin.contains("line 1"))
                    );
                    click(&ctx, &mut app, width, "Close", 0);
                }
            }
        }
    }
}

#[test]
fn sorting_search_and_action_filter_leave_the_comparison_intact() {
    let (ctx, mut app) = desktop();
    let before = app.preview.totals();
    click(&ctx, &mut app, 1120., "Sort by source size", 0);
    indexed(&ctx, &mut app);
    assert_eq!(
        app.preview.scan.as_ref().unwrap().query.sort,
        Sort::SourceSize
    );
    let list = paths(&app, Tab::Changes);
    let pos = |path: &str| list.iter().position(|p| *p == path).unwrap();
    assert!(pos("src/scan.rs") < pos("src/main.rs"));
    click(&ctx, &mut app, 1120., "Sort by source size", 0);
    indexed(&ctx, &mut app);
    let list = paths(&app, Tab::Changes);
    let pos = |path: &str| list.iter().position(|p| *p == path).unwrap();
    assert!(pos("src/scan.rs") > pos("src/main.rs"));
    click(&ctx, &mut app, 1120., "Filter by action", 0);
    click(&ctx, &mut app, 1120., "New", 0);
    indexed(&ctx, &mut app);
    assert_eq!(
        app.preview.scan.as_ref().unwrap().query.filter,
        Some(Kind::Create)
    );
    assert!(!paths(&app, Tab::Changes).contains(&"src/main.rs"));
    click(&ctx, &mut app, 760., "Search paths", 0);
    let _ = window(
        &ctx,
        &mut app,
        760.,
        560.,
        1.,
        vec![Event::Text("TABLE".into())],
    );
    indexed(&ctx, &mut app);
    assert_eq!(
        paths(&app, Tab::Changes),
        [
            "src",
            "src/ui",
            "src/ui/components",
            "src/ui/components/table.rs"
        ]
    );
    let view = app.preview.scan.as_mut().unwrap();
    for search in ["src", "ui", "nothing", "config"] {
        view.query.search = search.into();
        view.refresh();
        view.poll(&ctx).unwrap();
    }
    indexed(&ctx, &mut app);
    assert_eq!(paths(&app, Tab::Changes), ["src", "src/config.rs"]);
    assert_eq!(before, app.preview.totals());
}

#[test]
fn deep_trees_share_keyboard_expansion_across_columns_and_tabs() {
    let (ctx, mut app, tree) = setup();
    let deep = "src/".repeat(26);
    for folder in ["source", "target"] {
        fs::create_dir_all(tree.path().join(folder).join(&deep)).unwrap();
    }
    fs::write(
        tree.path().join("source").join(&deep).join("leaf.txt"),
        "abc",
    )
    .unwrap();
    app.preview.pairs[0].source = "source".into();
    app.preview.pairs[0].destination = "target".into();
    app.start_scan(&ctx, Default::default());
    finish(&ctx, &mut app);
    assert_eq!(app.preview.row_count(), 27);
    click(&ctx, &mut app, 760., "Collapse src", 1);
    indexed(&ctx, &mut app);
    assert_eq!(app.preview.row_count(), 1);
    assert_eq!(paths(&app, Tab::All), ["src"]);
    let _ = window(&ctx, &mut app, 760., 560., 1., vec![]);
    let _ = window(&ctx, &mut app, 760., 560., 1., vec![key(Key::ArrowRight)]);
    indexed(&ctx, &mut app);
    assert_eq!(app.preview.row_count(), 27);
    let _ = window(&ctx, &mut app, 760., 560., 1., vec![key(Key::ArrowDown)]);
    let _ = window(&ctx, &mut app, 760., 560., 1., vec![key(Key::ArrowLeft)]);
    indexed(&ctx, &mut app);
    assert_eq!(app.preview.row_count(), 2);
    click(&ctx, &mut app, 760., "Expand src/src", 0);
    indexed(&ctx, &mut app);
    let _ = window(&ctx, &mut app, 760., 560., 1., vec![key(Key::End)]);
    assert!(app.table.visible.contains(&26));
    assert_eq!(app.preview.totals().new, 1);
}

#[test]
fn multi_pair_grouping_hides_ignored_only_folders_and_supports_keyboard_tooltips() {
    let (ctx, mut app, tree) = setup();
    let root = tree.path();
    fs::create_dir_all(root.join("p1/src/only-ignored")).unwrap();
    fs::write(root.join("p1/src/only-ignored/skip.tmp"), "x").unwrap();
    fs::create_dir_all(root.join("p1/src/sub")).unwrap();
    fs::write(root.join("p1/src/sub/keep.rs"), "1234").unwrap();
    fs::create_dir_all(root.join("p1/dst")).unwrap();
    fs::write(root.join("p1/dst/old.txt"), "123456").unwrap();

    fs::create_dir_all(root.join("p2/src/clash")).unwrap();
    fs::write(root.join("p2/src/a.txt"), "12").unwrap();
    fs::create_dir_all(root.join("p2/dst")).unwrap();
    fs::write(root.join("p2/dst/clash"), "file").unwrap();

    app.preview.mode = SyncMode::Mirror;
    app.preview.filters.set_extra_exclusions("*.tmp").unwrap();
    app.preview.pairs = [("p1/src", "p1/dst"), ("p2/src", "p2/dst")]
        .map(|(s, d)| sample::Pair {
            source: s.into(),
            destination: d.into(),
            ..Default::default()
        })
        .into();
    app.start_scan(&ctx, Default::default());
    finish(&ctx, &mut app);

    let totals = app.preview.totals();
    assert_eq!(
        (totals.new, totals.deletes, totals.conflicts, totals.ignored),
        (2, 1, 1, 1)
    );
    assert_eq!(totals.count(Tab::Changes), 3);
    assert_eq!(totals.count(Tab::All), 4);
    let view = app.preview.scan.as_ref().unwrap();
    assert!(!paths(&app, Tab::All).contains(&"only-ignored"));
    assert_eq!(
        view.rows(Tab::Changes)
            .iter()
            .filter_map(|r| match *r {
                Index::Group(i, count) => Some((i, count)),
                _ => None,
            })
            .collect::<Vec<_>>(),
        [(0, 2), (1, 1)]
    );
    assert_eq!(
        view.rows(Tab::Conflicts)
            .iter()
            .filter_map(|r| match *r {
                Index::Group(i, count) => Some((i, count)),
                _ => None,
            })
            .collect::<Vec<_>>(),
        [(1, 1)]
    );
    assert_eq!(
        view.rows(Tab::Ignored)
            .iter()
            .filter_map(|r| match *r {
                Index::Group(i, count) => Some((i, count)),
                _ => None,
            })
            .collect::<Vec<_>>(),
        [(0, 1)]
    );

    // Sort by destination size and by action without changing totals.
    click(&ctx, &mut app, 1120., "Sort by destination size", 0);
    indexed(&ctx, &mut app);
    assert_eq!(
        app.preview.scan.as_ref().unwrap().query.sort,
        Sort::DestinationSize
    );
    click(&ctx, &mut app, 1120., "Sort by action", 0);
    indexed(&ctx, &mut app);
    assert_eq!(app.preview.scan.as_ref().unwrap().query.sort, Sort::Action);
    assert_eq!(app.preview.totals(), totals);

    // Focus the folder row in pair 1, then step with ArrowDown across file icons and past pair 2's group header.
    let settle = |app: &mut Desktop| {
        let _ = window(&ctx, app, 1120., 660., 1., vec![]);
        window(&ctx, app, 1120., 660., 1., vec![])
    };
    click(&ctx, &mut app, 1120., "Collapse sub", 0);
    indexed(&ctx, &mut app);
    let _ = settle(&mut app);
    let _ = window(&ctx, &mut app, 1120., 660., 1., vec![key(Key::ArrowRight)]);
    indexed(&ctx, &mut app);
    let _ = settle(&mut app);
    // Row 1 is `sub`, row 2 is `sub/keep.rs`, row 3 is `old.txt`, row 4 is Pair 2 header, row 5 is `a.txt`.
    let focused_value = |frame: &egui::FullOutput| {
        let tree = frame.platform_output.accesskit_update.as_ref().unwrap();
        let focus = tree.focus;
        tree.nodes
            .iter()
            .find(|(id, _)| *id == focus)
            .and_then(|(_, n)| n.value().or(n.label()).map(str::to_owned))
    };
    let _ = window(&ctx, &mut app, 1120., 660., 1., vec![key(Key::ArrowDown)]);
    let frame = settle(&mut app);
    assert_eq!(
        focused_value(&frame).as_deref(),
        Some("Create on destination · sub/keep.rs")
    );
    let _ = window(&ctx, &mut app, 1120., 660., 1., vec![key(Key::ArrowDown)]);
    let frame = settle(&mut app);
    assert_eq!(
        focused_value(&frame).as_deref(),
        Some("Move destination to Trash · old.txt")
    );
    let _ = window(&ctx, &mut app, 1120., 660., 1., vec![key(Key::ArrowDown)]);
    let frame = settle(&mut app);
    assert_eq!(
        focused_value(&frame).as_deref(),
        Some("Create on destination · a.txt")
    );
    let _ = window(&ctx, &mut app, 1120., 660., 1., vec![key(Key::ArrowUp)]);
    let frame = settle(&mut app);
    assert_eq!(
        focused_value(&frame).as_deref(),
        Some("Move destination to Trash · old.txt")
    );
    assert_eq!(app.preview.totals(), totals);
}
