//! Shell prompt, finished-command blocks and their viewport clipping.

use super::selection::GridPosition;

/// Location of a shell prompt.
#[derive(Clone, Copy, Debug, Default)]
pub struct PromptMark {
    /// Row counted up from the bottom of the grid.
    pub row_from_bottom: u16,
    /// First column of the mark.
    pub start_col: u16,
    /// End column of the mark.
    pub end_col: u16,
}

/// One finished shell command reconstructed from OSC 133 A/B/C/D and OSC 7.
///
/// Row fields are absolute logical rows (history + screen + reflow tail).
/// `started` is set at 133;C; `finished` at 133;D.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandBlock {
    /// Command block identifier.
    pub id: u64,
    /// First and last row of the prompt.
    pub prompt_rows: (u32, u32),
    /// First and last row of the command line.
    pub command_rows: (u32, u32),
    /// First and last row of the output.
    pub output_rows: (u32, u32),
    /// Position where the prompt starts.
    pub prompt_start: GridPosition,
    /// Position where the prompt ends.
    pub prompt_end: GridPosition,
    /// Position where the command line starts.
    pub command_start: GridPosition,
    /// Position where the command line ends.
    pub command_end: GridPosition,
    /// Position where the output starts.
    pub output_start: GridPosition,
    /// Position where the output ends.
    pub output_end: GridPosition,
    /// Command line text.
    pub command: String,
    /// Output text.
    pub output: String,
    /// Working directory of the command.
    pub cwd: String,
    /// Exit status, if reported.
    pub exit: Option<i32>,
    /// When the command started (caller-supplied monotonic milliseconds), if known.
    pub started: Option<u64>,
    /// When the command finished (caller-supplied monotonic milliseconds), if known.
    pub finished: Option<u64>,
}

/// Viewport-clipped finished-command span. No command/output strings.
///
/// `start_row`/`end_row` are half-open rows in the published viewport
/// (`0..rows`). `clipped_start`/`clipped_end` mean the abs block continues
/// above or below the current view. Exclusive abs end treats a next-row
/// col-0 cursor as not occupying that empty row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CommandBlockView {
    /// Identifier of the command block.
    pub id: u64,
    /// First viewport row of the block.
    pub start_row: u16,
    /// Last viewport row of the block.
    pub end_row: u16,
    /// The block begins above the visible area.
    pub clipped_start: bool,
    /// The block continues below the visible area.
    pub clipped_end: bool,
    /// Exit status, if reported.
    pub exit: Option<i32>,
    /// Viewport row where the output begins (OSC 133 `C`), within
    /// `start_row..=end_row`: `0` when the output began above the view,
    /// `end_row` when no output is on screen. `None` when unknown (an
    /// older peer), so a reader falls back to the row after the prompt.
    pub output_start_row: Option<u16>,
    /// Viewport column where the output begins on `output_start_row`;
    /// `0` when that row is `end_row` or the output began above the view.
    pub output_start_col: u16,
    /// Exclusive column on the block's last row (`end_row - 1`) where the
    /// output ends (OSC 133 `D`), so a prompt that follows mid-row on that
    /// same row is not part of the output. `None` when the output fills the
    /// whole last row (it ended at column 0 of the next row), continues below
    /// the view, or the end is unknown (an older peer).
    pub output_end_col: Option<u16>,
}

impl CommandBlock {
    /// Clip this finished block to `[view_start, view_start+rows)`.
    pub fn viewport_view(&self, view_start: u32, rows: u16) -> Option<CommandBlockView> {
        let abs_start = self.prompt_start.row;
        let abs_end = exclusive_block_end(self.output_end);
        if abs_start >= abs_end {
            return None;
        }
        let view_end = view_start.saturating_add(u32::from(rows));
        let vis_start = abs_start.max(view_start);
        let vis_end = abs_end.min(view_end);
        if vis_start >= vis_end {
            return None;
        }
        let end_row = (vis_end - view_start) as u16;
        let out = self.output_start;
        let (output_start_row, output_start_col) =
            if out.row >= vis_end || out == self.output_end || out.row < abs_start {
                // No output, or none on screen.
                (end_row, 0)
            } else if out.row < view_start {
                (0, 0)
            } else {
                ((out.row - view_start) as u16, out.col)
            };
        Some(CommandBlockView {
            id: self.id,
            start_row: (vis_start - view_start) as u16,
            end_row,
            clipped_start: abs_start < view_start,
            clipped_end: abs_end > view_end,
            exit: self.exit,
            output_start_row: Some(output_start_row),
            output_start_col,
            output_end_col: (abs_end <= view_end && self.output_end.col > 0)
                .then_some(self.output_end.col),
        })
    }
}

/// Half-open exclusive row. A col-0 end is the empty next line after output.
fn exclusive_block_end(end: GridPosition) -> u32 {
    if end.col == 0 {
        end.row
    } else {
        end.row.saturating_add(1)
    }
}
