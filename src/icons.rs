//! Lucide icons (https://lucide.dev, ISC licence, see assets/icons/LICENSE-lucide.txt), lucide-static 1.88.0.
//! Generated from the official SVG files: every shape is converted to path data without changing a coordinate.

use eframe::egui::{Color32, Painter, Pos2, Shape, Stroke, pos2, vec2};

/// Icon box in px; the Lucide grid is 24, so everything scales by `SIZE / 24`.
pub const SIZE: f32 = 16.0;
/// One line weight for the whole program.
pub const STROKE: f32 = 1.5;

/// Draws a Lucide icon centred on `c`.
pub fn draw(painter: &Painter, c: Pos2, col: Color32, nodes: &[&str]) {
    let k = SIZE / 24.0;
    let origin = pos2(c.x - SIZE / 2.0, c.y - SIZE / 2.0);
    let s = Stroke::new(STROKE, col);
    for d in nodes {
        for (pts, closed) in flatten(d) {
            let pts: Vec<Pos2> = pts.iter().map(|p| origin + vec2(p.x * k, p.y * k)).collect();
            if pts.len() < 2 {
                continue;
            }
            if closed {
                painter.add(Shape::closed_line(pts, s));
            } else {
                // Round caps, as in the originals.
                painter.circle_filled(pts[0], STROKE / 2.0, col);
                painter.circle_filled(pts[pts.len() - 1], STROKE / 2.0, col);
                painter.add(Shape::line(pts, s));
            }
        }
    }
}

struct Lexer<'a> {
    b: &'a [u8],
    i: usize,
}

impl Lexer<'_> {
    fn skip(&mut self) {
        while self.i < self.b.len() && (self.b[self.i] == b' ' || self.b[self.i] == b',' || self.b[self.i] == b'\n') {
            self.i += 1;
        }
    }
    fn more(&mut self) -> bool {
        self.skip();
        self.i < self.b.len() && !self.b[self.i].is_ascii_alphabetic()
    }
    fn num(&mut self) -> f32 {
        self.skip();
        let st = self.i;
        if self.i < self.b.len() && (self.b[self.i] == b'-' || self.b[self.i] == b'+') {
            self.i += 1;
        }
        let mut dot = false;
        while self.i < self.b.len() {
            let ch = self.b[self.i];
            if ch.is_ascii_digit() {
                self.i += 1;
            } else if ch == b'.' && !dot {
                dot = true;
                self.i += 1;
            } else {
                break;
            }
        }
        std::str::from_utf8(&self.b[st..self.i]).ok().and_then(|s| s.parse().ok()).unwrap_or(0.0)
    }
    fn flag(&mut self) -> bool {
        self.skip();
        let v = self.b.get(self.i) == Some(&b'1');
        self.i += 1;
        v
    }
}

type Sub = (Vec<Pos2>, bool);

