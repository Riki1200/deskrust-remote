//! A screen that records every call: for tests and `--dry-run`.

use crate::{ClientScreen, Rect};
use deskrust_protocol::clipboard::ClipboardData;
use deskrust_protocol::keys::{ButtonId, KeyButton, KeyId, ModifierMask};
use deskrust_protocol::message::ClipboardId;
use deskrust_protocol::options::{OptionId, OptionValue};
use std::sync::{Arc, Mutex};

/// One call received by a [`RecordingScreen`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recorded {
    Enable,
    Disable,
    Enter {
        mask: ModifierMask,
    },
    Leave,
    KeyDown {
        key: KeyId,
        mask: ModifierMask,
        button: KeyButton,
        language: String,
    },
    KeyRepeat {
        key: KeyId,
        mask: ModifierMask,
        count: u16,
        button: KeyButton,
    },
    KeyUp {
        key: KeyId,
        mask: ModifierMask,
        button: KeyButton,
    },
    MouseDown(ButtonId),
    MouseUp(ButtonId),
    MouseMove(i32, i32),
    MouseRelativeMove(i32, i32),
    MouseWheel(i32, i32),
    ScreenSaver(bool),
    SetClipboard(ClipboardId, ClipboardData),
    GrabClipboard(ClipboardId),
    ResetOptions,
    SetOptions(Vec<(OptionId, OptionValue)>),
    PhysicalKeys(Option<crate::phys_keys::KeyOrigin>),
}

/// Records calls into a shared list, keeps a fake cursor and clipboards.
#[derive(Debug, Clone)]
pub struct RecordingScreen {
    pub shape: Rect,
    log: Arc<Mutex<Vec<Recorded>>>,
    cursor: (i32, i32),
    clipboards: [Option<ClipboardData>; 2],
    print: bool,
    languages: Vec<String>,
    monitors: Vec<deskrust_protocol::about::Monitor>,
}

impl RecordingScreen {
    /// A screen of the given size at (0, 0).
    #[must_use]
    pub fn new(width: i32, height: i32) -> Self {
        Self {
            shape: Rect {
                x: 0,
                y: 0,
                width,
                height,
            },
            log: Arc::default(),
            cursor: (width / 2, height / 2),
            clipboards: [None, None],
            print: false,
            languages: Vec::new(),
            monitors: Vec::new(),
        }
    }

    /// Report these keyboard layouts (ISO 639 codes).
    #[must_use]
    pub fn with_languages(mut self, languages: &[&str]) -> Self {
        self.languages = languages.iter().map(|l| (*l).to_owned()).collect();
        self
    }

    /// Also print each call to stdout.
    #[must_use]
    pub fn printing(mut self) -> Self {
        self.print = true;
        self
    }

    /// Monitors of these sizes side by side, the first the main one; the
    /// screen becomes their union. For dry runs that show a multi-monitor
    /// computer.
    #[must_use]
    pub fn with_monitors(mut self, sizes: &[(i32, i32)]) -> Self {
        let mut x = 0;
        self.monitors = sizes
            .iter()
            .filter(|(w, h)| *w > 0 && *h > 0)
            .enumerate()
            .map(|(i, &(width, height))| {
                let m = deskrust_protocol::about::Monitor {
                    x,
                    y: 0,
                    width,
                    height,
                    main: i == 0,
                };
                x += width;
                m
            })
            .collect();
        if !self.monitors.is_empty() {
            self.shape = Rect {
                x: 0,
                y: 0,
                width: x,
                height: self.monitors.iter().map(|m| m.height).max().unwrap_or(0),
            };
        }
        self
    }

    /// Shared handle on the call list.
    #[must_use]
    pub fn log(&self) -> Arc<Mutex<Vec<Recorded>>> {
        Arc::clone(&self.log)
    }

    /// Pretend a local app put this in a clipboard.
    pub fn set_local_clipboard(&mut self, id: ClipboardId, data: ClipboardData) {
        if let Some(slot) = self.clipboards.get_mut(usize::from(id)) {
            *slot = Some(data);
        }
    }

    fn push(&self, r: Recorded) {
        if self.print {
            println!("{r:?}");
        }
        self.log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(r);
    }
}

impl ClientScreen for RecordingScreen {
    fn languages(&self) -> Vec<String> {
        self.languages.clone()
    }
    fn physical_keys(&mut self, origin: Option<crate::phys_keys::KeyOrigin>) {
        self.push(Recorded::PhysicalKeys(origin));
    }
    fn monitors(&self) -> Vec<deskrust_protocol::about::Monitor> {
        self.monitors.clone()
    }

    fn shape(&self) -> Rect {
        self.shape
    }
    fn cursor_pos(&self) -> (i32, i32) {
        self.cursor
    }
    fn enable(&mut self) {
        self.push(Recorded::Enable);
    }
    fn disable(&mut self) {
        self.push(Recorded::Disable);
    }
    fn enter(&mut self, mask: ModifierMask) {
        self.push(Recorded::Enter { mask });
    }
    fn leave(&mut self) {
        self.push(Recorded::Leave);
    }
    fn key_down(&mut self, key: KeyId, mask: ModifierMask, button: KeyButton, language: &str) {
        self.push(Recorded::KeyDown {
            key,
            mask,
            button,
            language: language.to_owned(),
        });
    }
    fn key_repeat(
        &mut self,
        key: KeyId,
        mask: ModifierMask,
        count: u16,
        button: KeyButton,
        _: &str,
    ) {
        self.push(Recorded::KeyRepeat {
            key,
            mask,
            count,
            button,
        });
    }
    fn key_up(&mut self, key: KeyId, mask: ModifierMask, button: KeyButton) {
        self.push(Recorded::KeyUp { key, mask, button });
    }
    fn mouse_down(&mut self, button: ButtonId) {
        self.push(Recorded::MouseDown(button));
    }
    fn mouse_up(&mut self, button: ButtonId) {
        self.push(Recorded::MouseUp(button));
    }
    fn mouse_move(&mut self, x: i32, y: i32) {
        self.cursor = (x, y);
        self.push(Recorded::MouseMove(x, y));
    }
    fn mouse_relative_move(&mut self, dx: i32, dy: i32) {
        self.cursor = (self.cursor.0 + dx, self.cursor.1 + dy);
        self.push(Recorded::MouseRelativeMove(dx, dy));
    }
    fn mouse_wheel(&mut self, x_delta: i32, y_delta: i32) {
        self.push(Recorded::MouseWheel(x_delta, y_delta));
    }
    fn screensaver(&mut self, active: bool) {
        self.push(Recorded::ScreenSaver(active));
    }
    fn set_clipboard(&mut self, id: ClipboardId, data: &ClipboardData) {
        if let Some(slot) = self.clipboards.get_mut(usize::from(id)) {
            *slot = Some(data.clone());
        }
        self.push(Recorded::SetClipboard(id, data.clone()));
    }
    fn grab_clipboard(&mut self, id: ClipboardId) {
        self.push(Recorded::GrabClipboard(id));
    }
    fn clipboard(&mut self, id: ClipboardId) -> Option<ClipboardData> {
        self.clipboards.get(usize::from(id)).cloned().flatten()
    }
    fn reset_options(&mut self) {
        self.push(Recorded::ResetOptions);
    }
    fn set_options(&mut self, options: &[(OptionId, OptionValue)]) {
        self.push(Recorded::SetOptions(options.to_vec()));
    }
}
