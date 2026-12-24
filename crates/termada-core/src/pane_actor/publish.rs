//! Publishing the screen and its images, at most every 16 ms.

use super::*;

impl Actor {
    /// Image `image`'s pixels, while a placement shows it and they fit in
    /// [`IMAGE_BYTES`].
    pub(super) fn image(&self, image: u32) -> Option<ImageData> {
        let placed = self
            .term
            .kitty_image_placements_with_data_filter(|d| {
                d.image_id == image && d.data_len <= IMAGE_BYTES
            })
            .ok()?
            .into_iter()
            .find(|p| p.image_id == image && !p.data.is_empty())?;
        Some(ImageData {
            fingerprint: placed.data_fingerprint,
            format: match placed.format {
                ghostty_vt::KittyImageFormat::Rgb => ImageFormat::Rgb,
                ghostty_vt::KittyImageFormat::Rgba => ImageFormat::Rgba,
                ghostty_vt::KittyImageFormat::Png => ImageFormat::Png,
            },
            width: placed.image_width,
            height: placed.image_height,
            data: placed.data,
        })
    }

    /// The images on the screen, without their pixels.
    pub(super) fn images(&self) -> Vec<ImagePlacement> {
        if !self
            .term
            .kitty_graphics_may_have_placements()
            .unwrap_or(false)
        {
            return Vec::new();
        }
        self.term
            .kitty_image_placements_with_data_filter(|_| false)
            .unwrap_or_default()
            .into_iter()
            .map(|p| ImagePlacement {
                image: p.image_id,
                placement: p.placement_id,
                fingerprint: p.data_fingerprint,
                z: p.z,
                col: p.render.viewport_col,
                row: p.render.viewport_row,
                cols: p.render.grid_cols,
                rows: p.render.grid_rows,
                source: [
                    p.render.source_x,
                    p.render.source_y,
                    p.render.source_width,
                    p.render.source_height,
                ],
            })
            .collect()
    }

    pub(super) fn maybe_publish(&mut self) {
        if !self.dirty || self.last_publish.elapsed() < FRAME_INTERVAL {
            return;
        }
        if self.redraw.is_some_and(|r| Instant::now() < r.ends()) {
            return;
        }
        self.redraw = None;
        // Apps that draw in one synchronized batch are shown when it ends.
        if self
            .term
            .mode_get(MODE_SYNCHRONIZED_OUTPUT)
            .unwrap_or(false)
        {
            let since = *self.sync_since.get_or_insert_with(Instant::now);
            if since.elapsed() < SYNC_HOLD_LIMIT {
                return;
            }
        } else {
            self.sync_since = None;
        }
        match self.snapshot() {
            Ok(screen) => {
                self.screen = Arc::new(screen);
                self.screen_tx.send_replace(Arc::clone(&self.screen));
            }
            Err(e) => tracing::warn!(pane = %self.pane, error = %e, "screen read failed"),
        }
        self.dirty = false;
        self.full = false;
        self.last_publish = Instant::now();
    }

    /// Reads the changed rows out of the terminal into a new screen.
    pub(super) fn snapshot(&mut self) -> Result<PaneScreen, ghostty_vt::Error> {
        self.render.update(&self.term)?;
        let size = self.size;
        let full = self.full || self.screen.size != size;
        let prev = &self.screen;
        let height = usize::from(size.rows);
        let mut rows = if full {
            blank_rows(height)
        } else {
            prev.rows.clone()
        };
        let mut versions = if full {
            vec![0; height]
        } else {
            prev.row_versions.clone()
        };
        let mut wrapped = if full {
            vec![false; height]
        } else {
            prev.row_wrapped.clone()
        };
        rows.resize_with(height, || Arc::new(Row::new()));
        versions.resize(height, 0);
        wrapped.resize(height, false);
        {
            let mut iter = self.render.populate_row_iterator(&mut self.row_iter)?;
            let mut y = 0usize;
            loop {
                let at = if full {
                    if !iter.next() {
                        break;
                    }
                    let at = y;
                    y += 1;
                    at
                } else {
                    match iter.next_dirty() {
                        Some(at) => usize::from(at),
                        None => break,
                    }
                };
                let is_wrapped = iter.wrapped().unwrap_or(false);
                let row = read_row(&mut iter, &mut self.row_cells, size.cols)?;
                iter.clear_dirty()?;
                if let Some(slot) = wrapped.get_mut(at) {
                    *slot = is_wrapped;
                }
                if let Some(slot) = rows.get_mut(at)
                    && (full || **slot != row)
                {
                    self.version += 1;
                    *slot = Arc::new(row);
                    versions[at] = self.version;
                }
            }
        }
        self.render.set_dirty(Dirty::Clean)?;
        let cursor = self.render.cursor()?;
        let (x, y, visible) = match cursor.viewport {
            Some(v) => (v.x, v.y, cursor.visible),
            None => (0, 0, false),
        };
        Ok(PaneScreen {
            generation: prev.generation + u64::from(full),
            size,
            rows,
            row_versions: versions,
            row_wrapped: wrapped,
            cursor: CursorState {
                x,
                y,
                visible,
                shape: match cursor.visual_style {
                    CursorVisualStyle::Bar => CursorShape::Bar,
                    CursorVisualStyle::Underline => CursorShape::Underline,
                    CursorVisualStyle::Block | CursorVisualStyle::BlockHollow => CursorShape::Block,
                },
                blink: cursor.blinking,
            },
            title: self.osc.title().map(str::to_owned),
            mouse_tracking: self.term.mouse_tracking_enabled().unwrap_or(false),
            scroll_offset: self.scroll_offset(),
            exited: self.exit,
            history: self.term.scrollbar().map_or(0, |b| {
                u32::try_from(b.total.saturating_sub(b.len)).unwrap_or(u32::MAX)
            }),
            alt_screen: self.in_alt_screen(),
            reflow_alt: self.in_alt_screen() && self.chat_in_front(),
            images: self.images(),
        })
    }
}
