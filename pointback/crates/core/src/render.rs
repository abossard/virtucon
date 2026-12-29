//! A small software renderer for the overlay and for marks on screenshots, so
//! both operating systems look the same.
//!
//! All drawing functions work on straight-alpha RGBA and only touch the pixels
//! of the shapes they draw, because the overlay is redrawn on every pointer
//! move on displays up to 4K.

use crate::geom::{Point, Rect};
use crate::model::{Element, Gesture, Image, Mark, Screenshot};
use crate::platform::Scene;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

type Color = [u8; 4];

const WHITE: Color = [255, 255, 255, 255];
const HALO: Color = [255, 255, 255, 215];
const INK: Color = [236, 28, 94, 255];
const GREY: Color = [128, 128, 134, 255];
const BLUE: Color = [24, 103, 220, 255];
const BLUE_PREVIEW: Color = [24, 103, 220, 170];
const RECORD: Color = [229, 46, 40, 255];
const PANEL: Color = [24, 26, 32, 235];
const PANEL_EDGE: Color = [255, 255, 255, 80];

type Glyph = (fontdue::Metrics, Vec<u8>);

pub struct Font {
    face: fontdue::Font,
    cache: Mutex<HashMap<(char, u32), Arc<Glyph>>>,
}

impl Font {
    /// A sans-serif font installed with the OS, if one is found.
    pub fn system() -> Option<Font> {
        system_font_files().into_iter().find_map(|(path, index)| {
            let font = Font::from_bytes(std::fs::read(path).ok()?, index).ok()?;
            // Refuse fonts that parse but cannot draw Latin text (bitmap-only, symbols).
            (font.face.lookup_glyph_index('A') != 0 && font.glyph('A', 16.0).0.width > 0).then_some(font)
        })
    }

    pub fn from_bytes(bytes: Vec<u8>, collection_index: u32) -> Result<Font, String> {
        let settings =
            fontdue::FontSettings { collection_index, load_substitutions: false, ..Default::default() };
        let face = fontdue::Font::from_bytes(bytes, settings).map_err(String::from)?;
        Ok(Font { face, cache: Mutex::default() })
    }

    fn glyph(&self, c: char, px: f32) -> Arc<Glyph> {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() > 4000 {
            cache.clear();
        }
        cache.entry((c, px.to_bits())).or_insert_with(|| Arc::new(self.face.rasterize(c, px))).clone()
    }

    fn width(&self, text: &str, px: f32) -> f32 {
        text.chars().map(|c| self.glyph(c, px).0.advance_width).sum()
    }

    /// `text` shortened with an ellipsis so that it is at most `max` wide.
    fn fit(&self, text: &str, px: f32, max: f32) -> String {
        let text: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        if self.width(&text, px) <= max {
            return text;
        }
        let mut used = self.width("…", px);
        let mut out = String::new();
        for c in text.chars() {
            used += self.glyph(c, px).0.advance_width;
            if used > max {
                break;
            }
            out.push(c);
        }
        out.truncate(out.trim_end().len());
        out.push('…');
        out
    }

    /// Word wrap into at most `rows` rows; the last one gets an ellipsis if needed.
    fn wrap(&self, text: &str, px: f32, max: f32, rows: usize) -> Vec<String> {
        let words: Vec<&str> = text.split_whitespace().collect();
        let mut out = Vec::new();
        let mut row = String::new();
        for (i, word) in words.iter().enumerate() {
            let longer = if row.is_empty() { word.to_string() } else { format!("{row} {word}") };
            if self.width(&longer, px) <= max {
                row = longer;
                continue;
            }
            if out.len() + 1 == rows {
                let rest = words[i..].join(" ");
                let rest = if row.is_empty() { rest } else { format!("{row} {rest}") };
                out.push(self.fit(&rest, px, max));
                return out;
            }
            if !row.is_empty() {
                out.push(std::mem::take(&mut row));
            }
            // A single word wider than a row is cut.
            row = self.fit(word, px, max);
        }
        if !row.is_empty() {
            out.push(row);
        }
        out
    }
}

/// Candidate files with their index inside a font collection, best first.
fn system_font_files() -> Vec<(PathBuf, u32)> {
    let (dirs, files): (Vec<PathBuf>, &[&str]) = if cfg!(windows) {
        let root = std::env::var_os("SystemRoot").or_else(|| std::env::var_os("WINDIR"));
        let root = root.map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Windows"));
        (vec![root.join("Fonts")], &["segoeui.ttf", "arial.ttf", "tahoma.ttf", "calibri.ttf", "verdana.ttf"])
    } else if cfg!(target_os = "macos") {
        (
            ["/System/Library/Fonts", "/System/Library/Fonts/Supplemental", "/Library/Fonts"]
                .map(PathBuf::from)
                .to_vec(),
            &["Helvetica.ttc", "HelveticaNeue.ttc", "Arial.ttf", "SFNS.ttf", "Geneva.ttf"],
        )
    } else {
        (
            [
                "/usr/share/fonts/truetype/dejavu",
                "/usr/share/fonts/dejavu",
                "/usr/share/fonts/TTF",
                "/usr/share/fonts/dejavu-sans-fonts",
                "/usr/share/fonts/truetype/liberation",
            ]
            .map(PathBuf::from)
            .to_vec(),
            &["DejaVuSans.ttf", "LiberationSans-Regular.ttf"],
        )
    };
    // Face 0 of the macOS collections is the regular weight.
    files.iter().flat_map(|f| dirs.iter().map(move |d| (d.join(f), 0))).collect()
}

