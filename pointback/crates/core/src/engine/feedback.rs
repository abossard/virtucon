//! What the overlay shows: the HUD lines and the highlights of recent marks.

use crate::geom::Point;
use crate::platform::{Highlight, Platform, Scene};

const LINE_MS: u64 = 6000;
const FLASH_MS: u64 = 3000;
const MAX_LINES: usize = 6;

#[derive(Default)]
pub(super) struct Feedback {
    lines: Vec<(u64, String)>,
    flashes: Vec<Flash>,
    shown: Scene,
}

struct Flash {
    until: u64,
    mark: u32,
    strokes: Vec<Vec<Point>>,
    highlights: Vec<Highlight>,
}

impl Feedback {
    pub fn say(&mut self, now: u64, line: String) {
        self.lines.push((now + LINE_MS, line));
        if self.lines.len() > MAX_LINES {
            self.lines.remove(0);
        }
    }

    /// Show what a mark captured for a moment.
    pub fn flash(&mut self, now: u64, mark: u32, strokes: Vec<Vec<Point>>, highlights: Vec<Highlight>) {
        self.unflash(mark);
        self.flashes.push(Flash { until: now + FLASH_MS, mark, strokes, highlights });
    }

    pub fn unflash(&mut self, mark: u32) {
        self.flashes.retain(|f| f.mark != mark);
    }

    pub fn expire(&mut self, now: u64) {
        self.lines.retain(|l| l.0 > now);
        self.flashes.retain(|f| f.until > now);
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.flashes.clear();
    }

    /// Send the scene to the platform if it changed.
    pub fn present(
        &mut self,
        platform: &mut dyn Platform,
        recording: bool,
        drawing: Option<(&[Point], &[Highlight])>,
        private: bool,
    ) {
        let mut scene = Scene { recording, ..Scene::default() };
        for f in &self.flashes {
            scene.strokes.extend_from_slice(&f.strokes);
            scene.highlights.extend_from_slice(&f.highlights);
        }
        if let Some((stroke, preview)) = drawing {
            scene.strokes.push(stroke.to_vec());
            scene.highlights.extend_from_slice(preview);
        }
        scene.hud = self.lines.iter().map(|l| l.1.clone()).collect();
        if private {
            scene.hud.push("Private app in front: nothing is captured".into());
        }
        if scene != self.shown {
            platform.present(&scene);
            self.shown = scene;
        }
    }
}
