use super::*;

use std::collections::{HashMap, HashSet};

use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};

use super::file::{inflate, read_file_payload};
use super::placement::{parent_origin, prune_orphans};

impl GraphicsStore {
    #[allow(dead_code, reason = "wired through Scrollback by the Stage 3 fan-in")]
    pub(crate) fn set_policy(&mut self, policy: GraphicsPolicy) {
        self.policy = policy;
    }

    #[allow(dead_code, reason = "wired through Scrollback by the Stage 3 fan-in")]
    pub(crate) fn policy(&self) -> &GraphicsPolicy {
        &self.policy
    }

    pub(crate) fn handle_apc(
        &mut self,
        payload: &[u8],
        col: u16,
        row: i32,
        alt: bool,
    ) -> (Vec<Vec<u8>>, Option<InlineImage>) {
        let Some(body) = payload.strip_prefix(b"G") else {
            return (Vec::new(), None);
        };
        let (keys, body) = split_once(body, b';').unwrap_or((body, &[]));
        let params: HashMap<_, _> = keys
            .split(|b| *b == b',')
            .filter_map(|part| split_once(part, b'='))
            .filter_map(|(k, v)| Some((*k.first()?, std::str::from_utf8(v).ok()?)))
            .collect();
        let n = |key, default| {
            params
                .get(&key)
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(default)
        };
        let c = |key, default| {
            params
                .get(&key)
                .and_then(|v| v.as_bytes().first().copied())
                .unwrap_or(default)
        };
        let action = c(b'a', b't');
        let id = n(b'i', 0);
        let quiet = n(b'q', 0).min(2) as u8;
        let placement = n(b'p', 0);
        let crop_key = |key| match params.get(&key) {
            None => Ok(None),
            Some(v) => v.parse::<u32>().map(Some).map_err(|_| ()),
        };
        let crop = |key| crop_key(key).ok().flatten().unwrap_or(0);
        let signed = |key| match params.get(&key) {
            None => Ok(None),
            Some(v) => v.parse::<i32>().map(Some).map_err(|_| ()),
        };
        let reply = |message: &str, id: u32, placement: u32, quiet: u8| {
            if id == 0 || quiet == 2 || (quiet == 1 && message == "OK") {
                return Vec::new();
            }
            let p = if placement != 0 {
                format!(",p={placement}")
            } else {
                String::new()
            };
            vec![format!("\x1b_Gi={id}{p};{message}\x1b\\").into_bytes()]
        };
        if b"tTpq".contains(&action) && (*b"xywh").into_iter().any(|key| crop_key(key).is_err()) {
            self.pending = None;
            return (
                reply("EINVAL:invalid source rectangle", id, placement, quiet),
                None,
            );
        }
        if b"tTpq".contains(&action) && signed(b'z').is_err() {
            self.pending = None;
            return (reply("EINVAL:invalid z", id, placement, quiet), None);
        }
        let z = signed(b'z').ok().flatten().unwrap_or(0);
        let u = n(b'U', 0);
        if u > 1 {
            self.pending = None;
            return (reply(ENOTSUP_OPTION, id, placement, quiet), None);
        }
        let is_virtual = if action == b'p' {
            u == 1
        } else if let Some(t) = &self.pending {
            t.virtual_placement
        } else {
            u == 1
        };
        let parent_id = n(b'P', 0);
        if is_virtual && parent_id != 0 {
            self.pending = None;
            return (
                reply(
                    "EINVAL: virtual placement cannot refer to a parent",
                    id,
                    placement,
                    quiet,
                ),
                None,
            );
        }
        let parent = if parent_id != 0 && b"Tp".contains(&action) {
            match (signed(b'H'), signed(b'V')) {
                (Ok(h), Ok(v)) => Some(ParentLink {
                    id: parent_id,
                    placement: n(b'Q', 0),
                    h: h.unwrap_or(0),
                    v: v.unwrap_or(0),
                }),
                _ => {
                    self.pending = None;
                    return (
                        reply("EINVAL:invalid parent offset", id, placement, quiet),
                        None,
                    );
                }
            }
        } else {
            None
        };
        let medium = c(b't', b'd');
        let compressed = match params.get(&b'o').copied() {
            None => Some(false),
            Some("z") => Some(true),
            Some(_) => None,
        };
        let file_allowed = matches!(medium, b'f' | b't')
            && cfg!(not(target_arch = "wasm32"))
            && self.policy.allow_file_transmission;
        if (medium != b'd' && !file_allowed)
            || compressed.is_none()
            || params.keys().any(|key| !ALLOWED_KEYS.contains(key))
        {
            self.pending = None;
            return (reply(ENOTSUP_OPTION, id, placement, quiet), None);
        }
        let compressed = compressed == Some(true);
        if action == b'd' {
            self.pending = None;
            let delete = c(b'd', b'a');
            if !b"aAiI".contains(&delete) {
                return (
                    reply("ENOTSUP:unsupported delete selector", id, placement, quiet),
                    None,
                );
            }
            let (top, rows, cell) = self.viewport;
            let placements = if alt {
                &mut self.alternate
            } else {
                &mut self.normal
            };
            let mut removed = HashSet::new();
            placements.retain(|placed| {
                let image = &placed.image;
                let matches = if delete.eq_ignore_ascii_case(&b'a') {
                    image.row < top + i32::from(rows)
                        && i64::from(image.row) + i64::from(image.cell_extent(cell.0, cell.1).1)
                            > i64::from(top)
                } else {
                    image.id == id && (placement == 0 || image.placement_id == placement)
                };
                if matches {
                    removed.insert(image.id);
                }
                !matches
            });
            // Kitty: deleting a parent also deletes its relative children.
            removed.extend(prune_orphans(placements));
            // Virtual placements have no pin: skip viewport-intersect deletes
            // (Ghostty storage.zig ~227–230). Explicit id delete still applies.
            if !delete.eq_ignore_ascii_case(&b'a') {
                let virtuals = if alt {
                    &mut self.virtual_alternate
                } else {
                    &mut self.virtual_normal
                };
                virtuals.retain(|v| {
                    let matches = v.id == id && (placement == 0 || v.placement_id == placement);
                    if matches {
                        removed.insert(v.id);
                    }
                    !matches
                });
            }
            if delete.is_ascii_uppercase() {
                if delete == b'I' {
                    removed.insert(id);
                }
                for id in removed {
                    if !self
                        .normal
                        .iter()
                        .chain(self.alternate.iter())
                        .any(|placed| placed.image.id == id)
                    {
                        self.drop_image(id);
                    }
                }
            }
            return (Vec::new(), None);
        }
        if action == b'a' {
            let result = self.control_animation(
                id,
                AnimationControl {
                    state: n(b's', 0),
                    loops: n(b'v', 0),
                    current: n(b'c', 0),
                    frame: n(b'r', 0),
                    gap: signed(b'z').ok().flatten(),
                },
            );
            let message = result.err().unwrap_or("OK");
            return (reply(message, id, placement, quiet), None);
        }
        if action == b'c' {
            let result = self.compose(
                id,
                Compose {
                    source: n(b'r', 0),
                    dest: n(b'c', 0),
                    x: n(b'x', 0),
                    y: n(b'y', 0),
                    src_x: n(b'X', 0),
                    src_y: n(b'Y', 0),
                    w: n(b'w', 0),
                    h: n(b'h', 0),
                    overwrite: n(b'C', 0) == 1,
                },
            );
            let message = result.err().unwrap_or("OK");
            return (reply(message, id, placement, quiet), None);
        }
        if action == b'p' {
            let Some(data) = self.current_data(id) else {
                return (reply("ENOENT:image not found", id, placement, quiet), None);
            };
            if is_virtual {
                let placed = self.place_virtual(
                    VirtualPlacement {
                        id,
                        placement_id: placement,
                        cols: n(b'c', 0).min(u16::MAX as u32) as u16,
                        rows: n(b'r', 0).min(u16::MAX as u32) as u16,
                        source_x: crop(b'x'),
                        source_y: crop(b'y'),
                        source_w: crop(b'w'),
                        source_h: crop(b'h'),
                        z,
                    },
                    alt,
                );
                return if placed {
                    (reply("OK", id, placement, quiet), None)
                } else {
                    (reply("ENOSPC:placement limit", id, placement, quiet), None)
                };
            }
            let image = InlineImage {
                id,
                placement_id: placement,
                col,
                row,
                cols: n(b'c', 0).min(u16::MAX as u32) as u16,
                rows: n(b'r', 0).min(u16::MAX as u32) as u16,
                offset_x: n(b'X', 0).min(u16::MAX as u32) as u16,
                offset_y: n(b'Y', 0).min(u16::MAX as u32) as u16,
                source_x: crop(b'x'),
                source_y: crop(b'y'),
                source_w: crop(b'w'),
                source_h: crop(b'h'),
                z,
                dest_w: 0,
                dest_h: 0,
                frag_col: 0,
                frag_row: 0,
                run_width: 0,
                data,
            };
            return match self.place(image, parent, alt) {
                Ok(image) => (
                    reply("OK", id, placement, quiet),
                    // Relative placements never move the cursor.
                    (parent.is_none() && n(b'C', 0) == 0 && image.source_rect().is_some())
                        .then_some(image),
                ),
                Err(message) => (reply(message, id, placement, quiet), None),
            };
        }
        if !b"tTqf".contains(&action) {
            return (
                reply("ENOTSUP:unsupported graphics action", id, placement, quiet),
                None,
            );
        }
        let frame = if action == b'f' {
            FrameParams {
                edit: n(b'r', 0),
                base: n(b'c', 0),
                x: n(b'x', 0),
                y: n(b'y', 0),
                w: n(b'w', 0),
                h: n(b'h', 0),
                gap: signed(b'z')
                    .ok()
                    .flatten()
                    .map(|gap| u32::try_from(gap.max(0)).unwrap_or(0)),
                composition: n(b'X', 0).min(1) as u8,
                bg: n(b'Y', 0),
            }
        } else {
            FrameParams::default()
        };
        let mut transfer = self.pending.take().unwrap_or(Transmission {
            id,
            placement,
            format: n(b'f', 32),
            width: n(b's', 0),
            height: n(b'v', 0),
            cols: n(b'c', 0).min(u16::MAX as u32) as u16,
            rows: n(b'r', 0).min(u16::MAX as u32) as u16,
            offset_x: n(b'X', 0).min(u16::MAX as u32) as u16,
            offset_y: n(b'Y', 0).min(u16::MAX as u32) as u16,
            source_x: crop(b'x'),
            source_y: crop(b'y'),
            source_w: crop(b'w'),
            source_h: crop(b'h'),
            z,
            action,
            quiet: if id == 0 { 2 } else { quiet },
            move_cursor: n(b'C', 0) == 0,
            virtual_placement: is_virtual,
            medium,
            compressed,
            file_offset: u64::from(n(b'O', 0)),
            file_size: u64::from(n(b'S', 0)),
            parent,
            frame,
            bytes: Vec::new(),
        });
        if id != 0 && transfer.id != id {
            return (
                reply("EINVAL:chunk image id mismatch", id, placement, quiet),
                None,
            );
        }
        let bytes = match STANDARD
            .decode(body)
            .or_else(|_| STANDARD_NO_PAD.decode(body))
        {
            Ok(bytes) => bytes,
            Err(_) => {
                return (
                    reply(
                        "EINVAL:invalid base64",
                        transfer.id,
                        transfer.placement,
                        transfer.quiet,
                    ),
                    None,
                );
            }
        };
        if transfer.bytes.len() + bytes.len() > self.policy.max_bytes {
            return (
                reply(
                    "ENOSPC:payload limit",
                    transfer.id,
                    transfer.placement,
                    transfer.quiet,
                ),
                None,
            );
        }
        transfer.bytes.extend(bytes);
        if n(b'm', 0) == 1 {
            self.pending = Some(transfer);
            return (Vec::new(), None);
        }
        if transfer.medium != b'd' {
            // The policy may have been revoked while the chunks arrived:
            // recheck it before any file I/O or temp-file unlink.
            let file_allowed = matches!(transfer.medium, b'f' | b't')
                && cfg!(not(target_arch = "wasm32"))
                && self.policy.allow_file_transmission;
            if !file_allowed {
                return (
                    reply(
                        ENOTSUP_OPTION,
                        transfer.id,
                        transfer.placement,
                        transfer.quiet,
                    ),
                    None,
                );
            }
            let cap = self.policy.max_bytes.saturating_sub(self.bytes);
            match read_file_payload(
                &transfer.bytes,
                transfer.medium == b't',
                transfer.file_offset,
                transfer.file_size,
                cap,
            ) {
                Ok(bytes) => transfer.bytes = bytes,
                Err(message) => {
                    return (
                        reply(message, transfer.id, transfer.placement, transfer.quiet),
                        None,
                    );
                }
            }
        }
        if transfer.compressed {
            let cap = self.policy.max_bytes.saturating_sub(self.bytes);
            match inflate(&transfer.bytes, cap) {
                Ok(bytes) => transfer.bytes = bytes,
                Err(message) => {
                    return (
                        reply(message, transfer.id, transfer.placement, transfer.quiet),
                        None,
                    );
                }
            }
        }
        if transfer.action == b'f' {
            let message = self.add_frame(&transfer).err().unwrap_or("OK");
            return (
                reply(message, transfer.id, transfer.placement, transfer.quiet),
                None,
            );
        }
        let format = match transfer.format {
            24 => ImageFormat::Rgb,
            32 => ImageFormat::Rgba,
            100 => ImageFormat::Png,
            _ => {
                return (
                    reply(
                        "ENOTSUP:unsupported pixel format",
                        transfer.id,
                        transfer.placement,
                        transfer.quiet,
                    ),
                    None,
                );
            }
        };
        if format == ImageFormat::Png {
            if transfer.bytes.len() < 24 || &transfer.bytes[..8] != b"\x89PNG\r\n\x1a\n" {
                return (
                    reply(
                        "EINVAL:invalid PNG header",
                        transfer.id,
                        transfer.placement,
                        transfer.quiet,
                    ),
                    None,
                );
            }
            transfer.width = u32::from_be_bytes(std::array::from_fn(|i| transfer.bytes[16 + i]));
            transfer.height = u32::from_be_bytes(std::array::from_fn(|i| transfer.bytes[20 + i]));
        }
        let pixels = u64::from(transfer.width) * u64::from(transfer.height);
        if pixels == 0
            || pixels * 4 > self.policy.max_bytes as u64
            || transfer.width > 16384
            || transfer.height > 16384
            || (format != ImageFormat::Png
                && pixels * if format == ImageFormat::Rgb { 3 } else { 4 }
                    != transfer.bytes.len() as u64)
        {
            return (
                reply(
                    "EINVAL:invalid or oversized image dimensions",
                    transfer.id,
                    transfer.placement,
                    transfer.quiet,
                ),
                None,
            );
        }
        if transfer.action == b'q' {
            return (
                reply("OK", transfer.id, transfer.placement, transfer.quiet),
                None,
            );
        }
        if transfer.id == 0 {
            self.next = self.next.wrapping_add(1).max(1);
            transfer.id = self.next;
        }
        self.next = self.next.max(transfer.id);
        let previous = self
            .data
            .get(&transfer.id)
            .map(|data| data.bytes.len())
            .unwrap_or(0)
            + self
                .animations
                .get(&transfer.id)
                .map_or(0, |animation| animation.bytes);
        if self.bytes - previous + transfer.bytes.len() > self.policy.max_bytes
            || (self.data.len() >= 256 && previous == 0)
        {
            return (
                reply(
                    "ENOSPC:image store limit",
                    transfer.id,
                    transfer.placement,
                    transfer.quiet,
                ),
                None,
            );
        }
        if transfer.action == b'T'
            && !transfer.virtual_placement
            && let Some(link) = transfer.parent
        {
            // Validate the parent against the placements as they will be once
            // this image's old placements (and their orphans) are dropped, so a
            // rejected a=T leaves the old image data and placements intact.
            let mut after = if alt {
                self.alternate.clone()
            } else {
                self.normal.clone()
            };
            after.retain(|placed| placed.image.id != transfer.id);
            prune_orphans(&mut after);
            if let Err(message) = parent_origin(&after, &link, transfer.id, transfer.placement) {
                return (
                    reply(message, transfer.id, transfer.placement, transfer.quiet),
                    None,
                );
            }
        }
        self.bytes = self.bytes - previous + transfer.bytes.len();
        self.animations.remove(&transfer.id);
        let data = Arc::new(ImageData {
            format,
            width: transfer.width,
            height: transfer.height,
            bytes: transfer.bytes.into(),
        });
        self.data.insert(transfer.id, data.clone());
        for placements in [&mut self.normal, &mut self.alternate] {
            placements.retain(|placed| placed.image.id != transfer.id);
            prune_orphans(placements);
        }
        self.virtual_normal.retain(|v| v.id != transfer.id);
        self.virtual_alternate.retain(|v| v.id != transfer.id);
        let image = InlineImage {
            id: transfer.id,
            placement_id: transfer.placement,
            col,
            row,
            cols: transfer.cols,
            rows: transfer.rows,
            offset_x: transfer.offset_x,
            offset_y: transfer.offset_y,
            source_x: transfer.source_x,
            source_y: transfer.source_y,
            source_w: transfer.source_w,
            source_h: transfer.source_h,
            z: transfer.z,
            dest_w: 0,
            dest_h: 0,
            frag_col: 0,
            frag_row: 0,
            run_width: 0,
            data,
        };
        if transfer.action != b'T' {
            return (
                reply("OK", transfer.id, transfer.placement, transfer.quiet),
                None,
            );
        }
        if transfer.virtual_placement {
            let placed = self.place_virtual(
                VirtualPlacement {
                    id: transfer.id,
                    placement_id: transfer.placement,
                    cols: transfer.cols,
                    rows: transfer.rows,
                    source_x: transfer.source_x,
                    source_y: transfer.source_y,
                    source_w: transfer.source_w,
                    source_h: transfer.source_h,
                    z: transfer.z,
                },
                alt,
            );
            return if placed {
                (
                    reply("OK", transfer.id, transfer.placement, transfer.quiet),
                    None,
                )
            } else {
                (
                    reply(
                        "ENOSPC:placement limit",
                        transfer.id,
                        transfer.placement,
                        transfer.quiet,
                    ),
                    None,
                )
            };
        }
        match self.place(image, transfer.parent, alt) {
            Ok(image) => (
                reply("OK", transfer.id, transfer.placement, transfer.quiet),
                (transfer.move_cursor
                    && transfer.parent.is_none()
                    && image.source_rect().is_some())
                .then_some(image),
            ),
            Err(message) => (
                reply(message, transfer.id, transfer.placement, transfer.quiet),
                None,
            ),
        }
    }
}

fn split_once(bytes: &[u8], delimiter: u8) -> Option<(&[u8], &[u8])> {
    let i = bytes.iter().position(|byte| *byte == delimiter)?;
    Some((&bytes[..i], &bytes[i + 1..]))
}