/// Source-over in straight alpha. `cov` is the shape's coverage of the pixel.
#[inline]
fn blend(dst: &mut [u8], color: Color, cov: f32) {
    let sa = (color[3] as f32 * cov.clamp(0.0, 1.0) + 0.5) as u32;
    if sa == 0 {
        return;
    }
    let da = dst[3] as u32;
    if sa == 255 || da == 0 {
        dst.copy_from_slice(&[color[0], color[1], color[2], sa as u8]);
        return;
    }
    let under = da * (255 - sa);
    let out = sa * 255 + under;
    for i in 0..3 {
        dst[i] = ((color[i] as u32 * sa * 255 + dst[i] as u32 * under + out / 2) / out) as u8;
    }
    dst[3] = ((out + 127) / 255) as u8;
}

/// An image being drawn on. All coordinates are image pixels.
struct Canvas {
    img: Image,
}

impl Canvas {
    fn size(&self) -> (f32, f32) {
        (self.img.width as f32, self.img.height as f32)
    }

    fn pixel(&mut self, x: usize, y: usize) -> &mut [u8] {
        let i = (y * self.img.width as usize + x) * 4;
        &mut self.img.rgba[i..i + 4]
    }

    /// Anti-aliased rectangle with round corners; a circle when `radius` is half the side.
    fn round_rect(&mut self, r: Rect, radius: f32, color: Color) {
        self.panel(r, radius, 0.0, color, color);
    }

    /// A round rectangle of `fill` with an edge `border` wide inside its outline.
    fn panel(&mut self, r: Rect, radius: f32, border: f32, edge: Color, fill: Color) {
        let (w, h) = self.size();
        let (x0, y0, x1, y1) = (r.x as f32, r.y as f32, r.right() as f32, r.bottom() as f32);
        if !(x1 > x0 && y1 > y0) {
            return;
        }
        let radius = radius.min((x1 - x0) / 2.0).min((y1 - y0) / 2.0).max(0.0);
        let left = x0.floor().clamp(0.0, w) as usize;
        let right = x1.ceil().clamp(0.0, w) as usize;
        // Between these the coverage depends on the row only.
        let inset = radius.max(border) + 1.0;
        let flat_left = ((x0 + inset).ceil().max(0.0) as usize).clamp(left, right);
        let flat_right = ((x1 - inset).floor().max(0.0) as usize).clamp(flat_left, right);
        // Coverage of a pixel by the shape shrunk by `by`, from its distance to the sides.
        let coverage = |edge_x: f32, edge_y: f32, by: f32| {
            let (ex, ey, rad) = (edge_x - by, edge_y - by, (radius - by).max(0.0));
            let cov = if ex < rad && ey < rad {
                rad - (rad - ex).hypot(rad - ey) + 0.5
            } else {
                (ex + 0.5).clamp(0.0, 1.0) * (ey + 0.5).clamp(0.0, 1.0)
            };
            cov.clamp(0.0, 1.0)
        };
        for y in y0.floor().max(0.0) as usize..y1.ceil().clamp(0.0, h) as usize {
            let cy = y as f32 + 0.5;
            let edge_y = (cy - y0).min(y1 - cy);
            for x in (left..flat_left).chain(flat_right..right) {
                let cx = x as f32 + 0.5;
                let edge_x = (cx - x0).min(x1 - cx);
                let outer = coverage(edge_x, edge_y, 0.0);
                let inner = if border > 0.0 { coverage(edge_x, edge_y, border) } else { outer };
                blend(self.pixel(x, y), edge, outer - inner);
                blend(self.pixel(x, y), fill, inner);
            }
            let outer = (edge_y + 0.5).clamp(0.0, 1.0);
            let inner = if border > 0.0 { (edge_y - border + 0.5).clamp(0.0, 1.0) } else { outer };
            self.span(y, flat_left, flat_right, edge, outer - inner);
            self.span(y, flat_left, flat_right, fill, inner);
        }
    }

    fn span(&mut self, y: usize, from: usize, to: usize, color: Color, cov: f32) {
        if from >= to || cov <= 0.0 {
            return;
        }
        let row = y * self.img.width as usize;
        let (pixels, _) = self.img.rgba[(row + from) * 4..(row + to) * 4].as_chunks_mut::<4>();
        if cov >= 1.0 && color[3] == 255 {
            pixels.fill(color);
        } else {
            // Neighbours mostly hold the same value, so the last result is reused.
            let mut last: Option<([u8; 4], [u8; 4])> = None;
            for p in pixels {
                let before = *p;
                match last {
                    Some((from, to)) if from == before => *p = to,
                    _ => {
                        blend(p, color, cov);
                        last = Some((before, *p));
                    }
                }
            }
        }
    }

    fn disc(&mut self, cx: f64, cy: f64, radius: f64, color: Color) {
        self.round_rect(
            Rect::new(cx - radius, cy - radius, 2.0 * radius, 2.0 * radius),
            radius as f32,
            color,
        );
    }

    /// Draw one line of text from `at.x`, centred between `at.y` and `at.y + height`.
    fn text(&mut self, font: &Font, text: &str, at: Point, height: f64, px: f32, color: Color) {
        let (w, h) = self.size();
        let capital = font.glyph('H', px).0.height as f64;
        let baseline = (at.y + (height + capital) / 2.0).round() as i64;
        let mut pen = at.x as f32;
        for c in text.chars() {
            let glyph = font.glyph(c, px);
            let (m, cov) = (&glyph.0, &glyph.1);
            let left = pen.round() as i64 + m.xmin as i64;
            let upper = baseline - m.ymin as i64 - m.height as i64;
            for row in 0..m.height {
                let y = upper + row as i64;
                if y < 0 || y >= h as i64 {
                    continue;
                }
                for col in 0..m.width {
                    let x = left + col as i64;
                    let a = cov[row * m.width + col];
                    if a != 0 && x >= 0 && x < w as i64 {
                        blend(self.pixel(x as usize, y as usize), color, a as f32 / 255.0);
                    }
                }
            }
            pen += m.advance_width;
        }
    }
}

