//! Synthetic hand-drawn strokes. Seeds are fixed, so every run is the same.

use super::*;

/// The full set runs with `--release`; debug builds take a fifth of it.
const SEEDS: u64 = if cfg!(debug_assertions) { 60 } else { 300 };
/// macOS points, Windows at 150 % and at 200 %.
const SCALES: [f64; 3] = [1.0, 1.5, 2.0];

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }

    fn range(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.next()
    }

    fn point(&mut self) -> Point {
        Point::new(self.range(100.0, 900.0), self.range(100.0, 700.0))
    }
}

fn p(x: f64, y: f64) -> Point {
    Point::new(x, y)
}

fn add(a: Point, dx: f64, dy: f64) -> Point {
    p(a.x + dx, a.y + dy)
}

/// Pointer samples along the corners, with shake, a slow bend and whole units
/// as the operating system reports them.
fn hand(rng: &mut Rng, corners: &[Point], scale: f64) -> Vec<Point> {
    let shake = 1.2 * scale;
    let mut out = Vec::new();
    for s in corners.windows(2) {
        let d = s[0].distance(s[1]);
        let steps = (d / (rng.range(4.0, 9.0) * scale)).ceil().max(2.0) as usize;
        let bend = rng.range(-0.025, 0.025);
        let (nx, ny) = (-(s[1].y - s[0].y), s[1].x - s[0].x);
        for i in 0..steps {
            let f = i as f64 / steps as f64;
            let w = bend * (PI * f).sin();
            out.push(p(
                (s[0].x + f * (s[1].x - s[0].x) + w * nx + rng.range(-shake, shake)).round(),
                (s[0].y + f * (s[1].y - s[0].y) + w * ny + rng.range(-shake, shake)).round(),
            ));
        }
    }
    let last = corners[corners.len() - 1];
    out.push(p((last.x + rng.range(-shake, shake)).round(), (last.y + rng.range(-shake, shake)).round()));
    out
}

/// An elliptic arc of `sweep` radians with an uneven radius.
fn arc(rng: &mut Rng, c: Point, rx: f64, ry: f64, sweep: f64, scale: f64) -> Vec<Point> {
    let start = rng.range(0.0, TAU);
    let direction = if rng.next() < 0.5 { 1.0 } else { -1.0 };
    let (phase, wobble) = (rng.range(0.0, TAU), rng.range(0.0, 0.07));
    let drift = rng.range(-0.08, 0.08);
    let n = ((rx + ry) * sweep / (2.0 * 7.0 * scale)).max(20.0) as usize;
    (0..=n)
        .map(|i| {
            let f = i as f64 / n as f64;
            let a = start + direction * sweep * f;
            let k = 1.0 + wobble * (2.0 * a + phase).sin() + drift * (f - 0.5);
            p(
                (c.x + k * rx * a.cos() + rng.range(-1.2, 1.2) * scale).round(),
                (c.y + k * ry * a.sin() + rng.range(-1.2, 1.2) * scale).round(),
            )
        })
        .collect()
}

/// Every seed at every scale must give `want`; a small share may miss.
fn expect(want: Gesture, allowed_misses: usize, make: impl Fn(&mut Rng, f64) -> Vec<Vec<Point>>) {
    let mut misses = Vec::new();
    for scale in SCALES {
        for seed in 0..SEEDS {
            let got = classify(&make(&mut Rng::new(seed), scale));
            if got != want {
                misses.push((seed, scale, got));
            }
        }
    }
    assert!(
        misses.len() <= allowed_misses,
        "{want:?}: {} of {} missed, first {:?}",
        misses.len(),
        SEEDS * 3,
        &misses[..misses.len().min(8)]
    );
}

#[test]
fn circles_and_ovals() {
    expect(Gesture::Circle, 9, |r, s| {
        let (c, rx) = (r.point(), r.range(18.0, 140.0) * s);
        let ry = rx * r.range(0.45, 1.3);
        let sweep = r.range(1.93, 2.35) * PI;
        vec![arc(r, c, rx, ry, sweep, s)]
    });
}

