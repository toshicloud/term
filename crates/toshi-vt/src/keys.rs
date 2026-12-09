//! Backend-neutral input. Coordinates are zero-based cells in the addressed pane.

#[cfg(feature = "workspace-ui")]
use std::sync::Arc;

/// Keyboard modifier and lock state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct KeyMods {
    /// Control is held.
    pub ctrl: bool,
    /// Alt (Option) is held.
    pub alt: bool,
    /// Shift is held.
    pub shift: bool,
    /// Super (Command or Windows) is held.
    pub super_key: bool,
    /// Caps Lock is active.
    pub caps_lock: bool,
    /// Num Lock is active.
    pub num_lock: bool,
}

impl KeyMods {
    /// No modifiers or locks.
    pub fn empty() -> Self {
        Self::default()
    }
}

/// Platform-neutral identity of a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PhysicalKey {
    /// A character-producing key.
    Char(char),
    /// Enter (Return).
    Enter,
    /// Backspace.
    Backspace,
    /// Tab.
    Tab,
    /// Escape.
    Escape,
    /// Forward delete.
    Delete,
    /// Insert.
    Insert,
    /// Home.
    Home,
    /// End.
    End,
    /// Page Up.
    PageUp,
    /// Page Down.
    PageDown,
    /// Up arrow.
    ArrowUp,
    /// Down arrow.
    ArrowDown,
    /// Left arrow.
    ArrowLeft,
    /// Right arrow.
    ArrowRight,
    /// Function key with its number.
    F(u8),
    /// Shift key.
    Shift,
    /// Control key.
    Control,
    /// Alt key.
    Alt,
    /// Super key.
    Super,
    /// Caps Lock key.
    CapsLock,
    /// Num Lock key.
    NumLock,
    /// Scroll Lock key.
    ScrollLock,
    /// Print Screen key.
    PrintScreen,
    /// Pause key.
    Pause,
    /// Context menu key.
    Menu,
    /// A key not represented by another variant.
    Other,
}

/// Which instance of a duplicated key was used.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum KeyLocation {
    /// The only or main instance of the key.
    #[default]
    Standard,
    /// Left-hand instance.
    Left,
    /// Right-hand instance.
    Right,
    /// Numeric keypad instance.
    Numpad,
}

/// A keyboard press, repeat or release.
#[derive(Clone, Debug)]
pub struct KeyEvent {
    /// Layout key with modifiers removed (not the shifted text).
    pub key: PhysicalKey,
    /// Location of the key on the keyboard.
    pub location: KeyLocation,
    /// Modifiers and locks active for this event.
    pub mods: KeyMods,
    /// Produced text, owned by this event. Never synthesized on key release.
    pub text: Option<String>,
    /// Character the key produces with Shift, if known.
    pub shifted_key: Option<char>,
    /// Corresponding key in the standard PC layout, when available.
    pub base_key: Option<char>,
    /// Whether this is a press rather than a release.
    pub pressed: bool,
    /// Whether this press is an auto-repeat.
    pub repeat: bool,
}

impl KeyEvent {
    /// Builds a plain press of `key` with no modifiers.
    pub fn press(key: PhysicalKey) -> Self {
        Self {
            key,
            location: KeyLocation::Standard,
            mods: KeyMods::empty(),
            text: None,
            shifted_key: None,
            base_key: None,
            pressed: true,
            repeat: false,
        }
    }
}

/// Mouse tracking level requested by the application.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum MouseTracking {
    /// Mouse reporting is disabled.
    #[default]
    Off,
    /// Report button presses and releases.
    PressRelease,
    /// Also report motion while a button is held.
    ButtonMotion,
    /// Report all motion.
    AnyMotion,
}

/// Most discrete wheel steps one addressed mouse event may carry, per axis.
/// Callers reject (never clamp) larger magnitudes; `unsigned_abs` also rejects
/// `i32::MIN`.
pub const MAX_MOUSE_WHEEL_STEPS: u32 = 64;

