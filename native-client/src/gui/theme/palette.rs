//! The colors: a light set for sign-in and a dark indigo set for the studio.

use egui::Color32;

pub const BG: Color32 = Color32::from_rgb(248, 249, 250);
pub const CARD: Color32 = Color32::WHITE;
pub const BORDER: Color32 = Color32::from_rgb(234, 236, 240);
pub const FIELD: Color32 = Color32::from_rgb(243, 244, 246);
pub const FIELD_HOVER: Color32 = Color32::from_rgb(236, 238, 241);
pub const INK: Color32 = Color32::from_rgb(31, 36, 48);
pub const INK_HOVER: Color32 = Color32::from_rgb(52, 58, 72);
pub const MUTED: Color32 = Color32::from_rgb(107, 114, 128);
pub const FAINT: Color32 = Color32::from_rgb(160, 166, 178);
pub const LIVE: Color32 = Color32::from_rgb(229, 72, 77);
pub const OK: Color32 = Color32::from_rgb(48, 164, 108);
pub const WARN: Color32 = Color32::from_rgb(207, 120, 26);

// The studio is a dark room, so the show is the brightest thing on screen.
pub const S_BG: Color32 = Color32::from_rgb(30, 28, 52);
pub const S_PANEL: Color32 = Color32::from_rgb(43, 40, 72);
pub const S_PANEL_HOVER: Color32 = Color32::from_rgb(55, 51, 90);
pub const S_LINE: Color32 = Color32::from_rgb(64, 60, 102);
pub const S_TEXT: Color32 = Color32::from_rgb(241, 240, 249);
pub const S_MUTED: Color32 = Color32::from_rgb(166, 162, 199);
pub const ACCENT: Color32 = Color32::from_rgb(132, 98, 246);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(149, 120, 250);
pub const ON_AIR: Color32 = Color32::from_rgb(46, 196, 112);