#[test]
fn a_circle_drawn_twice_stays_a_circle() {
    expect(Gesture::Circle, 9, |r, s| {
        let (c, rx) = (r.point(), r.range(30.0, 120.0) * s);
        vec![arc(r, c, rx, rx * 0.8, 3.9 * PI, s)]
    });
}

#[test]
fn rectangles_in_one_and_four_strokes() {
    let corners = |r: &mut Rng, s: f64| {
        let a = r.point();
        let (w, h) = (r.range(60.0, 300.0) * s, r.range(40.0, 180.0) * s);
        [a, add(a, w, 0.0), add(a, w, h), add(a, 0.0, h), a]
    };
    expect(Gesture::Rectangle, 25, |r, s| {
        let c = corners(r, s);
        vec![hand(r, &c, s)]
    });
    expect(Gesture::Rectangle, 25, |r, s| {
        let c = corners(r, s);
        c.windows(2).map(|w| hand(r, w, s)).collect()
    });
}

#[test]
fn underlines() {
    expect(Gesture::Underline, 0, |r, s| {
        let a = r.point();
        let w = r.range(30.0, 400.0) * s * if r.next() < 0.5 { -1.0 } else { 1.0 };
        let b = add(a, w, w.abs() * r.range(-0.12, 0.12));
        vec![hand(r, &[a, b], s)]
    });
}

#[test]
fn going_over_a_line_again_strikes_it_through() {
    expect(Gesture::StrikeThrough, 3, |r, s| {
        let a = r.point();
        let w = r.range(60.0, 300.0) * s;
        let dy = r.range(-3.0, 3.0) * s;
        vec![hand(r, &[a, add(a, w, dy), add(a, w * 0.05, 2.0 * dy)], s)]
    });
}

#[test]
fn steep_and_diagonal_lines() {
    expect(Gesture::Line, 0, |r, s| {
        let a = r.point();
        let angle = r.range(0.4, PI - 0.4) * if r.next() < 0.5 { -1.0 } else { 1.0 };
        let l = r.range(40.0, 300.0) * s;
        vec![hand(r, &[a, add(a, l * angle.cos(), l * angle.sin())], s)]
    });
}

/// Tail, tip and the two barb ends of an arrow in any direction.
fn arrow_points(r: &mut Rng, s: f64) -> [Point; 4] {
    let tail = r.point();
    let (angle, l) = (r.range(0.0, TAU), r.range(80.0, 350.0) * s);
    let tip = add(tail, l * angle.cos(), l * angle.sin());
    let head = l * r.range(0.16, 0.3);
    let spread = r.range(0.45, 0.75);
    let barb = |side: f64| add(tip, -head * (angle + side * spread).cos(), -head * (angle + side * spread).sin());
    [tail, tip, barb(1.0), barb(-1.0)]
}

#[test]
fn arrows() {
    // Without lifting: out to one barb, back to the tip, out to the other.
    expect(Gesture::Arrow, 18, |r, s| {
        let [t, tip, a, b] = arrow_points(r, s);
        vec![hand(r, &[t, tip, a, tip, b], s)]
    });
    // Without lifting, the head as a triangle.
    expect(Gesture::Arrow, 18, |r, s| {
        let [t, tip, a, b] = arrow_points(r, s);
        vec![hand(r, &[t, tip, a, b, tip], s)]
    });
    // Head as a second stroke.
    expect(Gesture::Arrow, 18, |r, s| {
        let [t, tip, a, b] = arrow_points(r, s);
        vec![hand(r, &[t, tip], s), hand(r, &[a, tip, b], s)]
    });
    // Three strokes.
    expect(Gesture::Arrow, 18, |r, s| {
        let [t, tip, a, b] = arrow_points(r, s);
        vec![hand(r, &[t, tip], s), hand(r, &[a, tip], s), hand(r, &[b, tip], s)]
    });
}