/// A copy of terminal state at event dispatch; owned by each surface's grid.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct InputModes {
    /// Application cursor key mode is on.
    pub app_cursor: bool,
    /// Bracketed paste mode is on.
    pub bracketed_paste: bool,
    /// Active Kitty keyboard protocol flags.
    pub kitty_keyboard: u8,
    /// Mouse tracking level.
    pub mouse_tracking: MouseTracking,
    /// SGR mouse encoding is on.
    pub mouse_sgr: bool,
    /// Focus in and out reporting is on.
    pub focus_reporting: bool,
}

/// A mouse button.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MouseButton {
    /// Primary (left) button.
    Left,
    /// Middle button.
    Middle,
    /// Secondary (right) button.
    Right,
}

/// What a mouse event did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum MouseEventKind {
    /// A button was pressed.
    Press(MouseButton),
    /// A button was released.
    Release(MouseButton),
    /// The pointer moved.
    Move {
        /// Button held during the motion, if any.
        held: Option<MouseButton>,
    },
    /// Positive values mean up/right, in discrete wheel steps.
    Wheel {
        /// Horizontal wheel steps.
        horizontal: i32,
        /// Vertical wheel steps.
        vertical: i32,
    },
}

/// A mouse event in grid coordinates.
#[derive(Clone, Copy, Debug)]
pub struct MouseEvent {
    /// What happened.
    pub kind: MouseEventKind,
    /// Zero-based column under the pointer.
    pub col: u16,
    /// Zero-based row under the pointer.
    pub row: u16,
    /// Modifiers held during the event.
    pub mods: KeyMods,
}

/// Host action produced by a mouse event.
#[cfg(feature = "workspace-ui")]
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum MouseAction {
    /// Write these bytes to the PTY.
    WritePty(Vec<u8>),
    /// Open this link.
    OpenLink(Arc<str>),
    /// Scroll the view by this many steps.
    Scroll(i32),
    /// Selection/scrollback/click-to-move instead of application reporting.
    Local,
    /// Tracking is active, but this event was not requested.
    None,
}

/// Location of the editable shell prompt, used for click-to-move.
#[derive(Clone, Copy, Debug)]
pub struct PromptInput {
    /// Row of the prompt cursor.
    pub row: u16,
    /// Column where editable input starts.
    pub start_col: u16,
    /// Current cursor column.
    pub cursor_col: u16,
}

/// User-configurable input behaviour.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct InputPolicy {
    /// Holding Shift keeps mouse events local instead of reporting them to the application.
    pub mouse_shift_override: bool,
}

/// In-progress IME composition text.
#[derive(Clone, Debug)]
pub struct Preedit {
    /// Text being composed.
    pub text: String,
    /// UTF-8 byte range of the IME-selected text/caret.
    pub cursor: Option<(usize, usize)>,
}

/// IME composition update.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum CompositionEvent {
    /// The composition text changed.
    Preedit(Preedit),
    /// The composition was committed as this text.
    Commit(String),
    /// The composition was cancelled.
    Cancel,
}

impl Default for InputPolicy {
    fn default() -> Self {
        Self {
            mouse_shift_override: true,
        }
    }
}

/// What a selected keyboard-hint target does when its label is typed.
#[cfg(feature = "workspace-ui")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum HintAction {
    /// Copy the target text to the clipboard.
    Copy,
    /// Open the target URI (URL, file path or OSC 8 link) in the default handler.
    Open,
    /// Paste the target text into the focused pane.
    Paste,
}

#[cfg(feature = "workspace-ui")]
impl HintAction {
    /// Config/menu name for this hint action, as accepted in `[keybindings]`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Copy => "hint_mode",
            Self::Open => "hint_mode_open",
            Self::Paste => "hint_mode_paste",
        }
    }
}