const TILE: usize = 64;

/// Distance from each pixel to the nearest line, kept only in tiles near lines.
/// Strokes are unioned here and painted once, so joints and crossings stay
/// even, also with translucent colours.
struct Lines {
    width: usize,
    height: usize,
    /// Half line width and the light rim around it.
    radius: f32,
    halo: f32,
    tiles: Vec<Option<Box<[f32]>>>,
}

impl Lines {
    fn new(canvas: &Canvas, radius: f64, halo: f64) -> Lines {
        let (width, height) = (canvas.img.width as usize, canvas.img.height as usize);
        let tiles = vec![None; width.div_ceil(TILE) * height.div_ceil(TILE)];
        Lines { width, height, radius: radius as f32, halo: halo as f32, tiles }
    }

    fn polyline(&mut self, points: &[Point]) {
        let mut points = points.iter().filter(|p| p.x.is_finite() && p.y.is_finite()).peekable();
        let Some(mut last) = points.next().copied() else { return };
        if points.peek().is_none() {
            self.segment(last, last);
        }
        while let Some(&p) = points.next() {
            // Dense pointer samples add cost but no visible detail.
            if p.distance(last) >= 1.5 || points.peek().is_none() {
                self.segment(last, p);
                last = p;
            }
        }
    }

    fn segment(&mut self, a: Point, b: Point) {
        let reach = self.radius + self.halo + 1.0;
        let (ax, ay, bx, by) = (a.x as f32, a.y as f32, b.x as f32, b.y as f32);
        let (dx, dy) = (bx - ax, by - ay);
        let length2 = (dx * dx + dy * dy).max(1e-6);
        let columns = self.width.div_ceil(TILE);
        let first = (ay.min(by) - reach).floor().max(0.0) as usize;
        let end = (ay.max(by) + reach).ceil().clamp(0.0, self.height as f32) as usize;
        for y in first..end {
            let cy = y as f32 + 0.5;
            // The part of the segment that is close enough to this row.
            let (mut t0, mut t1) = (0.0f32, 1.0f32);
            if dy.abs() > 1e-3 {
                let (u, v) = ((cy - reach - ay) / dy, (cy + reach - ay) / dy);
                (t0, t1) = (u.min(v).max(0.0), u.max(v).min(1.0));
            }
            if t0 > t1 {
                continue;
            }
            let (xa, xb) = (ax + t0 * dx, ax + t1 * dx);
            let mut x = (xa.min(xb) - reach).floor().max(0.0) as usize;
            let stop = (xa.max(xb) + reach).ceil().clamp(0.0, self.width as f32) as usize;
            while x < stop {
                let next = stop.min((x / TILE + 1) * TILE);
                let tile = self.tiles[y / TILE * columns + x / TILE]
                    .get_or_insert_with(|| vec![f32::MAX; TILE * TILE].into_boxed_slice());
                let row = &mut tile[y % TILE * TILE..][..TILE];
                for x in x..next {
                    let (px, py) = (x as f32 + 0.5 - ax, cy - ay);
                    let t = ((px * dx + py * dy) / length2).clamp(0.0, 1.0);
                    let (ex, ey) = (px - t * dx, py - t * dy);
                    let d = (ex * ex + ey * ey).sqrt();
                    let cell = &mut row[x % TILE];
                    *cell = cell.min(d);
                }
                x = next;
            }
        }
    }

    fn paint(&self, canvas: &mut Canvas, color: Color) {
        let columns = self.width.div_ceil(TILE);
        let outer = self.radius + self.halo + 0.5;
        // A translucent line gets an equally translucent rim.
        let rim = [HALO[0], HALO[1], HALO[2], (HALO[3] as u32 * color[3] as u32 / 255) as u8];
        for (i, tile) in self.tiles.iter().enumerate() {
            let Some(tile) = tile else { continue };
            let (left, top) = (i % columns * TILE, i / columns * TILE);
            for (j, &d) in tile.iter().enumerate() {
                if d >= outer {
                    continue;
                }
                let dst = canvas.pixel(left + j % TILE, top + j / TILE);
                let core = self.radius + 0.5 - d;
                if core < 1.0 && self.halo > 0.0 {
                    blend(dst, rim, outer - d);
                }
                blend(dst, color, core);
            }
        }
    }
}

fn outline(r: Rect) -> [Point; 5] {
    let a = Point::new(r.x, r.y);
    [a, Point::new(r.right(), r.y), Point::new(r.right(), r.bottom()), Point::new(r.x, r.bottom()), a]
}

/// Round line ends fill part of each gap, so `off` has to include them.
fn dashed(lines: &mut Lines, r: Rect, on: f64, off: f64) {
    for side in outline(r).windows(2) {
        let length = side[0].distance(side[1]);
        let at = |d: f64| {
            let t = if length > 0.0 { d / length } else { 0.0 };
            Point::new(side[0].x + (side[1].x - side[0].x) * t, side[0].y + (side[1].y - side[0].y) * t)
        };
        // Each side is dashed by itself and centred, so the corners look alike.
        let count = ((length + off) / (on + off)).floor().max(1.0);
        let dash = on.min(length);
        let gap = if count > 1.0 { (length - count * dash) / (count - 1.0) } else { 0.0 };
        for k in 0..count as u32 {
            let start = k as f64 * (dash + gap);
            lines.segment(at(start), at(start + dash));
        }
    }
}

/// Screen coordinates to image pixels.
#[derive(Clone, Copy)]
struct View {
    origin: Point,
    scale: f64,
}

