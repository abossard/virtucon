//! A scripted platform for tests and for `pointback demo`.

use crate::config::Config;
use crate::engine::Engine;
use crate::geom::{Point, Rect};
use crate::handoff::LaunchPlan;
use crate::model::{Element, Heading, Image, RemarkSource, Screenshot, TextContext, WindowInfo};
use crate::platform::{Command, Input, Platform, Scene};
use std::f64::consts::TAU;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A line of text on screen, with what `text_in` and selections report for it.
#[derive(Clone, Debug, Default)]
pub struct FakeText {
    pub rect: Rect,
    pub context: TextContext,
}

#[derive(Clone, Debug, Default)]
pub struct FakeWindow {
    pub info: WindowInfo,
    /// In document order, containers first.
    pub elements: Vec<Element>,
    pub texts: Vec<FakeText>,
    /// Diagram connectors, drawn as arrows.
    pub connectors: Vec<(Point, Point)>,
}

/// An operating system made of rectangles. Tests change the fields to script
/// what happens and read what the engine asked for.
#[derive(Debug)]
pub struct FakePlatform {
    pub screen: Rect,
    /// The foreground window.
    pub window: Option<FakeWindow>,
    /// Other visible windows, behind it.
    pub background: Vec<FakeWindow>,
    /// Screen units per logical pixel.
    pub scale: f64,
    /// How long asking for elements takes, as on a large page.
    pub walk_delay: Duration,
    pub selection: Option<TextContext>,
    pub scenes: Vec<Scene>,
    pub launches: Vec<LaunchPlan>,
    pub clipboard: Option<String>,
    pub listening: bool,
    pub notes_opened: u32,
    /// What the engine last said must not show in a screenshot.
    pub excluded_apps: Vec<String>,
    pub captures: u32,
    /// Element, text and selection queries.
    pub queries: u32,
    /// Set to make the respective call fail.
    pub capture_error: Option<String>,
    pub listen_error: Option<String>,
    pub launch_error: Option<String>,
}

impl Default for FakePlatform {
    fn default() -> Self {
        Self {
            screen: Rect::new(0.0, 0.0, 1280.0, 800.0),
            window: None,
            background: Vec::new(),
            scale: 1.0,
            walk_delay: Duration::ZERO,
            selection: None,
            scenes: Vec::new(),
            launches: Vec::new(),
            clipboard: None,
            listening: false,
            notes_opened: 0,
            excluded_apps: Vec::new(),
            captures: 0,
            queries: 0,
            capture_error: None,
            listen_error: None,
            launch_error: None,
        }
    }
}

impl FakePlatform {
    /// The scene on screen now.
    pub fn scene(&self) -> Scene {
        self.scenes.last().cloned().unwrap_or_default()
    }

    /// The window that shows at `p`; the front one where no other is.
    fn under(&self, p: Point) -> Option<&FakeWindow> {
        let mut all = self.window.iter().chain(&self.background);
        all.find(|w| w.info.bounds.contains(p)).or(self.window.as_ref())
    }

    fn elements(&self, at: Point) -> &[Element] {
        self.under(at).map_or(&[], |w| &w.elements)
    }

    fn draw(&self) -> Image {
        let (width, height) = (self.screen.w as u32, self.screen.h as u32);
        let mut image = Image { width, height, rgba: vec![0; width as usize * height as usize * 4] };
        fill(&mut image, self.screen, [58, 66, 82, 255]);
        for window in self.background.iter().rev().chain(&self.window) {
            paint(&mut image, window);
        }
        image
    }
}

