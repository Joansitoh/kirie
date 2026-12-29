//! The parts of the windows on screen (text, buttons, fields, lists…), as accessibility (UI
//! Automation) reports them, and the choice of what to offer under the pointer.
//!
//! Asking takes from milliseconds to seconds depending on the application, so [`scan`] runs on
//! a thread of its own and hands over each window as soon as it is known.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use kirie_core::Rect;
use windows::core::{Interface, Result};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationCondition,
    TreeScope_Children, UIA_BoundingRectanglePropertyId, UIA_IsOffscreenPropertyId,
};

use crate::{window_at, WindowInfo};

/// Smallest side worth offering, in pixels.
const MIN_SIDE: i32 = 8;
/// Boxes whose sides are all this close count as the same one.
const SAME: i32 = 4;
/// Longest time spent on one window, and most parts taken from it. The outer parts come first.
const BUDGET: Duration = Duration::from_millis(1_500);
const MAX_PARTS: usize = 4_000;
/// How long an application that does not answer is waited for, in milliseconds.
const ANSWER_MS: u32 = 1_000;
/// Pause before each round. Browsers and web-based applications only start describing their
/// content once somebody asks, so the first answer is often nearly empty.
const ROUNDS_MS: [u64; 3] = [0, 300, 900];

/// Looks into every window that shows, starting with the one at `at`, and calls `found` with its
/// handle and its parts (screen coordinates), again whenever they change. Stops when `found`
/// returns `false`. `windows` go topmost first.
pub fn scan(windows: &[WindowInfo], at: (i32, i32), found: impl Fn(isize, Vec<Rect>) -> bool) {
    unsafe {
        let ours = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let _ = rounds(windows, at, found);
        if ours {
            CoUninitialize();
        }
    }
}

unsafe fn rounds(windows: &[WindowInfo], at: (i32, i32), found: impl Fn(isize, Vec<Rect>) -> bool) -> Result<()> {
    let uia: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
    if let Ok(uia) = uia.cast::<IUIAutomation2>() {
        let _ = uia.SetConnectionTimeout(ANSWER_MS);
        let _ = uia.SetTransactionTimeout(ANSWER_MS);
    }
    let wanted = uia.ControlViewCondition()?;
    let request = uia.CreateCacheRequest()?;
    request.AddProperty(UIA_BoundingRectanglePropertyId)?;
    request.AddProperty(UIA_IsOffscreenPropertyId)?;

    let mut order = showing(windows);
    if let Some(first) = window_at(windows, at.0, at.1) {
        order.sort_by_key(|w| w.hwnd != first.hwnd);
    }
    let mut last: HashMap<isize, Vec<Rect>> = HashMap::new();
    for pause in ROUNDS_MS {
        std::thread::sleep(Duration::from_millis(pause));
        for w in &order {
            // A window that closed or does not answer has no parts, but others may.
            let Ok(parts) = parts_of(&uia, &wanted, &request, w) else { continue };
            if last.get(&w.hwnd) != Some(&parts) {
                last.insert(w.hwnd, parts.clone());
                if !found(w.hwnd, parts) {
                    return Ok(());
                }
            }
        }
    }
    Ok(())
}

/// The windows that are not entirely behind another one.
fn showing(windows: &[WindowInfo]) -> Vec<WindowInfo> {
    let hidden = |i: usize, w: &WindowInfo| windows[..i].iter().any(|over| over.rect.intersect(&w.rect) == w.rect);
    windows.iter().enumerate().filter(|(i, w)| !hidden(*i, w)).map(|(_, w)| *w).collect()
}

/// Walks the tree of a window level by level. What is scrolled out of view is skipped with
/// everything inside it: asking for the whole tree at once takes some chat applications seconds.
unsafe fn parts_of(
    uia: &IUIAutomation,
    wanted: &IUIAutomationCondition,
    request: &IUIAutomationCacheRequest,
    w: &WindowInfo,
) -> Result<Vec<Rect>> {
    let until = Instant::now() + BUDGET;
    let mut out = Vec::new();
    let mut queue = VecDeque::from([uia.ElementFromHandle(HWND(w.hwnd as _))?]);
    while let Some(parent) = queue.pop_front() {
        if Instant::now() > until || out.len() >= MAX_PARTS {
            break;
        }
        let Ok(children) = parent.FindAllBuildCache(TreeScope_Children, wanted, request) else { continue };
        for i in 0..children.Length()? {
            let child = children.GetElement(i)?;
            if child.CachedIsOffscreen()?.as_bool() {
                continue;
            }
            let r = child.CachedBoundingRectangle()?;
            let r = Rect::from_ltrb(r.left, r.top, r.right, r.bottom).intersect(&w.rect);
            if r.w >= MIN_SIDE && r.h >= MIN_SIDE {
                out.push(r);
            }
            queue.push_back(child);
        }
    }
    Ok(out)
}

