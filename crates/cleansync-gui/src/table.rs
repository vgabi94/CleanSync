use super::*;
use cleansync_api::{ScanEntry, ScanOutcome};
use egui::{Align2, FontId, Key, Rect, Role, ScrollArea};
use review::{Index, Kind, ScanView, Sort};
use sample::Tab;
use std::ops::Range;

#[derive(Default)]
pub(super) struct Table {
    pub split: f32,
    pub visible: Range<usize>,
    pub jump: Option<f32>,
    focused: Option<(Tab, usize, egui::Id)>,
    focused_item: Option<(Tab, Index)>,
    last_generation: u64,
    pending_focus_restore: bool,
    // Keep an anchor in rows, since compact and desktop rows have different heights.
    anchors: [Option<(f32, f32)>; 4],
}

impl Table {
    pub fn reset_scroll(&mut self) {
        self.anchors = [None; 4];
        self.jump = None;
        self.focused = None;
        self.focused_item = None;
        self.pending_focus_restore = false;
    }

    pub fn note_tree_change(&mut self) {
        self.pending_focus_restore = true;
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        preview: &mut Preview,
        compact: bool,
        profile_name: &str,
        profile_saved: bool,
        dialog: &mut Option<Dialog>,
    ) {
        let bounds = ui.max_rect();
        let tab = preview.tab;
        let height = match tab {
            Tab::Conflicts => 66.,
            Tab::Ignored => 40.,
            _ if compact => 25.,
            _ => 26.,
        };
        let count = preview.row_count();
        let head = band(bounds, bounds.top(), 36.);
        let body = band(bounds, head.bottom(), bounds.height() - head.height());
        ui.painter()
            .rect_filled(head, 0, color(ui, 0xedf2f8, 0x203147));
        let center = bounds.center().x;
        let limit = (bounds.width() / 2. - 250.).max(0.);
        let mut split = center + self.split.clamp(-limit, limit);
        let labels: &[&str] = match tab {
            Tab::Changes | Tab::All => &["SOURCE", "SIZE", "ACTION", "DESTINATION", "SIZE"],
            Tab::Ignored => &["IGNORED PATH", "MATCHED RULE", "RULE SOURCE"],
            Tab::Conflicts => &["CONFLICT", "SOURCE", "DESTINATION", "ACTION"],
        };
        let columns = match tab {
            Tab::All | Tab::Changes => {
                let delta = splitter(
                    ui,
                    rect(split - 41., head.top(), 6., head.height()),
                    true,
                    "names",
                );
                if delta != 0. {
                    self.split = (split - center + delta).clamp(-limit, limit);
                }
                split = center + self.split.clamp(-limit, limit);
                columns(head, split)
            }
            Tab::Conflicts => detail_columns(head, true),
            Tab::Ignored => detail_columns(head, false),
        };
        for (i, &name) in labels.iter().enumerate() {
            let align = match name {
                "SIZE" => Align2::RIGHT_CENTER,
                "ACTION" => Align2::CENTER_CENTER,
                _ => Align2::LEFT_CENTER,
            };
            let mut cell = columns[i];
            let sort = match (tab, i) {
                (_, 0) => Some(Sort::Name),
                (Tab::Changes | Tab::All, 1) => Some(Sort::SourceSize),
                (Tab::Changes | Tab::All, 2) => Some(Sort::Action),
                (Tab::Changes | Tab::All, 3) => Some(Sort::Name),
                (Tab::Changes | Tab::All, 4) => Some(Sort::DestinationSize),
                _ => None,
            };
            if let (Some(view), Some(key)) = (&mut preview.scan, sort) {
                let label = match key {
                    Sort::Name => format!("Sort {name} by name"),
                    Sort::SourceSize => "Sort by source size".into(),
                    Sort::DestinationSize => "Sort by destination size".into(),
                    Sort::Action => "Sort by action".into(),
                };
                let response = hit(ui, cell, Role::Button, &label);
                tip(&response, &label);
                if response.clicked() {
                    view.query.descending = key == view.query.sort && !view.query.descending;
                    view.query.sort = key;
                    view.refresh();
                    self.reset_scroll();
                    ui.ctx().request_repaint();
                }
                if key == view.query.sort && i != 3 {
                    let x = if name == "SIZE" {
                        cell.left() + 6.
                    } else if name == "ACTION" {
                        cell.max.x -= 14.;
                        cell.right() + 6.
                    } else {
                        cell.left()
                            + ui.painter()
                                .layout_no_wrap(name.into(), theme::bold(11.5), muted(ui))
                                .size()
                                .x
                            + 12.
                    };
                    (if view.query.descending {
                        Icon::Expanded
                    } else {
                        Icon::Up
                    })
                    .draw(ui, egui::pos2(x, cell.center().y), accent(ui));
                }
            }
            text(ui, cell, align, name, theme::bold(11.5), muted(ui));
        }
        let mut body_ui = child(ui, body);
        if count == 0 {
            self.visible = 0..0;
            let msg = if !preview.ready {
                "No current scan"
            } else if preview.scan.as_ref().is_some_and(|v| {
                !v.query.search.is_empty()
                    || (v.query.filter.is_some() && matches!(tab, Tab::All | Tab::Changes))
            }) {
                "No matching paths"
            } else {
                match tab {
                    Tab::Conflicts => "No conflicts",
                    Tab::Ignored => "No ignored paths",
                    Tab::All => "No included paths",
                    Tab::Changes => "No changes",
                }
            };
            text(
                &body_ui,
                body,
                Align2::CENTER_CENTER,
                msg,
                FontId::proportional(15.),
                muted(ui),
            );
            return;
        }
        let mut scroll = ScrollArea::vertical()
            .id_salt(("comparison", tab))
            .auto_shrink([false, false]);
        let anchor = &mut self.anchors[tab as usize];
        match *anchor {
            None => scroll = scroll.vertical_scroll_offset(0.),
            Some((row, old_height)) if old_height != height => {
                scroll = scroll.vertical_scroll_offset(row * height);
            }
            _ => {}
        }
        if !ui.ctx().egui_wants_keyboard_input()
            && dialog.is_none()
            && ui.memory(|m| m.top_modal_layer().is_none())
        {
            if ui.input(|i| i.key_pressed(Key::End)) {
                self.jump = Some((count as f32 * height - body.height()).max(0.));
            }
            if ui.input(|i| i.key_pressed(Key::Home)) {
                self.jump = Some(0.);
            }
        }
        let mut focus_at = None;
        if let Some(view) = &preview.scan {
            let generation = view.generation();
            if (self.pending_focus_restore || generation != self.last_generation) && !view.busy() {
                self.last_generation = generation;
                let restoring = self.pending_focus_restore;
                self.pending_focus_restore = false;
                if restoring
                    && let Some((ftab, fitem)) = self.focused_item
                    && ftab == tab
                {
                    let rows = view.rows(tab);
                    let already_focused_same_row = self.focused.is_some_and(|(pt, idx, id)| {
                        pt == tab && ui.memory(|m| m.has_focus(id)) && rows.get(idx) == Some(&fitem)
                    });
                    if !already_focused_same_row {
                        let mut target_item = Some(fitem);
                        let mut found_pos = rows.iter().position(|r| *r == fitem);
                        if found_pos.is_none()
                            && let Index::Entry(pair_idx, mut entry_idx) = fitem
                            && let Some(pair_nodes) = view.data.nodes.get(pair_idx)
                        {
                            while entry_idx < pair_nodes.len() {
                                let parent = pair_nodes[entry_idx].parent;
                                if parent >= pair_nodes.len() {
                                    break;
                                }
                                let candidate = Index::Entry(pair_idx, parent);
                                if let Some(pos) = rows.iter().position(|r| *r == candidate) {
                                    found_pos = Some(pos);
                                    target_item = Some(candidate);
                                    break;
                                }
                                entry_idx = parent;
                            }
                        }
                        if let Some(pos) = found_pos {
                            focus_at = Some(pos);
                            self.focused_item = target_item.map(|it| (tab, it));
                            let top = anchor.map_or(0., |a| a.0 * height);
                            let y = pos as f32 * height;
                            if y < top || y + height > top + body.height() {
                                self.jump = Some(
                                    (y + height - body.height()).max(0.).min(y).max(top.min(y)),
                                );
                            }
                        }
                    }
                }
            }
        }
        if focus_at.is_none()
            && let Some((previous, index, id)) = self.focused
            && previous == tab
            && ui.memory(|m| m.has_focus(id))
            && dialog.is_none()
        {
            let next = ui.input(|k| {
                if k.key_pressed(Key::ArrowDown) {
                    Some((index + 1).min(count - 1))
                } else if k.key_pressed(Key::ArrowUp) {
                    Some(index.saturating_sub(1))
                } else if k.key_pressed(Key::Home) {
                    Some(0)
                } else if k.key_pressed(Key::End) {
                    Some(count - 1)
                } else {
                    None
                }
            });
            if let Some(mut target) = next {
                if let Some(view) = &preview.scan
                    && matches!(view.rows(tab)[target], Index::Group(..))
                {
                    target = if target < index && target > 0 {
                        target - 1
                    } else {
                        (target + 1).min(count - 1)
                    };
                }
                focus_at = Some(target);
                let top = anchor.map_or(0., |a| a.0 * height);
                let y = target as f32 * height;
                if y < top || y + height > top + body.height() {
                    self.jump = Some((y + height - body.height()).max(0.).min(y).max(top.min(y)));
                }
            }
        }
        if let Some(y) = self.jump.take() {
            scroll = scroll.vertical_scroll_offset(y);
        }
        body_ui.spacing_mut().item_spacing.y = 0.;
        let visible_right = body_ui.clip_rect().right();
        let result = scroll.show_rows(&mut body_ui, height, count, |ui, range| {
            let y = ui.max_rect().top();
            // In a narrow window the bar sits over columns that are scrolled
            // sideways. Keep a strip clear for it.
            if bounds.right() > visible_right + 0.5 && count as f32 * height > body.height() {
                let clip = ui.clip_rect();
                let right = clip.right().min(visible_right - theme::SCROLL_GUTTER);
                ui.set_clip_rect(clip.with_max_x(right));
            }
            for (offset, index) in range.clone().enumerate() {
                let row = band(body, y + offset as f32 * height, height);
                let mut row_ui = child(ui, row);
                let cells = columns.map(|c| rect(c.left(), row.top(), c.width(), height));
                #[cfg(test)]
                if preview.large {
                    title(
                        &row_ui,
                        row,
                        &format!("document-{index:07}.txt"),
                        13.,
                        ink(ui),
                    );
                    continue;
                }
                let Some(view) = &mut preview.scan else {
                    continue;
                };
                let item = view.rows(tab)[index];
                let mut tree_toggled = false;
                let Some(response) = scanned_row(
                    &mut row_ui,
                    cells,
                    view,
                    item,
                    tab,
                    profile_name,
                    profile_saved,
                    dialog,
                    &mut tree_toggled,
                ) else {
                    continue;
                };
                if tree_toggled {
                    self.pending_focus_restore = true;
                }
                if focus_at == Some(index) || response.clicked() {
                    response.request_focus();
                    self.focused_item = Some((tab, item));
                    ui.ctx().request_repaint();
                }
                if response.has_focus() {
                    if response.gained_focus() {
                        ui.ctx().request_repaint();
                    }
                    self.focused = Some((tab, index, response.id));
                    self.focused_item = Some((tab, item));
                    ui.memory_mut(|m| {
                        m.set_focus_lock_filter(
                            response.id,
                            egui::EventFilter {
                                horizontal_arrows: true,
                                vertical_arrows: true,
                                ..Default::default()
                            },
                        )
                    });
                    ui.painter().rect_stroke(
                        row.shrink(1.),
                        3,
                        egui::Stroke::new(1., accent(ui)),
                        egui::StrokeKind::Inside,
                    );
                }
            }
            range
        });
        *anchor = Some((result.state.clamped_offset().y / height, height));
        self.visible = result.inner;
    }
}

