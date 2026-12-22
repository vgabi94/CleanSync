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
                ui.separator();
                if ui.button("Synchronization settings…").clicked() {
                    self.dialog = Some(Dialog::SyncSettings(dialogs::SyncDraft {
                        mode: self.preview.mode,
                        custom_rules: self.preview.custom_rules,
                        safety: self.preview.safety.clone(),
                    }));
                    ui.close();
                }
            })
            .response;
        ui.ctx().accesskit_node_builder(mode_button.id, |node| {
            node.set_label(format!("Synchronization mode · {}", mode_name(mode)));
        });
        if mode != self.preview.mode {
            self.preview.invalidate();
        }
        let can_sync = self.preview.ready
            && self
                .preview
                .scan
                .as_ref()
                .is_some_and(review::ScanView::can_plan);
        if toolbar_button(
            ui,
            rect(r.right() - BUTTON, y, BUTTON, 38.),
            Icon::Sync,
            "Synchronize",
            true,
            can_sync,
        ) {
            self.open_confirm_sync();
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
        let method = match self.preview.comparison {
            cleansync_api::Comparison::TimeAndSize => "Time and size",
            cleansync_api::Comparison::SizeOnly => "File size only",
            cleansync_api::Comparison::Blake3 => "Content hash",
            cleansync_api::Comparison::ByteByByte => "Byte by byte",
        };
        let response = ui.place(
            rect(r.left() + 92., tools.top(), 146., 32.),
            Button::new((
                Icon::Compare.atom(),
                RichText::new(method).color(accent(ui)),
                Icon::Expanded.atom(),
            ))
            .frame(false),
        );
        tip(&response, "Choose comparison method");
        if response.clicked() {
            self.dialog = Some(Dialog::Comparison(self.preview.comparison));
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
            rect(tools.right() - 240., tools.top(), 148., 32.),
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
        let totals = self.preview.totals();
        let narrow = r.width() < 648. && self.preview.scan.is_some();
        let tabs = band(r, tools.bottom() + 3., 37.);
        let reserve = if !narrow && self.preview.scan.is_some() {
            192.
        } else {
            0.
        };
        let width = ((tabs.width() - reserve) / 4.).min(132.);
        if let Some(view) = &mut self.preview.scan {
            let controls = if narrow {
                band(r, tabs.bottom(), 32.)
            } else {
                rect(
                    r.left() + width * 4. + 3.,
                    tabs.top() + 2.,
                    r.width() - width * 4. - 3.,
                    32.,
                )
            };
            if review_controls(ui, controls, view, self.preview.tab) {
                self.table.reset_scroll();
            }
        }
        for (index, (tab, name)) in TABS.iter().enumerate() {
            let slot = rect(
                tabs.left() + index as f32 * width - 4.,
                tabs.top(),
                width - 5.,
                tabs.height(),
            );
            let count = totals.count(*tab);
            let active = self.preview.tab == *tab;
            let response = hit(ui, slot, Role::Tab, &format!("{name} {count}"));
            ui.ctx()
                .accesskit_node_builder(response.id, |node| node.set_selected(active));
            if response.clicked() && !active {
                self.preview.tab = *tab;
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
                &badge_count(count),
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
        let start = tabs.bottom() + if narrow { 32. } else { 0. };
        let table = band(bounds, start, footer.top() - start);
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
                    compact,
                    &mut self.dialog,
                );
            });
        ui.painter().rect_filled(footer, 0, ui.visuals().panel_fill);
        let line = footer.shrink2(vec2(PAD, 0.));
        if let Some(view) = &self.preview.scan {
            let t = totals;
            let status = format!(
                "{} new     {} updates     {} deletions",
                t.new, t.updates, t.deletes
            );
            title(ui, line, &status, 14., ink(ui));
            if let Some(errors) = view.errors() {
                if ui
                    .place(
                        rect(line.right() - 112., line.center().y - 15., 112., 30.),
                        Button::new("View errors"),
                    )
                    .clicked()
                {
                    self.dialog = Some(Dialog::Message(
                        "Incomplete comparison".into(),
                        errors.into(),
                    ));
                }
            } else {
                let info = if view.busy() {
                    "Updating results…".into()
                } else {
                    format!("{} to transfer", review::bytes(t.bytes))
                };
                text(
                    ui,
                    line,
                    Align2::RIGHT_CENTER,
                    &info,
                    theme::bold(14.),
                    accent(ui),
                );
            }
        } else {
            let message = if self.preview.included() == 0 {
                "Include a folder pair to compare."
            } else {
                "Choose folders and select Compare."
            };
            title(ui, line, message, 14., ink(ui));
        }
    }
}

fn review_controls(ui: &mut Ui, area: Rect, view: &mut review::ScanView, tab: sample::Tab) -> bool {
    use review::Kind;
    let filter = matches!(tab, sample::Tab::Changes | sample::Tab::All);
    let search = rect(
        area.left(),
        area.top() + 2.,
        area.width() - if filter { 42. } else { 0. },
        28.,
    );
    let response = ui.place(
        search,
        egui::TextEdit::singleline(&mut view.query.search)
            .hint_text("Search paths")
            .desired_width(search.width()),
    );
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_label("Search paths"));
    if ui.memory(|m| m.top_modal_layer().is_none())
        && ui.input_mut(|i| {
            i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::COMMAND,
                egui::Key::F,
            ))
        })
    {
        response.request_focus();
    }
    let mut changed = response.changed();
    if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        view.query.search.clear();
        changed = true;
    }
    if filter {
        let mut slot = child(ui, rect(area.right() - 35., area.top() + 1., 35., 30.));
        slot.spacing_mut().button_padding = vec2(7., 6.);
        let before = view.query.filter;
        let menu = slot.menu_button(Icon::Filter.atom(), |ui| {
            for (kind, label) in [
                (None, "All actions"),
                (Some(Kind::Create), "New"),
                (Some(Kind::Update), "Updates"),
                (Some(Kind::Delete), "Deletions"),
                (Some(Kind::Same), "Identical"),
                (Some(Kind::Keep), "Preserved"),
                (Some(Kind::Conflict), "Conflicts"),
            ] {
                if ui
                    .selectable_value(&mut view.query.filter, kind, label)
                    .clicked()
                {
                    ui.close();
                }
            }
        });
        let name = "Filter by action";
        ui.ctx()
            .accesskit_node_builder(menu.response.id, |node| node.set_label(name));
        tip(&menu.response, name);
        if view.query.filter.is_some() {
            ui.painter().circle_filled(
                menu.response.rect.right_top() - vec2(2., -3.),
                4.,
                accent(ui),
            );
        }
        changed |= before != view.query.filter;
    }
    if changed {
        view.refresh();
        ui.ctx().request_repaint();
    }
    changed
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
