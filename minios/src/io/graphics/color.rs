//! Color types and palette

use embedded_graphics::pixelcolor::raw::RawU8;
use embedded_graphics::prelude::*;

pub trait PrimaryColor: PixelColor {
    /// RGB (0, 0, 0)
    const PRIMARY_BLACK: Self;
    /// RGB (0, 0, 1)
    const PRIMARY_BLUE: Self;
    /// RGB (0, 1, 0)
    const PRIMARY_GREEN: Self;
    /// RGB (0, 1, 1)
    const PRIMARY_CYAN: Self;
    /// RGB (1, 0, 0)
    const PRIMARY_RED: Self;
    /// RGB (1, 0, 1)
    const PRIMARY_MAGENTA: Self;
    /// RGB (1, 1, 0)
    const PRIMARY_YELLOW: Self;
    /// RGB (1, 1, 1)
    const PRIMARY_WHITE: Self;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IndexedColor(pub u8);

impl IndexedColor {
    pub const MIN: Self = Self(u8::MIN);
    pub const MAX: Self = Self(u8::MAX);

    pub const BLACK: Self = Self(0);
    pub const BLUE: Self = Self(1);
    pub const GREEN: Self = Self(2);
    pub const CYAN: Self = Self(3);
    pub const RED: Self = Self(4);
    pub const MAGENTA: Self = Self(5);
    pub const BROWN: Self = Self(6);
    pub const LIGHT_GRAY: Self = Self(7);
    pub const DARK_GRAY: Self = Self(8);
    pub const LIGHT_BLUE: Self = Self(9);
    pub const LIGHT_GREEN: Self = Self(10);
    pub const LIGHT_CYAN: Self = Self(11);
    pub const LIGHT_RED: Self = Self(12);
    pub const LIGHT_MAGENTA: Self = Self(13);
    pub const YELLOW: Self = Self(14);
    pub const WHITE: Self = Self(15);

    /// Standard 256 color palette (RGB in little endian)
    pub const COLOR_PALETTE: [u32; 256] = {
        let mut palette = [0u32; 256];
        let mut i = 0;
        let color16 = [
            0x000000, 0x000099, 0x009900, 0x009999, 0x990000, 0x990099, 0x999900, 0x999999,
            0x666666, 0x0000ff, 0x00ff00, 0x00ffff, 0xff0000, 0xff00ff, 0xffff00, 0xffffff,
        ];
        while i < 16 {
            palette[i] = color16[i];
            i += 1;
        }
        while i < 232 {
            let r = ((i as u32 - 16) / 36) % 6 * 51;
            let g = ((i as u32 - 16) / 6) % 6 * 51;
            let b = (i as u32 - 16) % 6 * 51;
            palette[i as usize] = (r << 16) | (g << 8) | b;
            i += 1;
        }
        palette
    };

    pub const COLOR_PALETTE16: [u16; 256] = {
        let mut palette = [0u16; 256];
        let mut i = 0;
        let color16 = [
            0x000000, 0x000099, 0x009900, 0x009999, 0x990000, 0x990099, 0x999900, 0x999999,
            0x666666, 0x0000ff, 0x00ff00, 0x00ffff, 0xff0000, 0xff00ff, 0xffff00, 0xffffff,
        ];
        while i < 16 {
            palette[i] = Self::rgb888_to_rgb565(color16[i]);
            i += 1;
        }
        while i < 232 {
            let r = ((i as u32 - 16) / 36) % 6 * 51;
            let g = ((i as u32 - 16) / 6) % 6 * 51;
            let b = (i as u32 - 16) % 6 * 51;
            palette[i] = Self::rgb888_to_rgb565((r << 16) | (g << 8) | b);
            i += 1;
        }
        palette
    };

    #[inline]
    const fn rgb888_to_rgb565(rgb: u32) -> u16 {
        let r = ((rgb >> 16) & 0xff) as u16;
        let g = ((rgb >> 8) & 0xff) as u16;
        let b = (rgb & 0xff) as u16;
        ((r >> 3) << 11) | ((g >> 2) << 5) | (b >> 3)
    }

    #[inline]
    pub const fn new(value: u8) -> Self {
        Self(value)
    }

    #[inline]
    pub const fn into_raw(self) -> u8 {
        self.0
    }

    #[inline]
    pub const fn from_rgb(rgb: u32) -> Self {
        let b = (((rgb & 0xff) + 25) / 51) as u8;
        let g = ((((rgb >> 8) & 0xff) + 25) / 51) as u8;
        let r = ((((rgb >> 16) & 0xff) + 25) / 51) as u8;
        Self(16 + r * 36 + g * 6 + b)
    }
}

impl PixelColor for IndexedColor {
    type Raw = RawU8;
}

impl PrimaryColor for IndexedColor {
    const PRIMARY_BLACK: Self = Self::from_rgb(0x00_00_00);
    const PRIMARY_BLUE: Self = Self::from_rgb(0x00_00_FF);
    const PRIMARY_GREEN: Self = Self::from_rgb(0x00_FF_00);
    const PRIMARY_CYAN: Self = Self::from_rgb(0x00_FF_FF);
    const PRIMARY_RED: Self = Self::from_rgb(0xFF_00_00);
    const PRIMARY_MAGENTA: Self = Self::from_rgb(0xFF_00_FF);
    const PRIMARY_YELLOW: Self = Self::from_rgb(0xFF_FF_00);
    const PRIMARY_WHITE: Self = Self::from_rgb(0xFF_FF_FF);
}

/// A wrapper for IndexedColor that expands it to 4 bytes (for use in 32-bit framebuffer)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexedColorX4(pub u32);

impl IndexedColorX4 {
    /// Convert an IndexedColor to IndexedColorX4 by replicating the index across all 4 bytes
    #[inline]
    pub const fn from_indexed_color(color: IndexedColor) -> Self {
        Self((color.0 as u32) * 0x01010101)
    }

    /// Convert back to IndexedColor by taking the least significant byte
    #[inline]
    pub const fn into_single(self) -> IndexedColor {
        IndexedColor((self.0 & 0xFF) as u8)
    }
}

impl From<IndexedColor> for IndexedColorX4 {
    #[inline]
    fn from(color: IndexedColor) -> Self {
        Self::from_indexed_color(color)
    }
}

impl From<IndexedColorX4> for IndexedColor {
    #[inline]
    fn from(color: IndexedColorX4) -> Self {
        color.into_single()
    }
}
