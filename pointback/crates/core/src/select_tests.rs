use super::*;
use crate::gesture::classify;

fn el(role: &str, name: &str, x: f64, y: f64, w: f64, h: f64) -> Element {
    Element { role: role.into(), name: name.into(), bounds: Rect::new(x, y, w, h), ..Element::default() }
}

fn names(elements: &[Element]) -> Vec<&str> {
    elements.iter().map(|e| e.name.as_str()).collect()
}

/// A slightly shaky path through the corners.
fn draw(corners: &[(f64, f64)]) -> Vec<Point> {
    let mut out = Vec::new();
    for s in corners.windows(2) {
        for i in 0..20 {
            let f = i as f64 / 20.0;
            let shake = if i % 2 == 0 { 0.8 } else { -0.8 };
            out.push(Point::new(s[0].0 + f * (s[1].0 - s[0].0) + shake, s[0].1 + f * (s[1].1 - s[0].1) - shake));
        }
    }
    out.push(Point::new(corners[corners.len() - 1].0, corners[corners.len() - 1].1));
    out
}

fn oval(cx: f64, cy: f64, rx: f64, ry: f64) -> Vec<Point> {
    (0..=48)
        .map(|i| {
            let a = i as f64 / 48.0 * std::f64::consts::TAU;
            Point::new(cx + rx * a.cos(), cy + ry * a.sin())
        })
        .collect()
}

/// A window with a toolbar, a card with a button and its caption, and text.
fn page() -> Vec<Element> {
    vec![
        el("window", "App", 0.0, 0.0, 1200.0, 800.0),
        el("web", "Page", 0.0, 60.0, 1200.0, 740.0),
        el("group", "", 80.0, 80.0, 500.0, 300.0),
        el("heading", "Report", 100.0, 100.0, 200.0, 32.0),
        el("text", "First line", 100.0, 150.0, 300.0, 20.0),
        el("text", "Second line", 100.0, 180.0, 300.0, 20.0),
        el("button", "Save", 100.0, 300.0, 90.0, 32.0),
        el("text", "Save label", 120.0, 308.0, 40.0, 16.0),
        el("button", "Cancel", 400.0, 300.0, 90.0, 32.0),
    ]
}

fn run(strokes: &[Vec<Point>], candidates: &[Element]) -> (Gesture, Selection) {
    let gesture = refine(classify(strokes), strokes, candidates);
    (gesture, select(gesture, strokes, candidates))
}

#[test]
fn a_circle_takes_what_is_inside_and_skips_containers() {
    let (gesture, s) = run(&[oval(145.0, 316.0, 75.0, 35.0)], &page());
    assert_eq!(gesture, Gesture::Circle);
    assert_eq!(names(&s.elements), ["Save label", "Save"]);
    assert!(s.from.is_none() && s.to.is_none());
}

#[test]
fn the_corners_of_a_circles_box_do_not_count() {
    let corner = el("image", "Corner", 101.0, 101.0, 12.0, 12.0);
    let middle = el("image", "Middle", 190.0, 190.0, 20.0, 20.0);
    let s = select(Gesture::Circle, &[oval(200.0, 200.0, 100.0, 100.0)], &[corner, middle]);
    assert_eq!(names(&s.elements), ["Middle"]);
}

#[test]
fn a_loop_drawn_twice_still_takes_its_content() {
    let mut twice = oval(145.0, 316.0, 75.0, 35.0);
    twice.extend(oval(145.0, 316.0, 75.0, 35.0));
    let s = select(Gesture::Circle, &[twice], &page());
    assert_eq!(names(&s.elements), ["Save label", "Save"]);
}

#[test]
fn a_small_circle_inside_something_large_names_it() {
    let (_, s) = run(&[oval(700.0, 500.0, 30.0, 30.0)], &page());
    assert_eq!(names(&s.elements), ["Page"], "only containers are there, the smallest first");
    let mut with_canvas = page();
    with_canvas.push(el("canvas", "Drawing", 600.0, 420.0, 400.0, 300.0));
    let (_, s) = run(&[oval(700.0, 500.0, 30.0, 30.0)], &with_canvas);
    assert_eq!(names(&s.elements), ["Drawing"]);
}

#[test]
fn an_underline_takes_the_line_above_only() {
    let (gesture, s) = run(&[draw(&[(100.0, 204.0), (330.0, 202.0)])], &page());
    assert_eq!(gesture, Gesture::Underline);
    assert_eq!(names(&s.elements), ["Second line"]);
}

#[test]
fn a_line_through_text_is_a_strike_through() {
    let (gesture, s) = run(&[draw(&[(98.0, 160.0), (390.0, 161.0)])], &page());
    assert_eq!(gesture, Gesture::StrikeThrough);
    assert_eq!(names(&s.elements), ["First line"]);
}

#[test]
fn going_over_an_underline_again_is_still_an_underline() {
    let (gesture, s) = run(&[draw(&[(100.0, 202.0), (330.0, 203.0), (110.0, 204.0)])], &page());
    assert_eq!(gesture, Gesture::Underline);
    assert_eq!(names(&s.elements), ["Second line"]);
    let (gesture, s) = run(&[draw(&[(100.0, 189.0), (330.0, 190.0), (110.0, 191.0)])], &page());
    assert_eq!(gesture, Gesture::StrikeThrough);
    assert_eq!(names(&s.elements), ["Second line"]);
}

#[test]
fn strike_through_takes_every_thing_crossed() {
    let line = draw(&[(90.0, 316.0), (500.0, 318.0)]);
    let s = select(Gesture::StrikeThrough, &[line], &page());
    assert_eq!(names(&s.elements), ["Save label", "Save", "Cancel"]);
}

