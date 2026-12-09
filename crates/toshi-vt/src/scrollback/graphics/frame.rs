use super::*;

impl GraphicsStore {
    /// RGBA canvas of frame `index` (0 = root).
    fn frame_canvas(&self, id: u32, index: usize) -> Result<Vec<u8>, &'static str> {
        let data = if index == 0 {
            self.data.get(&id)
        } else {
            self.animations
                .get(&id)
                .and_then(|animation| animation.frames.get(index - 1))
                .map(|frame| &frame.data)
        }
        .ok_or("ENOENT:frame not found")?;
        to_rgba(data).ok_or("ENOTSUP:animation requires raw RGB/RGBA frames")
    }

    fn store_frame_canvas(
        &mut self,
        id: u32,
        index: usize,
        canvas: Vec<u8>,
    ) -> Result<(), &'static str> {
        let root = self
            .data
            .get(&id)
            .cloned()
            .ok_or("ENOENT:image not found")?;
        let data = Arc::new(ImageData {
            format: ImageFormat::Rgba,
            width: root.width,
            height: root.height,
            bytes: canvas.into(),
        });
        if index == 0 {
            let total = self.bytes.saturating_sub(root.bytes.len()) + data.bytes.len();
            if total > self.policy.max_bytes {
                return Err("ENOSPC:image store limit");
            }
            self.bytes = total;
            self.data.insert(id, data);
        } else {
            let frame = self
                .animations
                .get_mut(&id)
                .and_then(|animation| animation.frames.get_mut(index - 1))
                .ok_or("ENOENT:frame not found")?;
            frame.data = data;
        }
        if self.animations.get(&id).map_or(0, |a| a.current) == index {
            self.refresh_placements(id);
        }
        Ok(())
    }

    /// `a=f`: append a new frame or edit an existing one.
    pub(super) fn add_frame(&mut self, transfer: &Transmission) -> Result<(), &'static str> {
        let id = transfer.id;
        let root = self
            .data
            .get(&id)
            .cloned()
            .ok_or("ENOENT:image not found")?;
        let frame = transfer.frame;
        let count = self.animations.get(&id).map_or(1, Animation::count);
        let edit = usize::try_from(frame.edit).unwrap_or(usize::MAX);
        let new_frame = edit == 0 || edit > count;
        if new_frame && count >= self.policy.max_animation_frames {
            return Err("ENOSPC:animation frame limit");
        }
        let bpp: usize = match transfer.format {
            24 => 3,
            32 => 4,
            _ => return Err("ENOTSUP:unsupported frame pixel format"),
        };
        let width = if transfer.width != 0 {
            transfer.width
        } else {
            frame.w
        };
        let height = if transfer.height != 0 {
            transfer.height
        } else {
            frame.h
        };
        // Bounds against the root first, so the byte count below multiplies
        // only dimensions already capped by the root image.
        let fits = width != 0
            && height != 0
            && u64::from(frame.x) + u64::from(width) <= u64::from(root.width)
            && u64::from(frame.y) + u64::from(height) <= u64::from(root.height)
            && usize::try_from(width)
                .ok()
                .zip(usize::try_from(height).ok())
                .and_then(|(w, h)| w.checked_mul(h)?.checked_mul(bpp))
                == Some(transfer.bytes.len());
        if !fits {
            return Err("EINVAL:invalid frame rectangle");
        }
        let canvas_len = root.width as usize * root.height as usize * 4;
        if new_frame && self.bytes.saturating_add(canvas_len) > self.policy.max_bytes {
            return Err("ENOSPC:image store limit");
        }
        let mut canvas = if frame.base != 0 {
            self.frame_canvas(id, frame_index(frame.base, count)?)?
        } else if !new_frame {
            self.frame_canvas(id, edit - 1)?
        } else {
            frame
                .bg
                .to_be_bytes()
                .repeat(root.width as usize * root.height as usize)
        };
        blit(
            Surface {
                pixels: &transfer.bytes,
                width,
                bpp,
            },
            (0, 0),
            &mut canvas,
            root.width,
            (frame.x, frame.y),
            (width, height),
            frame.composition == 1,
        );
        if !new_frame {
            if let Some(gap) = frame.gap {
                self.animations
                    .entry(id)
                    .or_default()
                    .set_gap(edit - 1, gap);
            }
            return self.store_frame_canvas(id, edit - 1, canvas);
        }
        let animation = self.animations.entry(id).or_default();
        animation.frames.push(AnimationFrame {
            data: Arc::new(ImageData {
                format: ImageFormat::Rgba,
                width: root.width,
                height: root.height,
                bytes: canvas.into(),
            }),
            gap_ms: frame.gap.unwrap_or(DEFAULT_FRAME_GAP_MS),
            x: frame.x,
            y: frame.y,
            width,
            height,
            bg: frame.bg,
            composition_mode: frame.composition,
        });
        animation.bytes += canvas_len;
        self.bytes += canvas_len;
        Ok(())
    }

    /// `a=a`: animation state, loop count, current frame and frame gaps.
    pub(super) fn control_animation(
        &mut self,
        id: u32,
        control: AnimationControl,
    ) -> Result<(), &'static str> {
        if !self.data.contains_key(&id) {
            return Err("ENOENT:image not found");
        }
        let state = match control.state {
            0 => None,
            1 => Some(AnimationState::Stopped),
            2 => Some(AnimationState::Loading),
            3 => Some(AnimationState::Running),
            _ => return Err("EINVAL:invalid animation state"),
        };
        let animation = self.animations.entry(id).or_default();
        let count = animation.count();
        let gap_frame = if control.frame != 0 {
            Some(frame_index(control.frame, count)?)
        } else {
            None
        };
        let current = if control.current != 0 {
            Some(frame_index(control.current, count)?)
        } else {
            None
        };
        if let (Some(index), Some(gap)) = (gap_frame, control.gap) {
            animation.set_gap(index, u32::try_from(gap.max(0)).unwrap_or(0));
        }
        if control.loops != 0 {
            animation.max_loops = control.loops - 1;
            animation.loops_done = 0;
        }
        if let Some(state) = state {
            if state != AnimationState::Stopped && animation.state == AnimationState::Stopped {
                animation.loops_done = 0;
                animation.elapsed_ms = 0;
            }
            animation.state = state;
        }
        let mut changed = false;
        if let Some(index) = current {
            changed = animation.current != index;
            animation.current = index;
            animation.elapsed_ms = 0;
        }
        if changed {
            self.refresh_placements(id);
        }
        Ok(())
    }

    /// `a=c`: compose a rectangle of one frame onto another, bounds-checked.
    pub(super) fn compose(&mut self, id: u32, compose: Compose) -> Result<(), &'static str> {
        let root = self
            .data
            .get(&id)
            .cloned()
            .ok_or("ENOENT:image not found")?;
        let count = self.animations.get(&id).map_or(1, Animation::count);
        let source = frame_index(compose.source, count)?;
        let dest = frame_index(compose.dest, count)?;
        let (fw, fh) = (root.width, root.height);
        let w = if compose.w == 0 {
            fw.saturating_sub(compose.src_x.max(compose.x))
        } else {
            compose.w
        };
        let h = if compose.h == 0 {
            fh.saturating_sub(compose.src_y.max(compose.y))
        } else {
            compose.h
        };
        let inside = |x: u32, y: u32| {
            u64::from(x) + u64::from(w) <= u64::from(fw)
                && u64::from(y) + u64::from(h) <= u64::from(fh)
        };
        if w == 0
            || h == 0
            || !inside(compose.src_x, compose.src_y)
            || !inside(compose.x, compose.y)
        {
            return Err("EINVAL:compose rectangle out of bounds");
        }
        let overlaps =
            |a: u32, b: u32, len: u32| a < b.saturating_add(len) && b < a.saturating_add(len);
        if source == dest
            && overlaps(compose.src_x, compose.x, w)
            && overlaps(compose.src_y, compose.y, h)
        {
            return Err("EINVAL:compose rectangles overlap");
        }
        let src = self.frame_canvas(id, source)?;
        let mut dst = self.frame_canvas(id, dest)?;
        blit(
            Surface {
                pixels: &src,
                width: fw,
                bpp: 4,
            },
            (compose.src_x, compose.src_y),
            &mut dst,
            fw,
            (compose.x, compose.y),
            (w, h),
            compose.overwrite,
        );
        self.store_frame_canvas(id, dest, dst)
    }

    /// Advance running animations by `elapsed_ms`; `true` when a placed
    /// image now shows a different frame.
    #[allow(dead_code, reason = "wired through Scrollback by the Stage 3 fan-in")]
    pub(crate) fn advance_animations(&mut self, elapsed_ms: u32) -> bool {
        let mut changed = Vec::new();
        for (&id, animation) in &mut self.animations {
            if animation.state == AnimationState::Stopped || animation.frames.is_empty() {
                continue;
            }
            let before = animation.current;
            animation.elapsed_ms = animation.elapsed_ms.saturating_add(elapsed_ms);
            animation.step();
            if animation.current != before {
                changed.push(id);
            }
        }
        let mut visible = false;
        for id in changed {
            visible |= self.refresh_placements(id);
        }
        visible
    }
}

