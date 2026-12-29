//! Recognising mouse gestures from pointer paths.
//!
//! Screen units are physical pixels on Windows and points on macOS, so shapes
//! are judged relative to their own size and the few absolute limits are loose.

use crate::geom::{Point, Rect};
use crate::model::{Gesture, Millis};
use std::f64::consts::{PI, TAU};

/// Strokes no larger than this (diagonal) are a click with a shaky hand.
const TINY: f64 = 10.0;
/// Largest slope of a line that still counts as horizontal (about 17 degrees).
const FLAT_SLOPE: f64 = 0.3;

/// Name the shape of one gesture made of one or more strokes.
pub fn classify(strokes: &[Vec<Point>]) -> Gesture {
    let strokes = clean(strokes);
    if strokes.is_empty() || diagonal(&bounds(&strokes)) < TINY {
        return Gesture::Point;
    }
    // Stray dots next to a real stroke say nothing about its shape.
    let real: Vec<Vec<Point>> = strokes
        .iter()
        .filter(|s| diagonal(&Rect::around(s.iter().copied())) >= TINY)
        .map(|s| normalise(s))
        .collect();
    match real.as_slice() {
        [] => Gesture::Freehand,
        [one] => classify_one(one),
        many => classify_many(many),
    }
}

fn classify_one(pts: &[Point]) -> Gesture {
    if let Some(shape) = closed_shape(pts) {
        return shape;
    }
    let b = Rect::around(pts.iter().copied());
    let len = length(pts);
    if is_straight(pts, 0.09) {
        return if is_flat(pts) { Gesture::Underline } else { Gesture::Line };
    }
    if arrow_in_stroke(pts).is_some() {
        return Gesture::Arrow;
    }
    // A horizontal line gone over again: crossing something out.
    if b.h <= 0.18 * b.w && len >= 1.6 * b.w && reversals(pts, |p| p.x) >= 1 {
        return Gesture::StrikeThrough;
    }
    if is_check(pts) {
        return Gesture::Check;
    }
    let turns = reversals(pts, |p| p.x).max(reversals(pts, |p| p.y));
    if turns >= 3 && len >= 1.5 * diagonal(&b) {
        return Gesture::Scribble;
    }
    Gesture::Freehand
}

fn classify_many(strokes: &[Vec<Point>]) -> Gesture {
    if is_cross(strokes) {
        return Gesture::Cross;
    }
    if arrow_from_strokes(strokes).is_some() {
        return Gesture::Arrow;
    }
    let all = bounds(strokes);
    // A loop plus a small addition is still a loop.
    let largest = strokes
        .iter()
        .filter_map(|s| closed_shape(s).map(|g| (Rect::around(s.iter().copied()).area(), g)))
        .max_by(|a, b| a.0.total_cmp(&b.0));
    if let Some((area, shape)) = largest {
        if area >= 0.4 * all.area() {
            return shape;
        }
    }
    if let Some(chain) = chain(strokes, 0.25 * diagonal(&all)) {
        if let Some(shape) = closed_shape(&normalise(&chain)) {
            return shape;
        }
    }
    if strokes.iter().all(|s| is_straight(s, 0.09) && is_flat(s)) {
        return Gesture::Underline;
    }
    let turns: usize = strokes.iter().map(|s| reversals(s, |p| p.x).max(reversals(s, |p| p.y))).sum();
    if turns >= 4 {
        return Gesture::Scribble;
    }
    Gesture::Freehand
}

