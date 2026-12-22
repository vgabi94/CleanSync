use super::*;
use cleansync_api::SyncMode;
use egui::{
    Align, Align2, Button, Color32, ComboBox, FontId, Layout, Rect, RichText, Role, ScrollArea,
    Stroke,
};
use sample::{Pair, TABS};

fn toolbar_button(
    ui: &mut Ui,
    r: Rect,
    icon: Icon,
    name: &str,
    primary: bool,
    enabled: bool,
) -> bool {
    let mut button_ui = child(ui, r);
    if !enabled {
        button_ui.disable();
    }
    let response = hit(&mut button_ui, r, Role::Button, name);
    let fill = if primary {
        if response.hovered() {
            Color32::from_rgb(25, 75, 180)
        } else {
            Color32::from_rgb(34, 91, 211)
        }
    } else if response.hovered() {
        ui.visuals().selection.bg_fill
    } else {
        tint(ui)
    };
    let fg = if primary { Color32::WHITE } else { accent(ui) };
    let paint = button_ui.painter();
    paint.rect_filled(r.shrink(1.), 5, fill);
    let font = theme::bold(14.);
    let width = paint.layout_no_wrap(name.into(), font.clone(), fg).size().x;
    let x = r.center().x - (width + 24.) * 0.5;
    icon.draw(&button_ui, egui::pos2(x + 8., r.center().y), fg);
    title(
        &button_ui,
        rect(x + 24., r.top(), width + 2., r.height()),
        name,
        14.,
        fg,
    );
    response.clicked()
}

fn mode_name(mode: SyncMode) -> &'static str {
    match mode {
        SyncMode::Mirror => "Mirror",
        SyncMode::Update => "Update",
        SyncMode::TwoWay => "Two-way",
        SyncMode::Custom => "Custom",
    }
}