#[test]
fn arrow_ends_point_the_right_way() {
    for seed in 0..SEEDS {
        let mut r = Rng::new(seed);
        let [t, tip, a, b] = arrow_points(&mut r, 1.0);
        for strokes in [
            vec![hand(&mut r, &[t, tip, a, tip, b], 1.0)],
            vec![hand(&mut r, &[t, tip], 1.0), hand(&mut r, &[a, tip, b], 1.0)],
        ] {
            let (from, to) = arrow_ends(&strokes).unwrap();
            let slack = 0.12 * t.distance(tip) + 4.0;
            assert!(from.distance(t) < slack && to.distance(tip) < slack, "seed {seed}: {from:?} {to:?}");
        }
    }
}

#[test]
fn crosses_from_two_strokes() {
    expect(Gesture::Cross, 6, |r, s| {
        let a = r.point();
        let w = r.range(30.0, 100.0) * s;
        let h = w * r.range(0.6, 1.6);
        vec![hand(r, &[a, add(a, w, h)], s), hand(r, &[add(a, w, 0.0), add(a, 0.0, h)], s)]
    });
}

#[test]
fn checks() {
    expect(Gesture::Check, 18, |r, s| {
        let a = r.point();
        let u = r.range(15.0, 50.0) * s;
        let low = add(a, u * r.range(0.6, 1.0), u * r.range(0.8, 1.2));
        let end = add(low, u * r.range(1.4, 2.4), -u * r.range(1.8, 3.0));
        vec![hand(r, &[a, low, end], s)]
    });
}

#[test]
fn scribbles() {
    expect(Gesture::Scribble, 18, |r, s| {
        let a = r.point();
        let (step, h) = (r.range(10.0, 25.0) * s, r.range(30.0, 70.0) * s);
        let corners: Vec<Point> = (0..r.range(7.0, 12.0) as usize)
            .map(|i| add(a, i as f64 * step, if i % 2 == 0 { 0.0 } else { h }))
            .collect();
        vec![hand(r, &corners, s)]
    });
}

#[test]
fn a_shaky_click_is_a_point() {
    expect(Gesture::Point, 0, |r, s| {
        let a = r.point();
        let n = r.range(1.0, 12.0) as usize;
        vec![(0..n).map(|_| add(a, r.range(-1.5, 1.5) * s, r.range(-1.5, 1.5) * s)).collect()]
    });
}

#[test]
fn degenerate_input() {
    assert_eq!(classify(&[]), Gesture::Point);
    assert_eq!(classify(&[vec![]]), Gesture::Point);
    assert_eq!(classify(&[vec![p(f64::NAN, 1.0), p(2.0, f64::INFINITY)]]), Gesture::Point);
    assert_eq!(classify(&[vec![p(0.0, 0.0), p(500.0, 0.0)]]), Gesture::Underline);
    let same = vec![p(5.0, 5.0); 50];
    assert_eq!(classify(&[same.clone(), same]), Gesture::Point);
}

#[test]
fn other_shapes_are_not_named_as_something_they_are_not() {
    // A right angle.
    expect(Gesture::Freehand, 0, |r, s| {
        let a = r.point();
        let l = r.range(60.0, 200.0) * s;
        vec![hand(r, &[a, add(a, 0.0, l), add(a, l, l)], s)]
    });
    // Three quarters of a circle.
    expect(Gesture::Freehand, 9, |r, s| {
        let (c, rx) = (r.point(), r.range(30.0, 120.0) * s);
        vec![arc(r, c, rx, rx, 1.4 * PI, s)]
    });
}

// ---- detect_loop -------------------------------------------------------

/// Timestamp a path, one sample every `step` ms.
fn timed(points: &[Point], start: Millis, step: Millis) -> Vec<(Millis, Point)> {
    points.iter().enumerate().map(|(i, &p)| (start + i as Millis * step, p)).collect()
}

