//! The sign-in screen.

use crate::gui::prelude::*;

impl App {
    pub(crate) fn sign_out(&mut self) {
        if let Some(c) = self.creds.take() {
            self.rt.spawn(async move { api::sign_out(&c).await });
        }
        Credentials::delete();
        self.screen = Screen::Login;
    }

    pub(crate) fn login_screen(&mut self, ui: &mut Ui) {
        let busy = self.login_task.is_some();
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(44.0);
                logo(ui, 34.0);
                ui.add_space(4.0);
                ui.label(RichText::new("Podcast studio").font(theme::regular(15.0)).color(MUTED));
                ui.add_space((ui.available_height() * 0.08).clamp(20.0, 90.0));

                theme::card().show(ui, |ui| {
                    ui.set_width(420.0);
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        ui.label(RichText::new("Log In").font(theme::serif(30.0)).color(INK));
                        ui.add_space(14.0);

                        label(ui, "Email");
                        let email = text_field(ui, &mut self.email, "", false, !busy);
                        ui.add_space(10.0);

                        ui.horizontal(|ui| {
                            label(ui, "Password");
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if link(ui, "Forgot password?").clicked() {
                                    ui.ctx().open_url(egui::OpenUrl::new_tab(format!(
                                        "{}/auth/signin",
                                        self.settings.web_url.trim_end_matches('/')
                                    )));
                                }
                            });
                        });
                        let pw = text_field(ui, &mut self.password, "", true, !busy);
                        ui.add_space(18.0);

                        let enter =
                            (email.lost_focus() || pw.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let width = ui.available_width();
                        let submit = primary_button(ui, if busy { "Logging in…" } else { "Log in" }, width, !busy)
                            .clicked()
                            || enter;
                        if submit && !busy && !(self.email.contains('@') && !self.password.is_empty()) {
                            self.login_error = Some("Enter your email and password.".into());
                        } else if submit && !busy {
                            let (api_url, email, password) =
                                (self.settings.api_url.clone(), self.email.trim().to_string(), self.password.clone());
                            self.login_error = None;
                            self.login_task = Some(Task::spawn(&self.rt, ui.ctx(), async move {
                                api::login(&api_url, &email, &password).await
                            }));
                        }
                        if let Some(err) = &self.login_error {
                            ui.add_space(6.0);
                            ui.label(RichText::new(err).font(theme::regular(13.0)).color(LIVE));
                        }

                        ui.add_space(6.0);
                        or_divider(ui);
                        ui.add_space(6.0);
                        if secondary_button(ui, "Continue without an account", width, !busy).clicked() {
                            self.direct_mode = true;
                            self.settings.direct_mode = true;
                            self.settings.destinations.truncate(1);
                            let _ = self.settings.save();
                            self.screen = Screen::Studio;
                        }
                    });
                });

                ui.add_space(18.0);
                ui.horizontal(|ui| {
                    let w = 260.0;
                    ui.add_space((ui.available_width() - w).max(0.0) / 2.0);
                    ui.label(RichText::new("Don't have an account?").font(theme::regular(14.0)).color(MUTED));
                    if ui
                        .add(
                            egui::Label::new(RichText::new("Sign up").font(theme::medium(14.0)).color(INK))
                                .sense(egui::Sense::click()),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(format!(
                            "{}/auth/signup",
                            self.settings.web_url.trim_end_matches('/')
                        )));
                    }
                });

                ui.add_space(10.0);
                if self.editing_server {
                    ui.scope(|ui| {
                        ui.set_max_width(420.0);
                        hint(ui, "StreamXT API");
                        text_field(ui, &mut self.settings.api_url, "http://localhost:4000", false, true);
                        hint(ui, "StreamXT web app (guest links point here)");
                        text_field(ui, &mut self.settings.web_url, "http://localhost:3000", false, true);
                        hint(ui, "StreamXT stream server (guest calls connect here)");
                        text_field(ui, &mut self.settings.signal_url, "http://localhost:3001", false, true);
                        if link(ui, "Done").clicked() {
                            self.editing_server = false;
                            let _ = self.settings.save();
                        }
                    });
                } else if link(ui, &format!("Server: {}", short_url(&self.settings.api_url))).clicked() {
                    self.editing_server = true;
                }
            });
        });
    }
}
