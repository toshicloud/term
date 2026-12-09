//! Published frame the renderer reads. Copied from the I/O thread under a
//! short seqlock so the GPU path never holds the writer lock.
//!
//! Split into focused submodules; every public name is re-exported here.

mod blocks;
mod cell;
mod chrome;
mod frame;
mod history;
mod image;
mod placeholder;
mod search;
mod selection;
mod source_rect;
#[cfg(test)]
mod tests;

pub use blocks::{CommandBlock, CommandBlockView, PromptMark};
pub use cell::{GraphemeCell, UnderlineColor, underline_color_at, underline_color_to_id};
pub use chrome::{ScrollbarUi, SearchSpan, SearchUi, TabInfo};
pub use frame::FrameSnapshot;
pub use history::{
    HistoryImport, HistoryImportRejection, HistoryImportReport, HistoryLine,
    MAX_IMPORT_HISTORY_BYTES, MAX_IMPORT_HISTORY_ROWS, TailLines,
};
pub use image::{
    ImageData, ImageFormat, ImageZBand, InlineImage, KITTY_BELOW_BACKGROUND_Z, image_z_order,
};
pub use placeholder::{
    KITTY_PLACEHOLDER, PlaceholderFragment, PlaceholderGeometry, render_placeholder_fragment,
};
pub use search::{SearchHit, SearchRow, SearchRows};
pub use selection::{
    GridPosition, HoveredLink, HyperlinkSpan, PaneProgress, ProgressState, SelectionRange,
};
pub use source_rect::SourceRect;
