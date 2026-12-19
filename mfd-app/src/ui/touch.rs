//! Fingers on bezel buttons, and where the buttons are. A button is pressed by the finger that
//! lands on it and let go when that finger lifts, leaves it, or the screen changes under it.

use std::collections::HashMap;

use eframe::egui::{pos2, vec2, Rect};
use mfd_proto::{PageId, Slot, ToPc};

pub type Key = (PageId, Slot);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Phase {
    Start,
    Move,
    End,
    Cancel,
}

/// The button each finger is holding.
#[derive(Default)]
pub struct Touches {
    fingers: HashMap<u64, Key>,
}

impl Touches {
    pub fn holding(&self) -> bool {
        !self.fingers.is_empty()
    }

    pub fn holds(&self, key: Key) -> bool {
        self.fingers.values().any(|k| *k == key)
    }

    fn lift(&mut self, finger: u64, out: &mut Vec<ToPc>) {
        if let Some((page, slot)) = self.fingers.remove(&finger) {
            if !self.holds((page, slot)) {
                out.push(ToPc::KeyUp { page, slot });
            }
        }
    }

    /// This frame's touches in order: which finger, what it did, and the button under it.
    pub fn update(&mut self, events: &[(u64, Phase, Option<Key>)], focused: bool) -> Vec<ToPc> {
        let mut out = Vec::new();
        if !focused {
            self.release(|_| true, &mut out);
            return out;
        }
        for &(finger, phase, over) in events {
            match phase {
                Phase::Start => {
                    self.lift(finger, &mut out);
                    if let Some(key) = over {
                        if !self.holds(key) {
                            out.push(ToPc::KeyDown { page: key.0, slot: key.1 });
                        }
                        self.fingers.insert(finger, key);
                    }
                }
                Phase::Move if self.fingers.get(&finger) != over.as_ref() => self.lift(finger, &mut out),
                Phase::Move => {}
                Phase::End | Phase::Cancel => self.lift(finger, &mut out),
            }
        }
        out
    }

    /// The page on screen: fingers on any other page's buttons are let go.
    pub fn page(&mut self, now: PageId) -> Vec<ToPc> {
        let mut out = Vec::new();
        self.release(|k| k.0 != now, &mut out);
        out
    }

    fn release(&mut self, gone: impl Fn(Key) -> bool, out: &mut Vec<ToPc>) {
        let mut fingers: Vec<u64> = self.fingers.iter().filter(|(_, k)| gone(**k)).map(|(f, _)| *f).collect();
        fingers.sort_unstable();
        fingers.into_iter().for_each(|f| self.lift(f, out));
    }
}

/// Buttons per side: the left column takes the extra one.
fn split_sides(n: usize) -> (usize, usize) {
    let n = n.min(13);
    (n.div_ceil(2), n / 2)
}

/// Button side and the space round it: the rows are as tall as the left column needs.
fn cell(area: Rect, n: usize) -> (f32, f32) {
    let rows = split_sides(n).0.max(5) as f32;
    let row = area.height() / rows;
    let side = (row * 0.88).min(area.width() * 0.16);
    (side, row)
}

/// The buttons down both sides, like the buttons of a real MFD: the first half on the left, top to
/// bottom, then the rest on the right.
pub fn bezel_rects(area: Rect, n: usize) -> Vec<Rect> {
    let (side, row) = cell(area, n);
    let (left, _) = split_sides(n);
    let margin = 6.0;
    (0..n.min(13))
        .map(|i| {
            let (col, at) = if i < left { (0, i) } else { (1, i - left) };
            let x = if col == 0 { area.left() + margin } else { area.right() - margin - side };
            Rect::from_min_size(pos2(x, area.top() + at as f32 * row + (row - side) / 2.0), vec2(side, side))
        })
        .collect()
}