/// Host action produced by keyboard, text, focus or click input.
#[cfg(feature = "workspace-ui")]
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum KeyAction {
    /// Write these bytes to the PTY.
    WritePty(Vec<u8>),
    /// Copy the selection.
    Copy,
    /// Copy the last command block.
    CopyLastBlock,
    /// Paste from the clipboard.
    Paste,
    /// Open a new tab.
    NewTab,
    /// Open a new window.
    NewWindow,
    /// Open the configuration.
    OpenConfig,
    /// Close the current tab.
    CloseTab,
    /// Switch to the next tab.
    NextTab,
    /// Switch to the previous tab.
    PrevTab,
    /// Scroll the view up by this many lines.
    ScrollUp(u32),
    /// Scroll the view down by this many lines.
    ScrollDown(u32),
    /// Scroll to the live bottom.
    ScrollToBottom,
    /// Reset the terminal.
    Reset,
    /// Quit the application.
    Quit,
    /// Split the focused pane to the right.
    SplitRight,
    /// Split the focused pane downward.
    SplitDown,
    /// Move focus to the pane in the given direction.
    FocusPane(crate::layout::FocusDir),
    /// Close the focused pane.
    ClosePane,
    /// Open search.
    Search,
    /// Go to the next search match.
    SearchNext,
    /// Go to the previous search match.
    SearchPrev,
    /// Toggle the composer.
    Composer,
    /// Toggle the command palette.
    CommandPalette,
    /// Select the previous (older) finished command on the focused pane.
    PreviousCommand,
    /// Select the next (newer) finished command on the focused pane.
    NextCommand,
    /// Copy the selected command block (redacted). Distinct from CopyLastBlock.
    CopySelectedCommand,
    /// Rerun the selected finished command via composer Shell Submit.
    Rerun,
    /// Scroll the focused pane to the previous shell prompt (OSC 133).
    PreviousPrompt,
    /// Scroll the focused pane to the next shell prompt, or back to the live prompt after the newest.
    NextPrompt,
    /// Select the newest finished command's output as text in the focused pane.
    SelectLastCommandOutput,
    /// Scroll the pane so the prompt of the newest command is in view: the
    /// running command's prompt, else the newest finished command's prompt.
    /// Ends any block selection.
    ScrollToCurrentPrompt,
    /// Select the newest finished command's output, as
    /// [`KeyAction::SelectLastCommandOutput`] does, and copy it to the
    /// clipboard.
    CopyLastCommandOutput,
    /// Toggle the quick terminal.
    QuickTerminal,
    /// Toggle secure keyboard entry.
    SecureKeyboard,
    /// Switch to the next color scheme.
    NextScheme,
    /// Approve a pending agent proposal (`id` matches scrollback + runtime).
    AgentApprove(u64),
    /// Dismiss a pending agent proposal.
    AgentDeny(u64),
    /// Cancel an in-flight agent turn (no pending proposal).
    AgentCancel,
    /// Enter keyboard hint mode (quick select) with the given action.
    HintMode(HintAction),
    /// Toggle broadcasting input to every pane of the tab.
    ToggleBroadcastInput,
    /// Swap the focused pane with the next pane in layout order.
    SwapPaneNext,
    /// Swap the focused pane with the previous pane in layout order.
    SwapPanePrev,
    /// Rotate the panes of the tab through the layout slots.
    RotateSplits,
    /// Reset every split of the tab to equal shares.
    EqualizeSplits,
    /// Toggle whether the focused pane fills its tab.
    ToggleZoom,
    /// Switch to the tab at this zero-based index.
    SelectTab(u8),
    /// Reload the configuration file now.
    ReloadConfig,
    /// Clear the focused pane's offscreen scrollback.
    ClearScrollback,
    /// Do nothing.
    None,
}

/// Terminal and UI state needed to interpret input.
#[cfg(feature = "workspace-ui")]
#[derive(Clone, Debug, Default)]
pub struct InputContext {
    /// Input modes of the focused terminal.
    pub modes: InputModes,
    /// Whether the alternate screen is active.
    pub alt_screen: bool,
    /// Identifier of the focused tab.
    pub focused_tab: u32,
    /// Editable prompt location, if known.
    pub prompt: Option<PromptInput>,
    /// Hyperlink under the pointer, if any.
    pub hyperlink: Option<Arc<str>>,
    /// Pending proposal id when runtime and scrollback agree.
    pub pending_proposal: Option<u64>,
    /// Whether the agent is working.
    pub agent_busy: bool,
    /// The composer text field handles editing keys itself.
    pub composer_field_owns_editing: bool,
    /// The search text field handles editing keys itself.
    pub search_field_owns_editing: bool,
    /// The command palette text field handles editing keys itself.
    pub palette_field_owns_editing: bool,
}
