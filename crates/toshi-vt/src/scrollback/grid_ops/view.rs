use super::*;

impl Scrollback {
    pub(crate) fn write_live_viewport(&self, dest: &mut FrameSnapshot) {
        dest.cols = self.cols;
        dest.rows = self.rows;
        dest.cursor = self.cursor;
        dest.title = self.title.clone();
        dest.scrollback_len = if self.in_alt {
            0
        } else {
            (self.history.len() + self.reflow_tail.len()) as u32
        };
        dest.scroll_offset = self.view_offset;
        dest.alt_screen = self.in_alt;
        dest.colors = self.colors.clone();
        dest.images =
            self.graphics
                .snapshot(self.view_start(), self.rows, self.in_alt, self.cell_pixels);
        dest.selection = self.selection_viewport();
        let need = self.cols as usize * self.rows as usize;
        if dest.cells.len() != need {
            dest.cells.resize(need, Cell::EMPTY);
        }
        let offset = self.view_offset as usize;
        dest.graphemes.clear();
        dest.underline_colors.clear();
        dest.wrapped_rows.clear();
        let cols = self.cols as usize;
        let rows_n = self.rows as usize;
        dest.wrapped_rows.resize(rows_n, false);
        let vs = self.view_start();
        let hist_len = self.history.len_u32();
        let h_end = (vs + rows_n as u32).min(hist_len);
        if !self.in_alt && vs < h_end {
            let base = vs;
            self.history.with_range(vs, h_end, &mut |abs, row| {
                let r = (abs - base) as usize;
                dest.wrapped_rows[r] = row.wrapped;
                dest.graphemes
                    .extend(row.clusters.iter().map(|(col, text)| GraphemeCell {
                        col: *col as u16,
                        row: r as u16,
                        text: text.clone(),
                    }));
                dest.underline_colors
                    .extend(row.underline.iter().map(|(col, color)| UnderlineColor {
                        col: *col as u16,
                        row: r as u16,
                        color: *color,
                    }));
                let dest_off = r * cols;
                let n = row.cells.len().min(cols);
                dest.cells[dest_off..dest_off + n].copy_from_slice(&row.cells[..n]);
                if n < cols {
                    let pad = row.padding_cell();
                    dest.cells[dest_off + n..dest_off + cols].fill(pad);
                }
            });
        }
        for r in 0..rows_n {
            let abs = vs + r as u32;
            if !self.in_alt && abs < hist_len {
                continue;
            }
            let src_row = self.tail_row(abs);
            dest.wrapped_rows[r] = src_row.is_some_and(|row| row.wrapped);
            let dest_off = r * cols;
            if let Some(row) = src_row {
                dest.graphemes
                    .extend(row.clusters.iter().map(|(col, text)| GraphemeCell {
                        col: *col as u16,
                        row: r as u16,
                        text: text.clone(),
                    }));
                dest.underline_colors
                    .extend(row.underline.iter().map(|(col, color)| UnderlineColor {
                        col: *col as u16,
                        row: r as u16,
                        color: *color,
                    }));
                let n = row.cells.len().min(cols);
                dest.cells[dest_off..dest_off + n].copy_from_slice(&row.cells[..n]);
                if n < cols {
                    let pad = row.padding_cell();
                    dest.cells[dest_off + n..dest_off + cols].fill(pad);
                }
            } else {
                dest.cells[dest_off..dest_off + cols].fill(Cell::EMPTY);
            }
        }
        let cursor_row =
            self.history.len() as i64 + i64::from(self.cursor.row) - i64::from(self.view_start());
        if !self.in_alt && (cursor_row < 0 || cursor_row >= i64::from(self.rows)) {
            dest.cursor.visible = false;
        } else if !self.in_alt {
            dest.cursor.row = cursor_row as u16;
        }
        dest.images.extend(self.graphics.placeholder_images(
            &dest.cells,
            dest.cols,
            dest.rows,
            &dest.graphemes,
            &dest.underline_colors,
            self.cell_pixels,
            self.in_alt,
        ));
        dest.block_views.clear();
        if !self.in_alt {
            dest.block_views.extend(
                self.blocks
                    .iter()
                    .filter_map(|block| block.viewport_view(vs, self.rows)),
            );
        }
        dest.command_running = Some(self.pending_cmd);
        dest.progress = self.progress;
        dest.kitty_keyboard = self.kitty_keyboard();
        dest.hyperlinks.clear();
        self.collect_viewport_hyperlinks(&mut dest.hyperlinks);
        let _ = offset;
    }

