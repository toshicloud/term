//! Scrollback construction, pool and screen-state management.

use super::*;

impl Scrollback {
    /// Creates a `cols` x `rows` terminal keeping up to `scrollback_limit` history rows.
    pub fn new(cols: u16, rows: u16, scrollback_limit: usize) -> Self {
        Self::new_inner(cols, rows, scrollback_limit, None)
    }

    /// Like [`Scrollback::new`], recycling rows through a shared `pool`.
    pub fn with_pool(
        cols: u16,
        rows: u16,
        scrollback_limit: usize,
        pool: Arc<SharedRowPool>,
    ) -> Self {
        Self::new_inner(cols, rows, scrollback_limit, Some(pool))
    }

    pub(super) fn new_inner(
        cols: u16,
        rows: u16,
        scrollback_limit: usize,
        pool: Option<Arc<SharedRowPool>>,
    ) -> Self {
        let cols = cols.max(1);
        let rows = rows.max(1);
        let blank = Cell::EMPTY;
        let mut s = Self {
            cols,
            rows,
            scrollback_limit,
            history: HistoryStore::new(scrollback_limit, cols, ChunkCaps::default()),
            pool,
            screen: Vec::new(),
            reflow_tail: VecDeque::new(),
            alt: Vec::new(),
            in_alt: false,
            mode_alt_47: false,
            mode_alt_1047: false,
            mode_alt_1049: false,
            charset_primary: CharsetState::default(),
            charset_alt: CharsetState::default(),
            cursor: CursorState::default(),
            default_cursor_shape: CursorShape::Block,
            default_cursor_blink: false,
            cursor_blink: false,
            using_default_cursor: true,
            saved_primary: SavedCursor::default(),
            saved_alt: SavedCursor::default(),
            main_cursor: CursorState::default(),
            main_wrap_pending: false,
            other_live: LiveScreen::default(),
            pen: Pen::default(),
            origin: false,
            insert_mode: false,
            lr_margin: false,
            wrap: true,
            wrap_pending: false,
            protected_write: false,
            scroll_top: 0,
            scroll_bottom: rows - 1,
            scroll_left: 0,
            scroll_right: cols - 1,
            view_offset: 0,
            selection: None,
            title: String::new(),
            free: Vec::with_capacity(64),
            full_bufs: Vec::new(),
            compact_bufs: Vec::new(),
            dirty: true,
            dirty_tracker: DirtyTracker::new(rows),
            ring: 0,
            cwd: String::new(),
            replies: BoundedReplies::default(),
            notifications: BoundedQueue::default(),
            host_events: BoundedQueue::default(),
            prompt_marks: Vec::new(),
            graphics: GraphicsStore::default(),
            keyboard: Default::default(),
            input_modes: InputModes::default(),
            base_palette: crate::Palette::default(),
            colors: None,
            clipboard_policy: crate::ClipboardPolicy::default(),
            effects: BoundedQueue::default(),
            agent_status: None,
            agent_status_events: BoundedQueue::default(),
            auto_pack_cold: true,
            hyperlink: None,
            progress: None,
            lnm: false,
            reverse_video: false,
            reverse_wraparound: false,
            alternate_scroll: false,
            mouse_sgr_pixels: false,
            mode_1048: false,
            in_band_resize: false,
            saved_dec_modes: HashMap::new(),
            tabstops: Tabstops::new(cols),
            grapheme_clustering: true,
            color_scheme_reporting: false,
            color_scheme_dark: true,
            osc_bel: false,
            cell_pixels: (8, 16),
            last_exit: None,
            pending_cmd: false,
            blocks: Vec::new(),
            next_block_id: 1,
            open_block: None,
            now_ms: 0,
            shell_redraws_prompt: PromptRedraw::True,
            semantic_content: SemanticContent::Output,
            prompt_redraw_start: None,
            sync: SyncPresentation::default(),
        };
        s.screen = (0..rows as usize)
            .map(|_| s.alloc_row(cols as usize, blank))
            .collect();
        s
    }