fn frame_index(frame: u32, count: usize) -> Result<usize, &'static str> {
    usize::try_from(frame)
        .ok()
        .filter(|frame| (1..=count).contains(frame))
        .map(|frame| frame - 1)
        .ok_or("ENOENT:frame not found")
}

pub(super) fn clamp_col(col: i64) -> u16 {
    col.clamp(0, i64::from(u16::MAX)) as u16
}

pub(super) fn clamp_row(row: i64) -> i32 {
    row.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

fn to_rgba(data: &ImageData) -> Option<Vec<u8>> {
    match data.format {
        ImageFormat::Rgba => Some(data.bytes.to_vec()),
        ImageFormat::Rgb => Some(
            data.bytes
                .as_chunks::<3>()
                .0
                .iter()
                .flat_map(|&[r, g, b]| [r, g, b, 255])
                .collect(),
        ),
        _ => None,
    }
}

struct Surface<'a> {
    pixels: &'a [u8],
    width: u32,
    bpp: usize,
}

/// Copy or alpha-blend (`overwrite == false`) a `size` rectangle of `src`
/// at `from` onto the RGBA `dst` at `to`; out-of-range pixels are skipped.
fn blit(
    src: Surface<'_>,
    from: (u32, u32),
    dst: &mut [u8],
    dst_width: u32,
    to: (u32, u32),
    size: (u32, u32),
    overwrite: bool,
) {
    let (sw, dw) = (src.width as usize, dst_width as usize);
    for row in 0..size.1 as usize {
        for col in 0..size.0 as usize {
            let s = ((from.1 as usize + row) * sw + from.0 as usize + col) * src.bpp;
            let d = ((to.1 as usize + row) * dw + to.0 as usize + col) * 4;
            let (Some(sp), Some(dp)) = (src.pixels.get(s..s + src.bpp), dst.get_mut(d..d + 4))
            else {
                continue;
            };
            let a = if src.bpp == 4 { sp[3] } else { 255 };
            if overwrite || a == 255 {
                dp[..3].copy_from_slice(&sp[..3]);
                dp[3] = a;
            } else if a != 0 {
                let (sa, da) = (u32::from(a), u32::from(dp[3]));
                let out_a = sa * 255 + da * (255 - sa);
                for channel in 0..3 {
                    let value = (u32::from(sp[channel]) * sa * 255
                        + u32::from(dp[channel]) * da * (255 - sa))
                        / out_a;
                    dp[channel] = value.min(255) as u8;
                }
                dp[3] = (out_a / 255).min(255) as u8;
            }
        }
    }
}