#[test]
fn an_arrow_has_a_start_and_an_end() {
    let strokes = [draw(&[(190.0, 316.0), (398.0, 316.0), (375.0, 300.0), (398.0, 316.0), (375.0, 332.0)])];
    let (gesture, s) = run(&strokes, &page());
    assert_eq!(gesture, Gesture::Arrow);
    assert_eq!(s.from.as_ref().unwrap().name, "Save");
    assert_eq!(s.to.as_ref().unwrap().name, "Cancel");
    assert_eq!(names(&s.elements), ["Save", "Cancel"]);
}

#[test]
fn an_arrow_end_in_empty_space_takes_the_surrounding_box_but_not_the_window() {
    let strokes = [draw(&[(145.0, 316.0), (900.0, 650.0)])];
    let s = select(Gesture::Arrow, &strokes, &page());
    assert_eq!(s.from.unwrap().name, "Save label");
    assert_eq!(s.to.unwrap().name, "Page");
    let s = select(Gesture::Arrow, &strokes, &page()[..1]);
    assert!(s.from.is_none() && s.to.is_none());
}

#[test]
fn a_cross_takes_what_it_covers() {
    let strokes = [draw(&[(398.0, 296.0), (492.0, 336.0)]), draw(&[(492.0, 296.0), (398.0, 336.0)])];
    let (gesture, s) = run(&strokes, &page());
    assert_eq!(gesture, Gesture::Cross);
    assert_eq!(names(&s.elements), ["Cancel"]);
}

#[test]
fn a_check_beside_an_item_takes_it() {
    let strokes = [draw(&[(496.0, 310.0), (505.0, 322.0), (525.0, 296.0)])];
    let (gesture, s) = run(&strokes, &page());
    assert_eq!(gesture, Gesture::Check);
    assert_eq!(names(&s.elements), ["Cancel"]);
}

#[test]
fn a_click_takes_the_innermost_elements() {
    let (gesture, s) = run(&[vec![Point::new(130.0, 315.0)]], &page());
    assert_eq!(gesture, Gesture::Point);
    assert_eq!(names(&s.elements), ["Save label", "Save"]);
    let s = select(Gesture::Point, &[vec![Point::new(495.0, 315.0)]], &[el("button", "Cancel", 400.0, 300.0, 90.0, 32.0)]);
    assert_eq!(names(&s.elements), ["Cancel"]);
}

#[test]
fn secure_fields_carry_no_value() {
    let mut field = el("textfield", "Password", 100.0, 100.0, 200.0, 24.0);
    field.secure = true;
    field.value = Some("hunter2".into());
    let strokes = [oval(200.0, 112.0, 130.0, 30.0)];
    let s = select(Gesture::Circle, &strokes, std::slice::from_ref(&field));
    assert_eq!(s.elements[0].value, None);
    let arrow = [draw(&[(150.0, 112.0), (600.0, 500.0)])];
    assert_eq!(select(Gesture::Arrow, &arrow, std::slice::from_ref(&field)).from.unwrap().value, None);
    assert_eq!(describe(&field), "secure text field \"Password\"");
    field.name.clear();
    assert!(!describe(&field).contains("hunter2"));
}

#[test]
fn query_areas_reach_where_the_gesture_means() {
    let line = [draw(&[(100.0, 204.0), (330.0, 204.0)])];
    let area = query_area(Gesture::Underline, &line);
    assert!(area.y < 180.0 && area.bottom() > 204.0 && area.x <= 100.0 && area.right() >= 330.0);
    let arrow = query_area(Gesture::Arrow, &line);
    assert!(arrow.x < 90.0 && arrow.right() > 340.0);
    let click = query_area(Gesture::Point, &[vec![Point::new(5.0, 5.0)]]);
    assert!(click.area() > 0.0);
    assert_eq!(query_area(Gesture::Circle, &[]), Rect::default());
    assert_eq!(select(Gesture::Circle, &[], &page()), Selection::default());
}

#[test]
fn descriptions_are_short_labels() {
    assert_eq!(describe(&el("button", "Save", 0.0, 0.0, 1.0, 1.0)), "button \"Save\"");
    assert_eq!(describe(&el("other", "", 0.0, 0.0, 1.0, 1.0)), "element");
    let long = describe(&el("text", &"word \n".repeat(40), 0.0, 0.0, 1.0, 1.0));
    assert!(long.ends_with("...\"") && !long.contains('\n') && long.chars().count() < 75, "{long}");
    let mut valued = el("textfield", "", 0.0, 0.0, 1.0, 1.0);
    valued.value = Some("Berlin".into());
    assert_eq!(describe(&valued), "text field \"Berlin\"");
}

#[test]
fn arbitrary_input_never_panics() {
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    let mut next = move |n: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % n
    };
    let odd = [0.0, -0.0, 1.0, -5000.0, 1e12, f64::NAN, f64::INFINITY, f64::MIN_POSITIVE];
    let candidates = page();
    for _ in 0..4000 {
        let spread = [1, 3, 40, 900][next(4) as usize];
        let first = next(4);
        let mut value = || if next(12) == 0 { odd[next(8) as usize] } else { next(spread) as f64 };
        let strokes: Vec<Vec<Point>> =
            (first..4).map(|i| (0..i * 17).map(|_| Point::new(value(), value())).collect()).collect();
        let gesture = refine(classify(&strokes), &strokes, &candidates);
        query_area(gesture, &strokes);
        for g in [gesture, Gesture::Arrow, Gesture::Cross, Gesture::Circle, Gesture::Underline] {
            select(g, &strokes, &candidates);
        }
        let trail: Vec<(u64, Point)> =
            strokes.iter().flatten().enumerate().map(|(i, &p)| (i as u64 * 9, p)).collect();
        crate::gesture::detect_loop(&trail);
    }
}