    pub(super) fn alloc_row(&mut self, cols: usize, bg: Cell) -> Row {
        let mut row = if let Some(pool) = &self.pool {
            pool.take()
        } else {
            None
        };
        if row.is_none() {
            row = self.free.pop();
        }
        match row {
            Some(mut row) => {
                if row.cells.len() != cols {
                    let compact = std::mem::replace(&mut row.cells, self.take_full_buf(cols, bg));
                    self.give_compact_buf(compact);
                    row.reset_reused(bg);
                } else {
                    row.clear(bg);
                }
                row
            }
            None => {
                let cells = self.take_full_buf(cols, bg);
                let mut row = Row::new(0, bg);
                row.cells = cells;
                row.reset_reused(bg);
                row
            }
        }
    }

    pub(super) fn take_full_buf(&mut self, cols: usize, bg: Cell) -> Vec<Cell> {
        if let Some((mut b, dirty, blank)) = self.full_bufs.pop() {
            if b.len() == cols {
                if blank == Some(bg) {
                    // The tail already equals the target background; only the
                    // dirty prefix needs re-initialization.
                    b[..dirty.min(cols)].fill(bg);
                } else {
                    b.fill(bg);
                }
                return b;
            }
            b.clear();
            b.resize(cols, bg);
            return b;
        }
        vec![bg; cols]
    }

    pub(super) fn give_full_buf(&mut self, b: Vec<Cell>, dirty: usize, blank: Option<Cell>) {
        if b.len() != self.cols as usize {
            return;
        }
        if b.capacity() > (self.cols as usize).saturating_mul(2).max(32) {
            return;
        }
        let bytes = full_pool_bytes(&self.full_bufs) + b.capacity() * size_of::<Cell>();
        if self.full_bufs.len() >= BUF_POOL_CAP || bytes > BUF_POOL_BYTES {
            return;
        }
        self.full_bufs
            .push((b, dirty.min(self.cols as usize), blank));
        // Note: the buffer keeps its length so the tail content (covered by
        // `blank`) stays valid; `take_full_buf` guarantees full initialization.
    }

    pub(super) fn give_compact_buf(&mut self, mut b: Vec<Cell>) {
        if b.capacity() > self.cols as usize {
            return;
        }
        let bytes = pool_bytes(&self.compact_bufs) + b.capacity() * size_of::<Cell>();
        if self.compact_bufs.len() >= BUF_POOL_CAP || bytes > BUF_POOL_BYTES {
            return;
        }
        b.clear();
        self.compact_bufs.push(b);
    }

    /// Best-fit compact buffer: smallest pooled capacity that covers `keep`
    /// within `COMPACT_BUF_SLACK`; otherwise an exact-size allocation. This
    /// keeps history-row capacity bounded by the retained width.
    pub(super) fn take_compact_buf(&mut self, keep: usize) -> Vec<Cell> {
        let mut best: Option<usize> = None;
        for (i, b) in self.compact_bufs.iter().enumerate() {
            let cap = b.capacity();
            if cap >= keep
                && cap <= keep + COMPACT_BUF_SLACK
                && best.is_none_or(|j| self.compact_bufs[j].capacity() > cap)
            {
                best = Some(i);
            }
        }
        if let Some(i) = best {
            let mut b = self.compact_bufs.swap_remove(i);
            b.clear();
            return b;
        }
        Vec::with_capacity(keep)
    }

    /// Move a row into history with provably redundant padding removed.
    /// The full-width buffer is swapped out for a compact one and returned
    /// to the reuse pool, so pruning later regrows nothing.
    pub(super) fn compact_history_row(&mut self, row: &mut Row) {
        let Some(keep) = row.redundant_prefix_len() else {
            row.compact_redundant_tail();
            return;
        };
        let mut compact = self.take_compact_buf(keep);
        compact.extend_from_slice(&row.cells[..keep]);
        let used = row.used;
        let blank = row.blank_cell();
        let full = std::mem::replace(&mut row.cells, compact);
        self.give_full_buf(full, used, blank);
    }

    pub(super) fn following_live(&self) -> bool {
        self.in_alt || self.view_offset == self.reflow_tail.len() as u32
    }

    /// Stay pinned to the live area only when the view was already following.
    pub(super) fn keep_live_follow(&mut self) {
        if self.in_alt {
            self.view_offset = 0;
        } else if self.view_offset == self.reflow_tail.len() as u32 {
            self.view_offset = self.reflow_tail.len() as u32;
        }
    }

    pub(super) fn retain_scrolled_view_after_history_push(&mut self) {
        if self.following_live() {
            return;
        }
        let max = (self.history.len() + self.reflow_tail.len()) as u32;
        self.view_offset = self.view_offset.saturating_add(1).min(max);
    }

