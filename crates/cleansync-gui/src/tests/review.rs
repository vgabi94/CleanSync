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
    // Click the modal's Synchronize button -> records human approval, runs Frame 09 transfer and shows Frame 11 Report!
    click(&ctx, &mut app, 1120., "Synchronize", 1);
    scanning::finish_transfer(&ctx, &mut app);
    assert!(
        matches!(&app.dialog, Some(Dialog::Report(rec)) if rec.copied_files.len() == 1 && rec.trashed.len() == 1)
    );
    click(&ctx, &mut app, 1120., "Done", 0);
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

    // 1. Frame 13 Settings: persist Copies per device = 4 and verify across restart!
    click(&ctx, &mut app, 1120., "Settings", 0);
    app.settings_draft.custom_mode = false;
    app.settings_draft.copy_concurrency =
        cleansync_api::CopyConcurrency::Fixed(std::num::NonZeroUsize::new(4).unwrap());
    click(&ctx, &mut app, 1120., "Done", 0);
    let (reopened_state, _) = PortableState::open(root.into()).unwrap();
    assert_eq!(
        reopened_state.settings.copy_concurrency,
        cleansync_api::CopyConcurrency::Fixed(std::num::NonZeroUsize::new(4).unwrap())
    );

    // 2. Edit & persist profile in Frame 02, then run Compare + Synchronize.
    app.preview.pairs[0].source = src.display().to_string();
    app.preview.pairs[0].destination = dst.display().to_string();
    click(&ctx, &mut app, 1120., "Edit pairs", 0);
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

    // 3. Open Frame 12 History directly from Frame 11 Report ("View history").
    click(&ctx, &mut app, 1120., "View history", 0);
    assert!(matches!(&app.dialog, Some(Dialog::History(runs)) if !runs.is_empty()));
    click(&ctx, &mut app, 1120., "Done", 0);

    // 4. Restart Desktop from the same portable data dir: profile and history survive!
    let (state2, _) = PortableState::open(root.into()).unwrap();
    let mut app2 = Desktop::new(Ok(state2));
    assert_eq!(app2.profiles[0].id.as_deref(), Some(saved_id.as_str()));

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
fn two_way_conflict_resolution_frame_08_and_custom_mode() {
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

    // Verify Frame 04 Custom mode rules UI opens cleanly.
    app.dialog = Some(Dialog::SyncSettings(dialogs::SyncDraft {
        mode: cleansync_api::SyncMode::Custom,
        custom_rules: cleansync_api::CustomRules::default(),
        safety: app.preview.safety.clone(),
    }));
    let _ = window(&ctx, &mut app, 1120., 660., 1., vec![]);
    click(&ctx, &mut app, 1120., "Apply", 0);
    assert_eq!(app.preview.mode, cleansync_api::SyncMode::Custom);
}
