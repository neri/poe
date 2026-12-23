//! Framebuffer console implementation

use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;
use simple_font::SimpleFont;

use super::color::IndexedColor;
use super::display::FbDisplay8;
use super::{FramebufferScroll, FramebufferSync};
use crate::*;

/// Framebuffer Console Output Driver
pub struct FbCon {
    fb: FbDisplay8,
    font: SimpleFont<'static>,
    mode: SimpleTextOutputMode,
    font_width: usize,
    font_height: usize,
    fg_color: IndexedColor,
    bg_color: IndexedColor,
    framebuffer_scroll: Option<FramebufferScroll>,
    framebuffer_sync: Option<(FramebufferSync, usize, usize)>,
    /// Scanlines `start..end` written since the last framebuffer sync.
    dirty_lines: Option<(usize, usize)>,
}

impl FbCon {
    pub fn new(fb: FbDisplay8, font: SimpleFont<'static>) -> Self {
        let display_width = fb.bounding_box().size.width as usize;
        let display_height = fb.bounding_box().size.height as usize;
        let font_width = font.font_width() as usize;
        let font_height = font.font_height() as usize;

        let cols = (display_width / font_width).min(255) as u8;
        let rows = (display_height / font_height).min(255) as u8;

        Self {
            fb,
            font,
            mode: SimpleTextOutputMode::from_dims(cols, rows),
            font_width,
            font_height,
            fg_color: IndexedColor::BLACK,
            bg_color: IndexedColor::BLACK,
            framebuffer_scroll: None,
            framebuffer_sync: None,
            dirty_lines: None,
        }
    }

    pub fn set_framebuffer_scroll(&mut self, scroll: Option<FramebufferScroll>) {
        self.framebuffer_scroll = scroll;
    }

    pub fn set_framebuffer_sync(&mut self, sync: FramebufferSync, address: usize, stride: usize) {
        self.framebuffer_sync = Some((sync, address, stride));
    }

    fn mark_dirty(&mut self, y: usize, height: usize) {
        let display_height = self.fb.bounding_box().size.height as usize;
        let y = y.min(display_height);
        let end = (y + height).min(display_height);
        self.dirty_lines = Some(match self.dirty_lines {
            Some((start, old_end)) => (start.min(y), old_end.max(end)),
            None => (y, end),
        });
    }

    fn sync_framebuffer(&mut self) {
        if let Some((start, end)) = self.dirty_lines.take()
            && let Some((sync, address, stride)) = self.framebuffer_sync
        {
            sync(address + start * stride, (end - start) * stride);
        }
    }

    #[inline]
    pub fn current_fb(&mut self) -> &mut FbDisplay8 {
        &mut self.fb
    }

    fn draw_cursor(&mut self, col: u8, row: u8, state: bool) {
        let y = row as usize * self.font_height + self.font_height - 1;
        self.mark_dirty(y, 1);
        self.fb
            .fill_solid(
                &Rectangle::new(
                    Point::new((col as usize * self.font_width) as i32, y as i32),
                    Size::new(self.font_width as u32, 1),
                ),
                if state { self.fg_color } else { self.bg_color },
            )
            .unwrap();
    }

    fn adjust_coords(&mut self, col: u8, row: u8, wrap_around: bool) -> Option<(u8, u8)> {
        if row < self.mode.rows && (!wrap_around || col < self.mode.columns) {
            return None;
        }

        let mut col = col;
        let mut row = row;

        if wrap_around {
            while col >= self.mode.columns {
                col -= self.mode.columns;
                row += 1;
            }
        }

        while row >= self.mode.rows {
            if let Some(scroll) = self.framebuffer_scroll {
                let width = self.mode.columns as usize * self.font_width;
                let height = self.mode.rows as usize * self.font_height;
                scroll(width, height, self.font_height);

                let y = height - self.font_height;
                self.fb
                    .fill_solid(
                        &Rectangle::new(
                            Point::new(0, y as i32),
                            Size::new(width as u32, self.font_height as u32),
                        ),
                        self.bg_color,
                    )
                    .unwrap();
                self.mark_dirty(y, self.font_height);
            }
            row -= 1;
        }

        Some((col, row))
    }
}

impl core::fmt::Write for FbCon {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let old_cursor_visible = self.enable_cursor(false);
        let mut col = self.mode.cursor_column;
        let mut row = self.mode.cursor_row;

        for ch in s.chars() {
            match ch {
                '\n' => {
                    col = 0;
                    row += 1;
                    if let Some((new_col, new_row)) = self.adjust_coords(col, row, false) {
                        col = new_col;
                        row = new_row;
                    }
                }
                '\r' => {
                    col = 0;
                }
                '\x08' => {
                    if col > 0 {
                        col -= 1;
                    }
                }
                _ => {
                    if let Some((new_col, new_row)) = self.adjust_coords(col, row, true) {
                        col = new_col;
                        row = new_row;
                    }

                    self.mark_dirty(row as usize * self.font_height, self.font_height);
                    if ch == ' ' {
                        // for space char, just fill the background color
                        self.fb
                            .fill_solid(
                                &Rectangle::new(
                                    Point::new(
                                        (col as usize * self.font_width) as i32,
                                        (row as usize * self.font_height) as i32,
                                    ),
                                    Size::new(self.font_width as u32, self.font_height as u32),
                                ),
                                self.bg_color,
                            )
                            .unwrap();
                    } else if let Some(glyph) = self.font.glyph_for_char(ch) {
                        self.fb.draw_glyph(
                            Point::new(
                                (col as usize * self.font_width) as i32,
                                (row as usize * self.font_height) as i32,
                            ),
                            glyph,
                            self.fg_color,
                            self.bg_color,
                        );
                    }

                    col += 1;
                }
            }
        }