    pub(super) fn commit_history_row(&mut self, mut row: Row) {
        self.compact_history_row(&mut row);
        let evicted = self.history.push(row);
        for _ in 0..evicted {
            self.discard_history_anchor();
        }
        // Count every row ever committed (base + retained) so a full,
        // evicting history still triggers only once per 256 rows.
        let committed = self.history.base_global() + self.history.len() as u64;
        if self.auto_pack_cold
            && self.history.len() > AUTO_PACK_HOT_TAIL_ROWS as usize
            && committed.is_multiple_of(AUTO_PACK_EVERY_ROWS)
        {
            let hot = self.cold_hot_range(AUTO_PACK_HOT_TAIL_ROWS);
            self.pack_cold_chunks(hot, 1);
        }
    }

    /// Chunk caps for history packing (same as the store's construction caps).
    pub(super) fn chunk_caps(&self) -> ChunkCaps {
        ChunkCaps::default()
    }

    /// Hot history range kept raw: the history rows under the viewport plus
    /// the last `tail` rows.
    pub(super) fn cold_hot_range(&self, tail: u32) -> std::ops::Range<u32> {
        let len = self.history.len_u32();
        let mut start = len.saturating_sub(tail);
        if !self.in_alt {
            start = start.min(self.view_start());
        }
        start..len
    }

    /// Packs up to `max_chunks` raw history chunks outside `hot`. Returns
    /// the number of chunks committed as packed/cold.
    pub(super) fn pack_cold_chunks(
        &mut self,
        hot: std::ops::Range<u32>,
        max_chunks: usize,
    ) -> usize {
        let mut packed_count = 0;
        while packed_count < max_chunks {
            let caps = self.chunk_caps();
            match self.history.begin_pack_bounded(
                hot.clone(),
                self.cols,
                caps,
                AUTO_PACK_MAX_INSPECT,
            ) {
                history::PackAsk::Job(job) => {
                    let packed = history::pack_job(job);
                    if self.history.commit_packed(packed, hot.clone()).is_ok() {
                        packed_count += 1;
                    }
                }
                history::PackAsk::Pending => {}
                history::PackAsk::None => break,
            }
        }
        packed_count
    }
    pub(super) fn push_history_row(&mut self, row: Row) {
        self.commit_history_row(row);
        self.retain_scrolled_view_after_history_push();
    }

    pub(super) fn recycle(&mut self, row: Row) {
        if let Some(pool) = &self.pool {
            pool.give(row);
            return;
        }
        if self.free.len() < 256 {
            self.free.push(row);
        }
    }

    /// Application color overrides (OSC 4/10/11/12), if any.
    pub(crate) fn color_overrides(&self) -> Option<&crate::protocol::ColorOverrides> {
        self.colors.as_deref()
    }

    /// Marks the whole visible grid changed.
    pub(super) fn mark_full_dirty(&mut self) {
        self.dirty = true;
        self.dirty_tracker.mark_full();
    }

    /// Marks visible grid rows `start..end_exclusive` changed. While the view
    /// is scrolled away from the live screen the viewport does not map to grid
    /// rows one to one, so that case repaints everything.
    pub(super) fn mark_rows_dirty(&mut self, start: u16, end_exclusive: u16) {
        if self.following_live() {
            self.dirty_tracker.mark_range(start, end_exclusive);
        } else {
            self.mark_full_dirty();
        }
    }

    /// Marks the visible grid row `row` changed.
    pub(super) fn mark_row_dirty(&mut self, row: u16) {
        if self.following_live() {
            self.dirty_tracker.mark_row(row);
        } else {
            self.mark_full_dirty();
        }
    }

    /// Whether anything changed since the last [`Scrollback::take_dirty_state`].
    pub fn dirty(&self) -> bool {
        self.dirty || self.dirty_tracker.is_dirty()
    }

    /// Generation as of the last [`Scrollback::take_dirty_state`]. Equal
    /// generations mean equal visible content.
    pub fn dirty_generation(&self) -> u64 {
        self.dirty_tracker.generation()
    }

    /// Reports which visible rows changed since the previous call and clears
    /// the dirty state.
    pub fn take_dirty_state(&mut self) -> DirtyState {
        if self.dirty {
            // A change that did not name its rows repaints everything.
            self.dirty_tracker.mark_full();
            self.dirty = false;
        }
        self.dirty_tracker.take()
    }