#[allow(clippy::too_many_arguments)]
fn scanned_row(
    ui: &mut Ui,
    cells: [Rect; 5],
    view: &mut ScanView,
    index: Index,
    tab: Tab,
    profile_name: &str,
    profile_saved: bool,
    dialog: &mut Option<Dialog>,
    tree_toggled: &mut bool,
) -> Option<egui::Response> {
    let row = ui.max_rect();
    let report = view.data.report.scan();
    let pairs = &report.profile().folders;
    let (i, entry) = match index {
        Index::Group(i, count) => {
            let pair = &pairs[i];
            let unit = match tab {
                Tab::Changes if count == 1 => "change",
                Tab::Changes => "changes",
                Tab::All if count == 1 => "path",
                Tab::All => "paths",
                Tab::Conflicts if count == 1 => "conflict",
                Tab::Conflicts => "conflicts",
                Tab::Ignored => "ignored",
            };
            let label = format!("Pair {} · {count} {unit}", view.data.numbers[i]);
            ui.painter().rect_filled(row, 0, tint(ui));
            let mut r = row.shrink2(vec2(PAD, 0.));
            let heading = rect(r.left(), r.top(), 188., r.height());
            title(
                ui,
                heading,
                &fit(ui, &label, &theme::bold(14.), heading.width()),
                14.,
                accent(ui),
            );
            r.min.x += 196.;
            let w = (r.width() - 40.) * 0.5;
            for (x, path) in [(r.left(), &pair.left), (r.center().x + 20., &pair.right)] {
                let shown = fit(ui, &path.to_string_lossy(), &theme::bold(13.), w);
                title(ui, rect(x, r.top(), w, r.height()), &shown, 13., accent(ui));
            }
            Icon::Right.draw(ui, r.center(), accent(ui));
            return None;
        }
        Index::Root(i) => (i, None),
        Index::Entry(i, j) => (i, Some(&report.pairs()[i].entries[j])),
    };
    let path = entry.map_or("Selected folder", |e| {
        e.key.relative_path.as_path().to_str().unwrap()
    });
    if tab == Tab::Ignored {
        let reason = entry
            .and_then(scan::exclusion)
            .or(report.pairs()[i].root_exclusion.as_ref())
            .unwrap();
        let is_dir = match index {
            Index::Entry(pi, ej) => {
                view.data.ignored_dirs.contains(&(pi, ej))
                    || entry
                        .is_none_or(|e| review::directory(&e.left) || review::directory(&e.right))
            }
            _ => true,
        };
        let bypass = entry.and_then(|e| {
            scan::eligible_file_bypass(&pairs[i], e, is_dir, report.profile().mode, reason)
        });
        let needs_name = !profile_saved;
        let initial_name = if profile_saved || profile_name != "Untitled" {
            profile_name.to_owned()
        } else {
            String::new()
        };
        let info = scan::Explanation::new(
            &pairs[i],
            view.data.numbers[i],
            path.into(),
            is_dir,
            reason,
            bypass,
            initial_name,
            needs_name,
        );
        let eligible = info.bypass.is_some();
        let response = hit(
            ui,
            row,
            Role::Button,
            &format!("Explain ignored path {path}"),
        );
        if response.hovered() {
            ui.painter().rect_filled(row, 0, tint(ui));
        }
        if is_dir {
            Icon::Folder.draw(ui, cells[0].left_center() + vec2(8., 0.), accent(ui));
        } else {
            Icon::File.draw(
                ui,
                cells[0].left_center() + vec2(8., 0.),
                color(ui, 0x849bbc, 0x8ba7c7),
            );
        }
        let shown_path = if is_dir && entry.is_some() {
            format!("{path}/")
        } else {
            path.to_owned()
        };
        let bypass_reserve = if eligible { 102. } else { 20. };
        for (idx_col, (mut cell, value, fg)) in [
            (cells[0], shown_path.as_str(), ink(ui)),
            (cells[1], info.rule.as_str(), muted(ui)),
            (cells[2], info.origin.as_str(), accent(ui)),
        ]
        .into_iter()
        .enumerate()
        {
            if idx_col == 0 {
                cell.min.x += 24.;
                cell.max.x -= 12.;
            } else if idx_col == 2 {
                cell.max.x -= bypass_reserve;
            } else {
                cell.max.x -= 12.;
            }
            let font = FontId::proportional(14.);
            text(
                ui,
                cell,
                Align2::LEFT_CENTER,
                &fit(ui, value, &font, cell.width()),
                font,
                fg,
            );
        }
        if eligible {
            let bypass_rect = rect(cells[2].right() - 96., row.top(), 78., row.height());
            text(
                ui,
                bypass_rect,
                Align2::RIGHT_CENTER,
                "Bypass rule",
                theme::bold(13.),
                accent(ui),
            );
        }
        Icon::Collapsed.draw(ui, cells[2].right_center() - vec2(8., 0.), muted(ui));
        if response.clicked() {
            *dialog = Some(Dialog::Ignored(info));
        }
        rule(ui, row.shrink2(vec2(PAD, 0.)));
        return Some(response);
    }
    let Index::Entry(i, j) = index else {
        return None;
    };
    let entry = entry.unwrap();
    let node = view.data.nodes[i][j];
    if tab == Tab::Conflicts {
        let resolved = view.resolutions.get(&(i, j)).copied();
        let mode = report.profile().mode;
        return Some(detail(
            ui,
            cells,
            entry,
            node,
            dialog,
            i,
            j,
            view.data.numbers[i],
            mode,
            resolved,
        ));
    }
    let folded = view.query.folds.is_folded((i, j));
    let skipped = view.skipped.contains(&(i, j));
    let policy = report.profile().safety.deletion_policy;
    let (response, toggle_fold, toggle_skip) =
        file(ui, cells, entry, node, folded, skipped, policy);
    if toggle_fold {
        view.toggle_folder(i, j);
        *tree_toggled = true;
        ui.ctx().request_repaint();
    }
    if toggle_skip {
        if !view.skipped.remove(&(i, j)) {
            view.skipped.insert((i, j));
        }
        ui.ctx().request_repaint();
    }
    response
}

