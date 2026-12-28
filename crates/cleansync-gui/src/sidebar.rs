use super::*;
use egui::{Align2, FontId, Role, ScrollArea};
use sample::Outcome;

impl Desktop {
    pub(super) fn select(&mut self, index: usize) {
        if let Some(unsupported) = &self.profiles[index].unsupported_custom {
            self.dialog = Some(unsupported_custom_dialog(
                &self.profiles[index].name,
                &unsupported.path,
            ));
            self.drawer = false;
            return;
        }
        self.preview.invalidate();
        self.preview.reset_exclusions();
        self.preview.clear_temp_bypasses();
        self.preview.tab = sample::Tab::Changes;
        let next = self.profiles[index].draft.take().unwrap_or_else(|| {
            Preview::empty(
                self.state
                    .as_ref()
                    .map_or(true, |s| s.settings.respect_gitignore),
            )
        });
        self.profiles[self.selected].draft = Some(std::mem::replace(&mut self.preview, next));
        self.selected = index;
        self.drawer = false;
        self.table.reset_scroll();
    }

    pub(super) fn sidebar(&mut self, ui: &mut Ui, drawer: bool) {
        let bounds = ui.max_rect();
        let x = bounds.left();
        let y = bounds.top();
        let w = bounds.width();
        let right = bounds.right();
        let age_right = right - 54.;
        let log_x = right - 27.;
        ui.painter().rect_filled(bounds, 0, ui.visuals().panel_fill);
        title(
            ui,
            rect(x + 20., y, 180., 64.),
            "CleanSync",
            22.,
            accent(ui),
        );
        let close = rect(right - 43., y + 16., 32., 32.);
        let name = if drawer {
            "Close profiles"
        } else {
            "Collapse profiles"
        };
        let button = hit(ui, close, Role::Button, name);
        tip(&button, name);
        (if drawer { Icon::Close } else { Icon::Back }).draw(ui, close.center(), muted(ui));
        if button.clicked() {
            if drawer {
                self.drawer = false;
            } else {
                self.collapsed = true;
            }
        }

        let head = rect(x + 19., y + 62., w - 36., 35.);
        title(ui, head, "Profiles", 13., muted(ui));
        text(
            ui,
            rect(age_right - 75., head.top(), 75., 35.),
            Align2::RIGHT_CENTER,
            "Last sync",
            theme::bold(13.),
            muted(ui),
        );
        text(
            ui,
            rect(log_x - 20., head.top(), 40., 35.),
            Align2::CENTER_CENTER,
            "Log",
            theme::bold(13.),
            muted(ui),
        );
        rule(ui, head);

        let now_s = self.current_unix_s();
        let history = self
            .state
            .as_ref()
            .ok()
            .and_then(|s| HistoryStore::open(&s.root).ok());
        let mut summaries = history
            .as_ref()
            .and_then(|h| h.all_profile_summaries().ok())
            .unwrap_or_default();
        // A legacy index can count a deletion approval prompt as a warning.
        // Resolve each immutable warning log once, without rewriting user history.
        if let Some(history) = &history {
            for summary in summaries.values_mut() {
                if summary.latest_log_outcome == Some(cleansync_api::RunOutcome::Warning)
                    && let Some(id) = &summary.latest_log_job_id
                {
                    let key = egui::Id::unique(("report_outcome", id));
                    let outcome = ui.data(|d| d.get_temp(key)).unwrap_or_else(|| {
                        let outcome = history
                            .load_run(id)
                            .map_or(cleansync_api::RunOutcome::Warning, |run| run.outcome);
                        ui.data_mut(|d| d.insert_temp(key, outcome));
                        outcome
                    });
                    summary.latest_log_outcome = Some(outcome);
                }
            }
        }

        let list = rect(x + 9., y + 103., w - 18., bounds.height() - 236.);
        // The bar runs in the margin, clear of the Log buttons.
        let mut list_ui = child(ui, list.with_max_x(list.right() + theme::SCROLL_BAR));
        list_ui.spacing_mut().item_spacing.y = 0.;
        ScrollArea::vertical()
            .id_salt("profiles")
            .auto_shrink([false, false])
            .show(&mut list_ui, |ui| {
                for index in 0..self.profiles.len() {
                    let row = ui
                        .allocate_space(vec2(list.width(), 38.))
                        .1
                        .shrink2(vec2(0., 1.));
                    let profile = self.profiles[index].history;
                    let name = self.profiles[index].name.clone();
                    let unsupported_path = self.profiles[index]
                        .unsupported_custom
                        .as_ref()
                        .map(|u| u.path.clone());
                    let persisted = self.profiles[index]
                        .id
                        .as_deref()
                        .and_then(|id| summaries.get(id))
                        .or_else(|| summaries.get(name.as_str()));
                    let age_owned: String;
                    let (age, overdue, outcome, log_job_id): (&str, bool, Outcome, Option<&str>) =
                        if unsupported_path.is_some() {
                            ("Unsupported", false, Outcome::Warning, None)
                        } else if let Some(p) = profile {
                            (p.age, p.overdue, p.log, None)
                        } else if let Some(sum) = persisted {
                            age_owned = sum.format_age(now_s);
                            let out = match sum.latest_log_outcome {
                                Some(cleansync_api::RunOutcome::Success) => Outcome::Success,
                                Some(cleansync_api::RunOutcome::Warning) => Outcome::Warning,
                                Some(cleansync_api::RunOutcome::Error) => Outcome::Error,
                                Some(cleansync_api::RunOutcome::Cancelled) => Outcome::Cancelled,
                                None => Outcome::Never,
                            };
                            (
                                age_owned.as_str(),
                                sum.is_overdue(now_s),
                                out,
                                sum.latest_log_job_id.as_deref(),
                            )
                        } else {
                            ("Never", false, Outcome::Never, None)
                        };
                    let selected = index == self.selected;
                    let mut row_ui = child(ui, row);
                    let row_label = if unsupported_path.is_some() {
                        format!("{name}, unsupported Custom profile")
                    } else {
                        format!("{name}, last sync {age}")
                    };
                    let select = hit(
                        &mut row_ui,
                        rect(row.left(), row.top(), row.width() - 34., row.height()),
                        Role::Button,
                        &row_label,
                    );
                    if selected || select.hovered() {
                        ui.painter().rect_filled(
                            row.shrink(1.),
                            6,
                            if selected {
                                color(ui, 0xdce9ff, 0x243f65)
                            } else {
                                tint(ui)
                            },
                        );
                    }
                    let font = if selected {
                        theme::bold(14.)
                    } else {
                        FontId::proportional(14.)
                    };
                    let title_rect = rect(x + 19., row.top(), w - 150., row.height());
                    text(
                        ui,
                        title_rect,
                        Align2::LEFT_CENTER,
                        &fit(ui, &name, &font, title_rect.width()),
                        font,
                        if selected {
                            accent(ui)
                        } else if unsupported_path.is_some() {
                            muted(ui)
                        } else {
                            ink(ui)
                        },
                    );
                    text(
                        ui,
                        rect(age_right - 72., row.top(), 72., row.height()),
                        Align2::RIGHT_CENTER,
                        age,
                        if overdue {
                            theme::bold(13.)
                        } else {
                            FontId::proportional(13.)
                        },
                        if overdue {
                            ui.visuals().error_fg_color
                        } else {
                            muted(ui)
                        },
                    );
                    let row_tip = if unsupported_path.is_some() {
                        format!("{name} · Custom sync mode is no longer supported")
                    } else {
                        format!(
                            "{name} · Last sync {age}{}",
                            if overdue { " · Overdue" } else { "" }
                        )
                    };
                    tip(&select, &row_tip);
                    let (icon, status) = match outcome {
                        Outcome::Success => (Icon::Success, "Completed successfully"),
                        Outcome::Warning => (Icon::Warning, "Completed with warnings"),
                        Outcome::Error => (Icon::Error, "Completed with errors"),
                        Outcome::Cancelled => (Icon::Dash, "Cancelled"),
                        Outcome::Never => (Icon::Dash, "No log"),
                    };
                    let log = rect(log_x - 14., row.center().y - 14., 28., 28.);
                    icon.draw(ui, log.center(), muted(ui));
                    if let Some(path) = &unsupported_path {
                        let info = format!("{name} · Unsupported Custom profile");
                        let response = hit(&mut row_ui, log, Role::Button, &info);
                        tip(&response, &info);
                        if response.clicked() {
                            self.dialog = Some(unsupported_custom_dialog(&name, path));
                            self.drawer = false;
                        }
                    } else if outcome != Outcome::Never {
                        let info = format!("{name} · {age} · {status}");
                        let response = hit(&mut row_ui, log, Role::Button, &info);
                        tip(&response, &info);
                        if response.clicked() {
                            if let Some(job_id) = log_job_id
                                && let Ok(st) = &self.state
                                && let Ok(rec) =
                                    HistoryStore::open(&st.root).and_then(|h| h.load_run(job_id))
                            {
                                self.dialog = Some(Dialog::Report(rec));
                            } else {
                                self.dialog =
                                    Some(Dialog::Message("Sample run report".into(), info));
                            }
                        }
                    }
                    if select.clicked() {
                        if let Some(path) = &unsupported_path {
                            self.dialog = Some(unsupported_custom_dialog(&name, path));
                        } else if !selected {
                            self.select(index);
                        }
                        self.drawer = false;
                    }
                }
                if ui
                    .add(
                        egui::Button::new((
                            Icon::Plus.atom(),
                            egui::RichText::new("New profile").font(theme::bold(14.)),
                        ))
                        .frame(false),
                    )
                    .clicked()
                {
                    self.dialog = Some(Dialog::NewProfile(String::new()));
                }
            });
        for (i, (icon, label)) in [
            (Icon::History, "History"),
            (Icon::Settings, "Settings"),
            (Icon::Info, "About"),
        ]
        .into_iter()
        .enumerate()
        {
            let row = rect(
                x + 10.,
                bounds.bottom() - 135. + i as f32 * 38.,
                w - 20.,
                36.,
            );
            let response = hit(ui, row, Role::Button, label);
            if response.hovered() {
                ui.painter().rect_filled(row.shrink(1.), 5, tint(ui));
            }
            icon.draw(ui, row.left_center() + vec2(18., 0.), muted(ui));
            text(
                ui,
                row.translate(vec2(37., 0.)),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(14.),
                muted(ui),
            );
            if response.clicked() {
                match i {
                    0 => self.open_history(),
                    1 => {
                        if let Ok(st) = &self.state {
                            self.settings_draft =
                                dialogs::SettingsDraft::from_settings(&st.settings);
                        }
                        self.dialog = Some(Dialog::Settings);
                    }
                    _ => self.dialog = Some(Dialog::About),
                }
            }
        }
    }
}