/// Call `detect_loop` after every sample, as the engine does.
fn first_hit(trail: &[(Millis, Point)]) -> Option<Vec<Point>> {
    (1..=trail.len()).find_map(|n| detect_loop(&trail[..n]))
}

/// A whole movement taking `ms`, spread over its samples.
fn over(points: &[Point], ms: f64) -> Vec<(Millis, Point)> {
    timed(points, 1000, (ms / points.len() as f64).ceil().max(1.0) as Millis)
}

fn assert_no_loops(name: &str, allowed: usize, make: impl Fn(&mut Rng, f64) -> Vec<(Millis, Point)>) {
    let mut hits = Vec::new();
    for scale in SCALES {
        for seed in 0..SEEDS {
            if first_hit(&make(&mut Rng::new(seed), scale)).is_some() {
                hits.push((seed, scale));
            }
        }
    }
    assert!(hits.len() <= allowed, "{name}: {} false loops, first {:?}", hits.len(), &hits[..hits.len().min(8)]);
}

fn circling(r: &mut Rng, s: f64) -> (Vec<(Millis, Point)>, Point, f64, f64) {
    let c = r.point();
    let rx = r.range(30.0, 160.0) * s;
    let ry = rx * r.range(0.55, 1.2);
    let sweep = r.range(2.02, 2.3) * PI;
    let circle = arc(r, c, rx, ry, sweep, s);
    // Travel to the starting point first.
    let from = add(circle[0], r.range(-400.0, 400.0), r.range(-300.0, 300.0));
    let mut path = hand(r, &[from, circle[0]], s);
    path.extend(&circle);
    let step = r.range(7.0, 17.0) as Millis;
    let step = step.min((2500 / circle.len() as Millis).max(1));
    (timed(&path, 5000, step), c, rx, ry)
}

#[test]
fn circling_after_travel_is_found_without_the_travel() {
    let mut misses = Vec::new();
    for scale in SCALES {
        for seed in 0..SEEDS {
            let (trail, c, rx, ry) = circling(&mut Rng::new(seed), scale);
            match first_hit(&trail) {
                None => misses.push((seed, scale)),
                Some(found) => {
                    let b = Rect::around(found.iter().copied());
                    assert!(b.center().distance(c) < 0.3 * rx.max(ry), "seed {seed} x{scale}: off centre {b:?}");
                    assert!(b.w < 2.6 * rx && b.h < 2.6 * ry, "seed {seed} x{scale}: travel included {b:?}");
                    let shape = classify(&[found]);
                    assert!(matches!(shape, Gesture::Circle | Gesture::Rectangle), "seed {seed} x{scale}: {shape:?}");
                }
            }
        }
    }
    assert!(misses.len() <= 45, "missed {} of {}: {:?}", misses.len(), SEEDS * 3, &misses[..misses.len().min(8)]);
}

#[test]
fn an_overshoot_that_crosses_itself_is_found() {
    let mut missed = 0;
    for seed in 0..SEEDS {
        let mut r = Rng::new(seed);
        let c = r.point();
        let rx = r.range(50.0, 120.0);
        // Spirals outwards, so the ends never meet; only the crossing closes it.
        let n = 70;
        let path: Vec<Point> = (0..n)
            .map(|i| {
                let f = i as f64 / (n - 1) as f64;
                let a = f * 2.0 * PI;
                p(c.x + rx * a.cos(), c.y + rx * a.sin())
            })
            .chain([p(c.x + rx * 0.75, c.y + rx * 0.35)])
            .collect();
        missed += usize::from(first_hit(&over(&path, 900.0)).is_none());
    }
    assert_eq!(missed, 0);
}