impl Desktop {
    fn toolbar(&mut self, ui: &mut Ui, r: Rect, compact: bool) -> f32 {
        let mut left = r.left();
        let top = r.top() + 16.;
        if compact {
            let menu = rect(left - 7., top, 32., 38.);
            let action = if self.collapsed && r.width() + 2. * PAD >= MIN_WORK + self.sidebar_width
            {
                "Restore profiles"
            } else {
                "Open profiles"
            };
            let response = hit(ui, menu, Role::Button, action);
            Icon::Menu.draw(ui, menu.center(), accent(ui));
            tip(&response, action);
            if response.clicked() {
                if self.collapsed && r.width() + 2. * PAD >= MIN_WORK + self.sidebar_width {
                    self.collapsed = false;
                } else {
                    self.drawer = true;
                }
            }
            left += 36.;
        }
        let name = &self.profiles[self.selected].name;
        let font = theme::bold(21.);
        let width = ui
            .painter()
            .layout_no_wrap(name.clone(), font.clone(), ink(ui))
            .size()
            .x;
        let actions = BUTTON * 3. + 10.;
        let wrap = r.right() - left < width.min(238.) + 16. + actions;
        let heading = rect(
            left,
            top,
            r.right() - left - if wrap { 0. } else { actions + 16. },
            38.,
        );
        let shown = fit(ui, name, &font, heading.width());
        let res = child(ui, heading)
            .with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(egui::Label::new(RichText::new(shown).font(font)).truncate())
            })
            .inner;
        tip(&res, name);
        let y = top + if wrap { 44. } else { 0. };
        let x = r.right() - actions;
        let included = self.preview.included() > 0;
        if toolbar_button(
            ui,
            rect(x, y, BUTTON, 38.),
            Icon::Compare,
            "Compare",
            false,
            included,
        ) {
            self.start_scan(ui.ctx(), Default::default());
        }
        let mode_rect = rect(x + BUTTON + 5., y, BUTTON, 38.);
        let mut mode_ui = child(ui, mode_rect);
        mode_ui.spacing_mut().interact_size.y = 38.;
        mode_ui.visuals_mut().widgets.inactive.weak_bg_fill = tint(ui);
        mode_ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::NONE;
        mode_ui.visuals_mut().widgets.inactive.fg_stroke.color = accent(ui);
        let mode = self.preview.mode;
        let arrow = if mode == SyncMode::TwoWay {
            Icon::TwoWay
        } else {
            Icon::Right
        };
        let mode_button = ComboBox::from_id_salt("sync mode")
            .width(BUTTON)
            .selected_text((
                egui::Atom::paint(vec2(24., 16.), move |ui, args| {
                    arrow.draw(ui, args.rect.center(), args.fallback_text_color);
                }),
                RichText::new(mode_name(mode))
                    .font(theme::bold(14.))
                    .color(accent(ui)),
            ))
            .show_ui(&mut mode_ui, |ui| {
                for choice in [
                    SyncMode::Update,
                    SyncMode::Mirror,
                    SyncMode::TwoWay,
                    SyncMode::Custom,
                ] {
                    ui.selectable_value(&mut self.preview.mode, choice, mode_name(choice));
                }
            })
            .response;
        ui.ctx().accesskit_node_builder(mode_button.id, |node| {
            node.set_label(format!("Synchronization mode · {}", mode_name(mode)));
        });
        if mode != self.preview.mode {
            self.preview.invalidate();
        }
        if toolbar_button(
            ui,
            rect(r.right() - BUTTON, y, BUTTON, 38.),
            Icon::Sync,
            "Synchronize",
            true,
            included && self.preview.ready && self.preview.scan.is_none(),
        ) {
            let t = self.preview.rows().totals;
            self.dialog = Some(Dialog::Message(
                "Synchronization preview".into(),
                format!(
                    "{} new files, {} updates and {} deletions.\n\nThis preview uses sample data. No files will be changed.",
                    t.new, t.updates, t.deletes
                ),
            ));
        }
        y + 42.
    }

    pub(super) fn workspace(&mut self, ui: &mut Ui, compact: bool) {
        let bounds = ui.max_rect();
        let r = bounds.shrink2(vec2(PAD, 0.));
        let y = self.toolbar(ui, r, compact);
        let stacked = pair_width(r.width()) - theme::CONTROL_HEIGHT < 180.;
        let pair_top = y + 23.;
        title(ui, rect(r.left(), y, 65., 21.), "Exclude", 12., muted(ui));
        if !stacked {
            let width = pair_width(r.width());
            for (x, name) in [
                (r.left() + 80., "Source"),
                (r.right() - width + 10., "Destination"),
            ] {
                title(ui, rect(x, y, width - 12., 21.), name, 12., muted(ui));
            }
        }
        let stride = if stacked { 68. } else { 34. };
        let max_height = (r.bottom() - pair_top - 212.).max(stride - 6.);
        let height = self
            .pairs_height
            .max(stride - 6.)
            .min(max_height)
            .min(stride * self.preview.pairs.len() as f32 - 6.);
        let area = band(r, pair_top, height);
        let changed = pair_list(ui, area, &mut self.preview.pairs, stacked, self.picker);
        if changed {
            self.preview.invalidate();
        }
        if self.preview.pairs.len() > 1 {
            let handle = band(r, area.bottom(), 6.);
            ui.painter().rect_filled(
                Rect::from_center_size(handle.center(), vec2(32., 2.)),
                1,
                ui.visuals().widgets.inactive.bg_stroke.color,
            );
            let delta = splitter(ui, handle, false, "pair splitter");
            if delta != 0. {
                self.pairs_height = (height + delta).clamp(stride - 6., max_height);
            }
        }
        let tools = band(r, area.bottom() + 6., 32.);
        if ui
            .place(
                rect(r.left() - 6., tools.top(), 94., 32.),
                Button::new((
                    Icon::Filter.atom(),
                    RichText::new("Filters")
                        .font(theme::bold(14.))
                        .color(accent(ui)),
                ))
                .frame(false),
            )
            .clicked()
        {
            self.dialog = Some(Dialog::Filters(editors::FilterDraft::new(
                &self.preview.filters,
            )));
        }
        let count = format!(
            "{} of {} {} included",
            self.preview.included(),
            self.preview.pairs.len(),
            if self.preview.pairs.len() == 1 {
                "pair"
            } else {
                "pairs"
            }
        );
        text(
            ui,
            rect(tools.right() - 290., tools.top(), 170., 32.),
            Align2::RIGHT_CENTER,
            &count,
            FontId::proportional(13.),
            muted(ui),
        );
        if ui
            .place(
                rect(r.right() - 78., tools.top(), 78., 32.),
                Button::new(RichText::new("Edit pairs").color(accent(ui))).frame(false),
            )
            .clicked()
        {
            self.dialog = Some(Dialog::EditPairs(editors::Pairs::new(self)));
        }
        let mut rows = self.preview.rows();
        let tabs = band(r, tools.bottom() + 3., 37.);
        let width = (tabs.width() / 4.).min(132.);
        for (index, (tab, name)) in TABS.iter().enumerate() {
            let slot = rect(
                tabs.left() + index as f32 * width - 4.,
                tabs.top(),
                width - 5.,
                tabs.height(),
            );
            let count = rows.totals.count(*tab);
            let active = self.preview.tab == *tab;
            let response = hit(ui, slot, Role::Tab, &format!("{name} {count}"));
            ui.ctx()
                .accesskit_node_builder(response.id, |node| node.set_selected(active));
            if response.clicked() && !active {
                self.preview.tab = *tab;
                rows = self.preview.rows();
            }
            if active || response.hovered() {
                ui.painter().rect_filled(slot.shrink(1.), 5, tint(ui));
            }
            if active {
                ui.painter()
                    .rect_filled(band(slot, slot.bottom() - 3., 3.), 1, accent(ui));
            }
            let warning = *tab == sample::Tab::Conflicts && count > 0;
            let fg = if active { accent(ui) } else { muted(ui) };
            let pending = self.preview.scan.is_some()
                && matches!(tab, sample::Tab::Changes | sample::Tab::Conflicts);
            let badge = rect(slot.right() - 37., slot.top() + 8., 31., 20.);
            let bg = if warning {
                color(ui, 0xffedc8, 0x56391b)
            } else if active {
                ui.visuals().selection.bg_fill
            } else {
                ui.visuals().panel_fill
            };
            ui.painter().rect_filled(badge, 10, bg);
            text(
                ui,
                badge,
                Align2::CENTER_CENTER,
                &if pending {
                    "—".into()
                } else {
                    badge_count(count)
                },
                theme::bold(12.),
                if warning {
                    ui.visuals().warn_fg_color
                } else {
                    fg
                },
            );
            title(ui, slot.translate(vec2(9., 0.)), name, 14., fg);
        }
        let footer = band(bounds, bounds.bottom() - 54., 54.);
        let table = band(bounds, tabs.bottom(), footer.top() - tabs.bottom());
        // The header and body share one horizontal offset on small screens.
        ScrollArea::horizontal()
            .id_salt("comparison columns")
            .auto_shrink([false, false])
            .show(&mut child(ui, table), |ui| {
                let width = table.width().max(660.);
                let (_, area) = ui.allocate_space(vec2(width, table.height()));
                self.table.show(
                    &mut child(ui, area),
                    &mut self.preview,
                    &rows,
                    compact,
                    &mut self.dialog,
                );
            });
        ui.painter().rect_filled(footer, 0, ui.visuals().panel_fill);
        let t = rows.totals;
        if let Some(scan) = &self.preview.scan {
            let line = footer.shrink2(vec2(PAD, 0.));
            let failed = scan.report.require_complete().is_err();
            let label = if failed {
                "Incomplete scan"
            } else {
                "Scan complete"
            };
            title(
                ui,
                line,
                &format!(
                    "{label}    {} {}    {} ignored",
                    t.observed,
                    if t.observed == 1 { "file" } else { "files" },
                    t.ignored
                ),
                14.,
                if failed {
                    ui.visuals().error_fg_color
                } else {
                    ink(ui)
                },
            );
            if failed
                && ui
                    .place(
                        rect(line.right() - 100., line.center().y - 15., 100., 30.),
                        Button::new("View errors"),
                    )
                    .clicked()
            {
                self.dialog = Some(Dialog::Message(
                    "Incomplete scan".into(),
                    scan.errors().unwrap(),
                ));
            }
            return;
        }
        let status = if !self.preview.ready {
            if self.preview.included() == 0 {
                "Include a folder pair to compare."
            } else {
                "Choose folders and select Compare to scan."
            }
            .into()
        } else {
            format!(
                "{} new     {} updates     {} deletions",
                t.new, t.updates, t.deletes
            )
        };
        let line = footer.shrink2(vec2(PAD, 0.));
        title(ui, line, &status, 14., ink(ui));
        if self.preview.ready {
            text(
                ui,
                line,
                Align2::RIGHT_CENTER,
                &format!("{} KB to transfer", t.kb),
                theme::bold(14.),
                accent(ui),
            );
        }
    }
}

