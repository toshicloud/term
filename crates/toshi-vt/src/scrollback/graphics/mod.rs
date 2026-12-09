//! Bounded Kitty graphics: direct-data and opt-in file PNG/RGB/RGBA
//! transmission (optionally zlib-compressed), pinned and relative placements,
//! deletion and raw-pixel animation frames. PNG decoding and display
//! compositing belong to renderer support, outside the mux lock.

use std::collections::HashMap;
use std::sync::Arc;

use crate::{ImageData, ImageFormat, InlineImage};

const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_PLACEMENTS: usize = 1024;
const MAX_ANIMATION_FRAMES: usize = 256;
/// Longest relative-placement parent chain accepted or followed.
const MAX_PARENT_DEPTH: usize = 16;
/// Kitty's default gap between animation frames.
const DEFAULT_FRAME_GAP_MS: u32 = 40;
const ENOTSUP_OPTION: &str = "ENOTSUP:unsupported transmission or placement option";
const ALLOWED_KEYS: &[u8] = b"aifsvcrpqmCdtXYxywhzUoPQHVSO";

/// Resource and safety limits for Kitty graphics.
#[allow(
    unreachable_pub,
    reason = "re-exported from the crate root by the Stage 3 fan-in"
)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphicsPolicy {
    /// Accept `t=f` / `t=t` file and temp-file transmission (never on wasm32).
    pub allow_file_transmission: bool,
    /// Byte budget for stored image data and animation frames.
    pub max_bytes: usize,
    /// Placement limit per screen (pinned and virtual counted separately).
    pub max_placements: usize,
    /// Frames per image, including the root frame.
    pub max_animation_frames: usize,
}

impl Default for GraphicsPolicy {
    fn default() -> Self {
        Self {
            allow_file_transmission: false,
            max_bytes: MAX_BYTES,
            max_placements: MAX_PLACEMENTS,
            max_animation_frames: MAX_ANIMATION_FRAMES,
        }
    }
}

/// Kitty `P`/`Q`/`H`/`V`: a placement positioned relative to a parent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ParentLink {
    id: u32,
    placement: u32,
    h: i32,
    v: i32,
}

#[derive(Clone)]
struct Placed {
    image: InlineImage,
    parent: Option<ParentLink>,
}

/// `a=f` keys: `r` edit frame, `c` base frame, `x/y/w/h`, `z` gap, `X`
/// composition mode, `Y` background colour.
#[derive(Clone, Copy, Default)]
struct FrameParams {
    edit: u32,
    base: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    gap: Option<u32>,
    composition: u8,
    bg: u32,
}

#[derive(Clone)]
struct Transmission {
    id: u32,
    placement: u32,
    format: u32,
    width: u32,
    height: u32,
    cols: u16,
    rows: u16,
    offset_x: u16,
    offset_y: u16,
    source_x: u32,
    source_y: u32,
    source_w: u32,
    source_h: u32,
    z: i32,
    action: u8,
    quiet: u8,
    move_cursor: bool,
    virtual_placement: bool,
    medium: u8,
    compressed: bool,
    file_offset: u64,
    file_size: u64,
    parent: Option<ParentLink>,
    frame: FrameParams,
    bytes: Vec<u8>,
}

#[derive(Clone)]
struct VirtualPlacement {
    id: u32,
    placement_id: u32,
    cols: u16,
    rows: u16,
    /// Stored from the command (`x,y,w,h,z`); Unicode fragments use the
    /// full image and Ghostty's hardcoded `z = -1` (renderer/image.zig).
    #[allow(dead_code)]
    source_x: u32,
    #[allow(dead_code)]
    source_y: u32,
    #[allow(dead_code)]
    source_w: u32,
    #[allow(dead_code)]
    source_h: u32,
    #[allow(dead_code)]
    z: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum AnimationState {
    #[default]
    Stopped,
    Loading,
    Running,
}

/// One composed RGBA canvas (root-image size) plus the `a=f` metadata it
/// was built from.
#[allow(
    dead_code,
    reason = "frame rectangle metadata is kept for introspection; display uses the composed canvas"
)]
#[derive(Clone)]
struct AnimationFrame {
    data: Arc<ImageData>,
    gap_ms: u32,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    bg: u32,
    composition_mode: u8,
}