/// If the newest part of a free pointer movement (no button held) drew a loop
/// around something, return that loop. `trail` is (time, position), oldest
/// first. Must be conservative: ordinary pointer travel is never a loop.
///
/// The caller should clear its trail after a hit, and on clicks and scrolls,
/// otherwise the same loop is found again on the next move.
pub fn detect_loop(trail: &[(Millis, Point)]) -> Option<Vec<Point>> {
    let &(now, end) = trail.last()?;
    // Only the uninterrupted movement that leads up to now.
    let mut first = trail.len() - 1;
    while first > 0 {
        let (t, p) = trail[first - 1];
        let pause = trail[first].0.saturating_sub(t) > LOOP_MAX_PAUSE;
        if pause || now.saturating_sub(t) > LOOP_MAX_MS || !(p.x.is_finite() && p.y.is_finite()) {
            break;
        }
        first -= 1;
    }
    let trail = thin(&trail[first..]);
    let n = trail.len();
    if n < LOOP_MIN_SAMPLES || !(end.x.is_finite() && end.y.is_finite()) {
        return None;
    }
    let previous = trail[n - 2].1;

    let (mut x0, mut y0, mut x1, mut y1) = (end.x, end.y, end.x, end.y);
    let mut best: Option<(f64, Vec<Point>)> = None;
    for i in (0..n - 1).rev() {
        let (t, p) = trail[i];
        (x0, y0, x1, y1) = (x0.min(p.x), y0.min(p.y), x1.max(p.x), y1.max(p.y));
        let (w, h) = (x1 - x0, y1 - y0);
        if w.max(h) > LOOP_MAX_SIDE {
            break;
        }
        let tolerance = (0.2 * (w * h).sqrt()).clamp(8.0, 100.0);
        let gap = p.distance(end);
        // Once a loop is found, only keep looking while it can close better.
        if best.is_some() && gap > tolerance {
            break;
        }
        if w.min(h) < LOOP_MIN_SIDE || i + LOOP_MIN_SAMPLES > n || now.saturating_sub(t) < LOOP_MIN_MS {
            continue;
        }
        let positions = || trail[i..].iter().map(|s| s.1);
        if gap <= tolerance {
            if best.as_ref().is_none_or(|b| gap < b.0) {
                let candidate: Vec<Point> = positions().collect();
                if is_deliberate_loop(&candidate) {
                    best = Some((gap, candidate));
                }
            }
        } else if let Some((_, _, x)) = intersect(p, trail[i + 1].1, previous, end) {
            // The newest movement crossed the path: the loop starts there.
            let mut candidate: Vec<Point> = positions().collect();
            candidate[0] = x;
            *candidate.last_mut().expect("not empty") = x;
            if is_deliberate_loop(&candidate) {
                return Some(candidate);
            }
        }
    }
    best.map(|b| b.1)
}

/// Drop samples that add nothing, so that a fast mouse costs no more than a
/// slow one. The kept samples are unchanged and the newest is always kept.
fn thin(trail: &[(Millis, Point)]) -> Vec<(Millis, Point)> {
    let mut kept: Vec<(Millis, Point)> = Vec::new();
    for &(t, p) in trail {
        if kept.last().is_none_or(|k| k.1.distance(p) >= 4.0 || t.saturating_sub(k.0) >= 50) {
            kept.push((t, p));
        }
    }
    if kept.last() != trail.last() {
        kept.extend(trail.last());
    }
    let stride = kept.len() / LOOP_MAX_SAMPLES + 1;
    let newest = kept.len().saturating_sub(1);
    kept.into_iter().enumerate().filter(|(i, _)| (newest - i).is_multiple_of(stride)).map(|(_, s)| s).collect()
}

const LOOP_MAX_MS: Millis = 3000;
const LOOP_MIN_MS: Millis = 180;
const LOOP_MAX_PAUSE: Millis = 300;
const LOOP_MIN_SAMPLES: usize = 10;
const LOOP_MAX_SAMPLES: usize = 400;
const LOOP_MIN_SIDE: f64 = 36.0;
const LOOP_MIN_LONG_SIDE: f64 = 48.0;
const LOOP_MAX_SIDE: f64 = 1800.0;
const LOOP_MAX_ASPECT: f64 = 6.0;