/// The screen between the two columns.
pub fn centre_rect(area: Rect, n: usize) -> Rect {
    let (side, _) = cell(area, n);
    let edge = side + 6.0 + 16.0;
    Rect::from_min_max(pos2(area.left() + edge, area.top()), pos2(area.right() - edge, area.bottom()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{pos2, vec2};

    const A: Key = (PageId::Flight, Slot(0));
    const B: Key = (PageId::Flight, Slot(1));

    fn down(k: Key) -> ToPc {
        ToPc::KeyDown { page: k.0, slot: k.1 }
    }
    fn up(k: Key) -> ToPc {
        ToPc::KeyUp { page: k.0, slot: k.1 }
    }

    #[test]
    fn touch_down_and_lift_sends_down_then_up() {
        let mut t = Touches::default();
        // both in one frame, as a quick tap arrives
        assert_eq!(t.update(&[(1, Phase::Start, Some(A)), (1, Phase::End, Some(A))], true), [down(A), up(A)]);
        assert!(!t.holding());
    }

    #[test]
    fn two_fingers_hold_two_keys() {
        let mut t = Touches::default();
        assert_eq!(t.update(&[(1, Phase::Start, Some(A)), (2, Phase::Start, Some(B))], true), [down(A), down(B)]);
        assert_eq!(t.update(&[(1, Phase::End, Some(A))], true), [up(A)]);
        assert_eq!(t.update(&[(2, Phase::End, Some(B))], true), [up(B)]);
    }

    #[test]
    fn two_fingers_on_one_key_release_it_once() {
        let mut t = Touches::default();
        assert_eq!(t.update(&[(1, Phase::Start, Some(A)), (2, Phase::Start, Some(A))], true), [down(A)]);
        assert_eq!(t.update(&[(1, Phase::End, Some(A))], true), []);
        assert_eq!(t.update(&[(2, Phase::Cancel, None)], true), [up(A)]);
    }

    #[test]
    fn focus_loss_releases_all() {
        let mut t = Touches::default();
        t.update(&[(1, Phase::Start, Some(A))], true);
        assert_eq!(t.update(&[], false), [up(A)]);
        assert_eq!(t.update(&[(1, Phase::Move, Some(A)), (1, Phase::End, Some(A))], true), []);
    }

    #[test]
    fn slide_off_releases_and_presses_nothing_else() {
        let mut t = Touches::default();
        t.update(&[(1, Phase::Start, Some(A))], true);
        assert_eq!(t.update(&[(1, Phase::Move, Some(B))], true), [up(A)]);
        assert_eq!(t.update(&[(1, Phase::Move, Some(A)), (1, Phase::End, Some(A))], true), []);
    }

    #[test]
    fn page_change_under_finger_sends_no_new_keydown() {
        let mut t = Touches::default();
        t.update(&[(1, Phase::Start, Some(A))], true);
        assert_eq!(t.page(PageId::Combat), [up(A)]);
        let there = (PageId::Combat, Slot(0));
        assert_eq!(t.update(&[(1, Phase::Move, Some(there)), (1, Phase::End, Some(there))], true), []);
    }

    #[test]
    fn buttons_sit_on_the_two_sides_only_and_the_middle_is_left_clear() {
        for (w, h) in [(1280.0, 736.0), (2560.0, 1520.0), (800.0, 420.0)] {
            let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(w, h));
            for n in [1, 4, 9, 12, 13] {
                let r = bezel_rects(area, n);
                assert_eq!(r.len(), n);
                let middle = centre_rect(area, n);
                for (i, a) in r.iter().enumerate() {
                    assert!(area.contains_rect(*a), "{w}x{h} n={n} #{i} outside");
                    assert!(!a.intersects(middle), "{w}x{h} n={n} #{i} over the centre");
                    assert!(a.width() >= 48.0, "{w}x{h} n={n} too small to touch");
                    assert!(r.iter().skip(i + 1).all(|b| !a.intersects(*b)), "{w}x{h} n={n} #{i} overlaps");
                    let on_left = a.center().x < area.center().x;
                    assert_eq!(on_left, i < n.div_ceil(2), "{w}x{h} n={n} #{i} on the wrong side");
                }
                assert!(middle.width() > w * 0.5, "{w}x{h}: the middle is the screen");
            }
        }
    }

    #[test]
    fn left_column_runs_top_to_bottom_then_the_right() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 736.0));
        let r = bezel_rects(area, 13);
        assert!(r[..7].windows(2).all(|w| w[0].top() < w[1].top()), "left, top to bottom");
        assert!(r[7..].windows(2).all(|w| w[0].top() < w[1].top()), "right, top to bottom");
        assert!(r[7].left() > r[6].left());
    }
}