    /// Sets the Kitty graphics resource limits and file-transmission policy.
    pub fn set_graphics_policy(&mut self, policy: GraphicsPolicy) {
        self.graphics.set_policy(policy);
    }

    /// The active Kitty graphics policy.
    pub fn graphics_policy(&self) -> &GraphicsPolicy {
        self.graphics.policy()
    }

    /// Advances Kitty image animations by `elapsed_ms`. Returns whether any
    /// displayed frame changed; the grid is then marked fully dirty.
    pub fn advance_animations(&mut self, elapsed_ms: u32) -> bool {
        let changed = self.graphics.advance_animations(elapsed_ms);
        if changed {
            self.mark_full_dirty();
        }
        changed
    }

    pub(super) fn grid_mut(&mut self) -> &mut Vec<Row> {
        if self.in_alt {
            &mut self.alt
        } else {
            &mut self.screen
        }
    }

    #[inline]
    pub(super) fn primary_index(&self, row: usize) -> usize {
        let n = self.screen.len();
        if n == 0 {
            0
        } else {
            let index = self.ring + row;
            if row < n {
                if index >= n { index - n } else { index }
            } else {
                index % n
            }
        }
    }

    /// Linearize the primary ring so `screen[i]` is visible row `i`. Rare path.
    pub(super) fn normalize_primary(&mut self) {
        if self.ring == 0 || self.screen.is_empty() {
            return;
        }
        self.screen.rotate_left(self.ring);
        self.ring = 0;
    }

    pub(super) fn vis_row_mut(&mut self, row: usize) -> Option<&mut Row> {
        if self.in_alt {
            self.alt.get_mut(row)
        } else {
            let i = self.primary_index(row);
            self.screen.get_mut(i)
        }
    }

    pub(super) fn ensure_alt(&mut self) {
        if self.alt.len() != self.rows as usize {
            let cols = self.cols as usize;
            let blank = Cell::EMPTY;
            while self.alt.len() < self.rows as usize {
                let r = self.alloc_row(cols, blank);
                self.alt.push(r);
            }
            self.alt.truncate(self.rows as usize);
        }
    }

    /// CUU: stop at the top margin when starting inside the scroll region
    /// (DECOM on or off); otherwise stop at the top of the screen.
    pub(super) fn cursor_up(&mut self, n: u16) {
        let row = self.cursor.row;
        let top = if row >= self.scroll_top && row <= self.scroll_bottom {
            self.scroll_top
        } else {
            0
        };
        self.cursor.row = row.saturating_sub(n).max(top);
        self.wrap_pending = false;
        self.clamp_cursor();
    }

    /// CUD: stop at the bottom margin when starting inside the scroll region
    /// (DECOM on or off); otherwise stop at the bottom of the screen.
    pub(super) fn cursor_down(&mut self, n: u16) {
        let row = self.cursor.row;
        let bottom = if row >= self.scroll_top && row <= self.scroll_bottom {
            self.scroll_bottom
        } else {
            self.rows.saturating_sub(1)
        };
        self.cursor.row = row.saturating_add(n).min(bottom);
        self.wrap_pending = false;
        self.clamp_cursor();
    }

    pub(super) fn clamp_cursor(&mut self) {
        let (min_r, max_r) = if self.origin {
            (self.scroll_top, self.scroll_bottom)
        } else {
            (0, self.rows.saturating_sub(1))
        };
        if self.origin {
            if self.cursor.col < self.scroll_left {
                self.cursor.col = self.scroll_left;
            }
            if self.cursor.col > self.scroll_right {
                self.cursor.col = self.scroll_right;
            }
        } else if self.cursor.col >= self.cols {
            self.cursor.col = self.cols.saturating_sub(1);
        }
        if self.cursor.row < min_r {
            self.cursor.row = min_r;
        }
        if self.cursor.row > max_r {
            self.cursor.row = max_r;
        }
    }

