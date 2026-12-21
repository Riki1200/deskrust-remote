//! A made-up screen for dry runs and tests: a gradient with a square that
//! moves and a dot where the cursor is, so changes are easy to see.

use crate::host::{Capture, Input};
use crate::proto::ToHost;
use crate::tiles::Frame;
use deskrust_protocol::about::Monitor;
use std::sync::{Arc, Mutex};

/// A screen of `width` x `height` that changes on each picture.
#[derive(Debug, Clone)]
pub struct DemoScreen {
    width: u32,
    height: u32,
    monitors: Vec<Monitor>,
    step: u32,
    state: Arc<Mutex<DemoState>>,
}

/// What the viewer did to a [`DemoScreen`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DemoState {
    pub cursor: (i32, i32),
    pub events: Vec<ToHost>,
}

impl DemoScreen {
    #[must_use]
    pub fn new(width: u32, height: u32) -> Self {
        Self::with_monitors(
            width,
            height,
            vec![Monitor {
                x: 0,
                y: 0,
                width: i32::try_from(width).unwrap_or(i32::MAX),
                height: i32::try_from(height).unwrap_or(i32::MAX),
                main: true,
            }],
        )
    }

    #[must_use]
    pub fn with_monitors(width: u32, height: u32, monitors: Vec<Monitor>) -> Self {
        Self {
            width: width.max(1),
            height: height.max(1),
            monitors,
            step: 0,
            state: Arc::default(),
        }
    }

    /// The input it received, shared with every clone.
    #[must_use]
    pub fn state(&self) -> Arc<Mutex<DemoState>> {
        Arc::clone(&self.state)
    }

    fn picture(&self) -> Vec<u8> {
        let (w, h) = (self.width as usize, self.height as usize);
        let mut px = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                // BGRA: a calm blue-grey gradient.
                px[i] = 120 + (x * 100 / w) as u8;
                px[i + 1] = 70 + (y * 60 / h) as u8;
                px[i + 2] = 40;
                px[i + 3] = 255;
            }
        }
        let side = (w.min(h) / 6).max(1);
        let span = w.saturating_sub(side).max(1);
        let left = (self.step as usize * 8) % span;
        let top = h.saturating_sub(side) / 2;
        let cursor = self.state.lock().map(|s| s.cursor).unwrap_or_default();
        for y in 0..h {
            for x in 0..w {
                let in_square = x >= left && x < left + side && y >= top && y < top + side;
                let dx = x as i64 - i64::from(cursor.0);
                let dy = y as i64 - i64::from(cursor.1);
                let in_dot = dx * dx + dy * dy <= 36;
                if in_square || in_dot {
                    let i = (y * w + x) * 4;
                    let c = if in_dot {
                        [255, 255, 255]
                    } else {
                        [60, 170, 250]
                    };
                    px[i..i + 3].copy_from_slice(&c);
                }
            }
        }
        px
    }
}

impl Capture for DemoScreen {
    fn grab(&mut self) -> Result<Frame, String> {
        self.step = self.step.wrapping_add(1);
        Frame::new(self.width, self.height, self.picture()).ok_or_else(|| "bad size".into())
    }

    fn monitors(&self) -> Vec<Monitor> {
        self.monitors.clone()
    }
}

impl Input for DemoScreen {
    fn apply(&mut self, event: &ToHost) {
        if let Ok(mut s) = self.state.lock() {
            if let ToHost::MouseMove { x, y } = event {
                s.cursor = (*x, *y);
            }
            s.events.push(event.clone());
        }
    }

    fn cursor(&mut self) -> Option<(i32, i32)> {
        self.state.lock().ok().map(|s| s.cursor)
    }
}