impl View {
    fn point(&self, p: Point) -> Point {
        Point::new((p.x - self.origin.x) * self.scale, (p.y - self.origin.y) * self.scale)
    }

    fn rect(&self, r: Rect) -> Rect {
        let p = self.point(Point::new(r.x, r.y));
        Rect::new(p.x, p.y, r.w * self.scale, r.h * self.scale)
    }

    fn stroke(&self, stroke: &[Point]) -> Vec<Point> {
        stroke.iter().map(|&p| self.point(p)).collect()
    }
}

/// Size factor for marks on a screenshot. Windows screen units are physical
/// pixels, so `scale` is 1 there even on dense displays; large images get larger
/// marks. The overlay follows `scale` alone, which carries the display setting.
fn mark_scale(width: u32, height: u32, scale: f64) -> f64 {
    scale.max((width.min(height) as f64 / 1200.0).min(2.0)).max(1.0)
}

fn overlaps(a: &Rect, b: &Rect) -> bool {
    a.intersection(b).is_some()
}

/// `r` moved (not resized) to lie inside a `width` x `height` image.
fn keep_inside(r: Rect, width: f64, height: f64) -> Rect {
    Rect::new(r.x.min(width - r.w).max(0.0), r.y.min(height - r.h).max(0.0), r.w, r.h)
}

/// The first candidate that is fully visible, free and clear of the drawn
/// `ink`; else the first visible and free one; else the first.
fn place(candidates: &[Rect], taken: &[Rect], ink: &[Vec<Point>], width: f64, height: f64) -> Rect {
    let fits = |c: &Rect| c.y >= 0.0 && c.bottom() <= height && !taken.iter().any(|t| overlaps(c, t));
    let clear = |c: &Rect| !ink.iter().flatten().any(|&p| c.contains(p));
    let slid = || candidates.iter().map(|c| Rect::new(c.x.min(width - c.w).max(0.0), c.y, c.w, c.h));
    slid()
        .find(|c| fits(c) && clear(c))
        .or_else(|| slid().find(fits))
        .unwrap_or_else(|| keep_inside(candidates[0], width, height))
}

/// Draw `scene` for the screen area `viewport` at `scale` pixels per screen
/// unit, on a transparent background. Straight alpha.
pub fn overlay(scene: &Scene, viewport: Rect, scale: f64, font: Option<&Font>) -> Image {
    let width = (viewport.w * scale).round().max(0.0) as u32;
    let height = (viewport.h * scale).round().max(0.0) as u32;
    let rgba = vec![0; width as usize * height as usize * 4];
    let mut canvas = Canvas { img: Image { width, height, rgba } };
    if width == 0 || height == 0 {
        return canvas.img;
    }
    let view = View { origin: Point::new(viewport.x, viewport.y), scale };
    let ui = scale.max(1.0);
    let (w, h) = (width as f64, height as f64);
    let screen = Rect::new(0.0, 0.0, w, h);
    let strokes: Vec<Vec<Point>> = scene.strokes.iter().map(|s| view.stroke(s)).collect();

    // Outlines are pulled in from the edges, where the recording frame is.
    let visible = screen.expand(-6.0 * ui);
    let boxes: Vec<(Rect, &str, bool)> = scene
        .highlights
        .iter()
        .filter_map(|hl| {
            let mut r = view.rect(hl.rect);
            // A point or a hairline still gets a box that can be seen.
            let (grow_x, grow_y) = ((8.0 * ui - r.w).max(0.0), (8.0 * ui - r.h).max(0.0));
            r = Rect::new(r.x - grow_x / 2.0, r.y - grow_y / 2.0, r.w + grow_x, r.h + grow_y);
            Some((r.intersection(&visible)?, hl.label.as_str(), hl.preview))
        })
        .collect();

    if scene.recording {
        let t = (3.0 * ui).round();
        let line = ui.round();
        for (inset, size, color) in [(0.0, t, RECORD), (t, line, [255, 255, 255, 150])] {
            let r = screen.expand(-inset);
            canvas.round_rect(Rect::new(r.x, r.y, r.w, size), 0.0, color);
            canvas.round_rect(Rect::new(r.x, r.bottom() - size, r.w, size), 0.0, color);
            canvas.round_rect(Rect::new(r.x, r.y + size, size, r.h - 2.0 * size), 0.0, color);
            canvas.round_rect(Rect::new(r.right() - size, r.y + size, size, r.h - 2.0 * size), 0.0, color);
        }
    }

    for preview in [false, true] {
        let mut lines = Lines::new(&canvas, ui * if preview { 1.0 } else { 1.25 }, ui);
        for (r, _, _) in boxes.iter().filter(|b| b.2 == preview) {
            if preview {
                dashed(&mut lines, *r, 6.0 * ui, 10.0 * ui);
            } else {
                lines.polyline(&outline(*r));
            }
        }
        lines.paint(&mut canvas, if preview { BLUE_PREVIEW } else { BLUE });
    }
    let mut ink = Lines::new(&canvas, 2.0 * ui, 1.5 * ui);
    for stroke in &strokes {
        ink.polyline(stroke);
    }
    ink.paint(&mut canvas, INK);

    // Fixed elements first, so that highlight labels can keep clear of them.
    let badge = scene.recording.then(|| {
        let text_width = font.map_or(0.0, |f| f.width("REC", (13.0 * ui) as f32) as f64 + 6.0 * ui);
        let pill = 24.0 * ui;
        let width = pill + text_width + if font.is_some() { 6.0 * ui } else { 0.0 };
        Rect::new((w - width) / 2.0, 10.0 * ui, width, pill)
    });
    let hud = font.and_then(|f| Hud::layout(f, &scene.hud, ui, w, h, &boxes, &strokes));
    let mut taken: Vec<Rect> = badge.iter().copied().chain(hud.iter().map(|p| p.rect)).collect();

    if let Some(font) = font {
        let px = (13.0 * ui) as f32;
        for &(r, label, preview) in &boxes {
            if label.is_empty() {
                continue;
            }
            let text = font.fit(label, px, (420.0 * ui).min(w - 16.0 * ui) as f32);
            let (lw, lh) = (font.width(&text, px) as f64 + 14.0 * ui, 22.0 * ui);
            let gap = 4.0 * ui;
            let spot = |x: f64, y: f64| Rect::new(x, y, lw, lh);
            // Next to the box first, then further out, past a circle drawn around it.
            let mut spots = vec![spot(r.x, r.y - lh - gap), spot(r.x, r.bottom() + gap)];
            for k in 1..4 {
                let step = k as f64 * (lh + gap);
                spots.push(spot(r.x, r.y - lh - gap - step));
                spots.push(spot(r.x, r.bottom() + gap + step));
            }
            spots.push(spot(r.right() - lw, r.y - lh - gap));
            spots.push(spot(r.x + gap, r.y + gap));
            let at = place(&spots, &taken, &strokes, w, h);
            taken.push(at);
            let (edge, fill, ink) =
                if preview { (BLUE_PREVIEW, [255, 255, 255, 225], BLUE) } else { (HALO, BLUE, WHITE) };
            canvas.panel(at, (6.0 * ui) as f32, ui as f32, edge, fill);
            canvas.text(font, &text, Point::new(at.x + 7.0 * ui, at.y), at.h, px, ink);
        }
    }

    if let (Some(hud), Some(font)) = (hud, font) {
        hud.draw(&mut canvas, font, ui);
    }

    if let Some(r) = badge {
        canvas.panel(r.expand(ui), (r.h / 2.0 + ui) as f32, ui as f32, PANEL_EDGE, PANEL);
        canvas.disc(r.x + r.h / 2.0, r.y + r.h / 2.0, 5.0 * ui, RECORD);
        if let Some(font) = font {
            canvas.text(font, "REC", Point::new(r.x + r.h - 2.0 * ui, r.y), r.h, (13.0 * ui) as f32, WHITE);
        }
    }
    canvas.img
}

