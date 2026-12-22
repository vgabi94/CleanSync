use super::*;
use egui::{Align2, FontId, Key, Rect, Role, ScrollArea};
use sample::{Entry, IGNORED, Kind, Row, Rows, Tab};
use std::ops::Range;

#[derive(Default)]
pub(super) struct Table {
    pub split: f32,
    pub visible: Range<usize>,
    pub jump: Option<f32>,
    // Keep an anchor in rows, since compact and desktop rows have different heights.
    anchors: [Option<(f32, f32)>; 4],
}

impl Table {
    pub fn reset_scroll(&mut self) {
        self.anchors = [None; 4];
        self.jump = None;
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        preview: &mut Preview,
        rows: &Rows,
        compact: bool,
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
        let count = rows.len();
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
            text(ui, columns[i], align, name, theme::bold(11.5), muted(ui));
        }
        let mut body_ui = child(ui, body);
        if count == 0 {
            self.visible = 0..0;
            let msg = if !preview.ready {
                "No current scan"
            } else if preview.scan.is_some() {
                match tab {
                    Tab::Ignored => "No ignored paths",
                    Tab::All => "No included paths",
                    _ => "Scan only · Comparison is in development",
                }
            } else {
                match tab {
                    Tab::Conflicts => "No conflicts",
                    Tab::Ignored => "No ignored paths",
                    _ => "No changes",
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
        if let Some(y) = self.jump.take() {
            scroll = scroll.vertical_scroll_offset(y);
        }
        body_ui.spacing_mut().item_spacing.y = 0.;
        let result = scroll.show_rows(&mut body_ui, height, count, |ui, range| {
            let y = ui.max_rect().top();
            for (offset, index) in range.clone().enumerate() {
                let row = band(body, y + offset as f32 * height, height);
                let mut row_ui = child(ui, row);
                let cells = columns.map(|c| rect(c.left(), row.top(), c.width(), height));
                if let Some(view) = &preview.scan {
                    scanned_row(&mut row_ui, cells, view, view.rows(tab)[index], tab, dialog);
                    continue;
                }
                if rows.large {
                    let path = format!("document-{:07}.txt", index + 1);
                    let entry = Entry::new(&path, Kind::Create, Some(1), None);
                    file(&mut row_ui, cells, &entry, false);
                    continue;
                }
                match &rows.items[index] {
                    Row::Group(pair) => {
                        row_ui.painter().rect_filled(row, 0, tint(&row_ui));
                        title(
                            &row_ui,
                            row.shrink2(vec2(PAD, 0.)),
                            &preview.pairs[*pair].source,
                            14.,
                            accent(&row_ui),
                        );
                    }
                    Row::File(pair, entry) if tab == Tab::Conflicts => {
                        detail(&mut row_ui, cells, entry, dialog, *pair);
                    }
                    Row::File(pair, entry) => {
                        let key = (*pair, entry.path);
                        let folded = preview.folded.contains(&key);
                        if file(&mut row_ui, cells, entry, folded) && !preview.folded.remove(&key) {
                            preview.folded.insert(key);
                        }
                    }
                    Row::Ignored(pair, i) => {
                        let (path, pattern, origin) = IGNORED[*i];
                        let info = format!(
                            "{} · {path}\nMatched rule   {pattern}\nRule source   {origin}",
                            preview.pairs[*pair].source
                        );
                        let response = hit(&mut row_ui, row, Role::Button, &info);
                        if response.hovered() {
                            row_ui
                                .painter()
                                .rect_filled(row.shrink(1.), 0, tint(&row_ui));
                        }
                        if response.clicked() {
                            *dialog = Some(Dialog::Message("Ignored path".into(), info));
                        }
                        let ui = &row_ui;
                        let icon = if path.ends_with('/') {
                            Icon::Folder
                        } else {
                            Icon::File
                        };
                        icon.draw(ui, cells[0].left_center() + vec2(8., 0.), accent(ui));
                        for (r, value, fg) in [
                            (cells[0].translate(vec2(26., 0.)), path, ink(ui)),
                            (cells[1], pattern, muted(ui)),
                            (cells[2], origin, accent(ui)),
                        ] {
                            text(
                                ui,
                                r,
                                Align2::LEFT_CENTER,
                                value,
                                FontId::proportional(14.),
                                fg,
                            );
                        }
                        Icon::Collapsed.draw(ui, cells[2].right_center() - vec2(8., 0.), muted(ui));
                        rule(ui, row.shrink2(vec2(PAD, 0.)));
                    }
                }
            }
            range
        });
        *anchor = Some((result.state.clamped_offset().y / height, height));
        self.visible = result.inner;
    }
}

fn scanned_row(
    ui: &mut Ui,
    cells: [Rect; 5],
    view: &scan::ScanView,
    index: scan::Index,
    tab: Tab,
    dialog: &mut Option<Dialog>,
) {
    use scan::Index;
    let row = ui.max_rect();
    let pairs = &view.report.profile().folders;
    let (i, entry) = match index {
        Index::Group(i, count) => {
            let pair = &pairs[i];
            let unit = match (tab, count) {
                (Tab::Ignored, _) => "ignored",
                (_, 1) => "file",
                _ => "files",
            };
            let label = format!("Pair {} · {count} {unit}", i + 1);
            ui.painter().rect_filled(row, 0, tint(ui));
            let mut r = row.shrink2(vec2(PAD, 0.));
            title(ui, r, &label, 14., accent(ui));
            r.min.x += 158.;
            let w = (r.width() - 40.) * 0.5;
            for (x, path) in [(r.left(), &pair.left), (r.center().x + 20., &pair.right)] {
                let shown = fit(ui, &path.to_string_lossy(), &theme::bold(13.), w);
                title(ui, rect(x, r.top(), w, r.height()), &shown, 13., accent(ui));
            }
            Icon::Right.draw(ui, r.center(), accent(ui));
            tip(
                &ui.allocate_rect(row, egui::Sense::hover()),
                &format!("{label}\n{}\n{}", pair.left.display(), pair.right.display()),
            );
            return;
        }
        Index::Root(i) => (i, None),
        Index::Entry(i, j) => (i, Some(&view.report.pairs()[i].entries[j])),
    };
    let path = entry.map_or("Selected folder", |e| {
        e.key.relative_path.as_path().to_str().unwrap()
    });
    if tab == Tab::Ignored {
        let reason = entry
            .and_then(scan::exclusion)
            .or(view.report.pairs()[i].root_exclusion.as_ref())
            .unwrap();
        let info = scan::Explanation::new(&pairs[i], path.into(), reason);
        let response = hit(
            ui,
            row,
            Role::Button,
            &format!("Explain ignored path {path}"),
        );
        tip(
            &response,
            &format!("{path}\n{}\n{}", info.rule, info.origin),
        );
        if response.hovered() {
            ui.painter().rect_filled(row, 0, tint(ui));
        }
        Icon::Filter.draw(ui, cells[0].left_center() + vec2(8., 0.), muted(ui));
        for (mut cell, value, fg) in [
            (cells[0], path, ink(ui)),
            (cells[1], info.rule.as_str(), muted(ui)),
            (cells[2], info.origin.as_str(), accent(ui)),
        ] {
            if cell == cells[0] {
                cell.min.x += 24.;
            }
            cell.max.x -= 20.;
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
        Icon::Collapsed.draw(ui, cells[2].right_center() - vec2(8., 0.), muted(ui));
        if response.clicked() {
            *dialog = Some(Dialog::Ignored(info));
        }
    } else if let Some(entry) = entry {
        use cleansync_api::{EntryKind, ScanOutcome};
        for (col, state) in [(0, &entry.left), (3, &entry.right)] {
            let (icon, fg, description) = match state {
                ScanOutcome::Present { state } if state.kind == EntryKind::Directory => {
                    (Icon::Folder, accent(ui), path.into())
                }
                ScanOutcome::Present { state } => {
                    let bytes = state.size_bytes;
                    let size = if bytes < 1024 {
                        format!("{bytes} B")
                    } else {
                        let mut n = bytes as f64;
                        let mut unit = "B";
                        for u in ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"] {
                            n /= 1024.;
                            unit = u;
                            if n < 1024. {
                                break;
                            }
                        }
                        format!("{n:.1} {unit}")
                    };
                    text(
                        ui,
                        cells[col + 1],
                        Align2::RIGHT_CENTER,
                        &size,
                        FontId::proportional(12.),
                        muted(ui),
                    );
                    (Icon::File, muted(ui), format!("{path} · {bytes} bytes"))
                }
                ScanOutcome::Unreadable { message, .. } => (
                    Icon::Error,
                    ui.visuals().error_fg_color,
                    format!("{path}\n{message}"),
                ),
                ScanOutcome::Unknown => (
                    Icon::Warning,
                    ui.visuals().warn_fg_color,
                    format!("{path} · Unknown"),
                ),
                _ => continue,
            };
            let mut cell = cells[col];
            let response = ui.allocate_rect(cell, egui::Sense::hover());
            response.widget_info(|| egui::WidgetInfo::labeled(Role::Label, true, &description));
            tip(&response, &description);
            icon.draw(ui, cell.left_center() + vec2(8., 0.), fg);
            cell.min.x += 23.;
            let font = FontId::proportional(13.5);
            text(
                ui,
                cell,
                Align2::LEFT_CENTER,
                &fit(ui, path, &font, cell.width()),
                font,
                ink(ui),
            );
        }
    }
    rule(ui, row.shrink2(vec2(PAD, 0.)));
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

fn file(ui: &mut Ui, cells: [Rect; 5], entry: &Entry<'_>, folded: bool) -> bool {
    let row = ui.max_rect();
    let folder = entry.kind == Kind::Folder;
    let mut toggle = false;
    if folder {
        ui.painter()
            .rect_filled(row, 0, color(ui, 0xf5f8fc, 0x203147));
    } else {
        rule(ui, row.shrink2(vec2(PAD, 0.)));
    }
    let file_name = entry.path.rsplit('/').next().unwrap();
    let level = entry.path.matches('/').count() as f32;
    for (i, size) in [(0, entry.left), (3, entry.right)] {
        let directory = folder || (entry.kind == Kind::Conflict && size.is_none());
        if (i == 0 && entry.path == "legacy") || (!directory && size.is_none()) {
            continue;
        }
        let cell = cells[i];
        let pad = (level * 15.).min((cell.width() - 110.).max(0.));
        let icon = cell.left_center() + vec2(pad + if folder || level > 0. { 23. } else { 9. }, 0.);
        if folder {
            let response = hit(
                ui,
                cell,
                Role::Button,
                &format!(
                    "{} {}",
                    if folded { "Expand" } else { "Collapse" },
                    entry.path
                ),
            );
            tip(&response, entry.path);
            toggle |= response.clicked();
            (if folded {
                Icon::Collapsed
            } else {
                Icon::Expanded
            })
            .draw(ui, icon - vec2(18., 0.), muted(ui));
        } else {
            let response = ui.allocate_rect(cell, egui::Sense::hover());
            tip(&response, entry.path);
        }
        if directory {
            Icon::Folder.draw(ui, icon, accent(ui));
        } else {
            Icon::File.draw(ui, icon, color(ui, 0x849bbc, 0x8ba7c7));
        }
        let font = if folder {
            theme::bold(13.5)
        } else {
            FontId::proportional(13.5)
        };
        let name = rect(
            icon.x + 13.,
            cell.top(),
            cell.right() - icon.x - 16.,
            cell.height(),
        );
        let fg = match entry.kind {
            Kind::Delete => ui.visuals().error_fg_color,
            Kind::Same => muted(ui),
            _ => ink(ui),
        };
        text(
            ui,
            name,
            Align2::LEFT_CENTER,
            &fit(ui, file_name, &font, name.width()),
            font,
            fg,
        );
        if let Some(kb) = size {
            text(
                ui,
                cells[i + 1],
                Align2::RIGHT_CENTER,
                &format!("{kb} KB"),
                FontId::proportional(13.),
                muted(ui),
            );
        }
    }
    let (icon, label, fg, bg) = match entry.kind {
        Kind::Folder => return toggle,
        Kind::Create => (
            Icon::Plus,
            "Create on destination",
            color(ui, 0x00845d, 0x68e4b7),
            color(ui, 0xe0f8ed, 0x174838),
        ),
        Kind::Update => (Icon::Edit, "Update destination", accent(ui), tint(ui)),
        Kind::Delete => (
            Icon::Delete,
            "Move destination to Trash",
            ui.visuals().error_fg_color,
            color(ui, 0xffe9ee, 0x502634),
        ),
        Kind::Conflict => (
            Icon::Warning,
            "File and folder conflict",
            muted(ui),
            egui::Color32::TRANSPARENT,
        ),
        Kind::Same => (
            Icon::Equal,
            "No change",
            muted(ui),
            egui::Color32::TRANSPARENT,
        ),
    };
    let slot = Rect::from_center_size(cells[2].center(), vec2(30., 22.));
    ui.painter().rect_filled(slot, 5, bg);
    icon.draw(ui, slot.center(), fg);
    let response = ui.allocate_rect(slot, egui::Sense::focusable_noninteractive());
    let info = format!("{label} · {}", entry.path);
    response.widget_info(|| egui::WidgetInfo::labeled(Role::Label, true, &info));
    tip(&response, &info);
    false
}

fn detail(
    ui: &mut Ui,
    cells: [Rect; 5],
    entry: &Entry<'_>,
    dialog: &mut Option<Dialog>,
    pair: usize,
) {
    Icon::Warning.draw(ui, cells[0].left_center() + vec2(9., 0.), ink(ui));
    let first = cells[0].translate(vec2(27., 0.));
    title(
        ui,
        first.translate(vec2(0., -10.)),
        entry.path,
        15.,
        ink(ui),
    );
    text(
        ui,
        first.translate(vec2(0., 11.)),
        Align2::LEFT_CENTER,
        "File and folder share a name",
        FontId::proportional(13.),
        muted(ui),
    );
    for (r, size) in [(cells[1], entry.left), (cells[2], entry.right)] {
        let value = size.map_or_else(|| "Folder".to_string(), |kb| format!("File, {kb} KB"));
        text(
            ui,
            r,
            Align2::LEFT_CENTER,
            &value,
            FontId::proportional(14.),
            ink(ui),
        );
    }
    if ui
        .place(
            Rect::from_center_size(cells[3].center(), vec2(90., 30.)),
            egui::Button::new("Resolve"),
        )
        .clicked()
    {
        *dialog = Some(Dialog::Message(
            "Conflict preview".into(),
            format!(
                "Pair {} · {}\nA file and a folder share this name. This preview leaves both unchanged.",
                pair + 1,
                entry.path
            ),
        ));
    }
    rule(ui, ui.max_rect().shrink2(vec2(PAD, 0.)));
}