fn paint(image: &mut Image, window: &FakeWindow) {
    let b = window.info.bounds;
    fill(image, b, [252, 252, 250, 255]);
    fill(image, Rect::new(b.x, b.y, b.w, 36.0), [222, 224, 230, 255]);
    write(image, &window.info.title, Point::new(b.x + 14.0, b.y + 11.0), 2, DARK);
    for &(from, to) in &window.connectors {
        line(image, from, to, GREY);
        let (dx, dy) = ((to.x - from.x) / from.distance(to), (to.y - from.y) / from.distance(to));
        for side in [-1.0, 1.0] {
            let barb = Point::new(to.x - 10.0 * dx - side * 6.0 * dy, to.y - 10.0 * dy + side * 6.0 * dx);
            line(image, to, barb, GREY);
        }
    }
    for e in &window.elements {
        let r = e.bounds;
        let centred = |scale: u32| {
            let w = e.name.chars().count() as f64 * 6.0 * scale as f64;
            Point::new(r.x + (r.w - w) / 2.0, r.y + (r.h - 7.0 * scale as f64) / 2.0)
        };
        match e.role.as_str() {
            "heading" => {
                let scale = if e.heading_level == Some(1) { 3 } else { 2 };
                write(image, &e.name, Point::new(r.x, r.y + 4.0), scale, [20, 24, 40, 255]);
            }
            "text" => write(image, &e.name, Point::new(r.x, r.y + 5.0), 2, DARK),
            "link" => write(image, &e.name, Point::new(r.x, r.y + 5.0), 2, [40, 90, 200, 255]),
            "button" => {
                fill(image, r, [126, 138, 160, 255]);
                write(image, &e.name, centred(2), 2, [255, 255, 255, 255]);
            }
            "textfield" => {
                frame(image, r, GREY);
                write(image, &e.name, Point::new(r.x + 10.0, r.y + 11.0), 2, GREY);
            }
            "shape" => {
                fill(image, r, [222, 235, 252, 255]);
                frame(image, r, [60, 100, 170, 255]);
                write(image, &e.name, centred(2), 2, DARK);
            }
            _ => {}
        }
    }
}

impl Platform for FakePlatform {
    fn name(&self) -> &'static str {
        "fake"
    }

    fn active_window(&mut self) -> Option<WindowInfo> {
        self.window.as_ref().map(|w| w.info.clone())
    }

    fn window_at(&mut self, p: Point) -> Option<WindowInfo> {
        self.under(p).map(|w| w.info.clone())
    }

    fn ui_scale(&mut self, _p: Point) -> f64 {
        self.scale
    }

    fn exclude_from_capture(&mut self, apps: &[String]) {
        self.excluded_apps = apps.to_vec();
    }

    fn capture(&mut self, _around: Point) -> Result<Screenshot, String> {
        if let Some(e) = &self.capture_error {
            return Err(e.clone());
        }
        self.captures += 1;
        Ok(Screenshot { image: self.draw(), bounds: self.screen })
    }

    fn element_at(&mut self, p: Point) -> Option<Element> {
        self.queries += 1;
        let at = self.elements(p).iter().filter(|e| e.bounds.contains(p));
        at.min_by(|a, b| a.bounds.area().total_cmp(&b.bounds.area())).cloned()
    }

    fn elements_in(&mut self, area: Rect) -> Vec<Element> {
        self.queries += 1;
        std::thread::sleep(self.walk_delay);
        let area = area.expand(0.5);
        let shown = self.elements(area.center()).iter();
        shown.filter(|e| e.bounds.intersection(&area).is_some()).cloned().collect()
    }

    fn text_in(&mut self, area: Rect) -> Option<TextContext> {
        self.queries += 1;
        let covered: Vec<&FakeText> = self
            .under(area.center())
            .into_iter()
            .flat_map(|w| &w.texts)
            .filter(|t| {
                let c = t.rect.center();
                c.y >= area.y && c.y <= area.bottom() && t.rect.x < area.right() && t.rect.right() > area.x
            })
            .collect();
        let (first, last) = (covered.first()?, covered.last()?);
        let mut context = first.context.clone();
        context.text = covered.iter().map(|t| t.context.text.as_str()).collect::<Vec<_>>().join("\n");
        context.after = last.context.after.clone();
        Some(context)
    }

    fn selected_text(&mut self) -> Option<TextContext> {
        self.queries += 1;
        self.selection.clone()
    }

    fn present(&mut self, scene: &Scene) {
        self.scenes.push(scene.clone());
    }

    fn open_note(&mut self) {
        self.notes_opened += 1;
    }

    fn set_clipboard(&mut self, text: &str) -> Result<(), String> {
        self.clipboard = Some(text.into());
        Ok(())
    }

    fn set_listening(&mut self, on: bool, _language: &str) -> Result<(), String> {
        if let Some(e) = &self.listen_error {
            return Err(e.clone());
        }
        self.listening = on;
        Ok(())
    }

    fn launch(&mut self, plan: &LaunchPlan) -> Result<(), String> {
        if let Some(e) = &self.launch_error {
            return Err(e.clone());
        }
        self.launches.push(plan.clone());
        Ok(())
    }
}

