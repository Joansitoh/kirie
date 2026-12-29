//! Finds the boxes of an interface (panels, fields, cards, buttons) in a screenshot.
//!
//! A panel is an area of one flat colour, or the thin line around it, so every connected area of
//! a single colour whose outline follows its bounding box is one. This sees what accessibility
//! does not: the plain containers of web pages and web-based applications, games, and the
//! windows of programs that run as administrator.

use kirie_core::{Image, Rect};

/// Smallest side of a box, in pixels. Keeps letters and small icons out.
const MIN_SIDE: i32 = 14;

/// Pixels of one colour next to each other in a row.
struct Run {
    x0: i32,
    x1: i32,
    y: i32,
    color: u32,
    /// Another run of the same area with a lower or equal index; itself for the area's first.
    parent: u32,
}

/// Bounding box of an area, and how many of its pixels lie on each side of it.
#[derive(Clone, Copy)]
struct Area {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    on: [i32; 4],
}

fn root(runs: &mut [Run], mut i: usize) -> usize {
    while runs[i].parent as usize != i {
        let up = runs[runs[i].parent as usize].parent;
        runs[i].parent = up;
        i = up as usize;
    }
    i
}

/// The boxes in `img`, in no particular order.
pub fn find(img: &Image) -> Vec<Rect> {
    let (w, h) = (img.width as usize, img.height as usize);
    let mut runs: Vec<Run> = Vec::new();
    let mut above = 0..0;
    for y in 0..h {
        let row = &img.pixels[y * w..(y + 1) * w];
        let start = runs.len();
        let mut p = above.start;
        let mut x = 0;
        while x < w {
            let color = row[x];
            let len = row[x..].iter().take_while(|c| **c == color).count();
            let (x0, x1) = (x as i32, (x + len) as i32);
            let me = runs.len();
            runs.push(Run { x0, x1, y: y as i32, color, parent: me as u32 });
            // Joins the runs of the row above that touch this one.
            while p < above.end && runs[p].x1 <= x0 {
                p += 1;
            }
            let mut q = p;
            while q < above.end && runs[q].x0 < x1 {
                if runs[q].color == color {
                    let (a, b) = (root(&mut runs, q), root(&mut runs, me));
                    runs[a.max(b)].parent = a.min(b) as u32;
                }
                q += 1;
            }
            x += len;
        }
        above = start..runs.len();
    }

    // A parent always comes before its children, so one pass settles every run.
    let mut areas: Vec<Area> = Vec::new();
    let mut area_of: Vec<u32> = Vec::with_capacity(runs.len());
    for (i, r) in runs.iter().enumerate() {
        let (right, bottom) = (r.x1, r.y + 1);
        if r.parent as usize == i {
            area_of.push(areas.len() as u32);
            areas.push(Area { left: r.x0, top: r.y, right, bottom, on: [0; 4] });
        } else {
            let id = area_of[r.parent as usize];
            area_of.push(id);
            let a = &mut areas[id as usize];
            (a.left, a.right, a.bottom) = (a.left.min(r.x0), a.right.max(right), bottom);
        }
    }
    for (r, id) in runs.iter().zip(&area_of) {
        let a = &mut areas[*id as usize];
        a.on[0] += (r.x0 == a.left) as i32;
        a.on[1] += (r.x1 == a.right) as i32;
        a.on[2] += if r.y == a.top { r.x1 - r.x0 } else { 0 };
        a.on[3] += if r.y + 1 == a.bottom { r.x1 - r.x0 } else { 0 };
    }
    areas.iter().filter(|a| is_box(a)).map(|a| Rect::from_ltrb(a.left, a.top, a.right, a.bottom)).collect()
}

/// At least half of every side is there: rounded corners pass, letters and drawings do not.
fn is_box(a: &Area) -> bool {
    let (w, h) = (a.right - a.left, a.bottom - a.top);
    w >= MIN_SIDE && h >= MIN_SIDE && a.on[..2].iter().all(|n| n * 2 >= h) && a.on[2..].iter().all(|n| n * 2 >= w)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kirie_core::{Canvas, Color};

    #[test]
    fn finds_panels_lines_and_rounded_boxes() {
        let mut img = Image::filled(200, 100, Color::hex(0x000000));
        let mut c = Canvas::new(&mut img.pixels, 200, 100);
        // A side bar told apart only by a line of one pixel.
        c.fill_rect(Rect::new(50, 0, 1, 100), Color::hex(0x141414));
        // A rounded field, barely lighter than what is behind it, and a letter-sized mark in it.
        c.fill_round_rect(80.0, 30.0, 100.0, 40.0, 8.0, Color::hex(0x0E0E0E));
        c.fill_rect(Rect::new(100, 45, 4, 9), Color::WHITE);
        let mut got = find(&img);
        got.sort_by_key(|r| r.x);
        assert_eq!(got, [Rect::new(0, 0, 50, 100), Rect::new(51, 0, 149, 100), Rect::new(80, 30, 100, 40)]);
    }

    #[test]
    fn a_diagonal_shape_is_not_a_box() {
        let mut img = Image::filled(60, 60, Color::BLACK);
        for i in 0..40usize {
            for t in 0..3 {
                img.pixels[(i + 10) * 60 + i + 5 + t] = 0xFFFF_FFFF;
            }
        }
        assert!(!find(&img).iter().any(|r| r.w < 60));
    }
}
