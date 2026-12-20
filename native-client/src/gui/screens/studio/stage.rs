//! The center of the studio: the program preview, the outcome banner and the layout picker.

use egui::{Margin, Sense, Stroke};

use crate::gui::prelude::*;

impl App {
    pub(crate) fn center(&mut self, ui: &mut Ui, w: f32, h: f32) {
        let banner = self.outcome.is_some() || self.last_file.is_some();
        // Stage plus everything under it has to fit without scrolling.
        let below = 42.0 + 72.0 + 52.0 + if banner { 50.0 } else { 0.0 };
        let stage_w = w.min(((h - below).max(160.0)) * 16.0 / 9.0);
        if banner && self.running().is_none() {
            self.outcome_banner(ui, stage_w);
            ui.add_space(10.0);
        }
        self.stage(ui, stage_w);
        ui.add_space(16.0);
        self.layout_row(ui);
        ui.add_space(14.0);
        self.controls(ui);
    }

    pub(crate) fn outcome_banner(&mut self, ui: &mut Ui, w: f32) {
        let mut dismiss = false;
        ui.allocate_ui_with_layout(vec2(w, 40.0), Layout::left_to_right(Align::Center), |ui| {
            egui::Frame::new()
                .fill(S_PANEL)
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(14, 9))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        if let Some((ok, msg)) = &self.outcome {
                            ui.label(RichText::new(msg).font(theme::regular(13.0)).color(if *ok {
                                S_TEXT
                            } else {
                                LIVE
                            }));
                        }
                        if let Some(file) = self.last_file.clone() {
                            ui.label(RichText::new(short_path(&file)).font(theme::regular(12.5)).color(S_MUTED));
                            if dark_link(ui, "Show in folder").clicked() {
                                let _ = std::process::Command::new("explorer")
                                    .arg(format!("/select,{}", file.display()))
                                    .spawn();
                            }
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if dark_link(ui, "Dismiss").clicked() {
                                dismiss = true;
                            }
                        });
                    });
                });
        });
        if dismiss {
            self.outcome = None;
            self.last_file = None;
        }
    }

    /// The program preview, exactly what goes out.
    pub(crate) fn stage(&mut self, ui: &mut Ui, w: f32) {
        let ctx = ui.ctx().clone();
        if let Some(studio) = &self.studio {
            let (seq, frame) = studio.hub.preview();
            if seq != self.preview_seq
                && let Some(f) = frame
            {
                self.preview_seq = seq;
                let img = egui::ColorImage::from_rgba_unmultiplied([f.width as usize, f.height as usize], &f.rgba);
                match &mut self.preview {
                    Some(t) if t.resolution() == [f.width as usize, f.height as usize] => {
                        t.set(img, egui::TextureOptions::LINEAR)
                    }
                    _ => self.preview = Some(ctx.load_texture("program", img, egui::TextureOptions::LINEAR)),
                }
            }
        }
        let (rect, _) = ui.allocate_exact_size(vec2(w, w * 9.0 / 16.0), Sense::hover());
        let painter = ui.painter_at(rect.expand(2.0));
        let radius = CornerRadius::same(14);
        painter.rect_filled(rect, radius, Color32::from_rgb(14, 13, 26));
        if let Some(tex) = &self.preview {
            egui::Image::new((tex.id(), rect.size())).corner_radius(radius).paint_at(ui, rect);
        }
        let scene = self.studio.as_ref().map(|s| s.hub.scene()).unwrap_or_default();
        if !scene.present.iter().any(|p| *p) {
            let msg = if self.studio.is_none() {
                "Getting the studio ready…"
            } else {
                "Turn on a camera, share your screen or invite a guest"
            };
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, msg, theme::medium(16.0), S_MUTED);
        }
        let live =
            self.running().is_some() && self.live.as_ref().is_some_and(|(l, ..)| l.status().phase == Phase::Live);
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(if live { 2.0 } else { 1.0 }, if live { LIVE } else { S_LINE }),
            egui::StrokeKind::Outside,
        );
    }

    pub(crate) fn layout_row(&mut self, ui: &mut Ui) {
        let scene = self.studio.as_ref().map(|s| s.hub.scene()).unwrap_or_default();
        let on: Vec<SourceId> = SourceId::ALL.into_iter().filter(|s| scene.present[s.index()]).collect();
        let people: Vec<SourceId> = on.iter().copied().filter(|s| *s != SourceId::Screen).collect();
        let mut options = vec![(StageLayout::Grid, "Side by side".to_string())];
        if on.contains(&SourceId::Screen) && !people.is_empty() {
            options
                .push((StageLayout::Pip(SourceId::Screen), "Presentation: screen with people beside it".to_string()));
        }
        if people.len() > 1 {
            options
                .push((StageLayout::Pip(people[0]), format!("{} big, others small", short(&self.name_of(people[0])))));
            if people[0] != SourceId::Guest && people.contains(&SourceId::Guest) {
                options.push((
                    StageLayout::Pip(SourceId::Guest),
                    format!("{} big, others small", short(&self.name_of(SourceId::Guest))),
                ));
            }
        }
        for id in &on {
            let who = if *id == SourceId::Screen { "the screen".to_string() } else { short(&self.name_of(*id)) };
            options.push((StageLayout::Solo(*id), format!("Only {who}")));
        }
        let gap = 8.0;
        let row_w = options.len() as f32 * (64.0 + gap) - gap;
        ui.allocate_ui_with_layout(vec2(row_w, 42.0), Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (layout, text) in options {
                let preview_scene = Scene { layout, ..scene.clone() };
                let tiles: Vec<_> = studio::compositor::tiles(&preview_scene, 160, 90)
                    .iter()
                    .map(|t| (t.x as f32, t.y as f32, t.w as f32, t.h as f32))
                    .collect();
                let selected = self.settings.layout == layout;
                if layout_icon(ui, &tiles, selected, !on.is_empty()).on_hover_text(text).clicked() {
                    self.settings.layout = layout;
                }
            }
        });
    }
}