/// Stricter than `closed_shape`: this decides without the person pressing
/// anything, so a doubtful loop is rejected.
fn is_deliberate_loop(raw: &[Point]) -> bool {
    let b = Rect::around(raw.iter().copied());
    let (short, long) = (b.w.min(b.h), b.w.max(b.h));
    if short < LOOP_MIN_SIDE || long < LOOP_MIN_LONG_SIDE || long > LOOP_MAX_ASPECT * short {
        return false;
    }
    // A pointer that jumps did not draw the piece in between.
    if raw.windows(2).any(|s| s[0].distance(s[1]) > 0.6 * long) {
        return false;
    }
    let pts = smooth(&resample(raw, 48));
    let b = Rect::around(pts.iter().copied());
    let c = b.center();
    let (net, total) = winding(&pts, c);
    if !(1.72 * PI..=3.0 * PI).contains(&net.abs()) || net.abs() < 0.85 * total {
        return false;
    }
    // Stretched to a square, every oval becomes a circle, whatever its
    // proportions. What is left to judge is how round it is.
    let unit: Vec<Point> = pts.iter().map(|p| Point::new((p.x - b.x) / b.w, (p.y - b.y) / b.h)).collect();
    // Encloses a real area. Triangles and lens-shaped there-and-back travel
    // fill much less of their box than a drawn circle does.
    if shoelace(&unit) < MIN_FILL {
        return false;
    }
    // Nothing deep inside, on average close to the ellipse.
    let radii: Vec<f64> = pts.iter().map(|&p| ellipse_radius(p, &b)).collect();
    if radii.iter().any(|r| !RADIUS_RANGE.contains(r)) || mean(radii.iter().map(|r| (r - 1.0).abs())) > MAX_ROUND_ERROR {
        return false;
    }
    // Turns steadily one way, without wiggles or corners.
    let coarse = resample(&unit, 32);
    let turns = turns(&coarse);
    let absolute: f64 = turns.iter().map(|t| t.abs()).sum();
    // Where the ends meet, the movement continues in about the same direction;
    // travel that happens to cross its own path does not.
    let heading = |a: Point, b: Point| (b.y - a.y).atan2(b.x - a.x);
    let closing = wrap(heading(coarse[0], coarse[3]) - heading(coarse[28], coarse[31]));
    absolute <= 1.5 * TAU
        && turns.windows(2).all(|t| (t[0] + t[1]).abs() <= MAX_CORNER)
        && closing.abs() <= MAX_CLOSING_TURN
}

const MIN_FILL: f64 = 0.70;
const RADIUS_RANGE: std::ops::RangeInclusive<f64> = 0.68..=1.5;
const MAX_ROUND_ERROR: f64 = 0.13;
/// Radians over two of 32 steps; a true circle turns 0.4.
const MAX_CORNER: f64 = 1.3;
const MAX_CLOSING_TURN: f64 = 1.2;

/// A circle or rectangle: winds once (or more) around its middle and ends
/// about where it began.
fn closed_shape(pts: &[Point]) -> Option<Gesture> {
    let b = Rect::around(pts.iter().copied());
    let (short, long) = (b.w.min(b.h), b.w.max(b.h));
    // A sliver is a line gone over twice, not a loop.
    if short < TINY || (short < 0.12 * long && short < 40.0) || pts.len() < 8 {
        return None;
    }
    let (net, total) = winding(pts, b.center());
    let (first, last) = (pts[0], pts[pts.len() - 1]);
    let open = net.abs() < 1.9 * PI && first.distance(last) > 0.4 * diagonal(&b);
    if net.abs() < 1.67 * PI || net.abs() < 0.75 * total || open {
        return None;
    }
    let turns = (net.abs() / TAU).max(1.0);
    if shoelace(pts) / turns < 0.4 * b.area() {
        return None;
    }
    let round = mean(pts.iter().map(|&p| (ellipse_radius(p, &b) - 1.0).abs()));
    let square = mean(pts.iter().map(|p| {
        let c = b.center();
        let u = (p.x - c.x).abs() / (b.w / 2.0);
        let v = (p.y - c.y).abs() / (b.h / 2.0);
        (u.max(v) - 1.0).abs()
    }));
    Some(if square < 0.75 * round && square < 0.1 { Gesture::Rectangle } else { Gesture::Circle })
}

/// Tail and tip of the arrow in these strokes. Falls back to the ends of the
/// longest stroke, so a plain line marked as an arrow still has a direction.
pub(crate) fn arrow_ends(strokes: &[Vec<Point>]) -> Option<(Point, Point)> {
    let strokes: Vec<Vec<Point>> = clean(strokes).iter().map(|s| normalise(s)).collect();
    let found = match strokes.as_slice() {
        [one] => arrow_in_stroke(one),
        many => arrow_from_strokes(many),
    };
    found.or_else(|| {
        let longest = strokes.iter().max_by(|a, b| length(a).total_cmp(&length(b)))?;
        Some((*longest.first()?, *longest.last()?))
    })
}