    /// Ghostty `setCursorPos`: 1-indexed CUP/VPA, origin-relative, wrap clear.
    pub(super) fn set_cursor_pos(&mut self, row_req: u16, col_req: u16) {
        let row = row_req.max(1);
        let col = col_req.max(1);
        let (y_off, y_max, x_off, x_max) = if self.origin {
            (
                self.scroll_top,
                self.scroll_bottom,
                self.scroll_left,
                self.scroll_right,
            )
        } else {
            (
                0,
                self.rows.saturating_sub(1),
                0,
                self.cols.saturating_sub(1),
            )
        };
        self.cursor.row = y_off.saturating_add(row.saturating_sub(1)).min(y_max);
        self.cursor.col = x_off.saturating_add(col.saturating_sub(1)).min(x_max);
        self.wrap_pending = false;
    }

    pub(super) fn right_limit(&self) -> u16 {
        if self.cursor.col > self.scroll_right {
            self.cols
        } else {
            self.scroll_right.saturating_add(1)
        }
    }

    pub(super) fn margins_partial(&self) -> bool {
        self.scroll_left > 0 || self.scroll_right + 1 < self.cols
    }

    pub(super) fn set_left_right_margin(&mut self, left_req: i32, right_req: i32) {
        if !self.lr_margin {
            return;
        }
        // Reject non-positive / oversized values without wrapping through u16.
        let cols_i = i32::from(self.cols);
        let left = left_req.max(1);
        let right = if right_req <= 0 {
            cols_i
        } else {
            right_req.min(cols_i)
        };
        if left >= right || left > cols_i {
            return;
        }
        self.scroll_left = (left as u16).saturating_sub(1);
        self.scroll_right = (right as u16).saturating_sub(1);
        self.set_cursor_pos(1, 1);
    }

    /// Ghostty `prompt_redraw`: `.last` is the primary cursor row; `.true`
    /// starts at the current prompt (open block / remapped start). `None`
    /// means do not blank. Uses primary cursor while alt is active.
    pub(crate) fn prompt_redraw_last_only(&self) -> bool {
        self.shell_redraws_prompt == PromptRedraw::Last
    }

    pub(crate) fn prompt_redraw_clear_start(&self) -> Option<u32> {
        if self.shell_redraws_prompt == PromptRedraw::False
            || self.semantic_content == SemanticContent::Output
        {
            return None;
        }
        let cursor = if self.in_alt {
            self.main_cursor
        } else {
            self.cursor
        };
        let cursor_abs = self.history.len_u32() + u32::from(cursor.row);
        match self.shell_redraws_prompt {
            PromptRedraw::False => None,
            PromptRedraw::Last => Some(cursor_abs),
            PromptRedraw::True => Some(
                self.open_block
                    .as_ref()
                    .filter(|open| open.output_start.is_none())
                    .map(|open| open.prompt_start.row)
                    .or(self.prompt_redraw_start)
                    .unwrap_or(cursor_abs),
            ),
        }
    }

    pub(super) fn charset(&self) -> &CharsetState {
        if self.in_alt {
            &self.charset_alt
        } else {
            &self.charset_primary
        }
    }

    pub(super) fn charset_mut(&mut self) -> &mut CharsetState {
        if self.in_alt {
            &mut self.charset_alt
        } else {
            &mut self.charset_primary
        }
    }

    /// DECSCUSR (`CSI Ps SP q`). Invalid value/arity is ignored.
    pub(super) fn set_cursor_style_req(&mut self, params: &[i32]) {
        let ps = match params {
            [] => 0,
            [p] if (0..=6).contains(p) => *p,
            _ => return,
        };
        match ps {
            0 => {
                self.using_default_cursor = true;
                self.cursor.shape = self.default_cursor_shape;
                self.cursor_blink = self.default_cursor_blink;
            }
            1 => {
                self.using_default_cursor = false;
                self.cursor.shape = CursorShape::Block;
                self.cursor_blink = true;
            }
            2 => {
                self.using_default_cursor = false;
                self.cursor.shape = CursorShape::Block;
                self.cursor_blink = false;
            }
            3 => {
                self.using_default_cursor = false;
                self.cursor.shape = CursorShape::Underline;
                self.cursor_blink = true;
            }
            4 => {
                self.using_default_cursor = false;
                self.cursor.shape = CursorShape::Underline;
                self.cursor_blink = false;
            }
            5 => {
                self.using_default_cursor = false;
                self.cursor.shape = CursorShape::Bar;
                self.cursor_blink = true;
            }
            6 => {
                self.using_default_cursor = false;
                self.cursor.shape = CursorShape::Bar;
                self.cursor_blink = false;
            }
            _ => return,
        }
        self.mark_full_dirty();
    }
}