/// The corner panel that says what was just added to the context.
struct Hud {
    rect: Rect,
    /// Wrapped rows of each entry.
    entries: Vec<Vec<String>>,
}

impl Hud {
    const FONT: f64 = 14.0;
    const ROW: f64 = 20.0;
    const GAP: f64 = 6.0;
    const PAD: f64 = 12.0;
    /// Room for the dot in front of each entry.
    const INDENT: f64 = 14.0;

    fn layout(
        font: &Font,
        lines: &[String],
        ui: f64,
        width: f64,
        height: f64,
        boxes: &[(Rect, &str, bool)],
        strokes: &[Vec<Point>],
    ) -> Option<Hud> {
        let px = (Self::FONT * ui) as f32;
        let margin = 16.0 * ui;
        let text_max = (480.0 * ui).min(width - 2.0 * (margin + Self::PAD * ui) - Self::INDENT * ui);
        if text_max < 4.0 * Self::FONT * ui {
            return None;
        }
        // When space runs out the oldest (first) entries are left out.
        let mut entries = Vec::new();
        let mut used = 2.0 * Self::PAD * ui;
        let mut widest = 0.0f32;
        for line in lines.iter().rev() {
            let rows = font.wrap(line, px, text_max as f32, 3);
            if rows.is_empty() {
                continue;
            }
            used +=
                rows.len() as f64 * Self::ROW * ui + if entries.is_empty() { 0.0 } else { Self::GAP * ui };
            if used > height * 0.6 && !entries.is_empty() {
                used -= rows.len() as f64 * Self::ROW * ui + Self::GAP * ui;
                break;
            }
            widest = rows.iter().fold(widest, |m, r| m.max(font.width(r, px)));
            entries.push(rows);
        }
        if entries.is_empty() {
            return None;
        }
        entries.reverse();
        let w = widest as f64 + (2.0 * Self::PAD + Self::INDENT) * ui;
        // The larger bottom margin keeps clear of a taskbar or dock.
        let (left, right) = (margin, width - margin - w);
        let (top, bottom) = (48.0 * ui, height - 56.0 * ui - used);
        let corners = [(right, bottom), (left, bottom), (right, top), (left, top)]
            .map(|(x, y)| keep_inside(Rect::new(x, y, w, used), width, height));
        // Get out of the way of what is being marked.
        let free = |r: &Rect| {
            let near = r.expand(8.0 * ui);
            !boxes.iter().any(|b| overlaps(&near, &b.0))
                && !strokes.iter().flatten().any(|&p| near.contains(p))
        };
        let rect = corners.into_iter().find(free).unwrap_or(corners[0]);
        Some(Hud { rect, entries })
    }

    fn draw(&self, canvas: &mut Canvas, font: &Font, ui: f64) {
        canvas.panel(self.rect.expand(ui), (11.0 * ui) as f32, ui as f32, PANEL_EDGE, PANEL);
        let px = (Self::FONT * ui) as f32;
        let mut y = self.rect.y + Self::PAD * ui;
        for rows in &self.entries {
            let x = self.rect.x + Self::PAD * ui;
            canvas.disc(x + 3.0 * ui, y + Self::ROW * ui / 2.0, 3.0 * ui, [110, 170, 255, 255]);
            for row in rows {
                let at = Point::new(x + Self::INDENT * ui, y);
                canvas.text(font, row, at, Self::ROW * ui, px, WHITE);
                y += Self::ROW * ui;
            }
            y += Self::GAP * ui;
        }
    }
}