/// Crossing point of a two-stroke cross.
pub(crate) fn cross_center(strokes: &[Vec<Point>]) -> Option<Point> {
    let strokes = clean(strokes);
    let [a, b] = strokes.as_slice() else { return None };
    intersect(a[0], a[a.len() - 1], b[0], b[b.len() - 1]).map(|x| x.2)
}

/// Shaft and head drawn without lifting.
fn arrow_in_stroke(pts: &[Point]) -> Option<(Point, Point)> {
    if let Some((ends, _)) = shaft_then_head(pts) {
        return Some(ends);
    }
    // Head drawn first. Only a two-sided head, so a check mark read backwards
    // does not count.
    let reversed: Vec<Point> = pts.iter().rev().copied().collect();
    shaft_then_head(&reversed).filter(|(_, both_sides)| *both_sides).map(|(ends, _)| ends)
}

fn shaft_then_head(pts: &[Point]) -> Option<((Point, Point), bool)> {
    let tail = *pts.first()?;
    let far = pts.iter().map(|p| tail.distance(*p)).fold(0.0, f64::max);
    // The tip is where the path first gets about as far from the tail as it
    // ever does.
    let mut i = pts.iter().position(|p| tail.distance(*p) >= 0.93 * far)?;
    while i + 1 < pts.len() && tail.distance(pts[i + 1]) >= tail.distance(pts[i]) {
        i += 1;
    }
    let (shaft, head) = pts.split_at(i);
    let tip = *head.first()?;
    if shaft.is_empty() || head.len() < 3 || tail.distance(tip) < 25.0 {
        return None;
    }
    if !is_straight(&pts[..=i], 0.12) {
        return None;
    }
    let chord = tail.distance(tip);
    let head_length = length(head);
    if !(0.12 * chord..=2.4 * chord).contains(&head_length) {
        return None;
    }
    head_shape(tail, tip, head).map(|both| ((tail, tip), both))
}

/// Do `head` points look like barbs at `tip`? `Some(true)` when they are on
/// both sides of the shaft.
fn head_shape(tail: Point, tip: Point, head: &[Point]) -> Option<bool> {
    let chord = tail.distance(tip);
    if chord <= 0.0 {
        return None;
    }
    let (dx, dy) = ((tip.x - tail.x) / chord, (tip.y - tail.y) / chord);
    let (mut left, mut right, mut reach, mut back) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for p in head {
        let (x, y) = (p.x - tip.x, p.y - tip.y);
        let along = x * dx + y * dy;
        let across = x * dy - y * dx;
        if along > 0.15 * chord {
            return None;
        }
        left = left.max(across);
        right = right.max(-across);
        let d = x.hypot(y);
        if d > reach {
            (reach, back) = (d, along / d);
        }
    }
    if !(0.1 * chord..=0.55 * chord).contains(&reach) || back > -0.4 {
        return None;
    }
    let both = left >= 0.05 * chord && right >= 0.05 * chord;
    let one = left.max(right) >= 0.08 * chord && back < -0.6 && reach <= 0.45 * chord;
    (both || one).then_some(both)
}

/// A straight shaft plus separately drawn barbs at one of its ends.
fn arrow_from_strokes(strokes: &[Vec<Point>]) -> Option<(Point, Point)> {
    let (longest, shaft) = strokes
        .iter()
        .enumerate()
        .max_by(|a, b| length(a.1).total_cmp(&length(b.1)))?;
    if strokes.len() < 2 || !is_straight(shaft, 0.12) {
        return None;
    }
    let head: Vec<Point> = strokes
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != longest)
        .flat_map(|(_, s)| s.iter().copied())
        .collect();
    let head_length: f64 = strokes.iter().map(|s| length(s)).sum::<f64>() - length(shaft);
    let (a, b) = (shaft[0], shaft[shaft.len() - 1]);
    if head_length > 1.8 * a.distance(b) {
        return None;
    }
    if head_shape(a, b, &head) == Some(true) {
        Some((a, b))
    } else if head_shape(b, a, &head) == Some(true) {
        Some((b, a))
    } else {
        None
    }
}