/// Frames 2..=N of one image; frame 1 is the root image in `data`.
#[derive(Clone)]
struct Animation {
    root_gap_ms: u32,
    frames: Vec<AnimationFrame>,
    /// 0-based; 0 is the root frame.
    current: usize,
    state: AnimationState,
    /// Plays before stopping; 0 loops forever (Kitty `v` minus one).
    max_loops: u32,
    loops_done: u32,
    elapsed_ms: u32,
    bytes: usize,
}

impl Default for Animation {
    fn default() -> Self {
        Self {
            root_gap_ms: DEFAULT_FRAME_GAP_MS,
            frames: Vec::new(),
            current: 0,
            state: AnimationState::Stopped,
            max_loops: 0,
            loops_done: 0,
            elapsed_ms: 0,
            bytes: 0,
        }
    }
}

impl Animation {
    fn count(&self) -> usize {
        self.frames.len() + 1
    }

    fn gap(&self, index: usize) -> u32 {
        if index == 0 {
            self.root_gap_ms
        } else {
            self.frames.get(index - 1).map_or(0, |frame| frame.gap_ms)
        }
    }

    fn set_gap(&mut self, index: usize, gap: u32) {
        if index == 0 {
            self.root_gap_ms = gap;
        } else if let Some(frame) = self.frames.get_mut(index - 1) {
            frame.gap_ms = gap;
        }
    }

    /// Consume `elapsed_ms` in bounded work: whole cycles are skipped
    /// arithmetically, then at most `2 * count + 1` single-frame steps.
    fn step(&mut self) {
        let count = self.count();
        if count < 2 || self.state == AnimationState::Stopped {
            self.elapsed_ms = 0;
            return;
        }
        let cycle: u64 = (0..count).map(|i| u64::from(self.gap(i))).sum();
        if cycle == 0 {
            self.elapsed_ms = 0;
            return;
        }
        if self.state == AnimationState::Running {
            let whole = u64::from(self.elapsed_ms) / cycle;
            let allowed = if self.max_loops == 0 {
                whole
            } else {
                whole.min(u64::from(
                    self.max_loops
                        .saturating_sub(self.loops_done.saturating_add(1)),
                ))
            };
            self.elapsed_ms -= u32::try_from(allowed * cycle).unwrap_or(self.elapsed_ms);
            if self.max_loops != 0 {
                self.loops_done = self
                    .loops_done
                    .saturating_add(u32::try_from(allowed).unwrap_or(u32::MAX));
            }
        }
        for _ in 0..=2 * count {
            let gap = self.gap(self.current);
            if self.elapsed_ms < gap {
                return;
            }
            if self.current + 1 < count {
                self.elapsed_ms -= gap;
                self.current += 1;
                continue;
            }
            match self.state {
                AnimationState::Running
                    if self.max_loops == 0
                        || self.loops_done.saturating_add(1) < self.max_loops =>
                {
                    if self.max_loops != 0 {
                        self.loops_done += 1;
                    }
                    self.elapsed_ms -= gap;
                    self.current = 0;
                }
                AnimationState::Running => {
                    self.state = AnimationState::Stopped;
                    self.elapsed_ms = 0;
                    return;
                }
                // Loading: hold the last frame until more frames arrive.
                _ => {
                    self.elapsed_ms = gap;
                    return;
                }
            }
        }
    }
}

/// `a=a` keys: `s` state, `v` loops, `c` current frame, `r` + `z` frame gap.
struct AnimationControl {
    state: u32,
    loops: u32,
    current: u32,
    frame: u32,
    gap: Option<i32>,
}

/// `a=c` keys: `r` source frame, `c` destination frame, `X/Y` source
/// origin, `x/y` destination origin, `w/h` size, `C` composition mode.
struct Compose {
    source: u32,
    dest: u32,
    x: u32,
    y: u32,
    src_x: u32,
    src_y: u32,
    w: u32,
    h: u32,
    overwrite: bool,
}

#[derive(Default)]
pub(crate) struct GraphicsStore {
    next: u32,
    data: HashMap<u32, Arc<ImageData>>,
    normal: Vec<Placed>,
    alternate: Vec<Placed>,
    pending: Option<Transmission>,
    bytes: usize,
    viewport: (i32, u16, (u32, u32)),
    virtual_normal: Vec<VirtualPlacement>,
    virtual_alternate: Vec<VirtualPlacement>,
    animations: HashMap<u32, Animation>,
    policy: GraphicsPolicy,
}

mod apc;
mod compose;
mod file;
mod frame;
mod placement;

#[cfg(test)]
mod tests;