/// SVG path data -> polylines (curves are flattened), with a flag for closed subpaths.
fn flatten(d: &str) -> Vec<Sub> {
    let mut lx = Lexer { b: d.as_bytes(), i: 0 };
    let mut out: Vec<Sub> = Vec::new();
    let mut cur: Vec<Pos2> = Vec::new();
    let (mut p, mut start) = (Pos2::ZERO, Pos2::ZERO);
    let mut last_ctrl: Option<Pos2> = None;
    let mut cmd = b'M';
    loop {
        lx.skip();
        if lx.i >= lx.b.len() {
            break;
        }
        if lx.b[lx.i].is_ascii_alphabetic() {
            cmd = lx.b[lx.i];
            lx.i += 1;
        }
        let rel = cmd.is_ascii_lowercase();
        let base = if rel { p } else { Pos2::ZERO };
        let mut new_ctrl = None;
        match cmd.to_ascii_uppercase() {
            b'M' => {
                if cur.len() > 1 {
                    out.push((std::mem::take(&mut cur), false));
                }
                cur.clear();
                let (x, y) = (lx.num(), lx.num());
                p = pos2(base.x + x, base.y + y);
                start = p;
                cur.push(p);
                cmd = if rel { b'l' } else { b'L' };
            }
            b'L' => {
                let (x, y) = (lx.num(), lx.num());
                p = pos2(base.x + x, base.y + y);
                cur.push(p);
            }
            b'H' => {
                let x = lx.num();
                p = pos2(base.x + x, p.y);
                cur.push(p);
            }
            b'V' => {
                let y = lx.num();
                p = pos2(p.x, base.y + y);
                cur.push(p);
            }
            b'C' | b'S' => {
                let c1 = if cmd.to_ascii_uppercase() == b'C' {
                    let (x, y) = (lx.num(), lx.num());
                    pos2(base.x + x, base.y + y)
                } else {
                    last_ctrl.map_or(p, |c| pos2(2.0 * p.x - c.x, 2.0 * p.y - c.y))
                };
                let (x2, y2, x, y) = (lx.num(), lx.num(), lx.num(), lx.num());
                let c2 = pos2(base.x + x2, base.y + y2);
                let e = pos2(base.x + x, base.y + y);
                for i in 1..=10 {
                    let t = i as f32 / 10.0;
                    let u = 1.0 - t;
                    let q = |a: f32, b: f32, c: f32, d: f32| u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d;
                    cur.push(pos2(q(p.x, c1.x, c2.x, e.x), q(p.y, c1.y, c2.y, e.y)));
                }
                new_ctrl = Some(c2);
                p = e;
            }
            b'A' => {
                let (rx, ry, rot) = (lx.num(), lx.num(), lx.num());
                let (large, sweep) = (lx.flag(), lx.flag());
                let (x, y) = (lx.num(), lx.num());
                let e = pos2(base.x + x, base.y + y);
                arc(&mut cur, p, rx, ry, rot, large, sweep, e);
                p = e;
            }
            b'Z' => {
                if cur.len() > 1 {
                    // A closed path that ends where it started: drop the duplicate point.
                    if cur.last().is_some_and(|l| (*l - cur[0]).length() < 1e-3) {
                        cur.pop();
                    }
                    out.push((std::mem::take(&mut cur), true));
                }
                p = start;
                cur.clear();
                cur.push(p);
            }
            _ => break,
        }
        last_ctrl = new_ctrl;
        // Arguments repeat until the next command letter.
        if cmd.to_ascii_uppercase() == b'Z' {
            continue;
        }
        let _ = lx.more();
    }
    if cur.len() > 1 {
        out.push((cur, false));
    }
    out
}

