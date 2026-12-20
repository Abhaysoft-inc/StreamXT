//! Where each source goes on the canvas for the chosen layout.

use serde::{Deserialize, Serialize};

use crate::studio::{SOURCES, SourceId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Layout {
    /// Everyone on stage side by side.
    Grid,
    /// One source full frame, the others in small windows. For the shared screen: the
    /// screen large on the left and everyone else in a column beside it.
    Pip(SourceId),
    /// One source only.
    Solo(SourceId),
}

#[derive(Clone, Debug)]
pub struct Scene {
    pub layout: Layout,
    /// Sources that are part of the show (a camera is chosen, the guest is connected).
    pub present: [bool; SOURCES],
    pub names: [String; SOURCES],
    pub show_names: bool,
}

impl Default for Scene {
    fn default() -> Self {
        Self { layout: Layout::Grid, present: [false; SOURCES], names: Default::default(), show_names: true }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tile {
    pub id: SourceId,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub radius: u32,
    /// A picture-in-picture window (smaller name tag).
    pub small: bool,
}

/// Where each source goes on a `w`×`h` canvas.
pub fn tiles(scene: &Scene, w: u32, h: u32) -> Vec<Tile> {
    let on: Vec<SourceId> = SourceId::ALL.into_iter().filter(|s| scene.present[s.index()]).collect();
    let full = |id| Tile { id, x: 0, y: 0, w, h, radius: 0, small: false };
    let gap = (h as f32 * 0.025).round() as u32;
    let radius = (h as f32 * 0.018).round() as u32;
    match scene.layout {
        _ if on.is_empty() => Vec::new(),
        Layout::Solo(id) if on.contains(&id) => vec![full(id)],
        Layout::Pip(SourceId::Screen) if on.contains(&SourceId::Screen) && on.len() > 1 => {
            // Presentation: a 16:9 screen area on the left, the people stacked on the right.
            let rail_w = (w as f32 * 0.24).round() as u32;
            let rail_h = rail_w * 9 / 16;
            let sw = w - rail_w - gap * 3;
            let sh = (sw * 9 / 16).min(h - gap * 2);
            let mut out =
                vec![Tile { id: SourceId::Screen, x: gap, y: (h - sh) / 2, w: sw, h: sh, radius, small: false }];
            let people: Vec<SourceId> = on.into_iter().filter(|s| *s != SourceId::Screen).collect();
            let n = people.len() as u32;
            let mut y = h.saturating_sub(n * rail_h + (n - 1) * gap) / 2;
            for id in people {
                out.push(Tile { id, x: w - gap - rail_w, y, w: rail_w, h: rail_h, radius, small: true });
                y += rail_h + gap;
            }
            out
        }
        Layout::Pip(main) if on.contains(&main) && on.len() > 1 => {
            let mut out = vec![full(main)];
            let iw = (w as f32 * 0.22).round() as u32;
            let ih = iw * 9 / 16;
            let mut x = w - gap - iw;
            for id in on.into_iter().filter(|s| *s != main) {
                out.push(Tile { id, x, y: h - gap - ih, w: iw, h: ih, radius: (radius * 2 / 3).max(1), small: true });
                x = x.saturating_sub(iw + gap);
            }
            out
        }
        _ if on.len() == 1 => vec![full(on[0])],
        _ => {
            let n = on.len() as u32;
            let tw = (w - gap * (n + 1)) / n;
            let th = if n == 2 { h - gap * 2 } else { (tw * 5 / 4).min(h - gap * 2) };
            let y = (h - th) / 2;
            on.into_iter()
                .enumerate()
                .map(|(i, id)| Tile { id, x: gap + i as u32 * (tw + gap), y, w: tw, h: th, radius, small: false })
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `present` lists cam 1, cam 2, guest, screen.
    fn scene(layout: Layout, present: [bool; SOURCES]) -> Scene {
        Scene { layout, present, ..Default::default() }
    }

    #[test]
    fn layouts_fit_the_canvas() {
        let (w, h) = (1280, 720);
        let cases = [
            [true, false, false, false],
            [true, true, false, false],
            [true, true, true, false],
            [false, true, true, false],
            [true, false, false, true],
            [true, true, true, true],
            [false, false, false, true],
        ];
        let layouts = [
            Layout::Grid,
            Layout::Pip(SourceId::Cam1),
            Layout::Pip(SourceId::Screen),
            Layout::Solo(SourceId::Guest),
            Layout::Solo(SourceId::Screen),
        ];
        for present in cases {
            for layout in layouts {
                let placed = tiles(&scene(layout, present), w, h);
                assert_eq!(
                    placed.len(),
                    if layout_is_solo(layout, present) { 1 } else { present.iter().filter(|p| **p).count() }
                );
                for t in placed {
                    assert!(present[t.id.index()], "{layout:?} placed an absent source");
                    assert!(t.x + t.w <= w && t.y + t.h <= h, "{layout:?} {present:?} {t:?}");
                    assert!(t.w > 0 && t.h > 0);
                }
            }
        }
    }

    fn layout_is_solo(layout: Layout, present: [bool; SOURCES]) -> bool {
        matches!(layout, Layout::Solo(id) if present[id.index()])
    }

    #[test]
    fn presentation_puts_the_screen_left_and_people_beside_it() {
        let t = tiles(&scene(Layout::Pip(SourceId::Screen), [true, true, false, true]), 1280, 720);
        assert_eq!(t[0].id, SourceId::Screen);
        assert!(t[1..].iter().all(|p| p.small && p.x > t[0].x + t[0].w));
        assert!(t[1].y + t[1].h < t[2].y, "people are stacked, not overlapping");
    }

    #[test]
    fn grid_uses_equal_tiles_and_falls_back_sensibly() {
        let t = tiles(&scene(Layout::Grid, [true, false, true, false]), 1280, 720);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].w, t[1].w);
        assert_eq!(t[1].id, SourceId::Guest);
        // Solo of a source that is not there shows whoever is.
        let t = tiles(&scene(Layout::Solo(SourceId::Guest), [true, false, false, false]), 1280, 720);
        assert_eq!((t.len(), t[0].id, t[0].w), (1, SourceId::Cam1, 1280));
        // Nobody: nothing.
        assert!(tiles(&scene(Layout::Grid, [false; SOURCES]), 1280, 720).is_empty());
    }
}