const DARK: [u8; 4] = [45, 48, 56, 255];
const GREY: [u8; 4] = [140, 146, 158, 255];

fn fill(image: &mut Image, r: Rect, color: [u8; 4]) {
    let x0 = r.x.max(0.0) as usize;
    let x1 = (r.right().max(0.0) as usize).min(image.width as usize);
    let y0 = r.y.max(0.0) as usize;
    let y1 = (r.bottom().max(0.0) as usize).min(image.height as usize);
    for y in y0..y1 {
        let row = y * image.width as usize * 4;
        for pixel in image.rgba[row + x0 * 4..row + x1.max(x0) * 4].as_chunks_mut::<4>().0 {
            *pixel = color;
        }
    }
}

fn frame(image: &mut Image, r: Rect, color: [u8; 4]) {
    for side in [
        Rect::new(r.x, r.y, r.w, 2.0),
        Rect::new(r.x, r.bottom() - 2.0, r.w, 2.0),
        Rect::new(r.x, r.y, 2.0, r.h),
        Rect::new(r.right() - 2.0, r.y, 2.0, r.h),
    ] {
        fill(image, side, color);
    }
}

fn line(image: &mut Image, from: Point, to: Point, color: [u8; 4]) {
    let steps = from.distance(to).ceil().max(1.0);
    for i in 0..=steps as u32 {
        let f = f64::from(i) / steps;
        let (x, y) = (from.x + (to.x - from.x) * f, from.y + (to.y - from.y) * f);
        fill(image, Rect::new(x - 1.0, y - 1.0, 2.0, 2.0), color);
    }
}

/// Text in a 5x7 pixel font, so the pictures can be read without system fonts.
fn write(image: &mut Image, text: &str, at: Point, scale: u32, color: [u8; 4]) {
    let s = f64::from(scale);
    for (i, c) in text.chars().enumerate() {
        let index = (c as usize).checked_sub(32).filter(|&i| i < 95).unwrap_or('?' as usize - 32);
        for column in 0..5 {
            let bits = FONT[index * 5 + column];
            for row in (0..7).filter(|row| bits >> row & 1 == 1) {
                let x = at.x + (i * 6 + column) as f64 * s;
                fill(image, Rect::new(x, at.y + f64::from(row) * s, s, s), color);
            }
        }
    }
}

/// ASCII 32 to 126, five columns per character, lowest bit on top.
#[rustfmt::skip]
const FONT: [u8; 475] = [
    0,0,0,0,0, 0,0,95,0,0, 0,7,0,7,0, 20,127,20,127,20, 36,42,127,42,18, 35,19,8,100,98, 54,73,85,34,80,
    0,5,3,0,0, 0,28,34,65,0, 0,65,34,28,0, 8,42,28,42,8, 8,8,62,8,8, 0,80,48,0,0, 8,8,8,8,8, 0,96,96,0,0,
    32,16,8,4,2, 62,81,73,69,62, 0,66,127,64,0, 66,97,81,73,70, 33,65,69,75,49, 24,20,18,127,16,
    39,69,69,69,57, 60,74,73,73,48, 1,113,9,5,3, 54,73,73,73,54, 6,73,73,41,30, 0,54,54,0,0, 0,86,54,0,0,
    0,8,20,34,65, 20,20,20,20,20, 65,34,20,8,0, 2,1,81,9,6, 50,73,121,65,62, 126,17,17,17,126,
    127,73,73,73,54, 62,65,65,65,34, 127,65,65,34,28, 127,73,73,73,65, 127,9,9,1,1, 62,65,65,81,50,
    127,8,8,8,127, 0,65,127,65,0, 32,64,65,63,1, 127,8,20,34,65, 127,64,64,64,64, 127,2,4,2,127,
    127,4,8,16,127, 62,65,65,65,62, 127,9,9,9,6, 62,65,81,33,94, 127,9,25,41,70, 70,73,73,73,49,
    1,1,127,1,1, 63,64,64,64,63, 31,32,64,32,31, 127,32,24,32,127, 99,20,8,20,99, 3,4,120,4,3,
    97,81,73,69,67, 0,0,127,65,65, 2,4,8,16,32, 65,65,127,0,0, 4,2,1,2,4, 64,64,64,64,64, 0,1,2,4,0,
    32,84,84,84,120, 127,72,68,68,56, 56,68,68,68,32, 56,68,68,72,127, 56,84,84,84,24, 8,126,9,1,2,
    8,20,84,84,60, 127,8,4,4,120, 0,68,125,64,0, 32,64,68,61,0, 0,127,16,40,68, 0,65,127,64,0,
    124,4,24,4,120, 124,8,4,4,120, 56,68,68,68,56, 124,20,20,20,8, 8,20,20,24,124, 124,8,4,4,8,
    72,84,84,84,32, 4,63,68,64,32, 60,64,64,32,124, 28,32,64,32,28, 60,64,48,64,60, 68,40,16,40,68,
    12,80,80,80,60, 68,100,84,76,68, 0,8,54,65,0, 0,0,127,0,0, 0,65,54,8,0, 8,8,42,28,8,
];