    /// Visits every retained row in order (history, screen, reflow tail) with
    /// its full styling. History is decoded chunk-wise, so memory stays
    /// bounded by the visitor.
    pub(crate) fn for_each_all_rows(&self, f: &mut dyn FnMut(&RowView<'_>)) {
        let cols = self.cols as usize;
        let mut spans: Vec<crate::HyperlinkSpan> = Vec::new();
        self.for_each_logical_row(&mut |_, row| {
            spans.clear();
            push_row_links(&mut spans, 0, &row.links, cols);
            let n = row.cells.len().min(cols);
            let padded;
            let cells: &[Cell] = if n < cols {
                let mut v = Vec::with_capacity(cols);
                v.extend_from_slice(&row.cells[..n]);
                v.resize(cols, row.padding_cell());
                padded = v;
                &padded
            } else {
                &row.cells[..cols]
            };
            f(&RowView {
                cells,
                wrapped: row.wrapped,
                clusters: &row.clusters,
                underline: &row.underline,
                links: &spans,
            });
        });
    }

    /// Append merged OSC 8 spans for every visible viewport row.
    pub(in crate::scrollback) fn collect_viewport_hyperlinks(
        &self,
        out: &mut Vec<crate::HyperlinkSpan>,
    ) {
        let cols = self.cols as usize;
        let vs = self.view_start();
        let hist_len = self.history.len_u32();
        let h_end = (vs + u32::from(self.rows)).min(hist_len);
        if !self.in_alt && vs < h_end {
            self.history.with_range(vs, h_end, &mut |abs, row| {
                push_row_links(out, (abs - vs) as u16, &row.links, cols);
            });
        }
        for r in 0..self.rows {
            let abs = vs + u32::from(r);
            if !self.in_alt && abs < hist_len {
                continue;
            }
            if let Some(row) = self.tail_row(abs) {
                push_row_links(out, r, &row.links, cols);
            }
        }
    }

    fn screen_is_blank(&self) -> bool {
        self.screen.iter().all(|row| {
            row.clusters.is_empty()
                && row
                    .cells
                    .iter()
                    .all(|c| c.is_blank() || (c.attrs.contains(Attr::WIDE_CONT) && c.ch == 0))
        })
    }

    fn is_fresh_for_import(&self) -> bool {
        !self.in_alt
            && self.history.is_empty()
            && self.reflow_tail.is_empty()
            && self.screen_is_blank()
    }

    /// Restore inert primary-history rows onto a fresh grid.
    pub fn import_history_tail(&mut self, saved_cols: u16, lines: &[HistoryLine]) -> HistoryImport {
        if !self.is_fresh_for_import() {
            return HistoryImport::Rejected(HistoryImportRejection::NotFresh);
        }
        if !(1..=500).contains(&saved_cols) {
            return HistoryImport::Rejected(HistoryImportRejection::WidthOutOfRange { saved_cols });
        }
        if saved_cols != self.cols {
            return HistoryImport::Rejected(HistoryImportRejection::WidthMismatch {
                saved_cols,
                grid_cols: self.cols,
            });
        }
        if lines.len() > MAX_IMPORT_HISTORY_ROWS {
            return HistoryImport::Rejected(HistoryImportRejection::TooManyRows {
                rows: lines.len(),
                max: MAX_IMPORT_HISTORY_ROWS,
            });
        }
        let bytes: usize = lines.iter().map(|l| l.text.len()).sum();
        if bytes > MAX_IMPORT_HISTORY_BYTES {
            return HistoryImport::Rejected(HistoryImportRejection::TooManyBytes {
                bytes,
                max: MAX_IMPORT_HISTORY_BYTES,
            });
        }
        let mut sanitized_any = false;
        let cols = self.cols as usize;
        let mut built = Vec::with_capacity(lines.len());
        for (index, line) in lines.iter().enumerate() {
            let (text, sanitized) = sanitize_import_text(&line.text);
            sanitized_any |= sanitized;
            let width = Row::imported_display_width(&text);
            if width > saved_cols as usize {
                return HistoryImport::Rejected(HistoryImportRejection::RowTooWide {
                    index,
                    width,
                    saved_cols,
                });
            }
            let Some(row) = Row::from_imported_text(cols, &text, line.wrapped) else {
                return HistoryImport::Rejected(HistoryImportRejection::UnrepresentableRow {
                    index,
                });
            };
            built.push(row);
        }
        let n = built.len();
        let rows_kept = n.min(self.scrollback_limit);
        let rows_dropped_oldest = n - rows_kept;
        for row in built.into_iter().skip(rows_dropped_oldest) {
            self.commit_history_row(row);
        }
        HistoryImport::Imported(HistoryImportReport {
            rows_kept,
            rows_dropped_oldest,
            sanitized: sanitized_any,
        })
    }
}