fn badge_count(n: usize) -> String {
    if n >= 1_000_000 {
        format!("{}M", n / 1_000_000)
    } else if n >= 1000 {
        format!("{}k", n / 1000)
    } else {
        n.to_string()
    }
}

fn pair_width(width: f32) -> f32 {
    (width - 69. - 32.) * 0.5
}

pub(super) fn pair_list(
    ui: &mut Ui,
    r: Rect,
    pairs: &mut [Pair],
    stacked: bool,
    picker: controls::Picker,
) -> bool {
    let mut body = child(ui, r);
    body.spacing_mut().item_spacing.y = 6.;
    let mut changed = false;
    ScrollArea::vertical()
        .id_salt("pair rows")
        .auto_shrink([false, false])
        .show(&mut body, |ui| {
            for (index, pair) in pairs.iter_mut().enumerate() {
                let row = ui
                    .allocate_space(vec2(r.width(), if stacked { 62. } else { 28. }))
                    .1;
                let mut line = child(ui, row);
                let check = rect(row.left() + 7., row.top(), 28., 28.);
                if pair.excluded {
                    let widget = &mut line.visuals_mut().widgets.inactive;
                    widget.bg_fill = Color32::from_rgb(34, 91, 211);
                    widget.bg_stroke = Stroke::NONE;
                    widget.fg_stroke.color = Color32::WHITE;
                }
                let response = line.place(check, egui::Checkbox::without_text(&mut pair.excluded));
                changed |= response.changed();
                ui.ctx().accesskit_node_builder(response.id, |node| {
                    node.set_label(format!("Exclude pair {} for this run", index + 1))
                });
                if pair.excluded {
                    line.disable();
                }
                let width = pair_width(row.width());
                for (i, (name, path)) in [
                    ("Source", &mut pair.source),
                    ("Destination", &mut pair.destination),
                ]
                .into_iter()
                .enumerate()
                {
                    let field = if stacked {
                        let y = row.top() + i as f32 * 34.;
                        title(
                            &line,
                            rect(row.left() + 48., y, 88., 28.),
                            name,
                            12.,
                            muted(ui),
                        );
                        rect(row.left() + 138., y, row.width() - 138., 28.)
                    } else {
                        rect(
                            row.left() + 69. + i as f32 * (width + 32.),
                            row.top(),
                            width,
                            28.,
                        )
                    };
                    let mut field_ui = line.new_child(
                        egui::UiBuilder::new()
                            .scope_id(egui::Id::unique(("inline pair", index, i)))
                            .max_rect(field),
                    );
                    field_ui.set_clip_rect(field.intersect(line.clip_rect()));
                    let fill = color(ui, 0xedf3fa, 0x101b2b);
                    field_ui.painter().rect_filled(field, 4, fill);
                    let visuals = field_ui.visuals_mut();
                    visuals.text_edit_bg_color = Some(fill);
                    visuals.widgets.inactive.bg_stroke = Stroke::NONE;
                    visuals.widgets.inactive.weak_bg_fill = fill;
                    visuals.widgets.inactive.fg_stroke.color = muted(ui);
                    field_ui.spacing_mut().item_spacing.x = 0.;
                    field_ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let response = controls::folder_field(ui, name, path, picker);
                        changed |= response.changed();
                        tip(&response, path);
                        ui.ctx().accesskit_node_builder(response.id, |node| {
                            node.set_label(format!("{name} for pair {}", index + 1))
                        });
                    });
                }
            }
        });
    changed
}
