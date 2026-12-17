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

/// Button side and gap for an area: five rows tall, at least five buttons wide.
fn cell(area: Rect) -> (f32, f32) {
    let c = (area.height() / 5.0).min(area.width() / 7.0);
    (c * 0.9, c)
}

/// The buttons round the edge: five across the top, then four down each side.
pub fn bezel_rects(area: Rect, n: usize) -> Vec<Rect> {
    let (side, c) = cell(area);
    let inset = (c - side) / 2.0;
    let across = (area.width() - c) / 4.0;
    let row = area.height() / 5.0;
    (0..n.min(13))
        .map(|i| {
            let corner = match i {
                0..=4 => pos2(area.left() + i as f32 * across + inset, area.top() + inset),
                5..=8 => pos2(area.left() + inset, area.top() + (i - 4) as f32 * row + inset),
                _ => pos2(area.right() - c + inset, area.top() + (i - 8) as f32 * row + inset),
            };
            Rect::from_min_size(corner, vec2(side, side))
        })
        .collect()
}

/// The screen inside the buttons.
pub fn centre_rect(area: Rect) -> Rect {
    let (_, c) = cell(area);
    Rect::from_min_max(pos2(area.left() + c, area.top() + c.max(area.height() / 5.0)), pos2(area.right() - c, area.bottom()))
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
    fn thirteen_bezel_rects_fit_without_overlap() {
        for (w, h) in [(1280.0, 736.0), (2560.0, 1520.0), (800.0, 420.0)] {
            let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(w, h));
            let r = bezel_rects(area, 13);
            assert_eq!(r.len(), 13);
            let middle = centre_rect(area);
            for (i, a) in r.iter().enumerate() {
                assert!(area.contains_rect(*a), "{w}x{h} #{i} outside");
                assert!(!a.intersects(middle), "{w}x{h} #{i} over the centre");
                assert!(a.width() >= 48.0, "{w}x{h} too small to touch");
                assert!(r.iter().skip(i + 1).all(|b| !a.intersects(*b)), "{w}x{h} #{i} overlaps");
            }
        }
    }
}
