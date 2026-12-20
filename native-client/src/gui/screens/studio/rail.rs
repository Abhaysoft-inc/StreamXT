//! The source rail: thumbnails of every source, and the guest invitation.

use egui::{Margin, Rect, Sense, Stroke};

use crate::gui::prelude::*;

impl App {
    pub(crate) fn rail(&mut self, ui: &mut Ui) {
        if self.room_open {
            self.room_panel(ui);
        } else if rail_button(ui, "Invite guest", self.studio.is_some())
            .on_hover_text("Get a link your guest opens in their browser")
            .clicked()
        {
            self.room_open = true;
        }
        ui.add_space(18.0);
        ui.label(RichText::new("ON STAGE").font(theme::semibold(11.5)).color(S_MUTED));
        ui.add_space(2.0);

        let scene = self.studio.as_ref().map(|s| s.hub.scene()).unwrap_or_default();
        let placed: Vec<SourceId> = studio::compositor::tiles(&scene, 160, 90).iter().map(|t| t.id).collect();
        let guest = self.studio.as_ref().and_then(|s| s.guest.as_ref()).map(|g| g.state());
        let mut any = false;
        for id in SourceId::ALL {
            let (exists, off, what) = match id {
                SourceId::Cam1 => (!self.settings.cam1.is_empty(), self.cam_off[0], "camera"),
                SourceId::Cam2 => (!self.settings.cam2.is_empty(), self.cam_off[1], "camera"),
                SourceId::Screen => (self.sharing.is_some(), false, "screen"),
                SourceId::Guest => (
                    guest.as_ref().is_some_and(|g| matches!(g.phase, GuestPhase::Joining | GuestPhase::Connected)),
                    self.guest_hidden,
                    "guest",
                ),
            };
            if !exists {
                continue;
            }
            any = true;
            let connecting = id == SourceId::Guest && guest.as_ref().is_some_and(|g| g.phase == GuestPhase::Joining);
            let name = if id == SourceId::Screen { "Screen".to_string() } else { self.name_of(id) };
            let on_stage = placed.contains(&id);
            let tip = match (id, off) {
                (SourceId::Screen, _) => "Stop sharing".to_string(),
                (_, true) => format!("Put the {what} back on stage"),
                _ => format!("Take the {what} off stage"),
            };
            let resp = self.source_card(ui, id, &name, on_stage, off, connecting).on_hover_text(tip);
            if resp.clicked() {
                match id {
                    SourceId::Cam1 => self.cam_off[0] = !self.cam_off[0],
                    SourceId::Cam2 => self.cam_off[1] = !self.cam_off[1],
                    SourceId::Guest => self.guest_hidden = !self.guest_hidden,
                    SourceId::Screen => self.toggle_share(),
                }
            }
            ui.add_space(10.0);
        }
        if !any {
            ui.add_space(6.0);
            ui.label(
                RichText::new("Nobody yet. Pick a camera in Settings, or invite a guest.")
                    .font(theme::regular(13.0))
                    .color(S_MUTED),
            );
            ui.add_space(6.0);
            if dark_link(ui, "Open settings").clicked() {
                self.open_settings(SettingsTab::Devices, None);
            }
        }
    }