fn columns(r: Rect, mid: f32) -> [Rect; 5] {
    let size = 66.;
    let bottom = r.top();
    let h = r.height();
    let name_width = mid - r.left() - PAD - 48. - size;
    [
        rect(r.left() + PAD, bottom, name_width, h),
        rect(mid - 56. - size, bottom, size - 6., h),
        rect(mid - 35., bottom, 70., h),
        rect(mid + 48., bottom, r.right() - PAD - size - mid - 48., h),
        rect(r.right() - PAD - size, bottom, size, h),
    ]
}

fn detail_columns(r: Rect, conflict: bool) -> [Rect; 5] {
    let inner = r.shrink2(vec2(PAD, 0.));
    let shares = if conflict {
        [0.4, 0.2, 0.23, 0.17, 0.]
    } else {
        [0.37, 0.31, 0.32, 0., 0.]
    };
    let mut x = inner.left();
    shares.map(|fraction| {
        let width = fraction * inner.width();
        let cell = rect(x, inner.top(), width, inner.height());
        x += width;
        cell
    })
}

fn file(
    ui: &mut Ui,
    cells: [Rect; 5],
    entry: &ScanEntry,
    node: review::Node,
    folded: bool,
    skipped: bool,
    policy: cleansync_api::DeletionPolicy,
) -> (Option<egui::Response>, bool, bool) {
    let row = ui.max_rect();
    let path = entry.key.relative_path.as_path().to_str().unwrap();
    let name = path.rsplit('/').next().unwrap();
    let level = path.matches('/').count() as f32;
    let branch = node.branch && node.kind == Kind::Folder;
    let mut focus = None;
    let mut toggle = false;
    if node.kind == Kind::Folder {
        ui.painter()
            .rect_filled(row, 0, color(ui, 0xf5f8fc, 0x203147));
    } else {
        rule(ui, row.shrink2(vec2(PAD, 0.)));
    }
    for (col, state) in [(0, &entry.left), (3, &entry.right)] {
        if matches!(state, ScanOutcome::Missing) {
            continue;
        }
        let cell = cells[col];
        let folder = review::directory(state);
        let pad = (level * 15.).min((cell.width() - 110.).max(0.));
        let icon = cell.left_center() + vec2(pad + if branch || level > 0. { 23. } else { 9. }, 0.);
        if branch {
            let label = format!("{} {path}", if folded { "Expand" } else { "Collapse" });
            let response = hit(ui, cell, Role::Button, &label);
            toggle |= response.clicked()
                || (response.has_focus()
                    && ui.input(|i| {
                        i.key_pressed(if folded {
                            Key::ArrowRight
                        } else {
                            Key::ArrowLeft
                        })
                    }));
            if focus.is_none() || response.has_focus() || response.clicked() {
                focus = Some(response);
            }
            (if folded {
                Icon::Collapsed
            } else {
                Icon::Expanded
            })
            .draw(ui, icon - vec2(18., 0.), muted(ui));
        } else {
            let response = ui.allocate_rect(cell, egui::Sense::hover());
            let description = format!("{path} · {}", describe(state));
            response.widget_info(|| egui::WidgetInfo::labeled(Role::Label, true, &description));
        }
        if folder {
            Icon::Folder.draw(ui, icon, accent(ui));
        } else if matches!(state, ScanOutcome::Unknown | ScanOutcome::Unreadable { .. }) {
            Icon::Warning.draw(ui, icon, muted(ui));
        } else {
            Icon::File.draw(ui, icon, color(ui, 0x849bbc, 0x8ba7c7));
        }
        let font = if folder {
            theme::bold(13.5)
        } else {
            FontId::proportional(13.5)
        };
        let name_cell = rect(
            icon.x + 13.,
            cell.top(),
            cell.right() - icon.x - 22.,
            cell.height(),
        );
        let fg = match node.kind {
            Kind::Delete => ui.visuals().error_fg_color,
            Kind::Same | Kind::Keep => muted(ui),
            _ => ink(ui),
        };
        text(
            ui,
            name_cell,
            Align2::LEFT_CENTER,
            &fit(ui, name, &font, name_cell.width()),
            font,
            fg,
        );
        if let Some(n) = review::size(state) {
            let size = review::bytes(n);
            let font = FontId::proportional(12.);
            text(
                ui,
                cells[col + 1],
                Align2::RIGHT_CENTER,
                &fit(ui, &size, &font, cells[col + 1].width()),
                font,
                muted(ui),
            );
        }
    }
    let clear = egui::Color32::TRANSPARENT;
    let actionable = node.kind.changes();
    let delete_label = match policy {
        cleansync_api::DeletionPolicy::Trash => "Move destination to Trash",
        cleansync_api::DeletionPolicy::Permanent => "Permanently delete on destination",
    };
    let (icon, label, fg, bg) = if skipped && actionable {
        (Icon::Dash, "Skipped (override)", muted(ui), clear)
    } else {
        let to_left = node.target == Some(cleansync_api::Side::Left);
        match node.kind {
            Kind::Folder if branch => return (focus, toggle, false),
            Kind::Folder | Kind::Same => (Icon::Equal, "No change", muted(ui), clear),
            Kind::Create => (
                Icon::Plus,
                if to_left {
                    "Create on source"
                } else {
                    "Create on destination"
                },
                color(ui, 0x00845d, 0x68e4b7),
                color(ui, 0xe0f8ed, 0x174838),
            ),
            Kind::Update => (
                Icon::Edit,
                if to_left {
                    "Update source"
                } else {
                    "Update destination"
                },
                accent(ui),
                tint(ui),
            ),
            Kind::Delete => (
                Icon::Delete,
                if to_left {
                    match policy {
                        cleansync_api::DeletionPolicy::Trash => "Move source to Trash",
                        cleansync_api::DeletionPolicy::Permanent => "Permanently delete on source",
                    }
                } else {
                    delete_label
                },
                ui.visuals().error_fg_color,
                color(ui, 0xffe9ee, 0x502634),
            ),
            Kind::Conflict => (Icon::Warning, review::problem(node), muted(ui), clear),
            Kind::Keep => (Icon::Dash, "Preserve destination", muted(ui), clear),
            Kind::Ignored => unreachable!(),
        }
    };
    let slot = Rect::from_center_size(cells[2].center(), vec2(30., 22.));
    ui.painter().rect_filled(slot, 5, bg);
    icon.draw(ui, slot.center(), fg);
    let sense = if actionable {
        egui::Sense::click()
    } else {
        egui::Sense::focusable_noninteractive()
    };
    let mut response = ui.allocate_rect(slot, sense);
    if actionable {
        response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    let info = format!("{label} · {path}");
    response.widget_info(|| egui::WidgetInfo::labeled(Role::Label, true, &info));
    let toggle_skip = actionable && response.clicked();
    (Some(response), false, toggle_skip)
}

fn describe(state: &ScanOutcome) -> String {
    match state {
        ScanOutcome::Present { .. } => review::size(state).map_or_else(
            || "Folder".into(),
            |n| format!("File, {}", review::bytes(n)),
        ),
        ScanOutcome::Missing => "Missing".into(),
        ScanOutcome::Unknown => "Unknown".into(),
        ScanOutcome::Excluded { .. } => "Protected".into(),
        ScanOutcome::Unreadable { .. } => "Unreadable".into(),
    }
}

#[allow(clippy::too_many_arguments)]
fn detail(
    ui: &mut Ui,
    cells: [Rect; 5],
    entry: &ScanEntry,
    node: review::Node,
    dialog: &mut Option<Dialog>,
    pair_idx: usize,
    entry_idx: usize,
    pair: usize,
    mode: cleansync_api::SyncMode,
    resolved: Option<cleansync_api::Action>,
) -> egui::Response {
    let path = entry.key.relative_path.as_path().to_str().unwrap();
    let problem = review::problem(node);
    Icon::Warning.draw(ui, cells[0].left_center() + vec2(9., 0.), ink(ui));
    let mut first = cells[0];
    first.min.x += 27.;
    first.max.x -= 8.;
    let font = theme::bold(15.);
    title(
        ui,
        first.translate(vec2(0., -10.)),
        &fit(ui, path, &font, first.width()),
        15.,
        ink(ui),
    );
    let font = FontId::proportional(13.);
    text(
        ui,
        first.translate(vec2(0., 11.)),
        Align2::LEFT_CENTER,
        &fit(ui, problem, &font, first.width()),
        font,
        muted(ui),
    );
    let left = describe(&entry.left);
    let right = describe(&entry.right);
    for (r, value) in [(cells[1], &left), (cells[2], &right)] {
        let font = FontId::proportional(14.);
        text(
            ui,
            r,
            Align2::LEFT_CENTER,
            &fit(ui, value, &font, r.width() - 6.),
            font,
            ink(ui),
        );
    }
    let btn_text = match resolved {
        Some(cleansync_api::Action::Skip) => "Skipped",
        Some(cleansync_api::Action::Create {
            target: cleansync_api::Side::Right,
        })
        | Some(cleansync_api::Action::Update {
            target: cleansync_api::Side::Right,
        }) => "To dest",
        Some(cleansync_api::Action::Create {
            target: cleansync_api::Side::Left,
        })
        | Some(cleansync_api::Action::Update {
            target: cleansync_api::Side::Left,
        }) => "To source",
        _ => "Resolve",
    };
    let response = ui.place(
        Rect::from_center_size(cells[3].center(), vec2(90., 30.)),
        egui::Button::new(btn_text),
    );
    let label = format!("Resolve {path}");
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_label(label));
    if response.clicked() {
        let structural = node.origin == Some(cleansync_api::ConflictOrigin::Ancestor)
            || matches!(
                node.diff,
                cleansync_api::Difference::Ambiguous {
                    reason: cleansync_api::ConflictReason::NameCollision
                        | cleansync_api::ConflictReason::TypeMismatch
                } | cleansync_api::Difference::Inaccessible
                    | cleansync_api::Difference::Unknown
            );
        let left_present = matches!(entry.left, ScanOutcome::Present { .. });
        let right_present = matches!(entry.right, ScanOutcome::Present { .. });
        let can_replace_dest = !structural && left_present;
        let can_replace_source = !structural
            && right_present
            && matches!(
                mode,
                cleansync_api::SyncMode::TwoWay | cleansync_api::SyncMode::Custom
            );
        let choice = match resolved {
            Some(cleansync_api::Action::Create {
                target: cleansync_api::Side::Right,
            })
            | Some(cleansync_api::Action::Update {
                target: cleansync_api::Side::Right,
            }) => dialogs::ConflictChoice::ReplaceDestination,
            Some(cleansync_api::Action::Create {
                target: cleansync_api::Side::Left,
            })
            | Some(cleansync_api::Action::Update {
                target: cleansync_api::Side::Left,
            }) => dialogs::ConflictChoice::ReplaceSource,
            _ => dialogs::ConflictChoice::Skip,
        };
        *dialog = Some(Dialog::Conflict(dialogs::ConflictDraft {
            pair_idx,
            entry_idx,
            pair_number: pair,
            path: path.into(),
            problem: problem.into(),
            left_detail: left,
            right_detail: right,
            can_replace_dest,
            can_replace_source,
            choice,
        }));
    }
    rule(ui, ui.max_rect().shrink2(vec2(PAD, 0.)));
    response
}