/// Drives an engine like a person would, with a clock of its own.
pub(crate) struct Script {
    pub engine: Engine,
    pub platform: FakePlatform,
    pub now: u64,
}

impl Script {
    pub fn new(config: Config, now: u64) -> Script {
        Script { engine: Engine::new(config), platform: FakePlatform::default(), now }
    }

    pub fn send(&mut self, input: Input) {
        self.engine.handle(self.now, input, &mut self.platform);
    }

    pub fn command(&mut self, command: Command) {
        self.send(Input::Command(command));
    }

    /// Let time pass, with the ticks a backend sends.
    pub fn wait(&mut self, ms: u64) {
        let end = self.now + ms;
        while self.now < end {
            self.now = (self.now + 100).min(end);
            self.send(Input::Tick);
        }
    }

    pub fn glide(&mut self, path: &[Point]) {
        for &pos in path {
            self.now += 20;
            self.send(Input::PointerMove { pos });
        }
    }

    pub fn drag(&mut self, path: &[Point], mark: bool) {
        let (Some(&first), Some(&last)) = (path.first(), path.last()) else { return };
        self.send(Input::ButtonDown { pos: first, button: 0, mark });
        self.glide(path);
        self.send(Input::ButtonUp { pos: last, button: 0, mark });
    }

    pub fn click(&mut self, pos: Point) {
        self.send(Input::ButtonDown { pos, button: 0, mark: false });
        self.now += 80;
        self.send(Input::ButtonUp { pos, button: 0, mark: false });
    }

    /// Speak or type for `ms`, then the text arrives.
    pub fn say(&mut self, text: &str, ms: u64, source: RemarkSource) {
        let started_unix_ms = self.now;
        self.wait(ms);
        self.send(Input::Remark { text: text.into(), source, started_unix_ms });
    }
}

/// A hand-drawn loop around `r`.
pub(crate) fn loop_around(r: Rect) -> Vec<Point> {
    let c = r.center();
    let (rx, ry) = (r.w / 2.0 + 22.0, r.h / 2.0 + 16.0);
    (0..=40)
        .map(|i| {
            let a = f64::from(i) / 40.0 * TAU * 1.02 - 2.6;
            Point::new(c.x + rx * a.cos(), c.y + ry * a.sin())
        })
        .collect()
}

/// Straight pieces through `corners`, sampled like pointer movement.
pub(crate) fn path(corners: &[Point]) -> Vec<Point> {
    let mut out = Vec::new();
    for pair in corners.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        out.extend((0..12).map(|i| {
            let f = f64::from(i) / 12.0;
            Point::new(a.x + (b.x - a.x) * f, a.y + (b.y - a.y) * f)
        }));
    }
    out.extend(corners.last());
    out
}

pub(crate) fn element(role: &str, name: &str, bounds: Rect) -> Element {
    Element {
        role: role.into(),
        native_role: format!("Fake:{role}"),
        name: name.into(),
        bounds,
        ..Element::default()
    }
}

fn window(id: u64, app: &str, title: &str, container: &str) -> FakeWindow {
    let bounds = Rect::new(120.0, 60.0, 1040.0, 660.0);
    let content = Rect::new(bounds.x, bounds.y + 36.0, bounds.w, bounds.h - 36.0);
    FakeWindow {
        info: WindowInfo {
            id,
            pid: id as u32,
            app: app.into(),
            title: title.into(),
            bounds,
            ..WindowInfo::default()
        },
        elements: vec![element(container, title, content)],
        ..FakeWindow::default()
    }
}

