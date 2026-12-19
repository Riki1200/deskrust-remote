//! Notices when the system ignores the mouse moves this app posts.
//!
//! macOS drops posted events without any error when the app lacks the
//! Accessibility permission, and after an update the old permission can
//! look on in System Settings while no longer applying. The only sign is
//! that the cursor stays where it was. Each move is compared with where
//! the previous one should have put the cursor; after enough misses in a
//! row the caller warns once.

use crate::Rect;

/// Misses in a row before the warning: a few can be the user's own hand
/// on the trackpad, or an event not handled yet.
const MISSES: u32 = 30;
/// How far from the target still counts as there (rounding, clamping).
const SLACK: i32 = 2;

/// What a move tells the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Nothing to say.
    Quiet,
    /// The system has been ignoring the moves: warn now (once).
    Ignored,
    /// The moves work again after a warning.
    Working,
}

#[derive(Debug, Default)]
pub struct MoveCheck {
    last: Option<(i32, i32)>,
    misses: u32,
    warned: bool,
}

impl MoveCheck {
    /// Forget the previous move (the mouse just came in, or left).
    pub fn reset(&mut self) {
        self.last = None;
        self.misses = 0;
    }

    /// Called before posting a move to `target`, with the cursor's
    /// position now and the desktop.
    pub fn moving(&mut self, now: (i32, i32), target: (i32, i32), desktop: Rect) -> Verdict {
        let mut verdict = Verdict::Quiet;
        if let Some(prev) = self.last.filter(|&p| inside(desktop, p)) {
            let off = (now.0 - prev.0).abs().max((now.1 - prev.1).abs());
            if off > SLACK {
                self.misses += 1;
                if self.misses >= MISSES && !self.warned {
                    self.warned = true;
                    verdict = Verdict::Ignored;
                }
            } else {
                self.misses = 0;
                if self.warned {
                    self.warned = false;
                    verdict = Verdict::Working;
                }
            }
        }
        self.last = Some(target);
        verdict
    }
}

fn inside(r: Rect, (x, y): (i32, i32)) -> bool {
    x >= r.x && y >= r.y && x < r.x + r.width && y < r.y + r.height
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESK: Rect = Rect {
        x: 0,
        y: 0,
        width: 1512,
        height: 982,
    };

    #[test]
    fn moves_that_land_say_nothing() {
        let mut c = MoveCheck::default();
        let mut at = (10, 10);
        for i in 0..100 {
            let target = (20 + i, 30);
            assert_eq!(c.moving(at, target, DESK), Verdict::Quiet);
            at = target;
        }
    }

    #[test]
    fn ignored_moves_warn_once_then_recover() {
        let mut c = MoveCheck::default();
        let stuck = (700, 400);
        let mut said = Vec::new();
        for i in 0..100 {
            said.push(c.moving(stuck, (20 + i, 30), DESK));
        }
        assert_eq!(said.iter().filter(|&&v| v == Verdict::Ignored).count(), 1);
        assert_eq!(said[MISSES as usize], Verdict::Ignored);
        // Then the permission is given: moves land again.
        assert_eq!(c.moving((119, 30), (200, 200), DESK), Verdict::Working);
        assert_eq!(c.moving((200, 200), (201, 200), DESK), Verdict::Quiet);
    }

    #[test]
    fn targets_off_the_desktop_are_not_judged() {
        let mut c = MoveCheck::default();
        for _ in 0..100 {
            assert_eq!(c.moving((5, 5), (-50, 4000), DESK), Verdict::Quiet);
        }
    }

    #[test]
    fn a_hand_on_the_trackpad_now_and_then_is_fine() {
        let mut c = MoveCheck::default();
        let mut at = (10, 10);
        for i in 0..200 {
            let target = (20 + i, 30);
            let now = if i % 10 == 0 { (900, 900) } else { at };
            assert_eq!(c.moving(now, target, DESK), Verdict::Quiet);
            at = target;
        }
    }
}