    /// One source in the rail: its live picture, an "On stage" badge and its name.
    pub(crate) fn source_card(
        &mut self,
        ui: &mut Ui,
        id: SourceId,
        name: &str,
        on_stage: bool,
        off: bool,
        connecting: bool,
    ) -> egui::Response {
        let w = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(vec2(w, w * 9.0 / 16.0), Sense::click());
        let p = ui.painter();
        let radius = CornerRadius::same(10);
        p.rect_filled(rect, radius, Color32::from_rgb(18, 17, 33));
        match (&self.thumbs[id.index()], off) {
            (Some(tex), false) => {
                egui::Image::new((tex.id(), rect.size())).corner_radius(radius).paint_at(ui, rect);
            }
            _ => {
                let text = if off {
                    "Off stage"
                } else if connecting {
                    "Connecting…"
                } else {
                    "Starting…"
                };
                p.text(rect.center(), egui::Align2::CENTER_CENTER, text, theme::medium(13.0), S_MUTED);
            }
        }
        let p = ui.painter();
        if resp.hovered() {
            p.rect_filled(rect, radius, Color32::from_white_alpha(10));
        }
        let border = if on_stage { Stroke::new(2.0, ON_AIR) } else { Stroke::new(1.0, S_LINE) };
        p.rect_stroke(rect, radius, border, egui::StrokeKind::Inside);
        if on_stage {
            let g = p.layout_no_wrap("On stage".into(), theme::semibold(11.0), Color32::WHITE);
            let r = Rect::from_min_size(rect.left_top() + vec2(8.0, 8.0), g.size() + vec2(14.0, 6.0));
            p.rect_filled(r, CornerRadius::same(5), ON_AIR);
            p.galley(r.min + vec2(7.0, 3.0), g, Color32::WHITE);
        }
        let g = p.layout_no_wrap(short(name), theme::semibold(12.0), Color32::WHITE);
        let r = Rect::from_min_size(
            pos2(rect.left() + 8.0, rect.bottom() - 8.0 - g.size().y - 6.0),
            g.size() + vec2(14.0, 6.0),
        );
        p.rect_filled(r, CornerRadius::same(5), Color32::from_black_alpha(150));
        p.galley(r.min + vec2(7.0, 3.0), g, Color32::WHITE);
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    }

    /// The open guest room: the link to send, and how the guest is doing.
    pub(crate) fn room_panel(&mut self, ui: &mut Ui) {
        let state = self.studio.as_ref().and_then(|s| s.guest.as_ref()).map(|g| g.state());
        let link_url = format!("{}/guest/{}", self.settings.web_url.trim_end_matches('/'), self.settings.room_id);
        egui::Frame::new()
            .fill(S_PANEL)
            .stroke(Stroke::new(1.0, S_LINE))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(14))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Guest room").font(theme::semibold(14.0)).color(S_TEXT));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if let Some(s) = &state {
                            let (t, c) = match s.phase {
                                GuestPhase::Opening => ("Opening", S_MUTED),
                                GuestPhase::Waiting => ("Waiting", WARN),
                                GuestPhase::Joining => ("Connecting", WARN),
                                GuestPhase::Connected => ("Joined", ON_AIR),
                            };
                            ui.label(RichText::new(t).font(theme::semibold(12.0)).color(c));
                        }
                    });
                });
                ui.add_space(2.0);
                ui.add(egui::Label::new(RichText::new(&link_url).font(theme::regular(12.5)).color(S_MUTED)).truncate());
                ui.add_space(6.0);
                let copied = self.copied_at.is_some_and(|t| t.elapsed() < Duration::from_secs(2));
                if ghost_button(ui, if copied { "Copied" } else { "Copy invite link" }, ui.available_width(), true)
                    .clicked()
                {
                    ui.ctx().copy_text(link_url.clone());
                    self.copied_at = Some(Instant::now());
                }
                if let Some(s) = &state {
                    if let Some(m) = &s.message {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(m).font(theme::regular(12.0)).color(if s.phase == GuestPhase::Opening {
                                LIVE
                            } else {
                                WARN
                            }),
                        );
                    } else if s.phase == GuestPhase::Waiting {
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new("Send them the link. They appear on stage when they join.")
                                .font(theme::regular(12.0))
                                .color(S_MUTED),
                        );
                    }
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if dark_link(ui, "Close room").clicked() {
                        self.room_open = false;
                    }
                    ui.label(RichText::new("·").color(S_MUTED));
                    if dark_link(ui, "New link").on_hover_text("The old link stops working").clicked() {
                        self.settings.room_id = new_room_id();
                    }
                });
            });
    }
}