fn is_cross(strokes: &[Vec<Point>]) -> bool {
    let [a, b] = strokes else { return false };
    if !is_straight(a, 0.18) || !is_straight(b, 0.18) {
        return false;
    }
    let (a0, a1, b0, b1) = (a[0], a[a.len() - 1], b[0], b[b.len() - 1]);
    let (la, lb) = (a0.distance(a1), b0.distance(b1));
    if la.min(lb) < 0.35 * la.max(lb) {
        return false;
    }
    let cos = ((a1.x - a0.x) * (b1.x - b0.x) + (a1.y - a0.y) * (b1.y - b0.y)) / (la * lb);
    cos.abs() < 0.9
        && intersect(a0, a1, b0, b1)
            .is_some_and(|(t, u, _)| (0.15..=0.85).contains(&t) && (0.15..=0.85).contains(&u))
}

/// A short stroke down, then a longer one up and to the right.
fn is_check(pts: &[Point]) -> bool {
    let Some(low) = (0..pts.len()).max_by(|&a, &b| pts[a].y.total_cmp(&pts[b].y)) else { return false };
    let (start, corner, end) = (pts[0], pts[low], pts[pts.len() - 1]);
    let (a, b) = (start.distance(corner), corner.distance(end));
    a >= 0.12 * b
        && a <= 0.8 * b
        && corner.y - start.y > 0.3 * a
        && corner.y - end.y > 0.3 * b
        && corner.x - start.x > -0.25 * a
        && end.x - corner.x > 0.25 * b
        && is_straight(&pts[..=low], 0.25)
        && is_straight(&pts[low..], 0.25)
}

/// Join strokes end to end, if every join is closer than `reach`.
fn chain(strokes: &[Vec<Point>], reach: f64) -> Option<Vec<Point>> {
    let mut rest: Vec<Vec<Point>> = strokes.to_vec();
    let mut path = rest.remove(0);
    while !rest.is_empty() {
        let end = *path.last()?;
        let near = |s: &[Point]| end.distance(s[0]).min(end.distance(s[s.len() - 1]));
        let i = (0..rest.len()).min_by(|&a, &b| near(&rest[a]).total_cmp(&near(&rest[b])))?;
        if near(&rest[i]) > reach {
            return None;
        }
        let mut next = rest.remove(i);
        if end.distance(next[next.len() - 1]) < end.distance(next[0]) {
            next.reverse();
        }
        path.extend(next);
    }
    Some(path)
}

fn clean(strokes: &[Vec<Point>]) -> Vec<Vec<Point>> {
    strokes
        .iter()
        .map(|s| {
            let mut s: Vec<Point> = s.iter().copied().filter(|p| p.x.is_finite() && p.y.is_finite()).collect();
            s.dedup();
            s
        })
        .filter(|s| !s.is_empty())
        .collect()
}

/// Evenly spaced and lightly smoothed, so jitter and pointer speed drop out.
fn normalise(stroke: &[Point]) -> Vec<Point> {
    smooth(&resample(stroke, 96))
}

fn resample(pts: &[Point], n: usize) -> Vec<Point> {
    let total = length(pts);
    if pts.len() < 2 || total <= 0.0 {
        return pts.to_vec();
    }
    let step = total / (n - 1) as f64;
    let mut out = Vec::with_capacity(n);
    out.push(pts[0]);
    let mut walked = 0.0;
    for s in pts.windows(2) {
        let d = s[0].distance(s[1]);
        while out.len() < n - 1 && walked + d >= step * out.len() as f64 {
            let f = (step * out.len() as f64 - walked) / d;
            out.push(Point::new(s[0].x + f * (s[1].x - s[0].x), s[0].y + f * (s[1].y - s[0].y)));
        }
        walked += d;
    }
    out.push(pts[pts.len() - 1]);
    out
}

/// Moving average over five points; the ends stay where they are.
fn smooth(pts: &[Point]) -> Vec<Point> {
    (0..pts.len())
        .map(|i| {
            let r = 2.min(i).min(pts.len() - 1 - i);
            let window = &pts[i - r..=i + r];
            let k = window.len() as f64;
            Point::new(window.iter().map(|p| p.x).sum::<f64>() / k, window.iter().map(|p| p.y).sum::<f64>() / k)
        })
        .collect()
}

fn length(pts: &[Point]) -> f64 {
    pts.windows(2).map(|s| s[0].distance(s[1])).sum()
}

fn bounds(strokes: &[Vec<Point>]) -> Rect {
    Rect::around(strokes.iter().flatten().copied())
}