#[test]
fn a_fast_mouse_reports_the_same_loop_from_its_own_samples() {
    for seed in 0..SEEDS {
        let mut r = Rng::new(seed);
        let (c, rx) = (r.point(), r.range(40.0, 200.0));
        // 1000 Hz: most samples are a unit or two apart.
        let path: Vec<Point> = (0..1200)
            .map(|i| {
                let a = i as f64 / 1199.0 * 2.15 * PI;
                p((c.x + rx * a.cos()).round(), (c.y + rx * 0.8 * a.sin()).round())
            })
            .collect();
        let found = first_hit(&timed(&path, 0, 1)).expect("a plain circle");
        assert!(found.iter().all(|q| path.contains(q)), "seed {seed}: points must be samples");
    }
}

#[test]
fn straight_travel_is_not_a_loop() {
    assert_no_loops("straight", 0, |r, s| {
        let (a, b) = (r.point(), r.point());
        over(&hand(r, &[a, b], s), r.range(150.0, 900.0))
    });
}

#[test]
fn zigzags_and_back_and_forth_are_not_loops() {
    assert_no_loops("zig-zag", 0, |r, s| {
        let a = r.point();
        let (step, h) = (r.range(15.0, 60.0) * s, r.range(20.0, 120.0) * s);
        let corners: Vec<Point> = (0..10).map(|i| add(a, i as f64 * step, if i % 2 == 0 { 0.0 } else { h })).collect();
        over(&hand(r, &corners, s), r.range(500.0, 2500.0))
    });
    assert_no_loops("back and forth", 0, |r, s| {
        let a = r.point();
        let angle = r.range(0.0, TAU);
        let l = r.range(40.0, 400.0) * s;
        let b = add(a, l * angle.cos(), l * angle.sin());
        over(&hand(r, &[a, b, a, b, a, b, a], s), r.range(600.0, 2800.0))
    });
    // Wiggling the pointer to find it.
    assert_no_loops("wiggle", 0, |r, s| {
        let a = r.point();
        let corners: Vec<Point> = (0..14).map(|_| add(a, r.range(-90.0, 90.0) * s, r.range(-25.0, 25.0) * s)).collect();
        over(&hand(r, &corners, s), r.range(500.0, 2500.0))
    });
}

#[test]
fn triangles_and_open_arcs_are_not_loops() {
    assert_no_loops("triangle", 3, |r, s| {
        let a = r.point();
        let l = r.range(80.0, 300.0) * s;
        let b = add(a, l, r.range(-0.2, 0.2) * l);
        let c = add(a, r.range(0.2, 0.8) * l, r.range(0.5, 1.0) * l);
        over(&hand(r, &[a, b, c, a], s), r.range(500.0, 2000.0))
    });
    assert_no_loops("three quarter arc", 0, |r, s| {
        let (c, rx) = (r.point(), r.range(30.0, 150.0) * s);
        over(&arc(r, c, rx, rx, 1.5 * PI, s), 900.0)
    });
}

#[test]
fn too_small_too_large_too_slow_or_interrupted_is_not_a_loop() {
    assert_no_loops("small", 0, |r, s| {
        let (c, rx) = (r.point(), r.range(4.0, 14.0));
        over(&arc(r, c, rx, rx, 2.2 * PI, s.min(1.0)), 600.0)
    });
    assert_no_loops("huge", 0, |r, s| {
        let rx = r.range(1000.0, 1500.0);
        over(&arc(r, p(2000.0, 1200.0), rx, rx, 2.2 * PI, s), 1500.0)
    });
    assert_no_loops("slow", 0, |r, s| {
        let (c, rx) = (r.point(), r.range(30.0, 120.0) * s);
        over(&arc(r, c, rx, rx, 2.2 * PI, s), 5000.0)
    });
    assert_no_loops("paused halfway", 0, |r, s| {
        let (c, rx) = (r.point(), r.range(30.0, 120.0) * s);
        let path = arc(r, c, rx, rx, 2.05 * PI, s);
        let mut trail = over(&path, 900.0);
        let half = trail.len() / 2;
        trail[half..].iter_mut().for_each(|sample| sample.0 += 600);
        trail
    });
    assert_no_loops("thin sliver", 0, |r, s| {
        let c = r.point();
        let rx = r.range(150.0, 400.0) * s;
        over(&arc(r, c, rx, rx * 0.08, 2.1 * PI, s), 1200.0)
    });
    // Pointer warps between distant corners.
    assert_no_loops("jumps", 0, |r, _| {
        let corners: Vec<Point> = (0..12).map(|i| p(if i % 4 < 2 { 100.0 } else { 700.0 }, if (i + 1) % 4 < 2 { 100.0 } else { 500.0 })).collect();
        timed(&corners, 100, r.range(20.0, 60.0) as Millis)
    });
}