        if let Some((new_col, new_row)) = self.adjust_coords(col, row, false) {
            col = new_col;
            row = new_row;
        }
        self.mode.cursor_column = col;
        self.mode.cursor_row = row;
        if old_cursor_visible {
            self.enable_cursor(old_cursor_visible);
        }
        self.sync_framebuffer();
        Ok(())
    }
}

impl SimpleTextOutput for FbCon {
    fn reset(&mut self) {
        self.set_attribute(0);
        self.mode.set_cursor_visible(false);
        self.clear_screen();
    }

    fn set_attribute(&mut self, attribute: u8) {
        let attribute = if attribute == 0 {
            System::DEFAULT_STDOUT_ATTRIBUTE
        } else {
            attribute
        };
        self.mode.attribute = attribute;
        self.fg_color = IndexedColor(self.mode.attribute & 0x0F);
        self.bg_color = IndexedColor((self.mode.attribute & 0xF0) >> 4);
    }

    fn clear_screen(&mut self) {
        let old_cursor_visible = self.enable_cursor(false);
        self.mark_dirty(0, self.mode.rows as usize * self.font_height);

        self.fb
            .fill_solid(
                &Rectangle::new(
                    Point::zero(),
                    Size::new(
                        self.mode.columns as u32 * self.font_width as u32,
                        self.mode.rows as u32 * self.font_height as u32,
                    ),
                ),
                self.bg_color,
            )
            .unwrap();

        self.mode.cursor_column = 0;
        self.mode.cursor_row = 0;
        if old_cursor_visible {
            self.enable_cursor(old_cursor_visible);
        }
        self.sync_framebuffer();
    }

    fn set_cursor_position(&mut self, col: u32, row: u32) {
        let old_cursor_visible = self.enable_cursor(false);
        self.mode.cursor_column = (self.mode.columns as u32).min(col) as u8;
        self.mode.cursor_row = (self.mode.rows as u32).min(row) as u8;
        if old_cursor_visible {
            self.draw_cursor(
                self.mode.cursor_column,
                self.mode.cursor_row,
                old_cursor_visible,
            );
        }
        self.sync_framebuffer();
    }

    fn enable_cursor(&mut self, visible: bool) -> bool {
        let old_value = self.mode.is_cursor_visible();
        if visible != old_value {
            self.draw_cursor(self.mode.cursor_column, self.mode.cursor_row, visible);
        }
        self.mode.set_cursor_visible(visible);
        self.sync_framebuffer();
        old_value
    }

    fn current_mode(&mut self) -> SimpleTextOutputMode {
        self.mode.clone()
    }
}

#[cfg(test)]
mod tests {
    use core::fmt::Write;
    use core::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::io::graphics::{CurrentMode, ModeInfo, PixelFormat};

    #[test]
    fn scroll_is_opt_in_for_newline_and_wrap() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        let mut pixels = [0xffffu16; 14 * 18];
        let mode = CurrentMode {
            info: ModeInfo {
                width: 14,
                height: 18,
                bytes_per_scanline: 28,
                pixel_format: PixelFormat::RGB565,
            },
            fb: PhysicalAddress::from_usize(pixels.as_mut_ptr() as usize),
            fb_size: size_of_val(&pixels),
            ..CurrentMode::empty()
        };
        let display = unsafe { FbDisplay8::from_graphics(&mode) }.unwrap();
        let mut con = FbCon::new(display, crate::io::fonts::preferred_font_for(14, 18));
        con.mode.set_cursor_visible(false);
        con.write_str("\n\n").unwrap();
        assert_eq!(con.mode.cursor_row, 1);
        assert!(pixels.iter().all(|&p| p == 0xffff));

        con.set_framebuffer_scroll(Some(|w, h, lines| {
            assert_eq!((w, h, lines), (12, 16, 8));
            CALLS.fetch_add(1, Ordering::Relaxed);
        }));
        con.set_attribute(0x47);
        con.write_str("\n   ").unwrap();
        assert_eq!(CALLS.load(Ordering::Relaxed), 2);
        assert_eq!((con.mode.cursor_column, con.mode.cursor_row), (1, 1));
        for (i, &pixel) in pixels.iter().enumerate() {
            let cleared = (8..16).contains(&(i / 14)) && i % 14 < 12;
            assert_eq!(
                pixel,
                if cleared {
                    IndexedColor::COLOR_PALETTE16[4]
                } else {
                    0xffff
                }
            );
        }
    }
}