fn diagonal(r: &Rect) -> f64 {
    r.w.hypot(r.h)
}

fn mean(values: impl ExactSizeIterator<Item = f64>) -> f64 {
    let n = values.len().max(1) as f64;
    values.sum::<f64>() / n
}

pub(crate) fn distance_to_segment(p: Point, a: Point, b: Point) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 { (((p.x - a.x) * dx + (p.y - a.y) * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
    p.distance(Point::new(a.x + t * dx, a.y + t * dy))
}

/// Close to the segment between its ends and not doubling back.
fn is_straight(pts: &[Point], tolerance: f64) -> bool {
    let (Some(&a), Some(&b)) = (pts.first(), pts.last()) else { return false };
    let chord = a.distance(b);
    chord > 0.0
        && length(pts) <= 1.35 * chord
        && pts.iter().all(|&p| distance_to_segment(p, a, b) <= (tolerance * chord).max(3.0))
}

fn is_flat(pts: &[Point]) -> bool {
    let (a, b) = (pts[0], pts[pts.len() - 1]);
    (b.y - a.y).abs() <= FLAT_SLOPE * (b.x - a.x).abs()
}

/// How often the movement along one axis turned back by a real distance.
fn reversals(pts: &[Point], axis: impl Fn(&Point) -> f64) -> usize {
    let values: Vec<f64> = pts.iter().map(axis).collect();
    let low = values.iter().copied().fold(f64::INFINITY, f64::min);
    let high = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let threshold = (0.25 * (high - low)).max(6.0);
    let (mut count, mut direction, mut extreme) = (0, 0.0, values.first().copied().unwrap_or(0.0));
    for v in values {
        let d = v - extreme;
        if direction == 0.0 {
            if d.abs() >= threshold {
                (direction, extreme) = (d.signum(), v);
            }
        } else if d * direction > 0.0 {
            extreme = v;
        } else if d.abs() >= threshold {
            count += 1;
            (direction, extreme) = (-direction, v);
        }
    }
    count
}

fn wrap(angle: f64) -> f64 {
    (angle + PI).rem_euclid(TAU) - PI
}

/// Net and absolute angle swept around `c`.
fn winding(pts: &[Point], c: Point) -> (f64, f64) {
    let angle = |p: Point| (p.y - c.y).atan2(p.x - c.x);
    pts.windows(2).fold((0.0, 0.0), |(net, total), s| {
        let d = wrap(angle(s[1]) - angle(s[0]));
        (net + d, total + d.abs())
    })
}

/// Change of heading at every inner point.
fn turns(pts: &[Point]) -> Vec<f64> {
    let heading = |a: Point, b: Point| (b.y - a.y).atan2(b.x - a.x);
    pts.windows(3).map(|s| wrap(heading(s[1], s[2]) - heading(s[0], s[1]))).collect()
}

/// Area enclosed when the ends are joined.
fn shoelace(pts: &[Point]) -> f64 {
    let n = pts.len();
    let twice: f64 = (0..n).map(|i| pts[i].x * pts[(i + 1) % n].y - pts[(i + 1) % n].x * pts[i].y).sum();
    twice.abs() / 2.0
}

/// Distance from the middle, 1.0 on the ellipse that fits the box.
fn ellipse_radius(p: Point, b: &Rect) -> f64 {
    let c = b.center();
    ((p.x - c.x) / (b.w / 2.0)).hypot((p.y - c.y) / (b.h / 2.0))
}

/// Where two segments cross: position on each (0..1) and the point.
fn intersect(a: Point, b: Point, c: Point, d: Point) -> Option<(f64, f64, Point)> {
    let (r, s) = ((b.x - a.x, b.y - a.y), (d.x - c.x, d.y - c.y));
    let denominator = r.0 * s.1 - r.1 * s.0;
    if denominator.abs() < 1e-9 {
        return None;
    }
    let t = ((c.x - a.x) * s.1 - (c.y - a.y) * s.0) / denominator;
    let u = ((c.x - a.x) * r.1 - (c.y - a.y) * r.0) / denominator;
    ((0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u))
        .then(|| (t, u, Point::new(a.x + t * r.0, a.y + t * r.1)))
}

#[cfg(test)]
#[path = "gesture_tests.rs"]
mod tests;
