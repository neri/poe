//! Graphics related I/O

pub mod color;
pub mod display;
pub mod fbcon;

use crate::PhysicalAddress;

/// Move the top-left width x height rectangle up by lines (all in pixels).
/// The console clears the exposed rows. Preserve pending CPU writes and
/// publish moved pixels immediately or on the next framebuffer_sync.
/// Like framebuffer_sync, this must not reenter the console.
pub type FramebufferScroll = fn(width: usize, height: usize, lines: usize);

/// Synchronize a physical framebuffer range given its address and length in bytes.
pub type FramebufferSync = fn(address: usize, length: usize);

/// Graphics output device trait
pub trait GraphicsOutputDevice {
    /// Returns the list of supported video modes.
    fn modes(&self) -> &[ModeInfo];

    /// Gets the current video mode information.
    fn current_mode(&self) -> &CurrentMode;

    /// Gets the preferred graphics mode, if available.
    fn preferred_graphics_mode(&self) -> Option<PreferredGraphicsMode> {
        None
    }

    /// Sets the video mode to the specified mode index.
    ///
    /// Returns `Ok` if the mode was successfully set, or `Err` if failed.
    fn set_mode(&mut self, mode: ModeIndex) -> Result<(), ()>;

    /// Detaches the graphics output device.
    /// This function is used to switch to the text mode.
    fn detach(&mut self);

    /// Opt in only for modes with efficient scrolling.
    fn framebuffer_scroll(&self) -> Option<FramebufferScroll> {
        None
    }

    /// Make CPU writes in this physical framebuffer range visible on the scanout.
    /// A device may also submit display update commands here. The callback must
    /// not reenter the graphics console or poll system services.
    fn framebuffer_sync(&self) -> Option<FramebufferSync> {
        None
    }
}

/// Video mode index type.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ModeIndex(pub usize);

/// Current video mode information.
#[derive(Debug)]
pub struct CurrentMode {
    /// Index of the current video mode.
    pub current: ModeIndex,
    /// Information about the current video mode.
    pub info: ModeInfo,
    /// Framebuffer physical address.
    pub fb: PhysicalAddress,
    /// Size of the framebuffer in bytes.
    pub fb_size: usize,
}

/// Video mode information.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeInfo {
    /// Width of the display in pixels.
    pub width: u16,
    /// Height of the display in pixels.
    pub height: u16,
    /// Number of bytes per scanline.
    pub bytes_per_scanline: u16,
    /// Pixel format.
    pub pixel_format: PixelFormat,
}

impl CurrentMode {
    #[inline]
    pub const fn empty() -> Self {
        Self {
            current: ModeIndex(0),
            info: ModeInfo {
                width: 0,
                height: 0,
                bytes_per_scanline: 0,
                pixel_format: PixelFormat::Indexed8,
            },
            fb: PhysicalAddress::new(0),
            fb_size: 0,
        }
    }
}

impl ModeInfo {
    /// Checks if the mode is compatible with UEFI GOP.
    #[inline]
    pub const fn is_uefi_gop_compatible(&self) -> bool {
        self.pixel_format.is_uefi_gop_compatible() && self.pixels_per_scanline().is_some()
    }

    /// Checks if the mode is compatible with HRB boot protocol.
    #[inline]
    pub const fn is_hrb_compatible(&self) -> bool {
        match self.pixels_per_scanline() {
            Some(stride) => self.width == stride,
            None => false,
        }
    }

    /// Returns the number of pixels per scanline, if applicable.
    pub const fn pixels_per_scanline(&self) -> Option<u16> {
        match self.pixel_format {
            PixelFormat::Indexed8 => Some(self.bytes_per_scanline),

            PixelFormat::RGB565 if self.bytes_per_scanline & 1 == 0 => {
                Some(self.bytes_per_scanline / 2)
            }

            PixelFormat::BGRX8888 | PixelFormat::RGBX8888 => {
                if (self.bytes_per_scanline & 3) == 0 {
                    Some(self.bytes_per_scanline / 4)
                } else {
                    None
                }
            }

            #[allow(unreachable_patterns)]
            _ => None,
        }
    }
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PixelFormat {
    /// 8bit Indexed Color
    Indexed8 = 1,
    /// 16bit Color, RGB565 in little endian.
    RGB565 = 2,
    /// 32bit Color, ARGB or xRGB in little endian.
    /// It is commonly used in UEFI GOP and VESA VBE.
    BGRX8888 = 3,
    /// 32bit Color, RGBA or RGBx in big endian.
    /// It is commonly used in HTML canvas and general image processing.
    RGBX8888 = 4,
}

impl PixelFormat {
    /// Returns whether the pixel format is indexed color.
    #[inline]
    pub const fn is_indexed_color(&self) -> bool {
        match self {
            PixelFormat::Indexed8 => true,
            _ => false,
        }
    }

    /// Returns bits per pixel for the pixel format.
    #[inline]
    pub const fn bits_per_pixel(&self) -> usize {
        match self {
            PixelFormat::Indexed8 => 8,
            PixelFormat::RGB565 => 16,
            PixelFormat::BGRX8888 | PixelFormat::RGBX8888 => 32,
        }
    }

    /// Returns typical bytes per pixel for the pixel format.
    #[inline]
    pub const fn bytes_per_pixel(&self) -> usize {
        match self {
            PixelFormat::Indexed8 => 1,
            PixelFormat::RGB565 => 2,
            PixelFormat::BGRX8888 | PixelFormat::RGBX8888 => 4,
        }
    }

    /// Checks if the pixel format is useful with UEFI GOP.
    #[inline]
    pub const fn is_uefi_gop_compatible(&self) -> bool {
        matches!(self, PixelFormat::BGRX8888)
    }
}

/// Preferred graphics mode
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreferredGraphicsMode {
    pub width: u16,
    pub height: u16,
    pub pixel_format: PixelFormat,
}

impl PreferredGraphicsMode {
    #[inline]
    pub const fn new(width: u16, height: u16, pixel_format: PixelFormat) -> Self {
        Self {
            width,
            height,
            pixel_format,
        }
    }
}

impl From<ModeInfo> for PreferredGraphicsMode {
    #[inline]
    fn from(info: ModeInfo) -> Self {
        Self {
            width: info.width,
            height: info.height,
            pixel_format: info.pixel_format,
        }
    }
}