/// Containers that are far larger than the mark would only frame the whole image.
fn worth_boxing(e: &Element, mark: Rect) -> bool {
    let container = matches!(e.role.as_str(), "window" | "pane" | "group" | "document" | "web" | "other");
    e.bounds.w > 0.0 && e.bounds.h > 0.0 && !(container && e.bounds.area() > 4.0 * mark.area().max(2500.0))
}

/// The screenshot with the given marks, their numbers and element boxes.
/// Withdrawn marks are drawn grey and labelled as such.
pub fn annotate(shot: &Screenshot, marks: &[Mark], font: Option<&Font>) -> Image {
    let mut canvas = Canvas { img: shot.image.clone() };
    let (width, height) = (shot.image.width, shot.image.height);
    if width == 0 || height == 0 || shot.image.rgba.len() != width as usize * height as usize * 4 {
        return canvas.img;
    }
    let scale = if shot.bounds.w > 0.0 { width as f64 / shot.bounds.w } else { 1.0 };
    let view = View { origin: Point::new(shot.bounds.x, shot.bounds.y), scale };
    let ui = mark_scale(width, height, scale);
    let (w, h) = (width as f64, height as f64);
    let screen = Rect::new(0.0, 0.0, w, h);

    // Withdrawn marks first, so that current ones lie on top.
    let mut ordered: Vec<&Mark> = marks.iter().collect();
    ordered.sort_by_key(|m| (m.withdrawn_at.is_none(), m.id));

    for &mark in &ordered {
        let withdrawn = mark.withdrawn_at.is_some();
        let mut boxes = Lines::new(&canvas, 0.75 * ui, ui);
        let elements = mark.elements.iter().filter(|e| worth_boxing(e, mark.bounds));
        for e in elements.take(16).chain(mark.from.iter()).chain(mark.to.iter()) {
            let r = view.rect(e.bounds);
            if !overlaps(&r, &screen) {
                continue;
            }
            if withdrawn {
                dashed(&mut boxes, r, 5.0 * ui, 9.0 * ui);
            } else {
                boxes.polyline(&outline(r));
            }
        }
        boxes.paint(&mut canvas, if withdrawn { GREY } else { BLUE });

        let mut ink = Lines::new(&canvas, 1.75 * ui, 1.25 * ui);
        for stroke in &mark.strokes {
            ink.polyline(&view.stroke(stroke));
        }
        // A selection has no strokes, so its area is framed.
        if mark.strokes.iter().all(|s| s.is_empty()) && mark.bounds.area() > 0.0 {
            ink.polyline(&outline(view.rect(mark.bounds).expand(2.0 * ui)));
        }
        ink.paint(&mut canvas, if withdrawn { GREY } else { INK });
        // A click without a drag is a dot that must be larger than a line end.
        if mark.gesture == Gesture::Point {
            if let Some(&p) = mark.strokes.iter().flatten().next() {
                let p = view.point(p);
                canvas.disc(p.x, p.y, 7.0 * ui, HALO);
                canvas.disc(p.x, p.y, 5.0 * ui, if withdrawn { GREY } else { INK });
            }
        }
    }

    // Numbers last, so that no line crosses them.
    ordered.sort_by_key(|m| m.id);
    let mut taken: Vec<Rect> = Vec::new();
    for mark in ordered {
        let b = view.rect(mark.bounds);
        if !overlaps(&b.expand(1.0), &screen) {
            continue;
        }
        let px = (14.0 * ui) as f32;
        let number = mark.id.to_string();
        let number_width = font.map_or(0.0, |f| f.width(&number, px) as f64);
        let size = 24.0 * ui;
        let pill = (number_width + 12.0 * ui).max(size);
        let note = font.filter(|_| mark.withdrawn_at.is_some()).map(|f| {
            let px = (12.0 * ui) as f32;
            (f, px, f.width("withdrawn", px) as f64 + 8.0 * ui)
        });
        let total = pill + note.map_or(0.0, |n| n.2);
        let spot = |x: f64, y: f64| Rect::new(x, y, total, size);
        // Beside the outermost ink towards each corner, not the corner of the
        // bounds, which is far from a circle or an arrow.
        let ink: Vec<Point> = mark.strokes.iter().flatten().map(|&p| view.point(p)).collect();
        let corner = |sx: f64, sy: f64| {
            let fallback = Point::new(b.center().x + sx * b.w / 2.0, b.center().y + sy * b.h / 2.0);
            ink.iter()
                .copied()
                .max_by(|p, q| (sx * p.x + sy * p.y).total_cmp(&(sx * q.x + sy * q.y)))
                .unwrap_or(fallback)
        };
        let off = size + 2.0 * ui;
        let (tl, tr) = (corner(-1.0, -1.0), corner(1.0, -1.0));
        let (bl, br) = (corner(-1.0, 1.0), corner(1.0, 1.0));
        let mut spots = vec![
            spot(tl.x - total - 2.0 * ui, tl.y - off),
            spot(tr.x + 2.0 * ui, tr.y - off),
            spot(bl.x - total - 2.0 * ui, bl.y + off - size),
            spot(br.x + 2.0 * ui, br.y + off - size),
        ];
        spots.extend((1..8).map(|k| spot(tl.x - off + k as f64 * (size + 4.0 * ui), tl.y - off)));
        let at = place(&spots, &taken, &[], w, h);
        taken.push(at);

        let color = if mark.withdrawn_at.is_some() { GREY } else { INK };
        let rim = 2.0 * ui;
        canvas.panel(at.expand(rim), (size / 2.0 + rim) as f32, rim as f32, WHITE, color);
        if let Some(font) = font {
            let x = at.x + (pill - number_width) / 2.0;
            canvas.text(font, &number, Point::new(x, at.y), size, px, WHITE);
        }
        if let Some((font, px, _)) = note {
            canvas.text(font, "withdrawn", Point::new(at.x + pill, at.y), size, px, WHITE);
        }
    }
    canvas.img
}

