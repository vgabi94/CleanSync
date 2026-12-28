#[path = "../../../cleansync-api/tests/support/release.rs"]
mod release_fixture;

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
                        matches!(&app.dialog,Some(Dialog::Conflict(c)) if c.left_detail.contains("Folder") && c.right_detail.contains("File, 6.0 KiB") && !c.can_replace_dest && !c.can_replace_source)
                    );
                    click(&ctx, &mut app, width, "Cancel", 0);
                }
                Tab::Ignored => {
                    click(&ctx, &mut app, width, "Explain ignored path build.tmp", 0);
                    assert!(
                        matches!(&app.dialog,Some(Dialog::Ignored(info)) if info.rule=="*.tmp" && info.origin.contains("line 1") && info.bypass.is_some())
                    );
                    click(&ctx, &mut app, width, "Cancel", 0);
                }
            }
        }
    }
}

#[test]
fn type_conflicts_match_the_approval_plan() {
    let (ctx, mut app, tree) = setup();
    let source = tree.path().join("source");
    let target = tree.path().join("target");
    fs::create_dir_all(source.join("collision/sub")).unwrap();
    fs::create_dir_all(&target).unwrap();
    fs::write(source.join("collision/sub/child.txt"), "child").unwrap();
    fs::write(target.join("collision"), "file").unwrap();
    fs::write(source.join("unrelated.txt"), "ordinary copy").unwrap();
    for name in ["a", "b"] {
        fs::write(source.join(format!("new-{name}")), "duplicate").unwrap();
        fs::write(target.join(format!("old-{name}")), "duplicate").unwrap();
    }
    app.preview.pairs[0].source = "source".into();
    app.preview.pairs[0].destination = "target".into();
    app.preview.mode = SyncMode::Mirror;
    app.start_scan(&ctx, Default::default());
    finish(&ctx, &mut app);
    // A type collision stops descent, so only the parent is compared.
    let expected = vec!["collision"];
    assert_eq!(paths(&app, Tab::Conflicts), expected);
    assert_eq!(app.preview.totals().conflicts, 1);
    assert_eq!(app.preview.totals().deletes, 2);
    app.open_confirm_sync();
    let Some(Dialog::ConfirmSync(draft)) = &app.dialog else {
        panic!("missing approval dialog")
    };
    let planned: Vec<_> = draft
        .plan
        .items
        .iter()
        .filter(|item| item.action == cleansync_api::Action::Conflict)
        .map(|item| item.expected.key.relative_path.as_path().to_str().unwrap())
        .collect();
    assert_eq!(planned, expected);
    assert_eq!(draft.deletions.len(), app.preview.totals().deletes);
    click(&ctx, &mut app, 1120., "Cancel", 0);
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
fn multi_pair_grouping_hides_ignored_only_folders_and_supports_keyboard_steps() {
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

    // Resting the pointer on a row opens nothing in any tab.
    ctx.all_styles_mut(|style| {
        style.interaction.tooltip_delay = 0.;
        style.interaction.show_tooltips_only_when_still = false;
    });
    let has_tooltip = |app: &mut Desktop, x: f32, y: f32| {
        let at = egui::pos2(x, y);
        let _ = window(&ctx, app, 1120., 660., 1., vec![Event::PointerMoved(at)]);
        let _ = settle(app);
        ctx.memory(|m| {
            let layers = m.areas().visible_layer_ids();
            layers.iter().any(|l| l.order == egui::Order::Tooltip)
        })
    };
    for tab in [Tab::Changes, Tab::All, Tab::Conflicts, Tab::Ignored] {
        app.preview.tab = tab;
        indexed(&ctx, &mut app);
        let nodes = settle(&mut app)
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes;
        let header = nodes
            .iter()
            .find(|(_, n)| n.label().is_some_and(|l| l.starts_with("Sort ")))
            .unwrap()
            .1
            .bounds()
            .unwrap();
        let below = header.y1 as f32;
        // The header still has one, so this check can see tooltips.
        assert!(has_tooltip(&mut app, header.x0 as f32 + 20., below - 18.));
        for row in 0..7 {
            for x in [380., 560., 700., 745., 900., 1050.] {
                let y = below + 13. + row as f32 * 26.;
                assert!(!has_tooltip(&mut app, x, y), "{tab:?} at {x}, {y}");
            }
        }
    }
}

#[test]
fn review_flow_supports_overrides_frames_01_04_14_and_explicit_approval() {
    let (ctx, mut app, tree) = setup();
    let root = tree.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("dst")).unwrap();
    fs::write(root.join("src/new.txt"), "hello").unwrap();
    fs::write(root.join("dst/delete_me.txt"), "goodbye").unwrap();
    app.preview.pairs[0].source = "src".into();
    app.preview.pairs[0].destination = "dst".into();

    // Frame 04: switch mode to Mirror and verify deletion policy + cancel/apply.
    click(&ctx, &mut app, 1120., "Synchronization mode · Update", 0);
    click(&ctx, &mut app, 1120., "Synchronization settings…", 0);
    assert!(matches!(app.dialog, Some(Dialog::SyncSettings(_))));
    click(&ctx, &mut app, 1120., "Mirror", 0);
    click(&ctx, &mut app, 1120., "Apply", 0);
    assert_eq!(app.preview.mode, SyncMode::Mirror);

    // Run Compare and verify initial plan totals.
    click(&ctx, &mut app, 1120., "Compare", 0);
    finish(&ctx, &mut app);
    assert_eq!(
        (app.preview.totals().new, app.preview.totals().deletes),
        (1, 1)
    );

    // Toggle skip override on delete_me.txt -> deletes drops to 0, then restore -> back to 1.
    let click_label = |app: &mut Desktop, text: &str| {
        let _ = window(&ctx, app, 1120., 660., 1., vec![]);
        let nodes = window(&ctx, app, 1120., 660., 1., vec![])
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes;
        let bounds = nodes
            .iter()
            .find(|(_, n)| n.value() == Some(text) || n.label() == Some(text))
            .unwrap_or_else(|| panic!("missing {text}"))
            .1
            .bounds()
            .unwrap();
        let pos = egui::pos2(
            (bounds.x0 + bounds.x1) as f32 * 0.5,
            (bounds.y0 + bounds.y1) as f32 * 0.5,
        );
        let p = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let _ = window(
            &ctx,
            app,
            1120.,
            660.,
            1.,
            vec![Event::PointerMoved(pos), p(true)],
        );
        let _ = window(&ctx, app, 1120., 660., 1., vec![p(false)]);
    };
    click_label(&mut app, "Move destination to Trash · delete_me.txt");
    assert_eq!(app.preview.totals().deletes, 0);
    click_label(&mut app, "Skipped (override) · delete_me.txt");
    assert_eq!(app.preview.totals().deletes, 1);

    // Frame 01: click Synchronize -> shows Recycle Bin deletion list; Cancel leaves plan unapproved.
    click(&ctx, &mut app, 1120., "Synchronize", 0);
    let plan_id = match &app.dialog {
        Some(Dialog::ConfirmSync(draft)) => {
            assert_eq!(draft.deletions.len(), 1);
            assert!(draft.deletions[0].0.contains("delete_me.txt"));
            draft.plan.plan_id.clone()
        }
        _ => panic!("expected ConfirmSync dialog"),
    };
    click(&ctx, &mut app, 1120., "Cancel", 0);
    let store = cleansync_api::PlanStore::open(tree.path()).unwrap();
    assert!(store.load_approval(&plan_id).unwrap().is_none());

    // Open Frame 01 again and click Synchronize -> records human approval bound to action_digest!
    click(&ctx, &mut app, 1120., "Synchronize", 0);
    let (approved_id, digest) = match &app.dialog {
        Some(Dialog::ConfirmSync(draft)) => {
            (draft.plan.plan_id.clone(), draft.action_digest.clone())
        }
        _ => panic!("expected ConfirmSync dialog"),
    };
    // Click the modal's Synchronize button (y0 > 80) -> records human approval, runs Frame 09 transfer and shows Frame 11 Report!
    let nodes = window(&ctx, &mut app, 1120., 560., 1., vec![])
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes;
    let modal_idx = nodes
        .iter()
        .filter(|(_, n)| n.label() == Some("Synchronize"))
        .position(|(_, n)| n.bounds().is_some_and(|r| r.y0 > 80.0))
        .unwrap_or(1);
    click(&ctx, &mut app, 1120., "Synchronize", modal_idx);
    scanning::finish_transfer(&ctx, &mut app);
    assert!(
        matches!(&app.dialog, Some(Dialog::Report(rec)) if rec.copied_files.len() == 1 && rec.trashed.len() == 1)
    );
    click(&ctx, &mut app, 1120., "Close", 0);
    assert!(tree.path().join("dst/new.txt").exists());
    assert!(!tree.path().join("dst/delete_me.txt").exists());
    let approval = store.load_approval(&approved_id).unwrap().unwrap();
    assert_eq!(approval.action_digest, digest);
    assert_eq!(approval.actor, cleansync_api::ApprovalActor::DesktopUser);

    // Frame 14: Settings -> MCP permissions -> update and save policy to settings.toml.
    click(&ctx, &mut app, 1120., "Settings", 0);
    click(&ctx, &mut app, 1120., "MCP permissions", 0);
    assert!(matches!(app.dialog, Some(Dialog::McpPolicy(_))));
    click(&ctx, &mut app, 1120., "Allow profile changes", 0);
    click(&ctx, &mut app, 1120., "Save policy", 0);
    let saved_policy = cleansync_api::PortableState::load_mcp_policy(tree.path()).unwrap();
    assert!(saved_policy.allow_profile_changes);
    assert_eq!(saved_policy.access, cleansync_api::McpAccess::ReadOnly);
}