/// SVG endpoint arc -> points (appended to `out`, the start point is already there).
#[allow(clippy::too_many_arguments)]
fn arc(out: &mut Vec<Pos2>, p0: Pos2, rx: f32, ry: f32, rot_deg: f32, large: bool, sweep: bool, p1: Pos2) {
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if rx == 0.0 || ry == 0.0 || p0 == p1 {
        out.push(p1);
        return;
    }
    let phi = rot_deg.to_radians();
    let (cp, sp) = (phi.cos(), phi.sin());
    let dx = (p0.x - p1.x) / 2.0;
    let dy = (p0.y - p1.y) / 2.0;
    let x1 = cp * dx + sp * dy;
    let y1 = -sp * dx + cp * dy;
    let lam = x1 * x1 / (rx * rx) + y1 * y1 / (ry * ry);
    if lam > 1.0 {
        let s = lam.sqrt();
        rx *= s;
        ry *= s;
    }
    let num = rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1;
    let den = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let mut co = (num / den).max(0.0).sqrt();
    if large == sweep {
        co = -co;
    }
    let cxp = co * rx * y1 / ry;
    let cyp = -co * ry * x1 / rx;
    let cx = cp * cxp - sp * cyp + (p0.x + p1.x) / 2.0;
    let cy = sp * cxp + cp * cyp + (p0.y + p1.y) / 2.0;
    let ang = |ux: f32, uy: f32, vx: f32, vy: f32| (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
    let th1 = ang(1.0, 0.0, (x1 - cxp) / rx, (y1 - cyp) / ry);
    let mut dth = ang((x1 - cxp) / rx, (y1 - cyp) / ry, (-x1 - cxp) / rx, (-y1 - cyp) / ry);
    if !sweep && dth > 0.0 {
        dth -= std::f32::consts::TAU;
    } else if sweep && dth < 0.0 {
        dth += std::f32::consts::TAU;
    }
    let n = ((dth.abs() / std::f32::consts::FRAC_PI_2 * 8.0).ceil() as usize).max(2);
    for i in 1..=n {
        let t = th1 + dth * i as f32 / n as f32;
        let (ct, st) = (t.cos(), t.sin());
        out.push(pos2(cp * rx * ct - sp * ry * st + cx, sp * rx * ct + cp * ry * st + cy));
    }
    if let Some(l) = out.last_mut() {
        *l = p1;
    }
}


pub const LINK: &[&str] = &[
    "m11 6 1.5-1.5a5 5 0 0 1 8.415 3.51A5 5 0 0 1 19.5 11.5L18 13",
    "m13 18-1.5 1.5a5 5 0 0 1-8.415-3.51A5 5 0 0 1 4.5 12.5L6 11",
    "m9 15 6-6",
];
pub const INBOX: &[&str] = &[
    "M22 12 16 12 14 15 10 15 8 12 2 12",
    "M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11",
];
pub const FOLDER: &[&str] = &[
    "M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z",
];
pub const SETTINGS: &[&str] = &[
    "M9.671 4.136a2.34 2.34 0 0 1 4.659 0 2.34 2.34 0 0 0 3.319 1.915 2.34 2.34 0 0 1 2.33 4.033 2.34 2.34 0 0 0 0 3.831 2.34 2.34 0 0 1-2.33 4.033 2.34 2.34 0 0 0-3.319 1.915 2.34 2.34 0 0 1-4.659 0 2.34 2.34 0 0 0-3.32-1.915 2.34 2.34 0 0 1-2.33-4.033 2.34 2.34 0 0 0 0-3.831A2.34 2.34 0 0 1 6.35 6.051a2.34 2.34 0 0 0 3.319-1.915",
    "M9 12a3 3 0 1 0 6 0a3 3 0 1 0 -6 0Z",
];
pub const PLUS: &[&str] = &[
    "M5 12h14",
    "M12 5v14",
];
pub const SEARCH: &[&str] = &[
    "m21 21-4.34-4.34",
    "M3 11a8 8 0 1 0 16 0a8 8 0 1 0 -16 0Z",
];
pub const COPY: &[&str] = &[
    "M10 8h10a2 2 0 0 1 2 2v10a2 2 0 0 1 -2 2h-10a2 2 0 0 1 -2 -2v-10a2 2 0 0 1 2 -2Z",
    "M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2",
];
pub const PENCIL: &[&str] = &[
    "M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z",
    "m15 5 4 4",
];
pub const TRASH_2: &[&str] = &[
    "M10 11v6",
    "M14 11v6",
    "M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6",
    "M3 6h18",
    "M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2",
];
pub const EXTERNAL_LINK: &[&str] = &[
    "M15 3h6v6",
    "M10 14 21 3",
    "M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6",
];
pub const ARROW_UP_DOWN: &[&str] = &[
    "m21 16-4 4-4-4",
    "M17 20V4",
    "m3 8 4-4 4 4",
    "M7 4v16",
];
pub const CHEVRON_DOWN: &[&str] = &[
    "m6 9 6 6 6-6",
];
pub const CHEVRON_RIGHT: &[&str] = &[
    "m9 18 6-6-6-6",
];
pub const CHECK: &[&str] = &[
    "M20 6 9 17l-5-5",
];
pub const CLIPBOARD: &[&str] = &[
    "M9 2h6a1 1 0 0 1 1 1v2a1 1 0 0 1 -1 1h-6a1 1 0 0 1 -1 -1v-2a1 1 0 0 1 1 -1Z",
    "M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2",
];
pub const X: &[&str] = &[
    "M18 6 6 18",
    "m6 6 12 12",
];
pub const ARROW_UP: &[&str] = &[
    "m5 12 7-7 7 7",
    "M12 19V5",
];
pub const ARROW_DOWN: &[&str] = &[
    "M12 5v14",
    "m19 12-7 7-7-7",
];
pub const FOLDER_INPUT: &[&str] = &[
    "M2 13h8",
    "M2 9V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H20a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-1",
    "m7 16 3-3-3-3",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_stays_inside_the_grid() {
        let all = [LINK, INBOX, FOLDER, SETTINGS, PLUS, SEARCH, COPY, PENCIL, TRASH_2, EXTERNAL_LINK, ARROW_UP_DOWN, CHEVRON_DOWN, CHEVRON_RIGHT, CHECK, CLIPBOARD, X, ARROW_UP, ARROW_DOWN, FOLDER_INPUT];
        for nodes in all {
            for d in nodes {
                let subs = flatten(d);
                assert!(!subs.is_empty(), "{d}");
                for (pts, _) in subs {
                    for p in pts {
                        assert!(p.x > -0.5 && p.x < 24.5 && p.y > -0.5 && p.y < 24.5, "{d}: {p:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn circle_arcs_close_up() {
        let s = flatten("M3 12a9 9 0 1 0 18 0a9 9 0 1 0 -18 0Z");
        let (pts, closed) = &s[0];
        assert!(*closed);
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for p in pts {
            lo = lo.min(p.y);
            hi = hi.max(p.y);
        }
        assert!((lo - 3.0).abs() < 0.2 && (hi - 21.0).abs() < 0.2, "{lo} {hi}");
    }
}
