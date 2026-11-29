//! `termada shot`: what the window shows, as text.

use ratatui::backend::TestBackend;
use unicode_width::UnicodeWidthStr;

use super::*;

impl App {
    /// Draws the view again off screen and writes it to `id`'s shot file.
    pub(super) fn write_shot(&self, id: &str) {
        let Some(file) = termada_config::shot_path(id) else {
            return;
        };
        if file.exists() {
            return;
        }
        let backend = TestBackend::new(self.area.width, self.area.height);
        let Ok(mut off_screen) = Terminal::new(backend);
        let Ok(_) = off_screen.draw(|f| {
            crate::draw::frame(f, &self.view);
        });
        let buffer = off_screen.backend().buffer();
        let mut text = String::new();
        for y in 0..buffer.area.height {
            let mut row = String::new();
            let mut x = 0;
            while x < buffer.area.width {
                let symbol = buffer[(x, y)].symbol();
                row.push_str(symbol);
                x += u16::try_from(symbol.width().max(1)).unwrap_or(1);
            }
            text.push_str(row.trim_end());
            text.push('\n');
        }
        let _ = file
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| termada_support::fs::write_private(&file, text.as_bytes()));
    }
}