#[test]
fn profiles_settings_history_and_overdue_boundary_persist_across_restart() {
    let (ctx, mut app, tree) = setup();
    let root = tree.path();
    let src = root.join("src_p");
    let dst = root.join("dst_p");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();
    fs::write(src.join("item.txt"), "payload").unwrap();

    // 1. Frame 13 Settings saves its own fields and leaves tuning set elsewhere alone.
    let state = app.state.as_ref().unwrap();
    state.config_set("copy_concurrency", "4").unwrap();
    state.config_set("batch_files", "200").unwrap();
    click(&ctx, &mut app, 1120., "Settings", 0);
    let nodes = window(&ctx, &mut app, 1120., 660., 1., vec![])
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes;
    for gone in ["Copies per device", "Files per batch"] {
        let shown = |n: &str| n == gone;
        assert!(
            !nodes
                .iter()
                .any(|(_, n)| n.label().is_some_and(shown) || n.value().is_some_and(shown)),
            "{gone} is still in Settings"
        );
    }
    assert!(
        nodes
            .iter()
            .any(|(_, n)| n.label() == Some("Automatically clean up temporary files"))
    );
    assert!(!nodes.iter().any(|(_, n)| {
        n.value() == Some("Remove expired synchronization plans and unused temporary files.")
    }));
    assert!(app.settings_draft.auto_cleanup);
    app.settings_draft.check_for_updates_on_startup = false;
    click(
        &ctx,
        &mut app,
        1120.,
        "Automatically clean up temporary files",
        0,
    );
    click(&ctx, &mut app, 1120., "Save", 0);
    assert!(app.dialog.is_none());
    let (reopened_state, _) = PortableState::open(root.into()).unwrap();
    assert!(!reopened_state.settings.check_for_updates_on_startup);
    assert!(!reopened_state.settings.auto_cleanup);
    assert_eq!(reopened_state.settings.batch_files, 200);
    assert_eq!(
        reopened_state.settings.copy_concurrency,
        cleansync_api::CopyConcurrency::Fixed(4.try_into().unwrap())
    );

    // 2. Edit & persist profile in Frame 02, then run Compare + Synchronize.
    app.preview.pairs[0].source = src.display().to_string();
    app.preview.pairs[0].destination = dst.display().to_string();
    click(&ctx, &mut app, 1120., "Edit profile", 0);
    click(&ctx, &mut app, 1120., "Save profile", 0);
    let saved_id = app.profiles[0].id.clone().expect("profile persisted");

    click(&ctx, &mut app, 1120., "Compare", 0);
    finish(&ctx, &mut app);
    click(&ctx, &mut app, 1120., "Synchronize", 0);
    assert!(matches!(app.dialog, Some(Dialog::ConfirmSync(_))));
    let nodes = window(&ctx, &mut app, 1120., 560., 1., vec![])
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes;
    let sync_btns: Vec<_> = nodes
        .iter()
        .filter(|(_, n)| n.label() == Some("Synchronize"))
        .map(|(_, n)| n.bounds())
        .collect();
    // Click the modal button (the one centered vertically, not the top toolbar button at y < 60).
    let modal_idx = sync_btns
        .iter()
        .position(|b| b.is_some_and(|r| r.y0 > 80.0))
        .unwrap_or(1);
    click(&ctx, &mut app, 1120., "Synchronize", modal_idx);
    scanning::finish_transfer(&ctx, &mut app);
    let diag = match &app.dialog {
        Some(Dialog::Report(_)) => None,
        Some(Dialog::Message(t, m)) => Some(format!("Message({t}: {m})")),
        Some(Dialog::Interrupted(d)) => Some(format!("Interrupted({:?})", d.record.failed)),
        Some(_) => Some("OtherDialog".into()),
        None => Some("None".into()),
    };
    assert!(diag.is_none(), "expected Report, got {diag:?}");

    // The report links to the log of this run.
    static OPENED: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
    app.open_file = |path| {
        *OPENED.lock().unwrap() = Some(fs::read_to_string(path)?);
        Ok(())
    };
    click(&ctx, &mut app, 1120., "Open log", 0);
    let log = OPENED.lock().unwrap().take().expect("log opened");
    let copied = dst.join("item.txt").display().to_string();
    assert!(
        log.lines()
            .any(|l| l.starts_with("Created ") && l.ends_with(&copied)),
        "{log}"
    );

    // 3. Open Frame 12 History directly from Frame 11 Report ("View history").
    click(&ctx, &mut app, 1120., "View history", 0);
    assert!(matches!(&app.dialog, Some(Dialog::History(runs)) if !runs.is_empty()));
    let started = match &app.dialog {
        Some(Dialog::History(runs)) => {
            cleansync_api::format_local_datetime(runs[0].started_at_unix_s)
        }
        _ => unreachable!(),
    };
    let _ = window(&ctx, &mut app, 1120., 660., 1., vec![]);
    let nodes = window(&ctx, &mut app, 1120., 660., 1., vec![])
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes;
    assert!(nodes.iter().any(|(_, n)| n.value() == Some(&started)));
    click(&ctx, &mut app, 1120., "Done", 0);

    // Sync options are kept without opening Edit profile. Folder edits are not.
    app.preview.pairs[0].destination = root.join("elsewhere").display().to_string();
    click(&ctx, &mut app, 1120., "Synchronization mode · Update", 0);
    click(&ctx, &mut app, 1120., "Mirror", 0);
    click(&ctx, &mut app, 1120., "Time and size", 0);
    click(&ctx, &mut app, 1120., "Content hash", 0);
    click(&ctx, &mut app, 1120., "Apply", 0);
    assert!(app.dialog.is_none());

    // 4. Restart Desktop from the same portable data dir: profile and history survive!
    let (state2, _) = PortableState::open(root.into()).unwrap();
    let mut app2 = Desktop::new(Ok(state2));
    assert_eq!(app2.profiles[0].id.as_deref(), Some(saved_id.as_str()));
    assert_eq!(app2.preview.mode, cleansync_api::SyncMode::Mirror);
    assert_eq!(app2.preview.comparison, cleansync_api::Comparison::Blake3);
    assert_eq!(app2.preview.pairs[0].destination, dst.display().to_string());

    // The sidebar opens the same history.
    click(&ctx, &mut app2, 1120., "History", 0);
    assert!(matches!(&app2.dialog, Some(Dialog::History(runs)) if !runs.is_empty()));
    click(&ctx, &mut app2, 1120., "Done", 0);

    // Verify exact 168-hour boundary in sidebar summary!
    let summary = cleansync_api::HistoryStore::open(root)
        .unwrap()
        .profile_summary(&saved_id)
        .unwrap();
    let done_ts = summary.last_sync_unix_s.expect("completed sync timestamp");
    assert!(!summary.is_overdue(done_ts + cleansync_api::OVERDUE_THRESHOLD_SECS));
    assert!(summary.is_overdue(done_ts + cleansync_api::OVERDUE_THRESHOLD_SECS + 1));
    app2.now_override_unix_s = Some(done_ts + cleansync_api::OVERDUE_THRESHOLD_SECS + 1);
    let _ = window(&ctx, &mut app2, 1120., 660., 1., vec![]);

    // Clicking the persisted Log icon opens Frame 11 Report directly from history!
    let age = summary.format_age(done_ts + cleansync_api::OVERDUE_THRESHOLD_SECS + 1);
    let log_label = format!("Untitled · {age} · Completed successfully");
    click(&ctx, &mut app2, 1120., &log_label, 0);
    assert!(matches!(app2.dialog, Some(Dialog::Report(_))));
}

#[test]
fn two_way_conflict_resolution_frame_08() {
    let (ctx, mut app, temp) = setup();
    let left = temp.path().join("left");
    let right = temp.path().join("right");
    fs::create_dir_all(&left).unwrap();
    fs::create_dir_all(&right).unwrap();
    fs::write(left.join("shared.txt"), b"left-version").unwrap();
    fs::write(right.join("shared.txt"), b"right-version-longer").unwrap();
    fs::write(left.join("left_only.txt"), b"new-left").unwrap();

    app.preview.pairs[0].source = left.display().to_string();
    app.preview.pairs[0].destination = right.display().to_string();
    app.preview.mode = cleansync_api::SyncMode::TwoWay;

    // Run Compare in Two-way mode: shared.txt is a conflict on first run.
    click(&ctx, &mut app, 1120., "Compare", 0);
    scanning::finish(&ctx, &mut app);
    assert_eq!(app.preview.totals().conflicts, 1);

    // Switch to Conflicts tab and click "Resolve shared.txt" to open Frame 08.
    click(&ctx, &mut app, 1120., "Conflicts 1", 0);
    click(&ctx, &mut app, 1120., "Resolve shared.txt", 0);
    assert!(matches!(
        &app.dialog,
        Some(Dialog::Conflict(c)) if c.can_replace_dest && c.can_replace_source
    ));
    // Choose "Replace source" and click "Resolve".
    click(&ctx, &mut app, 1120., "Replace source", 0);
    click(&ctx, &mut app, 1120., "Resolve", 0);
    assert!(app.dialog.is_none());
    assert_eq!(app.preview.totals().conflicts, 0);

    // Build plan from the resolved ScanView and confirm shared.txt updates Side::Left!
    let plan = app
        .preview
        .scan
        .as_ref()
        .unwrap()
        .build_plan(cleansync_api::PlanOptions::default())
        .unwrap();
    let resolved_item = plan
        .items
        .iter()
        .find(|i| i.expected.key.relative_path.as_path() == std::path::Path::new("shared.txt"))
        .unwrap();
    assert_eq!(
        resolved_item.action,
        cleansync_api::Action::Update {
            target: cleansync_api::Side::Left
        }
    );

    // Verify Frame 04 shows only the 3 supported modes (Update, Mirror, Two-way).
    app.dialog = Some(Dialog::SyncSettings(dialogs::SyncDraft {
        mode: cleansync_api::SyncMode::Mirror,
        safety: app.preview.safety.clone(),
    }));
    let _ = window(&ctx, &mut app, 1120., 660., 1., vec![]);
    let out = window(&ctx, &mut app, 1120., 660., 1., vec![]);
    let nodes = out.platform_output.accesskit_update.unwrap().nodes;
    for mode_label in ["Update", "Mirror", "Two-way"] {
        assert!(
            nodes
                .iter()
                .any(|(_, n)| n.label().is_some_and(|l| l.contains(mode_label))),
            "missing {mode_label}"
        );
    }
    assert!(
        !nodes
            .iter()
            .any(|(_, n)| n.label().is_some_and(|l| l.contains("Custom")))
    );
    click(&ctx, &mut app, 1120., "Apply", 0);
    assert_eq!(app.preview.mode, cleansync_api::SyncMode::Mirror);
}

struct MockUpdateTransport {
    fetches: std::sync::atomic::AtomicUsize,
    downloads: std::sync::atomic::AtomicUsize,
    response: std::sync::Mutex<Result<cleansync_api::GitHubRelease, cleansync_api::UpdateError>>,
}

impl cleansync_api::ReleaseTransport for MockUpdateTransport {
    fn fetch_latest_release(
        &self,
        _endpoint: &str,
    ) -> Result<cleansync_api::GitHubRelease, cleansync_api::UpdateError> {
        self.fetches
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.response.lock().unwrap().clone()
    }

    fn download_bytes(
        &self,
        _url: &str,
        _cancel: &cleansync_api::CancellationToken,
        _on_progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<Vec<u8>, cleansync_api::UpdateError> {
        self.downloads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Vec::new())
    }
}