#[test]
fn empty_and_tiny_trails() {
    assert!(detect_loop(&[]).is_none());
    assert!(detect_loop(&[(0, p(1.0, 1.0))]).is_none());
    assert!(detect_loop(&vec![(0, p(1.0, 1.0)); 500]).is_none());
}

/// Reaching from target to target: an eased, curved movement with a little
/// overshoot, as people move a mouse while working.
fn reach(r: &mut Rng, from: Point, to: Point, s: f64) -> Vec<Point> {
    let n = r.range(10.0, 45.0) as usize;
    let bend = r.range(-0.2, 0.2);
    let over = r.range(0.0, 0.06);
    let (dx, dy) = (to.x - from.x, to.y - from.y);
    (1..=n)
        .map(|i| {
            let t = i as f64 / n as f64;
            let e = t * t * t * (t * (6.0 * t - 15.0) + 10.0);
            let e = e + over * (PI * t).sin() * t;
            let w = bend * (PI * e.min(1.0)).sin();
            p(from.x + e * dx - w * dy + r.range(-s, s), from.y + e * dy + w * dx + r.range(-s, s))
        })
        .collect()
}

/// Many minutes of ordinary pointer travel between random targets.
fn working(seed: u64, s: f64, pause: (f64, f64)) -> Vec<(Millis, Point)> {
    let mut r = Rng::new(seed);
    let mut at = p(500.0 * s, 400.0 * s);
    let mut t = 0;
    let mut trail = Vec::new();
    for _ in 0..40 {
        let to = p(r.range(0.0, 1400.0) * s, r.range(0.0, 900.0) * s);
        for q in reach(&mut r, at, to, s) {
            t += r.range(8.0, 24.0) as Millis;
            trail.push((t, q));
        }
        at = to;
        t += r.range(pause.0, pause.1) as Millis;
    }
    trail
}

/// Share of movements after which a loop is reported.
fn false_loop_rate(pause: (f64, f64)) -> f64 {
    let (mut hits, mut movements) = (0, 0);
    for scale in SCALES {
        for seed in 0..SEEDS / 7 {
            let trail = working(seed, scale, pause);
            movements += 40;
            let mut start = 0;
            for n in 1..=trail.len() {
                if detect_loop(&trail[start..n]).is_some() {
                    hits += 1;
                    start = n;
                }
            }
        }
    }
    hits as f64 / movements as f64
}

#[test]
fn ordinary_work_almost_never_loops() {
    let pausing = false_loop_rate((350.0, 1500.0));
    let restless = false_loop_rate((0.0, 120.0));
    println!("false loops per movement: with pauses {pausing:.5}, without {restless:.5}");
    assert_eq!(pausing, 0.0);
    assert!(restless < 0.004, "{restless}");
}

