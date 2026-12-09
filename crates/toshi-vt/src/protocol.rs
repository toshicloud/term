//! Terminal-generated effects and application color overrides (Rust API only).

use crate::{Palette, Rgb};

/// Colors overridden by the running application.
#[derive(Clone, Debug, Default)]
pub struct ColorOverrides {
    /// Overridden palette entries as (index, color) pairs.
    pub indexed: Vec<(u8, Rgb)>,
    /// Overridden default foreground.
    pub foreground: Option<Rgb>,
    /// Overridden default background.
    pub background: Option<Rgb>,
    /// Overridden cursor color.
    pub cursor: Option<Rgb>,
}

impl ColorOverrides {
    /// Returns `base` with these overrides applied.
    pub fn palette(&self, base: Palette) -> Palette {
        let mut palette = base;
        if let Some(c) = self.foreground {
            palette.fg = c;
        }
        if let Some(c) = self.background {
            palette.bg = c;
        }
        if let Some(c) = self.cursor {
            palette.cursor = c;
        }
        for &(index, color) in &self.indexed {
            if index < 16 {
                palette.ansi[index as usize] = color;
            }
        }
        palette
    }

    /// Color of a palette index, preferring an override over `base`.
    pub fn indexed(&self, base: &Palette, index: u8) -> Rgb {
        self.indexed
            .iter()
            .find(|(i, _)| *i == index)
            .map(|(_, color)| *color)
            .unwrap_or_else(|| base.indexed(index))
    }

    /// Applies an indexed override to an ANSI-tagged color; other colors pass through.
    pub fn cell_color(&self, color: Rgb) -> Rgb {
        color
            .ansi_index()
            .and_then(|index| {
                self.indexed
                    .iter()
                    .find(|(i, _)| *i == index)
                    .map(|(_, color)| *color)
            })
            .unwrap_or(color)
    }
}

/// Which clipboard operations applications may perform.
#[derive(Clone, Copy, Debug)]
pub struct ClipboardPolicy {
    /// Applications may read the clipboard.
    pub read: bool,
    /// Applications may write the clipboard.
    pub write: bool,
}

impl Default for ClipboardPolicy {
    fn default() -> Self {
        Self {
            read: false,
            write: true,
        }
    }
}

/// Side effect requested by terminal output for the host to carry out.
#[derive(Clone, Debug)]
pub enum TerminalEffect {
    /// Set a clipboard selection.
    ClipboardWrite {
        /// Selection name.
        selection: String,
        /// Text to store.
        text: String,
    },
    /// Read a clipboard selection.
    ClipboardRead {
        /// Selection name.
        selection: String,
        /// Whether the request was terminated by BEL.
        bel: bool,
    },
}

/// Event raised by the terminal or its host.
#[derive(Clone, Debug)]
pub enum HostEvent {
    /// The configuration was reloaded.
    ConfigReloaded,
    /// A tab was created.
    TabSpawned {
        /// Identifier of the tab.
        id: u32,
    },
    /// A tab was closed.
    TabClosed {
        /// Identifier of the tab.
        id: u32,
    },
    /// A tab title changed.
    TitleChanged {
        /// Identifier of the tab.
        id: u32,
        /// New title.
        title: String,
    },
    /// A notification was raised.
    Notification {
        /// Notification title.
        title: String,
        /// Notification body.
        body: String,
    },
    /// A shell command finished.
    CommandFinished {
        /// Working directory of the command.
        cwd: String,
        /// Exit status.
        exit: i32,
    },
}
