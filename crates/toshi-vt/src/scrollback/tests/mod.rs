use super::*;
use crate::scrollback::sgr::ansi_color;
use crate::{
    HistoryImport, HistoryImportRejection, MAX_IMPORT_HISTORY_BYTES, MAX_IMPORT_HISTORY_ROWS,
    ProgressState, Rgb,
};

impl Scrollback {
    fn for_each_history_row(&self, f: &mut dyn FnMut(&Row)) {
        self.history
            .with_range(0, self.history.len_u32(), &mut |_, r| f(r));
    }

    fn history_row_at(&self, abs: u32) -> Option<Row> {
        let mut out = None;
        self.history
            .with_range(abs, abs + 1, &mut |_, r| out = Some(history::clone_row(r)));
        out
    }

    fn history_position(&self, pred: &mut dyn FnMut(&Row) -> bool) -> Option<usize> {
        let mut idx = 0usize;
        let mut found = None;
        self.history
            .with_range(0, self.history.len_u32(), &mut |_, r| {
                if found.is_none() && pred(r) {
                    found = Some(idx);
                }
                idx += 1;
            });
        found
    }

    /// Known-storage accounting (raw + packed + cold + open), with map entry
    /// counts and shared Arc backing reported separately.
    fn history_accounting(&self) -> history::StoreAccounting {
        self.history.accounting()
    }
}

mod blocks;
mod grid;
mod history_ops;
mod import;
mod memory;
mod protocol;
mod viewport;

fn visible_prefixes(g: &Scrollback, n: u16) -> Vec<String> {
    (0..n)
        .map(|r| {
            g.line_text(r)
                .chars()
                .take_while(|c| !c.is_whitespace())
                .collect()
        })
        .collect()
}

fn snapshot_row0(g: &Scrollback, cols: u16, rows: u16) -> String {
    let mut snap = FrameSnapshot::empty(cols, rows);
    g.snapshot_viewport(&mut snap);
    (0..cols).map(|c| snap.cell(c, 0).glyph()).collect()
}

fn feed_osc_text(g: &mut Scrollback, bytes: &[u8]) {
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b']' {
            i += 2;
            let start = i;
            while i < bytes.len() && bytes[i] != 0x07 {
                i += 1;
            }
            g.osc(&bytes[start..i]);
            if i < bytes.len() {
                i += 1;
            }
        } else if bytes[i] == b'\r' {
            g.execute(b'\r');
            i += 1;
        } else if bytes[i] == b'\n' {
            g.execute(b'\n');
            i += 1;
        } else {
            let start = i;
            while i < bytes.len() && bytes[i] != 0x1b && bytes[i] != b'\r' && bytes[i] != b'\n' {
                i += 1;
            }
            g.print_ascii(&bytes[start..i]);
        }
    }
}

fn grid_plain(g: &Scrollback) -> String {
    g.history_text().trim_end_matches('\n').to_string()
}

fn ml2_line(i: usize) -> String {
    format!(
        "ML2 L{:05} agent step: read src/terminal/page.zig status=ok seq={:05}",
        i, i
    )
}

fn ml3_feed(g: &mut Scrollback, lines: usize, tails: usize) {
    for i in 0..lines {
        g.print_ascii(ml2_line(i).as_bytes());
        g.execute(b'\r');
        g.execute(b'\n');
    }
    for i in 0..tails {
        g.print_ascii(format!("ML2 TAIL {:02} payload_end_marker", i).as_bytes());
        g.execute(b'\r');
        g.execute(b'\n');
    }
}

fn ml4r_width_line(i: usize, w: usize) -> String {
    let mut s = ml2_line(i);
    s.truncate(w);
    while s.len() < w {
        s.push('x');
    }
    s
}

fn feed_lines(g: &mut Scrollback, lines: &[String]) {
    for l in lines {
        g.print_ascii(l.as_bytes());
        g.execute(b'\r');
        g.execute(b'\n');
    }
}

fn pack_all(g: &mut Scrollback) -> (usize, usize, usize) {
    let mut packed = 0usize;
    let mut cold = 0usize;
    let mut no_win = 0usize;
    loop {
        let vs = g.view_start();
        let hot = vs..(vs + u32::from(g.rows)).min(g.history.len_u32());
        let Some(job) = g
            .history
            .begin_pack(hot.clone(), g.cols, ChunkCaps::default())
        else {
            break;
        };
        let out = std::thread::spawn(move || history::pack_job(job))
            .join()
            .expect("pack thread");
        let is_cold = matches!(out.outcome, history::PackOutcome::Cold { .. });
        match g.history.commit_packed(out, hot.clone()) {
            Ok(retired) => {
                // Retired raw backing is dropped outside the lock.
                drop(retired);
                packed += 1;
                if is_cold {
                    cold += 1;
                }
            }
            Err(_packed) => no_win += 1,
        }
    }
    (packed, cold, no_win)
}

fn visible_rows(g: &Scrollback) -> Vec<String> {
    (0..usize::from(g.rows))
        .map(|r| {
            g.screen_row(r)
                .map(|row| row.text(0..usize::from(g.cols)))
                .unwrap_or_default()
        })
        .collect()
}

fn imported_history_lines(g: &Scrollback, n: usize) -> Vec<HistoryLine> {
    let screen = g.dimensions().1 as usize;
    g.tail_lines(screen, n, 64 * 1024).expect("tail").lines
}

fn screen_is_spaces(g: &Scrollback) -> bool {
    (0..g.dimensions().1).all(|r| g.line_text(r).chars().all(|c| c == ' '))
}

fn progress_of(g: &Scrollback) -> Option<(ProgressState, Option<u8>)> {
    g.progress().map(|p| (p.state, p.percent))
}
