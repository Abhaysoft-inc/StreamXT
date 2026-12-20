//! The studio's top bar: episode title, health, clock and the Record / Go live buttons.

use egui::{Rect, Sense};

use crate::gui::prelude::*;

impl App {
    pub(crate) fn top_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.set_min_height(42.0);
            logo_in(ui, 22.0, S_TEXT);
            ui.add_space(18.0);
            let title = some(&self.settings.title).unwrap_or("Untitled episode").to_string();
            ui.label(RichText::new(title).font(theme::medium(14.0)).color(S_TEXT));
            ui.label(RichText::new(format!("·  {}", chrono::Local::now().format("%a %d %b, %H:%M"))).font(theme::regular(13.5)).color(S_MUTED));

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let running = self.running();
                let status = self.live.as_ref().filter(|(l, ..)| !l.is_finished()).map(|(l, r, _)| (l.status(), *r));
                match status {
                    Some((s, run)) => {
                        let stopping = s.phase == Phase::Stopping;
                        let text = match (stopping, run) {
                            (true, _) => "Ending…",
                            (_, Run::Recording) => "Stop recording",
                            _ => "End stream",
                        };
                        if danger_button(ui, text, 136.0).clicked()
                            && !stopping
                            && let Some((live, ..)) = &self.live
                        {
                            live.stop();
                        }
                        if s.phase.is_active() {
                            let (label, color) = match s.phase {
                                Phase::Live if run == Run::Recording => ("REC", LIVE),
                                Phase::Live => ("LIVE", LIVE),
                                Phase::Reconnecting => ("Reconnecting", WARN),
                                _ => ("Starting", WARN),
                            };
                            live_badge(ui, label, color);
                            ui.label(RichText::new(log::clock(s.uptime().as_secs())).font(theme::semibold(14.0)).color(S_TEXT));
                            if run == Run::Stream {
                                let dropped = s.queue.dropped_frames + s.encoder.drop_frames;
                                let upload = if s.sent_bytes > 0 { s.send_kbps } else { s.encoder.bitrate_kbps };
                                let (word, color) = if s.queue.queued_ms > 2500 {
                                    ("Poor", LIVE)
                                } else if s.queue.queued_ms > 1000 || dropped > 0 {
                                    ("Unstable", WARN)
                                } else {
                                    ("Good", ON_AIR)
                                };
                                let details = format!(
                                    "{:.0} fps · {upload:.0} kbps upload\n{} ms waiting to send · {dropped} frames dropped{}",
                                    s.encoder.fps,
                                    s.queue.queued_ms,
                                    s.message.as_deref().map(|m| format!("\n{m}")).unwrap_or_default()
                                );
                                health(ui, word, color).on_hover_text(details);
                            }
                        }
                    }
                    None => {
                        let starting = self.start_task.is_some();
                        let ready = self.encoder.is_some() && self.studio.is_some() && running.is_none();
                        let go = accent_button(ui, if starting { "Starting…" } else { "Go live" }, 120.0, ready);
                        let go = match (&self.encoder, &self.encoder_error) {
                            (None, Some(e)) => go.on_disabled_hover_text(format!("No video encoder works on this PC: {e}")),
                            (None, None) => go.on_disabled_hover_text("Checking this PC's video encoder…"),
                            _ => go,
                        };
                        if go.clicked() && ready {
                            if self.has_destination() {
                                self.go_live(ui.ctx());
                            } else {
                                self.open_settings(SettingsTab::Stream, Some("Add where to stream (a stream key) to go live."));
                            }
                        }
                        if ghost_button(ui, "Record", 100.0, ready)
                            .on_hover_text("Record the show on this PC without streaming")
                            .clicked()
                            && ready
                        {
                            self.record_only();
                        }
                        if self.encoder_error.is_some() {
                            chip(ui, "No encoder", LIVE);
                        }
                    }
                }
                ui.add_space(8.0);
                let locked = running.is_some();
                if self.direct_mode {
                    if !locked && dark_link(ui, "Sign in").clicked() {
                        self.screen = Screen::Login;
                        self.settings.direct_mode = false;
                        self.direct_mode = false;
                    }
                } else if !locked && dark_link(ui, "Log out").on_hover_text(self.creds.as_ref().map(|c| c.email.clone()).unwrap_or_default()).clicked() {
                    self.sign_out();
                }
            });
        });
    }

    pub(crate) fn has_destination(&self) -> bool {
        self.settings
            .destinations
            .iter()
            .any(|d| !d.key.trim().is_empty() && (d.kind == "youtube" || d.server.trim().starts_with("rtmp")))
    }
}

/// A "● LIVE" badge.
pub(crate) fn live_badge(ui: &mut Ui, text: &str, color: Color32) {
    let g = ui.painter().layout_no_wrap(text.into(), theme::semibold(12.5), Color32::WHITE);
    let (rect, _) = ui.allocate_exact_size(g.size() + vec2(30.0, 10.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(6), color);
    p.circle_filled(pos2(rect.left() + 11.0, rect.center().y), 3.5, Color32::WHITE);
    p.galley(pos2(rect.left() + 20.0, rect.center().y - g.size().y / 2.0), g, Color32::WHITE);
}

/// Connection health: a coloured signal icon and a word.
pub(crate) fn health(ui: &mut Ui, word: &str, color: Color32) -> egui::Response {
    let g = ui.painter().layout_no_wrap(word.into(), theme::medium(13.0), color);
    let (rect, resp) = ui.allocate_exact_size(vec2(22.0 + g.size().x, 24.0), Sense::hover());
    let p = ui.painter();
    for (i, h) in [5.0, 9.0, 13.0].into_iter().enumerate() {
        let x = rect.left() + 2.0 + i as f32 * 5.0;
        p.rect_filled(
            Rect::from_min_max(pos2(x, rect.center().y + 6.0 - h), pos2(x + 3.0, rect.center().y + 6.0)),
            1.0,
            color,
        );
    }
    p.galley(pos2(rect.left() + 20.0, rect.center().y - g.size().y / 2.0), g, color);
    resp
}