/// An editor showing `markdown`; line numbers and chapters are those of the file.
pub(crate) fn editor(markdown: &str, document: &Path) -> FakeWindow {
    let mut w = window(1, "Code", "thesis.md - Visual Studio Code", "document");
    w.info.document = Some(document.display().to_string());
    let lines: Vec<&str> = markdown.lines().collect();
    let mut headings: Vec<Heading> = Vec::new();
    let mut y = 120.0;
    for (i, raw) in lines.iter().enumerate() {
        let level = raw.bytes().take_while(|&b| b == b'#').count() as u8;
        let text = raw[usize::from(level)..].trim();
        if text.is_empty() {
            y += 16.0;
            continue;
        }
        let scale = if level == 1 { 3.0 } else { 2.0 };
        let rect = Rect::new(170.0, y, text.len() as f64 * 6.0 * scale, if level == 1 { 30.0 } else { 24.0 });
        let mut e = element(if level > 0 { "heading" } else { "text" }, text, rect);
        if level > 0 {
            headings.retain(|h| h.level < level);
            headings.push(Heading { level, title: text.into() });
            e.heading_level = Some(level);
        }
        let neighbour =
            |j: Option<&&str>| j.map_or(String::new(), |l| l.trim_start_matches('#').trim().into());
        w.texts.push(FakeText {
            rect,
            context: TextContext {
                text: text.into(),
                before: neighbour(lines[..i].iter().rev().find(|l| !l.trim().is_empty())),
                after: neighbour(lines[i + 1..].iter().find(|l| !l.trim().is_empty())),
                headings: headings.clone(),
                line: Some(i as u32 + 1),
                document: w.info.document.clone(),
                ..TextContext::default()
            },
        });
        w.elements.push(e);
        y += rect.h + 8.0;
    }
    w
}

const THESIS: &str = "\
# Remote work and trust in teams

## 1 Introduction

Many teams moved to remote work within a few weeks.
This thesis asks how trust forms when people rarely meet.

## 2 Method

We interviewed twelve people in four companies.
Each interview was recorded, typed up and then coded by hand.
The sample is small, so the findings are only indicative.

## 3 Findings

Trust grew fastest where decisions were written down.
";

const FLOW: &str = r#"<mxfile>
  <diagram name="Checkout flow">
    <mxGraphModel>
      <root>
        <mxCell id="0"/>
        <mxCell id="1" parent="0"/>
        <mxCell id="cart" value="Cart" vertex="1" parent="1"/>
        <mxCell id="payment" value="Payment" vertex="1" parent="1"/>
        <mxCell id="shipping" value="Shipping" vertex="1" parent="1"/>
        <mxCell id="done" value="Confirmation" vertex="1" parent="1"/>
        <mxCell id="e1" edge="1" source="cart" target="payment" parent="1"/>
        <mxCell id="e2" edge="1" source="payment" target="shipping" parent="1"/>
        <mxCell id="e3" edge="1" source="shipping" target="done" parent="1"/>
      </root>
    </mxGraphModel>
  </diagram>
</mxfile>
"#;

fn shop() -> FakeWindow {
    let mut w = window(2, "Google Chrome", "Checkout - Acme Shop - Google Chrome", "web");
    w.info.url = Some("http://localhost:3000/checkout".into());
    let mut heading = element("heading", "Checkout", Rect::new(320.0, 170.0, 200.0, 30.0));
    heading.heading_level = Some(1);
    w.elements.extend([
        element("link", "Home", Rect::new(320.0, 120.0, 60.0, 24.0)),
        element("link", "Your cart", Rect::new(420.0, 120.0, 120.0, 24.0)),
        heading,
        element("textfield", "Email", Rect::new(320.0, 240.0, 360.0, 36.0)),
        element("textfield", "Street and number", Rect::new(320.0, 300.0, 360.0, 36.0)),
        element("text", "Total: 49.00 EUR", Rect::new(320.0, 390.0, 200.0, 24.0)),
        element("button", "Place order", Rect::new(820.0, 600.0, 160.0, 36.0)),
    ]);
    w
}

fn diagram(document: &Path) -> FakeWindow {
    let mut w = window(3, "draw.io", "checkout-flow.drawio - draw.io", "document");
    w.info.document = Some(document.display().to_string());
    let names = ["Cart", "Payment", "Shipping", "Confirmation"];
    for (i, name) in names.iter().enumerate() {
        let x = 180.0 + i as f64 * 250.0;
        w.elements.push(element("shape", name, Rect::new(x, 340.0, 170.0, 70.0)));
        if i > 0 {
            w.connectors.push((Point::new(x - 80.0, 375.0), Point::new(x, 375.0)));
        }
    }
    w
}