/// `cargo test --release -p pointback-core measure -- --ignored --nocapture`
#[test]
#[ignore = "prints recall, false-positive and timing figures"]
fn measure_recall_false_loops_and_cost() {
    // Recall for sloppier circling, one variation at a time.
    for (name, tilt, wobble, square, step_points, jitter) in [
        ("plain", 0.0, 0.03, 0.0, 60, 1.0),
        ("very uneven", 0.0, 0.14, 0.0, 60, 1.0),
        ("tilted 30 deg", 0.52, 0.03, 0.0, 60, 1.0),
        ("squarish", 0.0, 0.03, 0.5, 60, 1.0),
        ("14 samples", 0.0, 0.03, 0.0, 14, 1.0),
        ("shaky", 0.0, 0.03, 0.0, 60, 4.0),
        ("flat 4:1", 0.0, 0.03, 0.0, 60, 1.0),
        ("stops at 342 deg", 0.0, 0.05, 0.0, 60, 1.0),
        ("stops at 330 deg", 0.0, 0.05, 0.0, 60, 1.0),
    ] {
        let mut found = 0;
        for seed in 0..600 {
            let mut r = Rng::new(seed);
            let rx = r.range(40.0, 160.0);
            let ry = if name == "flat 4:1" { rx / 4.0 } else { rx * r.range(0.6, 1.0) };
            let (start, phase) = (r.range(0.0, TAU), r.range(0.0, TAU));
            let path: Vec<Point> = (0..=step_points)
                .map(|i| {
                    let sweep = match name {
                        "stops at 342 deg" => 1.9 * PI,
                        "stops at 330 deg" => 330.0f64.to_radians(),
                        _ => 2.15 * PI,
                    };
                    let a = start + sweep * i as f64 / step_points as f64;
                    let k = 1.0 + wobble * (3.0 * a + phase).sin();
                    let e = 1.0 - 0.35 * square;
                    let (x, y) = (k * rx * a.cos().abs().powf(e).copysign(a.cos()), k * ry * a.sin().abs().powf(e).copysign(a.sin()));
                    p(
                        500.0 + x * f64::cos(tilt) - y * f64::sin(tilt) + r.range(-jitter, jitter),
                        400.0 + x * f64::sin(tilt) + y * f64::cos(tilt) + r.range(-jitter, jitter),
                    )
                })
                .collect();
            found += usize::from(first_hit(&over(&path, 800.0)).is_some());
        }
        println!("recall {name}: {found}/600");
    }
    // Curved travel: S-bends, U-turns around a menu, strong arcs.
    let mut hits = 0;
    for seed in 0..3000 {
        let mut r = Rng::new(seed);
        let a = r.point();
        let (b, c, d) = (r.point(), r.point(), r.point());
        let path: Vec<Point> = (0..=60)
            .map(|i| {
                let t = i as f64 / 60.0;
                let u = 1.0 - t;
                let f = |a: f64, b: f64, c: f64, d: f64| u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d;
                p(f(a.x, b.x, c.x, d.x), f(a.y, b.y, c.y, d.y))
            })
            .collect();
        hits += usize::from(first_hit(&over(&path, 900.0)).is_some());
    }
    println!("false loops in random cubic curves: {hits}/3000");
    for pause in [(350.0, 1500.0), (0.0, 120.0)] {
        println!("false loops per movement, pause {pause:?}: {}", false_loop_rate(pause));
    }
    // Cost of one call on a full trail that stays in a small area.
    let mut r = Rng::new(1);
    for radius in [30.0, 200.0] {
        let trail: Vec<(Millis, Point)> =
            (0..3000).map(|i| (i as Millis, p(500.0 + r.range(-radius, radius), 500.0 + r.range(-radius, radius)))).collect();
        let start = std::time::Instant::now();
        for _ in 0..100 {
            std::hint::black_box(detect_loop(std::hint::black_box(&trail)));
        }
        println!("3000 samples in 3 s, radius {radius}: {:?} per call", start.elapsed() / 100);
        let start = std::time::Instant::now();
        for _ in 0..100 {
            std::hint::black_box(detect_loop(std::hint::black_box(&trail[2625..])));
        }
        println!("375 samples (125 Hz), radius {radius}: {:?} per call", start.elapsed() / 100);
    }
}