/// Cut out `area` (screen coordinates) plus `margin`, clipped to the image.
/// An area that misses the image gives an empty (0 x 0) image.
pub fn crop(shot: &Screenshot, area: Rect, margin: f64) -> Image {
    let image = &shot.image;
    let (w, h) = (image.width as f64, image.height as f64);
    if image.rgba.len() != image.width as usize * image.height as usize * 4 {
        return Image::default();
    }
    let scale = if shot.bounds.w > 0.0 { w / shot.bounds.w } else { 1.0 };
    let view = View { origin: Point::new(shot.bounds.x, shot.bounds.y), scale };
    let r = view.rect(area.expand(margin));
    let (x0, y0) = (r.x.floor().max(0.0), r.y.floor().max(0.0));
    // A point inside the image keeps at least its own pixel.
    let x1 = r.right().ceil().max(r.x.floor() + 1.0).min(w);
    let y1 = r.bottom().ceil().max(r.y.floor() + 1.0).min(h);
    if !(x1 > x0 && y1 > y0) {
        return Image::default();
    }
    let (x0, y0, x1, y1) = (x0 as usize, y0 as usize, x1 as usize, y1 as usize);
    let mut rgba = Vec::with_capacity((x1 - x0) * (y1 - y0) * 4);
    for y in y0..y1 {
        let row = y * image.width as usize;
        rgba.extend_from_slice(&image.rgba[(row + x0) * 4..(row + x1) * 4]);
    }
    Image { width: (x1 - x0) as u32, height: (y1 - y0) as u32, rgba }
}

/// Read a PNG with colour, with or without alpha, as 8 bit RGBA.
pub fn load_png(path: &Path) -> std::io::Result<Image> {
    let invalid = |why: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, why.to_string());
    let mut decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path)?));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    let mut pixels = vec![0; reader.output_buffer_size().ok_or_else(|| invalid("image too large"))?];
    let info = reader.next_frame(&mut pixels)?;
    pixels.truncate(info.buffer_size());
    let rgba = match info.color_type {
        png::ColorType::Rgba => pixels,
        png::ColorType::Rgb => pixels.as_chunks::<3>().0.iter().flat_map(|&[r, g, b]| [r, g, b, 255]).collect(),
        _ => return Err(invalid("not a colour image")),
    };
    Ok(Image { width: info.width, height: info.height, rgba })
}