/// What can be picked at a point of `window`, from the smallest box to the window itself.
///
/// Next to the boxes that contain the point there are the gaps between those that divide a
/// bigger one from top to bottom: a side bar with a picture or a gradient behind it is no box of
/// its own, but the panel beside it is.
pub fn nested(window: Rect, boxes: impl Iterator<Item = Rect>, (x, y): (i32, i32)) -> Vec<Rect> {
    let boxes: Vec<Rect> = boxes.map(|b| b.intersect(&window)).filter(|b| b.w >= MIN_SIDE && b.h >= MIN_SIDE).collect();
    let mut out: Vec<Rect> = boxes.iter().copied().filter(|b| b.contains(x, y)).collect();
    out.push(window);
    for outer in out.clone() {
        let divides = |b: &&Rect| {
            (b.y - outer.y).abs() <= SAME && (b.bottom() - outer.bottom()).abs() <= SAME && b.intersect(&outer).w == b.w
        };
        let left = boxes.iter().filter(divides).map(|b| b.right()).filter(|r| *r <= x).max();
        let right = boxes.iter().filter(divides).map(|b| b.x).filter(|l| *l > x).min();
        let gap = Rect::from_ltrb(left.unwrap_or(outer.x), outer.y, right.unwrap_or(outer.right()), outer.bottom());
        if gap.w >= MIN_SIDE {
            out.push(gap);
        }
    }
    out.sort_by_key(|b| b.w as i64 * b.h as i64);
    // Of several nearly equal ones the biggest stays: it has the border.
    let same = |a: &Rect, b: &Rect| {
        let sides = [a.x - b.x, a.y - b.y, a.right() - b.right(), a.bottom() - b.bottom()];
        sides.iter().all(|d| d.abs() <= SAME)
    };
    let mut kept: Vec<Rect> = Vec::new();
    for b in out {
        match kept.last_mut() {
            Some(l) if same(l, &b) => *l = b,
            _ => kept.push(b),
        }
    }
    kept
}

/// Big enough to be a part of the interface rather than a detail in it: a panel, or something long
/// like a text field. List rows, buttons and lines of text are not. `scale` is 1 at 96 dpi.
pub fn is_main(r: &Rect, scale: f32) -> bool {
    let (short, long) = (r.w.min(r.h) as f32 / scale, r.w.max(r.h) as f32 / scale);
    short >= 100.0 || (short >= 40.0 && long >= 400.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_are_not_main_parts() {
        let main = |w, h| is_main(&Rect::new(0, 0, w, h), 1.0);
        // A message box, a chat's one-line field, a side bar and a card.
        assert!(main(734, 131) && main(700, 44) && main(260, 1000) && main(278, 114));
        // A row of a side bar, a button, a line of text.
        assert!(!main(350, 80) && !main(120, 32) && !main(690, 20));
        assert!(!is_main(&Rect::new(0, 0, 150, 150), 2.0));
    }

    const WINDOW: Rect = Rect { x: 0, y: 0, w: 1920, h: 1032 };
    const MAIN: Rect = Rect { x: 366, y: 0, w: 1554, h: 1030 };
    const FIELD: Rect = Rect { x: 773, y: 457, w: 734, h: 131 };

    #[test]
    fn boxes_go_from_the_smallest_to_the_window() {
        let text = Rect::new(789, 475, 690, 60);
        // The inside of the field's border is the same box as the field.
        let inside = FIELD.inflate(-1);
        let got = nested(WINDOW, [WINDOW, MAIN, inside, text, FIELD].into_iter(), (900, 500));
        assert_eq!(got, [text, FIELD, MAIN, WINDOW]);
    }

    #[test]
    fn the_gap_beside_a_panel_is_a_box() {
        assert_eq!(nested(WINDOW, [MAIN, FIELD].into_iter(), (100, 500)), [Rect::new(0, 0, 366, 1032), WINDOW]);
        // Also under a title bar, where the panel only divides the inside of the window.
        let inside = Rect::new(0, 32, 1920, 1000);
        let main = Rect::new(366, 32, 1554, 1000);
        let got = nested(WINDOW, [inside, main].into_iter(), (100, 500));
        assert_eq!(got, [Rect::new(0, 32, 366, 1000), inside, WINDOW]);
    }

    #[test]
    fn boxes_are_cut_to_their_window() {
        // One colour may run on into the window next to it.
        let got = nested(Rect::new(0, 0, 100, 100), [Rect::new(50, 20, 300, 40)].into_iter(), (60, 30));
        assert_eq!(got, [Rect::new(50, 20, 50, 40), Rect::new(0, 0, 100, 100)]);
    }

    #[test]
    fn covered_windows_are_not_asked() {
        let w = |hwnd, x, w| WindowInfo { hwnd, rect: Rect::new(x, 0, w, 100) };
        let got = showing(&[w(1, 0, 100), w(2, 10, 50), w(3, 50, 100)]);
        assert_eq!(got.iter().map(|w| w.hwnd).collect::<Vec<_>>(), [1, 3]);
    }
}