/// Play a sample review session into `dir` and return the bundle folder.
pub fn demo(dir: &Path) -> Result<PathBuf, String> {
    let failed = |e: std::io::Error| format!("{}: {e}", dir.display());
    let dir = std::path::absolute(dir).map_err(failed)?;
    let sources = dir.join("sources");
    std::fs::create_dir_all(&sources).map_err(failed)?;
    let thesis = sources.join("thesis.md");
    let flow = sources.join("checkout-flow.drawio");
    std::fs::write(&thesis, THESIS).map_err(failed)?;
    std::fs::write(&flow, FLOW).map_err(failed)?;

    let mut config = Config::default();
    let text = |p: &Path| p.to_str().map(String::from).ok_or_else(|| format!("{}: not UTF-8", p.display()));
    config.output.dir = text(&dir)?;
    config.sources.roots = vec![text(&sources)?];
    // The script speaks; with voice on, remarks also record what was pointed at.
    config.voice.enabled = true;

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let mut s = Script::new(config, now);
    play(&mut s, &thesis, &flow);

    match s.engine.last_bundle() {
        Some(bundle) if bundle.join("feedback.md").is_file() => Ok(bundle.to_path_buf()),
        _ => Err(format!("the demo session was not written: {}", s.platform.scene().hud.join("; "))),
    }
}

fn play(s: &mut Script, thesis: &Path, flow: &Path) {
    use RemarkSource::{Typed, Voice};
    let p = Point::new;
    s.platform.window = Some(editor(THESIS, thesis));
    s.command(Command::ToggleSession);
    s.wait(1500);
    let line_of = |s: &Script, start: &str| {
        let texts = s.platform.window.iter().flat_map(|w| &w.texts);
        texts.into_iter().find(|t| t.context.text.starts_with(start)).map(|t| t.rect).unwrap_or_default()
    };

    // A circle around one sentence.
    let sentence = line_of(s, "Each interview");
    s.drag(&loop_around(sentence), true);
    s.say("This sentence is clumsy, maybe split it in two.", 2500, Voice);
    s.wait(4000);

    // An underline in chapter 2, then second thoughts.
    let limit = line_of(s, "The sample");
    let under = limit.bottom() + 1.0;
    s.drag(&path(&[p(limit.x, under), p(limit.right(), under + 2.0)]), true);
    s.say("Actually, scrap what I said, the long sentence is fine.", 2500, Voice);
    s.say("But this limitation is extremely important, it must come first.", 2500, Voice);
    s.wait(6000);

    // A web page: a plain click, then a circle drawn without any button.
    s.platform.window = Some(shop());
    s.wait(1500);
    s.click(p(470.0, 132.0));
    s.wait(1500);
    let order = Rect::new(820.0, 600.0, 160.0, 36.0);
    s.glide(&loop_around(order));
    s.say("I almost missed this button. It's too small and grey, I don't like it.", 3000, Voice);
    s.wait(5000);

    // A diagram: an arrow from one box to another.
    s.platform.window = Some(diagram(flow));
    s.wait(1500);
    let (tail, tip) = (p(730.0, 395.0), p(550.0, 352.0));
    s.drag(&path(&[tail, tip, p(590.0, 335.0), tip, p(572.0, 388.0)]), true);
    s.say("What if shipping came before payment?", 2500, Voice);
    s.wait(5000);

    // A mark that is taken back.
    s.drag(&loop_around(Rect::new(180.0, 340.0, 170.0, 70.0)), true);
    s.wait(800);
    s.command(Command::Undo);
    s.say("No, the cart box is fine as it is.", 2000, Voice);
    s.wait(16_000);

    // Back to the page: the same button again.
    s.platform.window = Some(shop());
    s.wait(1500);
    s.drag(&loop_around(order), true);
    s.command(Command::Note);
    s.say("Coming back to it: this should be the most visible thing on the page.", 4000, Typed);
    s.wait(5000);

    // Something good.
    s.drag(&loop_around(Rect::new(320.0, 240.0, 360.0, 36.0)), true);
    s.wait(600);
    s.command(Command::ThumbsUp);
    s.say("The email field is exactly right.", 1800, Voice);
    s.wait(2000);
    s.command(Command::ToggleSession);
    s.wait(2000);
}