pub fn save_png(image: &Image, path: &Path) -> std::io::Result<()> {
    if image.width == 0
        || image.height == 0
        || image.rgba.len() != image.width as usize * image.height as usize * 4
    {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "empty or malformed image"));
    }
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut encoder = png::Encoder::new(file, image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    // Screenshots are saved while the person works, so speed beats size.
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&image.rgba)?;
    writer.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Highlight;

    fn alpha(img: &Image, x: u32, y: u32) -> u8 {
        img.rgba[((y * img.width + x) * 4 + 3) as usize]
    }

    fn rgb(img: &Image, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * img.width + x) * 4) as usize;
        [img.rgba[i], img.rgba[i + 1], img.rgba[i + 2]]
    }

    fn line(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<Point> {
        vec![Point::new(x0, y0), Point::new(x1, y1)]
    }

    fn shot(w: u32, h: u32, bounds: Rect) -> Screenshot {
        Screenshot { image: Image { width: w, height: h, rgba: vec![255; (w * h * 4) as usize] }, bounds }
    }

    #[test]
    fn empty_scene_is_fully_transparent() {
        let img = overlay(&Scene::default(), Rect::new(0.0, 0.0, 200.0, 100.0), 2.0, None);
        assert_eq!((img.width, img.height), (400, 200));
        assert!(img.rgba.iter().all(|&b| b == 0));
    }

    #[test]
    fn stroke_is_placed_by_viewport_and_scale() {
        let scene = Scene { strokes: vec![line(-90.0, 50.0, -10.0, 50.0)], ..Default::default() };
        let img = overlay(&scene, Rect::new(-100.0, 0.0, 100.0, 100.0), 2.0, None);
        assert_eq!(alpha(&img, 100, 100), 255);
        assert_eq!(rgb(&img, 100, 100), [INK[0], INK[1], INK[2]]);
        assert_eq!(alpha(&img, 100, 130), 0);
        assert_eq!(alpha(&img, 2, 100), 0);
    }

    #[test]
    fn shapes_outside_and_non_finite_points_are_harmless() {
        let scene = Scene {
            strokes: vec![
                line(-1e7, -1e7, 1e7, 1e7),
                line(f64::NAN, 0.0, 5.0, 5.0),
                vec![],
                line(900.0, 900.0, 900.0, 900.0),
            ],
            highlights: vec![Highlight {
                rect: Rect::new(5000.0, 5000.0, 10.0, 10.0),
                label: "far".into(),
                preview: false,
            }],
            hud: vec!["x".repeat(5000)],
            recording: true,
        };
        for size in [1.0, 7.0, 300.0] {
            overlay(&scene, Rect::new(0.0, 0.0, size, size), 1.0, Font::system().as_ref());
        }
        overlay(&scene, Rect::new(0.0, 0.0, 0.0, 0.0), 1.0, None);
    }

    #[test]
    fn preview_is_dashed_and_without_font_there_is_no_panel() {
        let rect = Rect::new(20.0, 20.0, 200.0, 100.0);
        let top = |preview| {
            let highlights = vec![Highlight { rect, label: "button".into(), preview }];
            let scene = Scene { highlights, hud: vec!["added".into()], ..Default::default() };
            let img = overlay(&scene, Rect::new(0.0, 0.0, 400.0, 300.0), 1.0, None);
            assert_eq!(alpha(&img, 370, 230), 0);
            (20..220).filter(|&x| alpha(&img, x, 20) == 0).count()
        };
        assert_eq!(top(false), 0);
        assert!(top(true) > 30);
    }

    #[test]
    fn text_fits_its_width() {
        let Some(font) = Font::system() else { return };
        let long = "the quick brown fox jumps over the lazy dog, again and again and again ".repeat(4);
        assert!(font.width(&font.fit(&long, 14.0, 100.0), 14.0) <= 100.0);
        let rows = font.wrap(&long, 14.0, 200.0, 3);
        assert_eq!(rows.len(), 3);
        assert!(rows[2].ends_with('…'));
        assert!(rows.iter().all(|r| font.width(r, 14.0) <= 200.0), "{rows:?}");
        assert_eq!(font.wrap("a b", 14.0, 200.0, 3), ["a b"]);
    }

    #[test]
    fn panel_leaves_the_corner_that_is_being_marked() {
        let Some(font) = Font::system() else { return };
        let lines = ["Mark 1: circle".to_string()];
        let at = |strokes: &[Vec<Point>]| {
            Hud::layout(&font, &lines, 1.0, 800.0, 600.0, &[], strokes).map(|h| h.rect).unwrap()
        };
        let usual = at(&[]);
        assert!(usual.x > 400.0 && usual.y > 300.0 && usual.right() <= 800.0 && usual.bottom() <= 600.0);
        let c = usual.center();
        assert!(at(&[line(c.x, c.y, c.x, c.y)]).x < 400.0);
    }

    #[test]
    fn labels_stay_inside_and_apart() {
        let spot = |x, y| Rect::new(x, y, 100.0, 20.0);
        let taken = [spot(0.0, 0.0)];
        let spots = [spot(10.0, -30.0), spot(10.0, 40.0), spot(10.0, 90.0)];
        assert_eq!(place(&spots, &taken, &[], 300.0, 200.0), spots[1]);
        // A spot that the drawing crosses is passed over.
        let ink = [line(20.0, 50.0, 30.0, 50.0)];
        assert_eq!(place(&spots, &taken, &ink, 300.0, 200.0), spots[2]);
        assert_eq!(place(&[spot(280.0, -30.0)], &taken, &[], 300.0, 200.0), spot(200.0, 0.0));
    }

    #[test]
    fn panel_has_one_edge_all_round_and_an_even_fill() {
        let mut canvas = Canvas { img: Image { width: 100, height: 60, rgba: vec![0; 100 * 60 * 4] } };
        canvas.panel(Rect::new(10.0, 10.0, 80.0, 40.0), 8.0, 2.0, RECORD, PANEL);
        for (x, y) in [(50, 10), (50, 49), (10, 30), (89, 30)] {
            assert_eq!(rgb(&canvas.img, x, y), [RECORD[0], RECORD[1], RECORD[2]], "{x},{y}");
        }
        for (x, y) in [(50, 12), (50, 30), (13, 30), (86, 30), (20, 30)] {
            assert_eq!(&rgb(&canvas.img, x, y), &PANEL[..3], "{x},{y}");
            assert_eq!(alpha(&canvas.img, x, y), PANEL[3], "{x},{y}");
        }
        assert_eq!(alpha(&canvas.img, 9, 30), 0);
    }

    #[test]
    fn withdrawn_marks_stay_visible_in_grey() {
        let mark = |withdrawn_at| Mark {
            id: 1,
            strokes: vec![line(120.0, 150.0, 180.0, 150.0)],
            bounds: Rect::new(120.0, 150.0, 60.0, 0.0),
            withdrawn_at,
            ..Default::default()
        };
        let shot = shot(400, 400, Rect::new(100.0, 100.0, 200.0, 200.0));
        let live = annotate(&shot, &[mark(None)], None);
        let gone = annotate(&shot, &[mark(Some(5))], None);
        assert_eq!(rgb(&live, 100, 100), [INK[0], INK[1], INK[2]]);
        assert_eq!(rgb(&gone, 100, 100), [GREY[0], GREY[1], GREY[2]]);
        assert_eq!(rgb(&live, 390, 390), [255, 255, 255]);
    }

    #[test]
    fn crop_is_clipped_to_the_image() {
        let shot = shot(200, 100, Rect::new(10.0, 10.0, 100.0, 50.0));
        let c = crop(&shot, Rect::new(20.0, 20.0, 10.0, 5.0), 2.0);
        assert_eq!((c.width, c.height), (28, 18));
        let c = crop(&shot, Rect::new(0.0, 0.0, 500.0, 500.0), 4.0);
        assert_eq!((c.width, c.height), (200, 100));
        let c = crop(&shot, Rect::new(30.0, 30.0, 0.0, 0.0), 0.0);
        assert_eq!((c.width, c.height), (1, 1));
        assert_eq!(crop(&shot, Rect::new(900.0, 900.0, 5.0, 5.0), 1.0), Image::default());
    }

    #[test]
    fn png_round_trip() {
        let image = Image { width: 3, height: 2, rgba: (0..24).collect() };
        let path = std::env::temp_dir().join(format!("pointback-render-{}.png", std::process::id()));
        save_png(&image, &path).unwrap();
        let mut reader = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&path).unwrap()))
            .read_info()
            .unwrap();
        let mut data = vec![0; reader.output_buffer_size().unwrap()];
        reader.next_frame(&mut data).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(data, image.rgba);
        assert!(save_png(&Image::default(), &path).is_err());
    }
}