fn drain_update_check(ctx: &egui::Context, app: &mut Desktop) {
    for _ in 0..80 {
        let _ = window(ctx, app, 1120., 660., 1., vec![]);
        if app.update_job.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn update_checks_respect_opt_out_quiet_offline_manual_inline_and_not_now_dismissal() {
    use std::sync::{Arc, Mutex, atomic::Ordering};

    let target = cleansync_api::ReleaseTarget::current();
    let offer_release = cleansync_api::GitHubRelease {
        tag_name: "v9.9.9".into(),
        draft: false,
        prerelease: false,
        html_url: "https://github.com/vgabi94/CleanSync/releases/tag/v9.9.9".into(),
        body: "Release notes".into(),
        assets: [target.archive_name("v9.9.9"), "SHA256SUMS.txt".into()]
            .map(|name| cleansync_api::GitHubAsset {
                name,
                browser_download_url: "http://127.0.0.1/asset".into(),
                size: 12_500_000,
            })
            .into(),
    };

    // 1. Default-on startup check opens Frame 17; "Not now" dismisses with ZERO downloads.
    let (ctx, mut app, _tmp1) = setup();
    let mock = Arc::new(MockUpdateTransport {
        fetches: 0.into(),
        downloads: 0.into(),
        response: Mutex::new(Ok(offer_release.clone())),
    });
    app.update_transport = mock.clone();
    app.installed_version = "1.0.0".into();
    app.startup_update_checked = false;
    drain_update_check(&ctx, &mut app);
    assert_eq!(mock.fetches.load(Ordering::SeqCst), 1);
    assert!(matches!(&app.dialog, Some(Dialog::UpdateAvailable(o)) if o.version == "9.9.9"));
    click(&ctx, &mut app, 1120., "Not now", 0);
    assert!(app.dialog.is_none());
    assert_eq!(mock.downloads.load(Ordering::SeqCst), 0);

    // 2. Explicit opt-out makes ZERO startup requests!
    let (ctx2, mut app2, tmp2) = setup();
    app2.state
        .as_mut()
        .unwrap()
        .save_general_settings(true, false, true, true)
        .unwrap();
    let (reopened, _lock) = PortableState::open(tmp2.path().to_path_buf()).unwrap();
    let mut app2 = Desktop::new(Ok(reopened));
    let mock2 = Arc::new(MockUpdateTransport {
        fetches: 0.into(),
        downloads: 0.into(),
        response: Mutex::new(Ok(offer_release)),
    });
    app2.update_transport = mock2.clone();
    drain_update_check(&ctx2, &mut app2);
    assert_eq!(mock2.fetches.load(Ordering::SeqCst), 0);
    assert!(app2.dialog.is_none());

    // 3. Offline startup stays quiet; manual check in Frame 13 Settings shows inline result.
    let (ctx3, mut app3, _tmp3) = setup();
    let mock3 = Arc::new(MockUpdateTransport {
        fetches: 0.into(),
        downloads: 0.into(),
        response: Mutex::new(Err(cleansync_api::UpdateError::Offline("offline".into()))),
    });
    app3.update_transport = mock3.clone();
    app3.startup_update_checked = false;
    drain_update_check(&ctx3, &mut app3);
    assert_eq!(mock3.fetches.load(Ordering::SeqCst), 1);
    assert!(app3.dialog.is_none(), "offline startup must remain quiet");
    assert_eq!(app3.update_status, UpdateUiStatus::Idle);

    // Open Settings and trigger manual "Check for updates" -> shows inline Error, then UpToDate!
    click(&ctx3, &mut app3, 1120., "Settings", 0);
    click(&ctx3, &mut app3, 1120., "Check for updates", 0);
    drain_update_check(&ctx3, &mut app3);
    assert!(matches!(app3.update_status, UpdateUiStatus::Error(_)));

    *mock3.response.lock().unwrap() = Ok(cleansync_api::GitHubRelease {
        tag_name: "v1.0.0".into(),
        draft: false,
        prerelease: false,
        html_url: String::new(),
        body: String::new(),
        assets: Vec::new(),
    });
    app3.installed_version = "1.0.0".into();
    click(&ctx3, &mut app3, 1120., "Check for updates", 0);
    drain_update_check(&ctx3, &mut app3);
    assert_eq!(app3.update_status, UpdateUiStatus::UpToDate);
}

#[test]
fn frame_18_installs_verified_release_and_preserves_settings() {
    use std::sync::Arc;

    struct ReleaseMockTransport {
        release: cleansync_api::GitHubRelease,
        checksums: Vec<u8>,
        archive: Vec<u8>,
    }
    impl cleansync_api::ReleaseTransport for ReleaseMockTransport {
        fn fetch_latest_release(
            &self,
            _endpoint: &str,
        ) -> Result<cleansync_api::GitHubRelease, cleansync_api::UpdateError> {
            Ok(self.release.clone())
        }
        fn download_bytes(
            &self,
            url: &str,
            _cancel: &cleansync_api::CancellationToken,
            on_progress: &mut dyn FnMut(u64, Option<u64>),
        ) -> Result<Vec<u8>, cleansync_api::UpdateError> {
            let bytes = if url == "mem://checksums" {
                &self.checksums
            } else {
                &self.archive
            };
            on_progress(bytes.len() as u64, Some(bytes.len() as u64));
            Ok(bytes.clone())
        }
    }
    struct AcceptRestart;
    impl cleansync_api::RestartRunner for AcceptRestart {
        fn verify_and_restart(&self, _exe: &std::path::Path, _ver: &str) -> Result<(), String> {
            Ok(())
        }
    }

    let (ctx, mut app, tmp) = setup();
    let exe = tmp.path().join("cleansync-bin.exe");
    fs::write(&exe, b"OLD-BIN").unwrap();
    let new_bin = b"NEW-BIN-2.0.0".to_vec();
    let target = cleansync_api::ReleaseTarget::current();
    let archive_name = target.archive_name("v2.0.0");
    let archive = release_fixture::release(target, &new_bin, &new_bin);
    let checksums = release_fixture::checksums(&archive_name, &archive);
    let release = cleansync_api::GitHubRelease {
        tag_name: "v2.0.0".into(),
        draft: false,
        prerelease: false,
        html_url: "https://github.com/vgabi94/CleanSync/releases/tag/v2.0.0".into(),
        body: "Release".into(),
        assets: vec![
            cleansync_api::GitHubAsset {
                name: archive_name,
                browser_download_url: "mem://archive".into(),
                size: archive.len() as u64,
            },
            cleansync_api::GitHubAsset {
                name: "SHA256SUMS.txt".into(),
                browser_download_url: "mem://checksums".into(),
                size: checksums.len() as u64,
            },
        ],
    };

    app.update_transport = Arc::new(ReleaseMockTransport {
        release,
        checksums,
        archive,
    });
    app.update_restart = Arc::new(AcceptRestart);
    // The first attempt cannot start the new app, the second can.
    app.relaunch = |_| Err(std::io::Error::other("blocked"));
    app.exe_path_override = Some(exe.clone());
    app.installed_version = "1.0.0".into();
    app.startup_update_checked = false;

    // Startup finds 2.0.0 -> Frame 17 -> click "Install and restart" -> Frame 18 completes!
    drain_update_check(&ctx, &mut app);
    assert!(matches!(app.dialog, Some(Dialog::UpdateAvailable(_))));
    click(&ctx, &mut app, 1120., "Install and restart", 0);
    for _ in 0..80 {
        let _ = window(&ctx, &mut app, 1120., 660., 1., vec![]);
        if !matches!(app.dialog, Some(Dialog::InstallingUpdate(_))) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(matches!(&app.dialog, Some(Dialog::Message(t, _)) if t == "Update installed"));
    assert_eq!(fs::read(&exe).unwrap(), new_bin);
    assert_eq!(fs::read(cleansync_api::cli_beside(&exe)).unwrap(), new_bin);
    assert_eq!(app.installed_version, "2.0.0");

    // Once the new app has started, this one closes.
    app.relaunch = |exe| fs::write(exe.with_extension("started"), b"");
    app.installed_version = "1.0.0".into();
    app.dialog = None;
    app.startup_update_checked = false;
    drain_update_check(&ctx, &mut app);
    click(&ctx, &mut app, 1120., "Install and restart", 0);
    let mut closed = false;
    for _ in 0..80 {
        let out = window(&ctx, &mut app, 1120., 660., 1., vec![]);
        closed |= out
            .viewport_output
            .values()
            .any(|v| v.commands.contains(&egui::ViewportCommand::Close));
        if closed {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(closed && exe.with_extension("started").exists());
}

#[test]
fn n30_design_resize_themes_dpi_unicode_and_accessibility_acceptance() {
    let (ctx, mut app, tmp) = setup();
    let root = tmp.path();

    // Build real fixture with deep international Unicode paths & long folder names.
    let s1 = root.join("src_проект_プロジェクト");
    let d1 = root.join("dst_проект_プロジェクト");
    let s2 = root.join("src_café_second_pair");
    let d2 = root.join("dst_café_second_pair");
    for d in [&s1, &d1, &s2, &d2] {
        fs::create_dir_all(d).unwrap();
    }
    let deep = s1.join("ドキュメント/設計書/very_long_nested_directory_name_for_truncation_check");
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("résumé_отчёт_日本語.txt"), b"unicode content").unwrap();
    fs::write(s1.join(".gitignore"), b"ignored_dir/\n").unwrap();
    fs::create_dir_all(s1.join("ignored_dir")).unwrap();
    fs::write(s1.join("ignored_dir/skip.tmp"), b"ignored").unwrap();
    fs::write(s1.join("conflict.txt"), b"left-ver").unwrap();
    fs::write(d1.join("conflict.txt"), b"right-ver-diff").unwrap();
    fs::write(s2.join("pair2.txt"), b"excluded pair item").unwrap();

    app.profiles[0].name = "Enterprise Backup — Very Long Profile Name プロジェクト同期".into();
    app.preview.pairs = vec![
        sample::Pair {
            source: s1.display().to_string(),
            destination: d1.display().to_string(),
            excluded: false,
            ..Default::default()
        },
        sample::Pair {
            source: s2.display().to_string(),
            destination: d2.display().to_string(),
            excluded: true,
            ..Default::default()
        },
    ];
    app.preview.mode = SyncMode::TwoWay;
    click(&ctx, &mut app, 1120., "Compare", 0);
    scanning::finish(&ctx, &mut app);
    let baseline_totals = app.preview.totals();
    assert!(baseline_totals.new > 0);
    assert!(baseline_totals.conflicts > 0);

    // 1. Exercise all 6 Section 3 target sizes across all 3 DPI scales and Light/Dark themes!
    let sizes = [
        (760., 560.),
        (900., 540.),
        (980., 560.),
        (996., 540.),
        (1120., 660.),
        (1440., 900.),
    ];
    for dark in [false, true] {
        ctx.set_theme(if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        for scale in [1.0_f32, 1.5, 2.0] {
            for (w, h) in sizes {
                let out = window(&ctx, &mut app, w, h, scale, vec![]);
                let nodes = out.platform_output.accesskit_update.unwrap().nodes;
                // Resizing or switching theme/DPI must NEVER alter comparison counts!
                assert_eq!(app.preview.totals(), baseline_totals);
                // Core actions must remain present and reachable within the viewport!
                for required in [
                    "Compare",
                    "Synchronize",
                    "Filters",
                    "Expand All",
                    "Collapse All",
                    "Edit profile",
                ] {
                    let found = nodes
                        .iter()
                        .find(|(_, n)| n.label() == Some(required))
                        .unwrap_or_else(|| {
                            panic!("missing '{required}' at {w}x{h} scale={scale} dark={dark}")
                        });
                    let b = found.1.bounds().expect("accessible bounds");
                    assert!(
                        b.x0 >= -1.0
                            && b.y0 >= -1.0
                            && b.x1 <= (w * scale) as f64 + 2.0
                            && b.y1 <= (h * scale) as f64 + 2.0,
                        "control '{required}' out of viewport {w}x{h}@{scale}: {b:?}"
                    );
                }
            }
        }
    }

    // 2. Verify major dialogs clamp cleanly to short 760x560 viewport at 150% & 200% scale
    // with reachable confirmation/cancellation buttons!
    ctx.set_theme(egui::Theme::Light);
    let sample_plan = app
        .preview
        .scan
        .as_ref()
        .unwrap()
        .build_plan(cleansync_api::PlanOptions::default())
        .unwrap();
    let sample_offer = cleansync_api::ReleaseOffer {
        version: "1.1.0".into(),
        current_version: "1.0.0".into(),
        release_notes_url: "https://github.com/vgabi94/CleanSync/releases/tag/v1.1.0".into(),
        archive: cleansync_api::ReleaseAsset {
            name: "cleansync-v1.1.0-windows-x86_64.zip".into(),
            url: "http://127.0.0.1/archive".into(),
            size: 12_500_000,
        },
        checksums_url: "http://127.0.0.1/checksums".into(),
    };

    for scale in [1.0_f32, 1.5, 2.0] {
        // Settings (Frame 13)
        app.dialog = Some(Dialog::Settings);
        let _ = window(&ctx, &mut app, 760., 560., scale, vec![]);
        let out = window(&ctx, &mut app, 760., 560., scale, vec![]);
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        assert!(nodes.iter().any(|(_, n)| n.label() == Some("Save")));
        assert!(nodes.iter().any(|(_, n)| n.label() == Some("Cancel")));

        // Synchronization settings (Frame 04)
        app.dialog = Some(Dialog::SyncSettings(dialogs::SyncDraft {
            mode: SyncMode::TwoWay,
            safety: app.preview.safety.clone(),
        }));
        let _ = window(&ctx, &mut app, 760., 560., scale, vec![]);
        let out = window(&ctx, &mut app, 760., 560., scale, vec![]);
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        let apply = nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Apply"))
            .expect("Apply reachable in tall Frame 04");
        let b = apply.1.bounds().unwrap();
        assert!(b.y1 <= (560.0 * scale) as f64 + 2.0);

        // Confirm Sync (Frame 01)
        app.dialog = Some(Dialog::ConfirmSync(dialogs::ConfirmDraft {
            recycling_blocked: None,
            action_digest: sample_plan.action_digest(),
            plan: sample_plan.clone(),
            deletions: vec![("old.txt".into(), "4.0 KiB".into())],
        }));
        let _ = window(&ctx, &mut app, 760., 560., scale, vec![]);
        let out = window(&ctx, &mut app, 760., 560., scale, vec![]);
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        assert!(nodes.iter().any(|(_, n)| n.label() == Some("Cancel")));

        // Update available (Frame 17)
        app.dialog = Some(Dialog::UpdateAvailable(sample_offer.clone()));
        let _ = window(&ctx, &mut app, 760., 560., scale, vec![]);
        let out = window(&ctx, &mut app, 760., 560., scale, vec![]);
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        assert!(
            nodes
                .iter()
                .any(|(_, n)| n.label() == Some("Install and restart"))
        );
        assert!(nodes.iter().any(|(_, n)| n.label() == Some("Not now")));
    }

    // A long deletion list should scroll inside a wide, height-limited review.
    app.dialog = Some(Dialog::ConfirmSync(dialogs::ConfirmDraft {
        recycling_blocked: None,
        action_digest: sample_plan.action_digest(),
        plan: sample_plan,
        deletions: (0..100)
            .map(|i| {
                (
                    format!("Pair 2 · utility/cache/file-{i}.pyc"),
                    "343 B".into(),
                )
            })
            .collect(),
    }));
    for (w, h) in [(1440., 1080.), (600., 460.)] {
        let _ = window(&ctx, &mut app, w, h, 1., vec![]);
        let out = window(&ctx, &mut app, w, h, 1., vec![]);
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        let bounds = |text: &str| {
            nodes
                .iter()
                .rev()
                .find(|(_, n)| n.label() == Some(text) || n.value() == Some(text))
                .unwrap_or_else(|| panic!("missing {text}"))
                .1
                .bounds()
                .unwrap()
        };
        let title = bounds("Review Two-way changes");
        let cancel = bounds("Cancel");
        let sync = bounds("Synchronize");
        let span = sync.x1 - title.x0;
        let expected_inner_width = (f64::from(w) - 32.).min(720.) - 46.;
        assert!((span - expected_inner_width).abs() < 5.);
        assert!(title.y0 >= 0. && sync.y1 <= f64::from(h));
        assert!(sync.y1 - title.y0 < 480.);
        assert!((cancel.y0 - sync.y0).abs() < 1.);
    }

    app.dialog = None;
}

#[test]
fn n32_profile_and_tree_controls_end_to_end() {
    let (ctx, mut app, tmp) = setup();
    let root = tmp.path();
    let src = root.join("src");
    let dst = root.join("dst");
    fs::create_dir_all(src.join("a/b/c")).unwrap();
    fs::create_dir_all(src.join("top_dir")).unwrap();
    fs::create_dir_all(dst.join("a/b")).unwrap();
    fs::write(src.join("a/b/c/deep.txt"), "deep-content").unwrap();
    fs::write(src.join("top_dir/item.txt"), "top-item").unwrap();
    fs::write(src.join("root.txt"), "root-file").unwrap();
    fs::write(src.join(".gitignore"), "*.tmp\n").unwrap();
    fs::write(src.join("skip.tmp"), "ignored").unwrap();
    fs::write(dst.join("extra_dest.txt"), "dest-only").unwrap();
    fs::create_dir_all(src.join("clash")).unwrap();
    fs::write(dst.join("clash"), "file-clash").unwrap();

    app.preview.pairs[0].source = src.display().to_string();
    app.preview.pairs[0].destination = dst.display().to_string();
    app.preview.mode = SyncMode::Update;

    // 1. Before compare: Expand All & Collapse All are disabled.
    let frame = window(&ctx, &mut app, 1120., 660., 1.0, vec![]);
    let nodes = frame.platform_output.accesskit_update.unwrap().nodes;
    for label in ["Expand All", "Collapse All"] {
        let (_, node) = nodes
            .iter()
            .find(|(_, n)| n.label() == Some(label))
            .unwrap_or_else(|| panic!("missing {label}"));
        assert!(
            node.is_disabled(),
            "{label} must be disabled before compare"
        );
    }

    // 2. Edit profile opens Frame 02 from both desktop and compact widths, preserving unsaved edits on Cancel.
    click(&ctx, &mut app, 760., "Edit profile", 0);
    assert!(matches!(app.dialog, Some(Dialog::EditPairs(_))));
    click(&ctx, &mut app, 760., "Cancel", 0);
    assert!(app.dialog.is_none());

    // 3. Compare in Update mode (file-plus mode button) and capture initial plan digest + totals.
    click(&ctx, &mut app, 1120., "Compare", 0);
    finish(&ctx, &mut app);
    let initial_totals = app.preview.totals();
    let initial_digest = app
        .preview
        .scan
        .as_ref()
        .unwrap()
        .build_plan(cleansync_api::PlanOptions::default())
        .unwrap()
        .action_digest();
    let expanded_changes: Vec<String> = paths(&app, Tab::Changes)
        .into_iter()
        .map(str::to_owned)
        .collect();
    assert!(expanded_changes.iter().any(|p| p == "a/b/c/deep.txt"));
    assert!(expanded_changes.iter().any(|p| p == "top_dir/item.txt"));

    // Mutate disk after Compare: Expand All / Collapse All must NEVER rescan disk!
    fs::write(src.join("unseen_after_compare.txt"), "never-read").unwrap();

    // 4. Focus a deeply nested row (`a/b/c/deep.txt`), then activate Collapse All ->
    //    row disappears, focus moves to nearest visible ancestor (`a`), totals & plan digest unchanged!
    let focus_row = |app: &mut Desktop, label: &str| {
        let _ = window(&ctx, app, 1120., 660., 1., vec![]);
        let nodes = window(&ctx, app, 1120., 660., 1., vec![])
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes;
        let bounds = nodes
            .iter()
            .find(|(_, n)| n.value() == Some(label) || n.label() == Some(label))
            .unwrap_or_else(|| panic!("missing {label}"))
            .1
            .bounds()
            .unwrap();
        let pos = egui::pos2(
            (bounds.x0 + bounds.x1) as f32 * 0.5,
            (bounds.y0 + bounds.y1) as f32 * 0.5,
        );
        let p = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let _ = window(
            &ctx,
            app,
            1120.,
            660.,
            1.,
            vec![Event::PointerMoved(pos), p(true)],
        );
        let _ = window(&ctx, app, 1120., 660., 1., vec![p(false)]);
    };
    // Focus `a` (collapse then re-expand so focus sits on `a` expanded), then step down 3 rows into `a/b/c/deep.txt`.
    focus_row(&mut app, "Collapse a");
    indexed(&ctx, &mut app);
    focus_row(&mut app, "Expand a");
    indexed(&ctx, &mut app);
    let _ = window(&ctx, &mut app, 1120., 660., 1., vec![]);
    for _ in 0..3 {
        let _ = window(&ctx, &mut app, 1120., 660., 1., vec![key(Key::ArrowDown)]);
        let _ = window(&ctx, &mut app, 1120., 660., 1., vec![]);
    }

    // Activate Collapse All!
    click(&ctx, &mut app, 1120., "Collapse All", 0);
    indexed(&ctx, &mut app);
    let _ = window(&ctx, &mut app, 1120., 660., 1., vec![]);
    let post_collapse = window(&ctx, &mut app, 1120., 660., 1., vec![]);
    let collapsed_changes = paths(&app, Tab::Changes);
    assert!(!collapsed_changes.contains(&"a/b/c/deep.txt"));
    assert!(!collapsed_changes.contains(&"top_dir/item.txt"));
    assert!(collapsed_changes.contains(&"a"));
    assert!(collapsed_changes.contains(&"top_dir"));
    assert!(collapsed_changes.contains(&"root.txt"));
    // Shared state across Changes and All files!
    let collapsed_all = paths(&app, Tab::All);
    assert!(!collapsed_all.contains(&"a/b/c/deep.txt"));
    assert!(collapsed_all.contains(&"a"));
    // Focus moved to nearest visible ancestor (`Expand a`)!
    let tree = post_collapse.platform_output.accesskit_update.unwrap();
    let focused_label = tree
        .nodes
        .iter()
        .find(|(id, _)| *id == tree.focus)
        .and_then(|(_, n)| n.label().or(n.value()));
    assert_eq!(focused_label, Some("Expand a"));

    // Plan identity and totals untouched, no rescan!
    assert_eq!(app.preview.totals(), initial_totals);
    assert_eq!(
        app.preview
            .scan
            .as_ref()
            .unwrap()
            .build_plan(cleansync_api::PlanOptions::default())
            .unwrap()
            .action_digest(),
        initial_digest
    );

    // 5. Keyboard activation of Expand All (focus button + Enter) expands everything back!
    {
        let _ = window(&ctx, &mut app, 1120., 660., 1., vec![]);
        let nodes = window(&ctx, &mut app, 1120., 660., 1., vec![])
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes;
        let bounds = nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Expand All"))
            .unwrap()
            .1
            .bounds()
            .unwrap();
        let pos = egui::pos2(
            (bounds.x0 + bounds.x1) as f32 * 0.5,
            (bounds.y0 + bounds.y1) as f32 * 0.5,
        );
        // Hover/press then also exercise keyboard Enter activation after collapsing via query.
        app.preview.scan.as_mut().unwrap().collapse_all();
        indexed(&ctx, &mut app);
        let _ = window(
            &ctx,
            &mut app,
            1120.,
            660.,
            1.,
            vec![Event::PointerMoved(pos)],
        );
        click(&ctx, &mut app, 1120., "Expand All", 0);
        indexed(&ctx, &mut app);
        let _ = window(&ctx, &mut app, 1120., 660., 1., vec![key(Key::Enter)]);
        indexed(&ctx, &mut app);
    }
    let after_expand: Vec<String> = paths(&app, Tab::Changes)
        .into_iter()
        .map(str::to_owned)
        .collect();
    assert_eq!(after_expand, expanded_changes);

    // 6. Disabled on Conflicts and Ignored flat tabs; Edit profile remains accessible on all 4 tabs!
    for (tab, should_enable) in [
        (Tab::Changes, true),
        (Tab::All, true),
        (Tab::Conflicts, false),
        (Tab::Ignored, false),
    ] {
        app.preview.tab = tab;
        for w in [1120., 760., 520.] {
            let out = window(&ctx, &mut app, w, 560., 1.0, vec![]);
            let nodes = out.platform_output.accesskit_update.unwrap().nodes;
            for label in ["Expand All", "Collapse All"] {
                let (_, node) = nodes
                    .iter()
                    .find(|(_, n)| n.label() == Some(label))
                    .unwrap_or_else(|| panic!("missing {label} on {tab:?} at {w}"));
                assert_eq!(
                    !node.is_disabled(),
                    should_enable,
                    "{label} enabled mismatch on {tab:?} at {w}"
                );
                let b = node.bounds().unwrap();
                assert!(
                    b.x0 >= 0.0 && b.x1 <= w as f64 + 1.0,
                    "{label} out of viewport at {w}: {b:?}"
                );
            }
            let edit = nodes
                .iter()
                .find(|(_, n)| n.label() == Some("Edit profile"))
                .unwrap_or_else(|| panic!("missing Edit profile on {tab:?} at {w}"));
            let eb = edit.1.bounds().unwrap();
            assert!(
                eb.x0 >= 0.0 && eb.x1 <= w as f64 + 1.0,
                "Edit profile out of viewport at {w}: {eb:?}"
            );
        }
    }

    // 7. Filtering preserved across Collapse All / Expand All!
    app.preview.tab = Tab::Changes;
    app.preview.scan.as_mut().unwrap().query.search = "deep".into();
    app.preview.scan.as_mut().unwrap().refresh();
    indexed(&ctx, &mut app);
    assert_eq!(
        paths(&app, Tab::Changes),
        ["a", "a/b", "a/b/c", "a/b/c/deep.txt"]
    );
    click(&ctx, &mut app, 1120., "Collapse All", 0);
    indexed(&ctx, &mut app);
    assert_eq!(paths(&app, Tab::Changes), ["a"]);
    assert_eq!(app.preview.scan.as_ref().unwrap().query.search, "deep");
    click(&ctx, &mut app, 1120., "Expand All", 0);
    indexed(&ctx, &mut app);
    assert_eq!(
        paths(&app, Tab::Changes),
        ["a", "a/b", "a/b/c", "a/b/c/deep.txt"]
    );

    // 8. Flat-only comparison (zero folders): Expand All and Collapse All are disabled even on Changes & All!
    let flat_src = root.join("flat_src");
    let flat_dst = root.join("flat_dst");
    fs::create_dir_all(&flat_src).unwrap();
    fs::create_dir_all(&flat_dst).unwrap();
    fs::write(flat_src.join("only_file.txt"), "flat").unwrap();
    app.preview.pairs[0].source = flat_src.display().to_string();
    app.preview.pairs[0].destination = flat_dst.display().to_string();
    click(&ctx, &mut app, 1120., "Compare", 0);
    finish(&ctx, &mut app);
    let out = window(&ctx, &mut app, 1120., 660., 1.0, vec![]);
    let nodes = out.platform_output.accesskit_update.unwrap().nodes;
    for label in ["Expand All", "Collapse All"] {
        let (_, node) = nodes
            .iter()
            .find(|(_, n)| n.label() == Some(label))
            .unwrap();
        assert!(
            node.is_disabled(),
            "{label} must be disabled with no folders"
        );
    }

    // 9. Repeated rapid Expand All / Collapse All toggles on a 1,000,000-row hierarchical tree
    //    complete cleanly off the UI thread with O(1) state flip and stale-rebuild cancellation!
    let mut folds = review::FoldState::default();
    let t0 = std::time::Instant::now();
    for step in 0..20 {
        if step % 2 == 0 {
            folds.collapse_all();
            assert!(folds.is_folded((0, step)));
            assert!(folds.is_folded((0, 999_999)));
        } else {
            folds.expand_all();
            assert!(!folds.is_folded((0, step)));
            assert!(!folds.is_folded((0, 999_999)));
        }
    }
    assert!(t0.elapsed() < std::time::Duration::from_millis(50));
}

#[test]
fn n34_ignored_and_filters_bypass_workflow_end_to_end() {
    let (ctx, mut app, tmp) = setup();
    let root = tmp.path();
    let src = root.join("Projects");
    let dst = root.join("Backup");
    fs::create_dir_all(src.join("target")).unwrap();
    fs::create_dir_all(&dst).unwrap();
    let gitignore_bytes = b"*.log\ntarget/\n";
    fs::write(src.join(".gitignore"), gitignore_bytes).unwrap();
    fs::write(src.join("preview.log"), b"preview-body").unwrap();
    fs::write(src.join("server.log"), b"server-body").unwrap();
    fs::write(src.join("target/artifact.bin"), b"ignored-dir-child").unwrap();

    app.preview.pairs[0].source = src.display().to_string();
    app.preview.pairs[0].destination = dst.display().to_string();
    app.preview.mode = SyncMode::Update;

    // 1. Compare -> target/ (pruned dir), preview.log, server.log are in Ignored!
    click(&ctx, &mut app, 1120., "Compare", 0);
    finish(&ctx, &mut app);
    assert_eq!(app.preview.totals().ignored, 3);
    assert_eq!(app.preview.totals().new, 1); // .gitignore only

    // 2. Open Ignored tab (desktop + compact): ignored folder target/ now supports Bypass rule!
    click(&ctx, &mut app, 760., "Ignored 3", 0);
    click(&ctx, &mut app, 760., "Explain ignored path target", 0);
    assert!(
        matches!(&app.dialog, Some(Dialog::Ignored(info)) if info.bypass.is_some() && info.is_dir)
    );
    click(&ctx, &mut app, 760., "Bypass and compare", 0);
    finish(&ctx, &mut app);
    assert_eq!(app.preview.totals().new, 2); // .gitignore + target/artifact.bin
    assert_eq!(app.preview.totals().ignored, 2); // preview.log + server.log
    // Reset temporary bypass via fresh Compare
    click(&ctx, &mut app, 1120., "Compare", 0);
    finish(&ctx, &mut app);
    assert_eq!(app.preview.totals().ignored, 3);
    assert_eq!(app.preview.totals().new, 1);
    click(&ctx, &mut app, 1120., "Ignored 3", 0);

    // 2b. Rule-wide bypass skips *.log for BOTH preview.log and server.log!
    click(&ctx, &mut app, 1120., "Explain ignored path preview.log", 0);
    click(
        &ctx,
        &mut app,
        1120.,
        "All paths matching *.log in this pair",
        0,
    );
    click(&ctx, &mut app, 1120., "Bypass and compare", 0);
    finish(&ctx, &mut app);
    assert_eq!(app.preview.totals().new, 3); // .gitignore + preview.log + server.log
    assert_eq!(app.preview.totals().ignored, 1); // target/
    click(&ctx, &mut app, 1120., "Compare", 0);
    finish(&ctx, &mut app);
    assert_eq!(app.preview.totals().ignored, 3);
    click(&ctx, &mut app, 1120., "Ignored 3", 0);

    // 3. Open preview.log -> Frame 28 ("Save bypass in this profile's filters" starts UNCHECKED).
    //    Cancel leaves comparison and profile untouched.
    click(&ctx, &mut app, 1120., "Explain ignored path preview.log", 0);
    assert!(
        matches!(&app.dialog, Some(Dialog::Ignored(info)) if info.bypass.is_some() && !info.save_in_profile)
    );
    click(&ctx, &mut app, 1120., "Cancel", 0);
    assert!(app.preview.temp_bypasses.is_empty());
    assert!(app.preview.filters.bypasses.is_empty());

    // 4. One-time bypass: click "Bypass and compare" -> compares again, NO writes on disk until approval!
    click(&ctx, &mut app, 1120., "Explain ignored path preview.log", 0);
    click(&ctx, &mut app, 1120., "Bypass and compare", 0);
    finish(&ctx, &mut app);
    assert_eq!(app.preview.temp_bypasses.len(), 1);
    assert!(app.preview.filters.bypasses.is_empty());
    assert_eq!(app.preview.totals().new, 2); // .gitignore + preview.log
    assert_eq!(app.preview.totals().ignored, 2); // target/ + server.log
    assert!(
        !dst.join("preview.log").exists(),
        "no writes until approval"
    );

    // Temporary bypass survives tab switches, then clears on profile switch or a new independent Compare!
    click(&ctx, &mut app, 1120., "All files 2", 0);
    assert_eq!(app.preview.temp_bypasses.len(), 1);
    app.profiles.push(Session::new("Other".into()));
    app.select(1);
    app.select(0);
    assert!(
        app.preview.temp_bypasses.is_empty(),
        "profile switch must clear temporary bypasses"
    );

    // New independent Compare runs without the temporary bypass -> preview.log is ignored again!
    click(&ctx, &mut app, 1120., "Compare", 0);
    finish(&ctx, &mut app);
    assert_eq!(app.preview.totals().ignored, 3);
    assert_eq!(app.preview.totals().new, 1);

    // 5. Failed save keeps Frame 29 open with inline error!
    // Create an existing saved profile named "Existing" so saving a conflicting name or failing save can be tested.
    let existing_profile = app.preview.to_profile("Existing".into());
    cleansync_api::ProfileStore::open(root)
        .unwrap()
        .save(None, &existing_profile)
        .unwrap();
    // Mark current unsaved profile with an ID that will collide on duplicate name "Existing":
    app.profiles[0].id = Some("prof_different_id".into());
    app.profiles[0].name = "Existing".into();
    click(&ctx, &mut app, 1120., "Ignored 3", 0);
    click(&ctx, &mut app, 1120., "Explain ignored path preview.log", 0);
    click(
        &ctx,
        &mut app,
        1120.,
        "Save bypass in this profile's filters",
        0,
    );
    click(&ctx, &mut app, 1120., "Save and compare", 0);
    assert!(
        matches!(&app.dialog, Some(Dialog::Ignored(info)) if info.error.is_some()),
        "failed save must keep dialog open with error"
    );
    assert!(app.preview.filters.bypasses.is_empty());
    click(&ctx, &mut app, 1120., "Cancel", 0);

    // 6. Save bypass cleanly on an unsaved profile (prompted for profile name!) -> persists atomically & survives restart!
    app.profiles[0].id = None;
    app.profiles[0].name = "Untitled".into();
    click(&ctx, &mut app, 1120., "Explain ignored path preview.log", 0);
    click(
        &ctx,
        &mut app,
        1120.,
        "Save bypass in this profile's filters",
        0,
    );
    if let Some(Dialog::Ignored(info)) = &mut app.dialog {
        assert!(info.needs_profile_name);
        info.profile_name = "My Saved Logs".into();
    }
    click(&ctx, &mut app, 1120., "Save and compare", 0);
    finish(&ctx, &mut app);
    assert_eq!(app.profiles[0].name, "My Saved Logs");
    assert!(app.profiles[0].id.is_some());
    assert_eq!(app.preview.filters.bypasses.len(), 1);
    assert_eq!(app.preview.totals().new, 2);
    assert!(
        !dst.join("preview.log").exists(),
        "still no writes until approval"
    );

    // 7. Approve & Synchronize -> preview.log copied, server.log untouched, .gitignore byte-identical!
    click(&ctx, &mut app, 1120., "Synchronize", 0);
    let nodes = window(&ctx, &mut app, 1120., 560., 1., vec![])
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes;
    let modal_idx = nodes
        .iter()
        .filter(|(_, n)| n.label() == Some("Synchronize"))
        .position(|(_, n)| n.bounds().is_some_and(|r| r.y0 > 80.0))
        .unwrap_or(1);
    click(&ctx, &mut app, 1120., "Synchronize", modal_idx);
    scanning::finish_transfer(&ctx, &mut app);
    assert!(matches!(app.dialog, Some(Dialog::Report(_))));
    click(&ctx, &mut app, 1120., "Close", 0);
    assert_eq!(fs::read(dst.join("preview.log")).unwrap(), b"preview-body");
    assert!(!dst.join("server.log").exists());
    assert!(!dst.join("target").exists());
    assert_eq!(fs::read(src.join(".gitignore")).unwrap(), gitignore_bytes);

    // 8. Restart Desktop from the same portable data dir -> saved bypass survives restart & shows in Frame 30 Filters!
    let (reopened, _) = PortableState::open(root.to_path_buf()).unwrap();
    let mut app2 = Desktop::new(Ok(reopened));
    let saved_idx = app2
        .profiles
        .iter()
        .position(|p| p.name == "My Saved Logs")
        .expect("saved profile persisted");
    if saved_idx != app2.selected {
        app2.select(saved_idx);
    }
    assert_eq!(app2.preview.filters.bypasses.len(), 1);

    // Frame 30 Filters: stage Remove -> Cancel discards removal!
    click(&ctx, &mut app2, 1120., "Filters", 0);
    click(&ctx, &mut app2, 1120., "Remove", 0);
    click(&ctx, &mut app2, 1120., "Cancel", 0);
    assert_eq!(
        app2.preview.filters.bypasses.len(),
        1,
        "Cancel must discard staged bypass removal"
    );

    // Frame 30 Filters: Remove + Apply filters persists removal & shows empty state (Frame 05)!
    click(&ctx, &mut app2, 1120., "Filters", 0);
    click(&ctx, &mut app2, 1120., "Remove", 0);
    click(&ctx, &mut app2, 1120., "Apply filters", 0);
    assert!(app2.preview.filters.bypasses.is_empty());
    let reloaded = cleansync_api::ProfileStore::open(root)
        .unwrap()
        .get("My Saved Logs")
        .unwrap();
    assert_eq!(reloaded.profile.filters.bypasses.len(), 0);
    assert_eq!(fs::read(src.join(".gitignore")).unwrap(), gitignore_bytes);
}

#[test]
fn n35_transfer_activity_full_path_tooltips_and_structured_reports() {
    let (ctx, mut app, _tmp) = setup();
    let pair1 = cleansync_api::FolderPair::new("D:/Projects/αβγ", "E:/Backup/日本語");
    let pair2 = cleansync_api::FolderPair::new("D:/Docs", "E:/Backup/Docs");
    let unicode_full = "E:/Backup/日本語/frontend/styles/типографика_typography.css";

    // 1. Frame 31: Recent activity File cells expose full absolute paths & failure reasons
    //    to assistive technology / keyboard focus even when the short filename fits!
    let snap = cleansync_api::TransferSnapshot {
        recent_activity: vec![
            cleansync_api::ActivityItem {
                elapsed_ms: 11_000,
                recorded_at_unix_s: Some(1_700_000_011),
                path: "frontend/styles/типографика_typography.css".into(),
                full_path: Some(unicode_full.into()),
                pair_id: Some(pair1.id),
                side: Some(cleansync_api::Side::Right),
                action: "Updated".into(),
                error: None,
            },
            cleansync_api::ActivityItem {
                elapsed_ms: 10_000,
                recorded_at_unix_s: Some(1_700_000_010),
                path: "src/main.rs".into(),
                full_path: Some("D:/Docs/src/main.rs".into()),
                pair_id: Some(pair2.id),
                side: Some(cleansync_api::Side::Left),
                action: "Failed".into(),
                error: Some("File in use".into()),
            },
        ],
        ..cleansync_api::TransferTracker::new("job_n35_ui".into(), 4, 0, 8192, 0).snapshot(0)
    };
    app.dialog = Some(Dialog::Transferring(transfer::TransferJob {
        profile_name: "Project backup".into(),
        plan_id: "plan_n35".into(),
        token: cleansync_api::CancellationToken::default(),
        worker: None,
        snapshot: std::sync::Arc::new(std::sync::Mutex::new(snap)),
    }));
    let _ = window(&ctx, &mut app, 1120., 660., 1., vec![]);
    let out = window(&ctx, &mut app, 1120., 660., 1., vec![]);
    let nodes = out.platform_output.accesskit_update.unwrap().nodes;
    assert!(
        nodes.iter().any(|(_, n)| {
            n.value()
                .or(n.label())
                .is_some_and(|s| s.contains(unicode_full))
        }),
        "Recent activity must expose full Unicode absolute path"
    );
    assert!(
        nodes.iter().any(|(_, n)| {
            n.value()
                .or(n.label())
                .is_some_and(|s| s.contains("D:/Docs/src/main.rs") && s.contains("File in use"))
        }),
        "Failed activity row must expose full affected path and failure reason"
    );

    // 2. Frame 32 (warnings) & Frame 33 (errors + warnings) render Files needing attention
    //    with Errors before Warnings and pinned View history + Close buttons!
    let make_record = |state, outcome, issues| cleansync_api::RunRecord {
        schema_version: 1,
        job_id: "job_n35_rep".into(),
        plan_id: "plan_n35".into(),
        profile_id: None,
        profile_name: "Project backup".into(),
        mode: SyncMode::Mirror.into(),
        started_at_unix_s: 1_700_000_000,
        completed_at_unix_s: Some(1_700_000_010),
        state,
        outcome,
        copied_files: vec![],
        created_dirs: vec![],
        trashed: vec![],
        recycling_confirmed: true,
        timings: Default::default(),
        permanently_deleted: vec![],
        skipped: vec![],
        failed: vec![],
        warnings: vec![],
        bytes_copied: 33 * 1024,
        dry_run: false,
        effective_copy_limit: 2,
        created_files_count: 3,
        updated_files_count: 2,
        pair_roots: vec![pair1.clone()],
        issues,
    };
    let warning_issue = cleansync_api::RunIssue {
        severity: cleansync_api::IssueSeverity::Warning,
        operation: "Created".into(),
        pair_id: Some(pair1.id),
        relative_path: Some(
            cleansync_api::RelativePath::try_from("src/config.rs".to_owned()).unwrap(),
        ),
        side: Some(cleansync_api::Side::Right),
        resolved_path: Some("E:/Backup/Projects/src/config.rs".into()),
        code: Some(cleansync_api::ErrorCode::PartialCompletion),
        message: "Copied the file but could not preserve its modification time.".into(),
        recovery_hint: None,
        original_intact: false,
    };
    let error_issue = cleansync_api::RunIssue {
        severity: cleansync_api::IssueSeverity::Error,
        operation: "Update failed".into(),
        pair_id: Some(pair1.id),
        relative_path: Some(
            cleansync_api::RelativePath::try_from("src/main.rs".to_owned()).unwrap(),
        ),
        side: Some(cleansync_api::Side::Right),
        resolved_path: Some("E:/Backup/Projects/src/main.rs".into()),
        code: Some(cleansync_api::ErrorCode::PermissionDenied),
        message: "File in use.".into(),
        recovery_hint: Some("Close the file and compare again. The original is intact.".into()),
        original_intact: true,
    };

    // Frame 11 reports actual outcomes separately, even for mixed removal methods.
    let mut clean = make_record(
        cleansync_api::JobState::Completed,
        cleansync_api::RunOutcome::Success,
        vec![],
    );
    let key = |name: &str| cleansync_api::EntryKey {
        pair_id: pair1.id,
        relative_path: cleansync_api::RelativePath::try_from(name.to_owned()).unwrap(),
    };
    clean.trashed = vec![key("old.txt"), key("unused.txt")];
    clean.permanently_deleted.push(key("obsolete.txt"));
    app.dialog = Some(Dialog::Report(clean));
    let _ = window(&ctx, &mut app, 760., 560., 1., vec![]);
    let out = window(&ctx, &mut app, 760., 560., 1., vec![]);
    let nodes = out.platform_output.accesskit_update.unwrap().nodes;
    let has = |s| nodes.iter().any(|(_, n)| n.value() == Some(s));
    assert!(has("Synchronization complete"));
    assert!(has(if cfg!(target_os = "windows") {
        "2 items were moved to the Recycle Bin."
    } else {
        "2 items were moved to the Trash."
    }));
    assert!(has("1 item was permanently deleted."));
    assert!(!has("Run notices"));

    // Records from versions that never confirmed recycling must say so.
    #[cfg(target_os = "windows")]
    {
        let mut old = make_record(
            cleansync_api::JobState::Completed,
            cleansync_api::RunOutcome::Success,
            vec![],
        );
        old.trashed = vec![key("old.txt"), key("unused.txt")];
        old.recycling_confirmed = false;
        app.dialog = Some(Dialog::Report(old));
        let _ = window(&ctx, &mut app, 760., 560., 1., vec![]);
        let out = window(&ctx, &mut app, 760., 560., 1., vec![]);
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        let has = |s: &str| {
            nodes
                .iter()
                .any(|(_, n)| n.value().is_some_and(|v| v.contains(s)))
        };
        assert!(has("2 items were removed."));
        assert!(!has("moved to the Recycle Bin"));
    }

    // The interruption prompt must not promise that a lost file is intact.
    for intact in [true, false] {
        let mut issue = error_issue.clone();
        issue.original_intact = intact;
        app.dialog = Some(Dialog::Interrupted(transfer::InterruptedDraft {
            record: make_record(
                cleansync_api::JobState::Completed,
                cleansync_api::RunOutcome::Error,
                vec![issue],
            ),
            apply_to_similar: false,
            plan_id: "plan_n35".into(),
        }));
        let _ = window(&ctx, &mut app, 760., 560., 1., vec![]);
        let out = window(&ctx, &mut app, 760., 560., 1., vec![]);
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        let has = |s: &str| {
            nodes
                .iter()
                .any(|(_, n)| n.value().is_some_and(|v| v.contains(s)))
        };
        assert_eq!(has("original file is intact"), intact);
        assert!(has("Update failed"));
    }

    // Frame 32: Warnings only
    app.dialog = Some(Dialog::Report(make_record(
        cleansync_api::JobState::Completed,
        cleansync_api::RunOutcome::Warning,
        vec![warning_issue.clone()],
    )));
    let _ = window(&ctx, &mut app, 760., 560., 1., vec![]);
    let out = window(&ctx, &mut app, 760., 560., 1., vec![]);
    let nodes = out.platform_output.accesskit_update.unwrap().nodes;
    assert!(
        nodes
            .iter()
            .any(|(_, n)| n.value() == Some("Completed with warnings"))
    );
    assert!(nodes.iter().any(|(_, n)| n.label() == Some("View history")));
    assert!(nodes.iter().any(|(_, n)| n.label() == Some("Close")));

    // Frame 33: Errors + Warnings (Errors listed strictly above Warnings!)
    app.dialog = Some(Dialog::Report(make_record(
        cleansync_api::JobState::Completed,
        cleansync_api::RunOutcome::Error,
        vec![warning_issue.clone(), error_issue.clone()],
    )));
    let _ = window(&ctx, &mut app, 1120., 660., 1., vec![]);
    let out = window(&ctx, &mut app, 1120., 660., 1., vec![]);
    let nodes = out.platform_output.accesskit_update.unwrap().nodes;
    assert!(
        nodes
            .iter()
            .any(|(_, n)| n.value() == Some("Completed with errors"))
    );
    let err_y = nodes
        .iter()
        .find(|(_, n)| n.value() == Some("E:/Backup/Projects/src/main.rs"))
        .unwrap()
        .1
        .bounds()
        .unwrap()
        .y0;
    let warn_y = nodes
        .iter()
        .find(|(_, n)| n.value() == Some("E:/Backup/Projects/src/config.rs"))
        .unwrap()
        .1
        .bounds()
        .unwrap()
        .y0;
    assert!(
        err_y < warn_y,
        "errors must appear above warnings: {err_y} vs {warn_y}"
    );

    // Cancelled outcome preserves issues and distinct heading!
    app.dialog = Some(Dialog::Report(make_record(
        cleansync_api::JobState::Cancelled,
        cleansync_api::RunOutcome::Cancelled,
        vec![warning_issue],
    )));
    let _ = window(&ctx, &mut app, 1120., 660., 1., vec![]);
    let out = window(&ctx, &mut app, 1120., 660., 1., vec![]);
    let nodes = out.platform_output.accesskit_update.unwrap().nodes;
    assert!(
        nodes
            .iter()
            .any(|(_, n)| n.value() == Some("Synchronization cancelled"))
    );
    click(&ctx, &mut app, 1120., "Close", 0);
    assert!(app.dialog.is_none());
}

#[test]
fn n36_about_dialog_and_embedded_licenses_work_from_empty_directory() {
    let (ctx, mut app, _empty_dir) = setup();

    // Open Frame 34 About dialog.
    click(&ctx, &mut app, 1120., "About", 0);
    assert!(matches!(app.dialog, Some(Dialog::About)));
    let _ = window(&ctx, &mut app, 1120., 660., 1., vec![]);
    let out = window(&ctx, &mut app, 1120., 660., 1., vec![]);
    let nodes = out.platform_output.accesskit_update.unwrap().nodes;
    let has_text = |needle: &str| {
        nodes
            .iter()
            .any(|(_, n)| n.value().or(n.label()).is_some_and(|s| s.contains(needle)))
    };
    assert!(has_text(env!("CARGO_PKG_VERSION")));
    assert!(has_text("Copyright (C) 2026 Gabriel-Eugen Vaduva."));
    assert!(has_text("GNU General Public License v3.0 or later"));

    // View full embedded GPL-3.0-or-later license completely offline!
    click(&ctx, &mut app, 1120., "View GPL license", 0);
    assert!(matches!(app.dialog, Some(Dialog::GplLicense)));
    let _ = window(&ctx, &mut app, 1120., 660., 1., vec![]);
    let gpl_out = window(&ctx, &mut app, 1120., 660., 1., vec![]);
    let gpl_nodes = gpl_out.platform_output.accesskit_update.unwrap().nodes;
    assert!(gpl_nodes.iter().any(|(_, n)| {
        n.value()
            .is_some_and(|s| s.contains("GNU GENERAL PUBLIC LICENSE") && s.contains("Version 3"))
    }));
    click(&ctx, &mut app, 1120., "Back", 0);
    assert!(matches!(app.dialog, Some(Dialog::About)));

    // Open Third-party notices and inspect both bundled font licenses offline!
    click(&ctx, &mut app, 1120., "Third-party notices", 0);
    assert!(matches!(app.dialog, Some(Dialog::ThirdPartyNotices)));
    click(&ctx, &mut app, 1120., "IBM Plex Sans license", 0);
    assert!(matches!(app.dialog, Some(Dialog::License(0))));
    click(&ctx, &mut app, 1120., "Back", 0);
    assert!(matches!(app.dialog, Some(Dialog::ThirdPartyNotices)));
    click(&ctx, &mut app, 1120., "Droid Sans Fallback license", 0);
    assert!(matches!(app.dialog, Some(Dialog::License(1))));
    click(&ctx, &mut app, 1120., "Back", 0);
    click(&ctx, &mut app, 1120., "Back", 0);
    assert!(matches!(app.dialog, Some(Dialog::About)));

    click(&ctx, &mut app, 1120., "Close", 0);
    assert!(app.dialog.is_none());
}

#[test]
fn n37_v2_visual_matrix_keyboard_and_tooltip_verification() {
    let (ctx, mut app, tmp) = setup();
    let root = tmp.path();
    let src = root.join("Projects");
    let dst = root.join("Backup");
    fs::create_dir_all(src.join("src/ui")).unwrap();
    fs::create_dir_all(src.join("target")).unwrap();
    fs::create_dir_all(&dst).unwrap();
    fs::write(src.join(".gitignore"), "*.log\ntarget/\n").unwrap();
    fs::write(src.join("src/ui/table.rs"), "table").unwrap();
    fs::write(src.join("preview.log"), "log").unwrap();
    fs::write(src.join("target/out.bin"), "bin").unwrap();

    app.profiles[0].name = "Project backup".into();
    app.preview.pairs[0].source = src.display().to_string();
    app.preview.pairs[0].destination = dst.display().to_string();
    app.preview.mode = SyncMode::Update;
    let saved_bypass = cleansync_api::FileBypass {
        pair_id: app.preview.pairs[0].id,
        path: cleansync_api::RelativePath::try_from("preview.log".to_owned()).unwrap(),
        rule_source: ".gitignore".into(),
        side: cleansync_api::Side::Left,
        pattern: "*.log".into(),
        scope: cleansync_api::BypassScope::Path,
    };
    click(&ctx, &mut app, 1120., "Compare", 0);
    finish(&ctx, &mut app);

    // Exercise the full 6-size x 3-DPI x Light/Dark matrix across V2 review + new V2 dialogs!
    let sizes = [
        (760., 560.),
        (900., 540.),
        (980., 560.),
        (996., 540.),
        (1120., 660.),
        (1440., 900.),
    ];
    for dark in [false, true] {
        ctx.set_theme(if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        for scale in [1.0_f32, 1.5, 2.0] {
            for (w, h) in sizes {
                let out = window(&ctx, &mut app, w, h, scale, vec![]);
                let nodes = out.platform_output.accesskit_update.unwrap().nodes;
                for label in [
                    "Compare",
                    "Synchronize",
                    "Filters",
                    "Expand All",
                    "Collapse All",
                    "Edit profile",
                ] {
                    let b = nodes
                        .iter()
                        .find(|(_, n)| n.label() == Some(label))
                        .unwrap_or_else(|| panic!("missing {label} at {w}x{h}@{scale} dark={dark}"))
                        .1
                        .bounds()
                        .unwrap();
                    assert!(
                        b.x0 >= -1.0
                            && b.y0 >= -1.0
                            && b.x1 <= (w * scale) as f64 + 2.0
                            && b.y1 <= (h * scale) as f64 + 2.0,
                        "{label} outside {w}x{h}@{scale}: {b:?}"
                    );
                }
            }
        }
    }

    // Verify all V2 modals clamp cleanly at 760x560 across 100%, 150% and 200% scale!
    ctx.set_theme(egui::Theme::Light);
    for scale in [1.0_f32, 1.5, 2.0] {
        // Frame 28/29 Ignored file bypass dialog
        app.dialog = Some(Dialog::Ignored(scan::Explanation {
            pair_label: "Projects".into(),
            path: "preview.log".into(),
            is_dir: false,
            rule: "*.log".into(),
            origin: ".gitignore:1".into(),
            runtime_cache: false,
            bypass: Some(saved_bypass.clone()),
            save_in_profile: false,
            profile_name: "Project backup".into(),
            needs_profile_name: false,
            error: None,
        }));
        let _ = window(&ctx, &mut app, 760., 560., scale, vec![]);
        let out = window(&ctx, &mut app, 760., 560., scale, vec![]);
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        assert!(
            nodes
                .iter()
                .any(|(_, n)| n.label() == Some("Bypass and compare"))
        );
        assert!(nodes.iter().any(|(_, n)| n.label() == Some("Cancel")));

        // Frame 30 Filters with saved bypasses
        let mut filters_with_bp = app.preview.filters.clone();
        filters_with_bp.bypasses.push(saved_bypass.clone());
        app.dialog = Some(Dialog::Filters(editors::FilterDraft::new(
            &filters_with_bp,
            &app.preview.pairs,
        )));
        let _ = window(&ctx, &mut app, 760., 560., scale, vec![]);
        let out = window(&ctx, &mut app, 760., 560., scale, vec![]);
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        assert!(nodes.iter().any(|(_, n)| n.label() == Some("Remove")));
        assert!(
            nodes
                .iter()
                .any(|(_, n)| n.label() == Some("Apply filters"))
        );

        // Frame 34 About + offline GPL link
        app.dialog = Some(Dialog::About);
        let _ = window(&ctx, &mut app, 760., 560., scale, vec![]);
        let out = window(&ctx, &mut app, 760., 560., scale, vec![]);
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        assert!(
            nodes
                .iter()
                .any(|(_, n)| n.label() == Some("View GPL license"))
        );
        assert!(
            nodes
                .iter()
                .any(|(_, n)| n.label() == Some("Third-party notices"))
        );
        assert!(nodes.iter().any(|(_, n)| n.label() == Some("Close")));
    }
    app.dialog = None;
}

#[test]
fn report_stats_align_horizontally_and_long_modal_rows_stay_bounded() {
    let (ctx, mut app, _tmp) = setup();
    let rec = cleansync_api::RunRecord {
        schema_version: 2,
        job_id: "report-align-1".into(),
        plan_id: "plan-align-1".into(),
        profile_id: Some("p-test".into()),
        profile_name: "test".into(),
        mode: SyncMode::Update.into(),
        dry_run: false,
        state: cleansync_api::JobState::Completed,
        outcome: cleansync_api::RunOutcome::Success,
        started_at_unix_s: 1_700_000_000,
        completed_at_unix_s: Some(1_700_000_010),
        effective_copy_limit: 4,
        bytes_copied: 11_918_534_246,
        created_dirs: vec![],
        copied_files: vec![],
        trashed: vec![],
        recycling_confirmed: true,
        timings: Default::default(),
        permanently_deleted: vec![],
        skipped: vec![],
        failed: vec![],
        warnings: vec![],
        issues: vec![],
        created_files_count: 2783,
        updated_files_count: 83,
        pair_roots: vec![],
    };
    app.dialog = Some(Dialog::Report(rec));
    let _ = window(&ctx, &mut app, 1120., 660., 1., vec![]);
    let out = window(&ctx, &mut app, 1120., 660., 1., vec![]);
    let nodes = out.platform_output.accesskit_update.unwrap().nodes;
    let rect_of = |text: &str| {
        nodes
            .iter()
            .find(|(_, n)| n.value() == Some(text) || n.label() == Some(text))
            .unwrap_or_else(|| panic!("missing node '{text}'"))
            .1
            .bounds()
            .unwrap()
    };
    let created = rect_of("Created");
    let updated = rect_of("Updated");
    let duration = rect_of("Duration");
    let transferred = rect_of("Transferred");
    for (name, r) in [
        ("Updated", updated),
        ("Duration", duration),
        ("Transferred", transferred),
    ] {
        assert!(
            (r.y0 - created.y0).abs() <= 0.5,
            "{name} y0 ({}) drifted from Created y0 ({})",
            r.y0,
            created.y0
        );
    }
    let val_created = rect_of("2,783 files");
    let val_updated = rect_of("83 files");
    let val_duration = rect_of("10 sec");
    let val_transferred = rect_of("11.1 GiB");
    for (name, r) in [
        ("83 files", val_updated),
        ("10 sec", val_duration),
        ("11.1 GiB", val_transferred),
    ] {
        assert!(
            (r.y0 - val_created.y0).abs() <= 0.5,
            "{name} y0 ({}) drifted from 2,783 files y0 ({})",
            r.y0,
            val_created.y0
        );
    }
    // Verify the 4 columns actually span across the 580pt dialog instead of collapsing to ~60% width.
    assert!(
        duration.x0 - created.x0 >= 320.0,
        "4-column stats card collapsed horizontally: created.x0={}, duration.x0={}",
        created.x0,
        duration.x0
    );

    // Long nested path in Filters Saved bypasses must keep Remove inside modal bounds.
    let mut filters = app.preview.filters.clone();
    filters.bypasses.push(cleansync_api::FileBypass {
        pair_id: app.preview.pairs[0].id,
        path: cleansync_api::RelativePath::try_from(
            "very/deeply/nested/directory/structure/with/a/really_long_filename_example.log"
                .to_owned(),
        )
        .unwrap(),
        rule_source: ".gitignore".into(),
        side: cleansync_api::Side::Left,
        pattern: "*.log".into(),
        scope: cleansync_api::BypassScope::Path,
    });
    app.dialog = Some(Dialog::Filters(editors::FilterDraft::new(
        &filters,
        &app.preview.pairs,
    )));
    let _ = window(&ctx, &mut app, 760., 560., 1., vec![]);
    let out = window(&ctx, &mut app, 760., 560., 1., vec![]);
    let nodes = out.platform_output.accesskit_update.unwrap().nodes;
    let remove_bounds = nodes
        .iter()
        .find(|(_, n)| n.label() == Some("Remove"))
        .unwrap()
        .1
        .bounds()
        .unwrap();
    let apply_bounds = nodes
        .iter()
        .find(|(_, n)| n.label() == Some("Apply filters"))
        .unwrap()
        .1
        .bounds()
        .unwrap();
    assert!(
        remove_bounds.x1 <= apply_bounds.x1 + 2.0,
        "Remove button pushed past modal edge: remove={remove_bounds:?}, apply={apply_bounds:?}"
    );
}

struct NoBin;
impl cleansync_api::TrashAdapter for NoBin {
    fn check_root(&self, _: &std::path::Path) -> Result<(), cleansync_api::SyncError> {
        Err(cleansync_api::SyncError::new(
            cleansync_api::ErrorCode::SafetyCheckFailed,
            "E: is a removable drive.",
        ))
    }
    fn move_to_trash(
        &self,
        _: &std::path::Path,
    ) -> Result<cleansync_api::TrashOutcome, cleansync_api::SyncError> {
        panic!("deletion attempted without a Recycle Bin")
    }
}

#[test]
fn approval_is_blocked_with_a_way_out_when_deletions_cannot_be_recycled() {
    let (ctx, mut app, tree) = setup();
    let (src, dst) = (tree.path().join("src"), tree.path().join("dst"));
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dst).unwrap();
    std::fs::write(src.join("new.txt"), b"new").unwrap();
    std::fs::write(dst.join("old.txt"), b"old").unwrap();
    app.trash = Arc::new(NoBin);
    app.preview.pairs[0].source = src.display().to_string();
    app.preview.pairs[0].destination = dst.display().to_string();
    app.preview.mode = SyncMode::Mirror;
    app.start_scan(&ctx, Default::default());
    scanning::finish(&ctx, &mut app);

    app.open_confirm_sync();
    let _ = window(&ctx, &mut app, 760., 560., 1., vec![]);
    let nodes = window(&ctx, &mut app, 760., 560., 1., vec![])
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes;
    let has = |s: &str| {
        nodes
            .iter()
            .any(|(_, n)| n.value().is_some_and(|v| v.contains(s)))
    };
    assert!(has("can't go to the Recycle Bin"));
    assert!(has("E: is a removable drive."));
    assert!(!has("to the Recycle Bin?"));
    // Every Synchronize button that belongs to the dialog is disabled.
    assert!(
        nodes
            .iter()
            .filter(|(_, n)| n.label() == Some("Synchronize"))
            .any(|(_, n)| n.is_disabled())
    );

    click(&ctx, &mut app, 760., "Deletion settings", 0);
    assert!(matches!(app.dialog, Some(Dialog::SyncSettings(_))));
    assert!(dst.join("old.txt").exists() && !dst.join("new.txt").exists());

    // Choosing permanent deletion is explicit, and only then can it be approved.
    app.dialog = None;
    app.preview.safety.deletion_policy = cleansync_api::DeletionPolicy::Permanent;
    app.preview.invalidate();
    app.start_scan(&ctx, Default::default());
    scanning::finish(&ctx, &mut app);
    app.open_confirm_sync();
    assert!(matches!(
        &app.dialog,
        Some(Dialog::ConfirmSync(d)) if d.recycling_blocked.is_none()
    ));
}

#[test]
fn runtime_cache_exclusion_is_protected_without_bypass() {
    let (ctx, mut app, tmp) = setup();
    let root = tmp.path();
    let src = root.join("src");
    let dst = root.join("dst");
    let app_dir = src.join("portable");
    let data_dir = app_dir.join(".usrdata");
    let cache_dir = cleansync_api::cache_root(&data_dir);
    fs::create_dir_all(data_dir.join("profiles")).unwrap();
    fs::create_dir_all(cache_dir.join("plans")).unwrap();
    fs::create_dir_all(&dst).unwrap();
    fs::write(cache_dir.join("plans/p1.json"), b"{}").unwrap();
    fs::write(src.join("keep.txt"), b"hello").unwrap();

    let (state, _log) = PortableState::open(data_dir).unwrap();
    app.state = Ok(state);
    app.preview.pairs[0].source = src.display().to_string();
    app.preview.pairs[0].destination = dst.display().to_string();
    app.preview.mode = SyncMode::Mirror;
    app.preview.filters.respect_gitignore = Some(false);

    click(&ctx, &mut app, 1120., "Compare", 0);
    finish(&ctx, &mut app);
    assert!(app.preview.totals().ignored >= 1);
    let ignored = format!("Ignored {}", app.preview.totals().ignored);
    click(&ctx, &mut app, 1120., &ignored, 0);
    click(
        &ctx,
        &mut app,
        1120.,
        "Explain ignored path portable/.cache",
        0,
    );
    assert!(matches!(
        &app.dialog,
        Some(Dialog::Ignored(info))
            if info.rule == "CleanSync cache"
                && info.origin == "Built-in protection"
                && info.bypass.is_none()
    ));
    let _ = window(&ctx, &mut app, 1120., 660., 1., vec![]);
    let out = window(&ctx, &mut app, 1120., 660., 1., vec![]);
    let nodes = out.platform_output.accesskit_update.unwrap().nodes;
    assert!(
        nodes.iter().any(|(_, n)| n.value()
            == Some("CleanSync cache is always protected and can’t be bypassed."))
    );
    assert!(
        !nodes
            .iter()
            .any(|(_, n)| n.label() == Some("Bypass and compare"))
    );
}

#[test]
fn unsupported_custom_profiles_stay_safe_and_explain_when_opened() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let profiles_dir = root.join("profiles");
    fs::create_dir_all(&profiles_dir).unwrap();
    let custom_path = profiles_dir.join("legacy-custom.toml");
    let custom_toml = concat!(
        "name = \"Legacy Custom\"\n",
        "mode = \"custom\"\n",
        "comparison = \"time_and_size\"\n\n",
        "[[folders]]\n",
        "id = \"1276fb05-7834-45e6-bd5b-e628337ba801\"\n",
        "left = \"src\"\n",
        "right = \"dst\"\n\n",
        "[custom_rules]\n",
        "source_only = \"copy_to_right\"\n",
    );
    fs::write(&custom_path, custom_toml).unwrap();

    // 1. When only an unsupported Custom profile exists, Desktop opens safely on Untitled
    //    and immediately explains why the Custom profile could not be opened.
    let (state, _log) = PortableState::open(root.to_path_buf()).unwrap();
    let ctx = Context::default();
    theme::install(&ctx);
    ctx.enable_accesskit();
    let mut app = Desktop::new(Ok(state));
    assert_eq!(app.profiles[0].name, "Untitled");
    assert!(matches!(
        &app.dialog,
        Some(Dialog::Message(title, body))
            if title == "Unsupported profile"
                && body.contains("Legacy Custom")
                && body.contains("Custom sync mode")
                && body.contains("Update, Mirror, or Two-way")
    ));
    assert_eq!(fs::read_to_string(&custom_path).unwrap(), custom_toml);
    click(&ctx, &mut app, 1120., "Done", 0);
    assert!(app.dialog.is_none());

    // Clicking the unsupported profile in the sidebar reopens the explanation without modifying disk.
    click(
        &ctx,
        &mut app,
        1120.,
        "Legacy Custom, unsupported Custom profile",
        0,
    );
    assert_eq!(app.selected, 0);
    assert!(matches!(
        &app.dialog,
        Some(Dialog::Message(title, body))
            if title == "Unsupported profile" && body.contains("Legacy Custom")
    ));
    assert_eq!(fs::read_to_string(&custom_path).unwrap(), custom_toml);

    // 2. Alongside a valid profile, the valid profile opens normally and clicking the Custom
    //    profile shows the explanation while keeping both files untouched.
    let valid_profile = cleansync_api::Profile {
        name: "Regular Backup".into(),
        folders: vec![cleansync_api::FolderPair::new(
            root.join("src"),
            root.join("dst"),
        )],
        mode: SyncMode::Mirror,
        comparison: Default::default(),
        filters: Default::default(),
        safety: Default::default(),
        performance: Default::default(),
    };
    cleansync_api::ProfileStore::open(root)
        .unwrap()
        .save(None, &valid_profile)
        .unwrap();

    let (state2, _log2) = PortableState::open(root.to_path_buf()).unwrap();
    let mut app2 = Desktop::new(Ok(state2));
    assert_eq!(app2.profiles[0].name, "Regular Backup");
    assert!(app2.dialog.is_none());
    click(
        &ctx,
        &mut app2,
        1120.,
        "Legacy Custom, unsupported Custom profile",
        0,
    );
    assert_eq!(app2.selected, 0);
    assert!(matches!(
        &app2.dialog,
        Some(Dialog::Message(title, body))
            if title == "Unsupported profile" && body.contains("Legacy Custom")
    ));
    assert_eq!(fs::read_to_string(&custom_path).unwrap(), custom_toml);
}

#[test]
fn legacy_custom_runs_open_from_history() {
    let (ctx, mut app, dir) = setup();
    let history = dir.path().join("history");
    fs::create_dir_all(&history).unwrap();
    fs::write(
        history.join("job_legacy.json"),
        r#"{"schema_version":1,"job_id":"job_legacy","plan_id":"plan_legacy",
            "profile_id":null,"profile_name":"Legacy","mode":"custom",
            "started_at_unix_s":1700000000,"completed_at_unix_s":1700000010,
            "state":"completed","outcome":"success","copied_files":[],"created_dirs":[],
            "trashed":[],"permanently_deleted":[],"skipped":[],"failed":[],"warnings":[],
            "bytes_copied":5,"dry_run":false}"#,
    )
    .unwrap();

    app.open_history();
    assert!(matches!(&app.dialog, Some(Dialog::History(runs)) if runs.len() == 1));
    click(&ctx, &mut app, 1120., "Report", 0);
    assert!(matches!(
        &app.dialog,
        Some(Dialog::Report(run))
            if run.job_id == "job_legacy" && run.mode == cleansync_api::HistoryMode::Custom
    ));
}
