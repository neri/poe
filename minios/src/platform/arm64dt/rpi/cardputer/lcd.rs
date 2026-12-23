//! LCD of M5Stack CardputerZero: ST7789V3 on SPI0 (CS0, D/C on GPIO 25), 320x170
//!
//! The console draws into an RGB565 framebuffer in RAM. `framebuffer_sync` sends the
//! modified lines to the panel, high byte first. Polled, no DMA, no TE.
//!
//! The panel setup is M5Stack's (`cardputerzero,st7789v_lcd.bin`, run by their Linux driver
//! `panel-mipi-dbi-m.c`), and the window is offset by the back porches in the device tree.

mod scroll;

use core::ops::Range;
use core::ptr::null_mut;

use super::m5ioe1::{self, M5ioe1};
use super::serial_log;
use crate::io::graphics::*;
use crate::platform::arm64dt::delay_us;
use crate::platform::arm64dt::rpi::gpio::{Function, Gpio};
use crate::platform::arm64dt::rpi::spi::BcmSpi;
use crate::platform::arm64dt::spi::{SpiDevice, SpiTimeout};
use crate::*;

pub const COMPATIBLE: &str = "cardputerzero,st7789v_lcd";

/// The fastest SCLK used, even if the device tree allows more (60 MHz on CardputerZero)
const MAX_SCLK_HZ: u32 = 32_000_000;
/// Assumed when the firmware does not tell the highest core clock
const FALLBACK_CORE_HZ: u32 = 500_000_000;

const CMD_SWRESET: u8 = 0x01;
const CMD_CASET: u8 = 0x2a;
const CMD_RASET: u8 = 0x2b;
const CMD_RAMWR: u8 = 0x2c;

/// M5IOE1 IO12 (`PYG12_LCD_RST`, active low). The LCD node has no `reset-gpios`.
const LCD_RESET_IO: u8 = 11;

/// Commands of M5Stack's panel setup: command, number of parameters, parameters.
/// Command 0 with one parameter waits for that many milliseconds.
static INIT_SEQUENCE: &[u8] = &[
    0x11, 0x00, // SLPOUT
    0x00, 0x01, 0x78, // wait 120 ms
    0x3a, 0x01, 0x55, // COLMOD: RGB565
    0x36, 0x01, 0xa0, // MADCTL: landscape
    0xb2, 0x05, 0x05, 0x05, 0x00, 0x33, 0x33, // PORCTRL
    0xb7, 0x01, 0x75, // GCTRL
    0xc2, 0x02, 0x01, 0xff, // VDVVRHEN
    0xc3, 0x01, 0x13, // VRHS
    0xc4, 0x01, 0x20, // VDVS
    0xbb, 0x01, 0x22, // VCOMS
    0xc5, 0x01, 0x20, // VCMOFSET
    0xd0, 0x02, 0xa4, 0xa1, // PWCTRL1
    0xe0, 0x0e, 0xd0, 0x05, 0x0a, 0x09, 0x08, 0x05, 0x2e, 0x44, 0x45, 0x0f, 0x17, 0x16, 0x2b,
    0x33, // PVGAMCTRL
    0xe1, 0x0e, 0xd0, 0x05, 0x0a, 0x09, 0x08, 0x05, 0x2e, 0x43, 0x45, 0x0f, 0x16, 0x16, 0x2b,
    0x33, // NVGAMCTRL
    0x21, 0x00, // INVON
    0x29, 0x00, // DISPON
];

/// What the device tree gives for the LCD
#[derive(Debug, Clone, Copy)]
pub struct Config {
    /// CPU address of the SPI controller
    pub spi_base: usize,
    pub cs: u32,
    pub dc: Gpio,
    pub max_hz: u32,
    pub width: u16,
    pub height: u16,
    pub x_offset: u16,
    pub y_offset: u16,
    pub backlight: Option<Backlight>,
}

/// `pwms = <&m5ioe1 channel period flags>` and the default level of `pwm-backlight`
#[derive(Debug, Clone, Copy)]
pub struct Backlight {
    pub channel: u32,
    pub period_ns: u32,
    pub duty_ns: u32,
    pub inverted: bool,
}

impl Config {
    /// Reads the LCD node below the SPI controller `controller` at `spi_base`.
    pub fn from_node(
        dt: &fdt::DeviceTree,
        spi_base: usize,
        node: &fdt::Node,
        expander: Option<fdt::PHandle>,
    ) -> Option<Self> {
        let cs = node.get_prop_u32(fdt::PropName::REG)?;
        // `dc-gpios = <&gpio pin flags>`
        let dc = match node.get_prop(fdt::PropName::new("dc-gpios"))?.words() {
            [_, pin, _] => Gpio::from_number(pin.as_u32())?,
            _ => return None,
        };
        let max_hz = node
            .get_prop_u32(fdt::PropName::new("spi-max-frequency"))
            .unwrap_or(MAX_SCLK_HZ);
        let timing = node.find_child_exact(fdt::NodeName("panel-timing"))?;
        let timing_u16 = |name| {
            timing
                .get_prop_u32(fdt::PropName::new(name))
                .and_then(|v| u16::try_from(v).ok())
        };
        let width = timing_u16("hactive")?;
        let height = timing_u16("vactive")?;
        if cs > 1 || width == 0 || height == 0 {
            return None;
        }
        Some(Self {
            spi_base,
            cs,
            dc,
            max_hz,
            width,
            height,
            x_offset: timing_u16("hback-porch").unwrap_or(0),
            y_offset: timing_u16("vback-porch").unwrap_or(0),
            backlight: Self::backlight(dt, node, expander),
        })
    }

    fn backlight(
        dt: &fdt::DeviceTree,
        node: &fdt::Node,
        expander: Option<fdt::PHandle>,
    ) -> Option<Backlight> {
        let phandle = node.get_prop_u32(fdt::PropName::new("backlight"))?;
        let backlight = dt.find_by_phandle(fdt::PHandle(phandle))?;
        let (channel, period_ns, flags) =
            match backlight.get_prop(fdt::PropName::new("pwms"))?.words() {
                [pwm, channel, period, flags] if Some(fdt::PHandle(pwm.as_u32())) == expander => {
                    (channel.as_u32(), period.as_u32(), flags.as_u32())
                }
                _ => return None,
            };
        let levels = backlight
            .get_prop(fdt::PropName::new("brightness-levels"))?
            .words();
        let default = backlight.get_prop_u32(fdt::PropName::new("default-brightness-level"))?;
        let level = levels.get(default as usize)?.as_u32();
        let scale = levels.iter().map(|v| v.as_u32()).max()?;
        if period_ns == 0 || scale == 0 {
            return None;
        }
        // As Linux `pwm_bl`: the duty is the level scaled to the period
        let duty_ns = (level as u64 * period_ns as u64 / scale as u64) as u32;
        Some(Backlight {
            channel,
            period_ns,
            duty_ns,
            inverted: flags & 1 != 0,
        })
    }
}

pub struct Lcd {
    spi: BcmSpi,
    dc: Gpio,
    x_offset: u16,
    y_offset: u16,
    /// Native-endian RGB565 pixels shared with the console
    buffer: Vec<u16>,
    /// Horizontal damage per scanline accumulated until the next console sync.
    moved: Vec<Range<usize>>,
    logged_scroll: bool,
    mode: [ModeInfo; 1],
    current: CurrentMode,
    errors: u32,
}

/// Active LCD for the console callbacks.
static mut ACTIVE: *mut Lcd = null_mut();

impl Lcd {
    /// Sets up the pins, the SPI controller and the panel, shows a test pattern,
    /// turns on the backlight, and registers the LCD as the graphics output device.
    ///
    /// The M5IOE1 is used for the reset of the panel and the backlight.
    pub unsafe fn install(config: &Config, expander: &M5ioe1) -> Result<(), &'static str> {
        let backlight = config
            .backlight
            .ok_or("missing or invalid backlight configuration")?;
        let info = ModeInfo {
            width: config.width,
            height: config.height,
            bytes_per_scanline: config.width.checked_mul(2).ok_or("LCD scanline too wide")?,
            pixel_format: PixelFormat::RGB565,
        };
        let core_hz = super::super::mbox::max_clock_rate(super::super::mbox::ClockId::CORE);
        let max_hz = config.max_hz.min(MAX_SCLK_HZ);
        let divider = BcmSpi::divider_for(core_hz.unwrap_or(FALLBACK_CORE_HZ), max_hz);

        // The write-only SPI link cannot tell us if the panel is still in reset.
        match expander.level(LCD_RESET_IO) {
            Ok(true) => {}
            Ok(false) => {
                let released = expander.drive_output(LCD_RESET_IO, true).map_err(|err| {
                    println!("LCD: reset release error {:?}", err);
                    "failed to release reset"
                })?;
                if !released {
                    return Err("reset remains asserted");
                }
                delay_us(120_000);
            }
            Err(err) => {
                println!("LCD: reset read error {:?}", err);
                return Err("failed to read reset level");
            }
        }

        // SPI0: CE0 (GPIO 8) or CE1 (GPIO 7), MOSI (GPIO 10), SCLK (GPIO 11).
        // MISO is not used: the LCD is write only.
        let cs_pin = if config.cs == 0 {
            Gpio::SPI0_CE0_N
        } else {
            Gpio::SPI0_CE1_N
        };
        for pin in [cs_pin, Gpio::SPI0_MOSI, Gpio::SPI0_SCLK] {
            pin.function(Function::ALT0);
        }
        config.dc.drive_output(false);
        let spi = BcmSpi::new(config.spi_base, config.cs);
        unsafe { spi.setup(divider) };

        let width = config.width as usize;
        let height = config.height as usize;
        let mut lcd = Box::new(Self {
            spi,
            dc: config.dc,
            x_offset: config.x_offset,
            y_offset: config.y_offset,
            buffer: alloc::vec![0; width * height],
            moved: alloc::vec![0..0; height],
            logged_scroll: false,
            mode: [info],
            current: CurrentMode::empty(),
            errors: 0,
        });
        lcd.current = CurrentMode {
            current: ModeIndex(0),
            info,
            fb: PhysicalAddress::from_usize(lcd.buffer.as_mut_ptr() as usize),
            fb_size: core::mem::size_of_val(lcd.buffer.as_slice()),
        };

        unsafe { lcd.init_panel() }.map_err(|_| "panel setup timed out")?;
        unsafe { lcd.flush_lines(0, height) }.map_err(|_| "first frame timed out")?;

        let freq = (1_000_000_000 / backlight.period_ns.max(1)).max(1);
        let duty = (backlight.duty_ns as u64 * m5ioe1::PWM_MAX_DUTY as u64
            / backlight.period_ns.max(1) as u64) as u32;
        if let Err(err) = expander.set_pwm(backlight.channel, freq, duty, backlight.inverted) {
            println!("LCD: backlight error {:?}", err);
            return Err("failed to set backlight");
        }

        println!(
            "LCD: {}x{} {:?}, {} bytes/line, SCLK {} kHz",
            config.width,
            config.height,
            info.pixel_format,
            info.bytes_per_scanline,
            core_hz.unwrap_or(FALLBACK_CORE_HZ) / divider.max(1) / 1000
        );
        unsafe { (&raw mut ACTIVE).write(&mut *lcd) };
        System::conctl().set_graphics(lcd);
        Ok(())
    }

    unsafe fn command(&self, cmd: u8, params: &[u8]) -> Result<(), SpiTimeout> {
        unsafe {
            self.dc.set_output(false);
            self.spi.select();
            let mut result = self.spi.write(&[cmd]);
            if result.is_ok() && !params.is_empty() {
                // `write` returns after the last bit: D/C can change now
                self.dc.set_output(true);
                result = self.spi.write(params);
            }
            self.spi.deselect();
            result
        }
    }

    unsafe fn init_panel(&self) -> Result<(), SpiTimeout> {
        unsafe {
            // As `mipi_dbi_poweron_reset` without a reset line, but with the longer wait
            // that the panel needs before SLPOUT
            self.command(CMD_SWRESET, &[])?;
            delay_us(120_000);

            let mut rest = INIT_SEQUENCE;
            while let [cmd, len, tail @ ..] = rest {
                let len = *len as usize;
                let params = tail.get(..len).unwrap_or(tail);
                if *cmd == 0 && len == 1 {
                    delay_us(params[0] as u64 * 1000);
                } else {
                    self.command(*cmd, params)?;
                }
                rest = tail.get(len..).unwrap_or(&[]);
            }
        }
        Ok(())
    }

    /// Sends the lines `start..end` of the buffer to the panel.
    unsafe fn flush_lines(&mut self, start: usize, end: usize) -> Result<(), SpiTimeout> {
        let width = self.current.info.width as usize;
        let height = self.current.info.height as usize;
        let end = end.min(height);
        if start >= end {
            return Ok(());
        }
        unsafe { self.flush_window(0..width, start..end) }
    }

    /// A full-width band or part of a single scanline (contiguous in RAM).
    unsafe fn flush_window(&self, x: Range<usize>, y: Range<usize>) -> Result<(), SpiTimeout> {
        let width = self.current.info.width as usize;
        debug_assert!(y.len() == 1 || x == (0..width));
        let pixels = &self.buffer[y.start * width + x.start..(y.end - 1) * width + x.end];
        let x0 = self.x_offset + x.start as u16;
        let x1 = self.x_offset + x.end as u16 - 1;
        let y0 = self.y_offset + y.start as u16;
        let y1 = self.y_offset + y.end as u16 - 1;
        unsafe {
            self.command(CMD_CASET, &window(x0, x1))?;
            self.command(CMD_RASET, &window(y0, y1))?;

            self.dc.set_output(false);
            self.spi.select();
            let mut result = self.spi.write(&[CMD_RAMWR]);
            self.dc.set_output(true);
            if result.is_ok() {
                result = self.spi.write_u16_be(pixels);
            }
            self.spi.deselect();
            result
        }
    }
}

#[inline]
const fn window(start: u16, end: u16) -> [u8; 4] {
    [(start >> 8) as u8, start as u8, (end >> 8) as u8, end as u8]
}

fn framebuffer_scroll(width: usize, height: usize, lines: usize) {
    let Some(lcd) = (unsafe { (&raw mut ACTIVE).read().as_mut() }) else {
        return;
    };
    let stride = lcd.current.info.width as usize;
    if width > stride || height > lcd.moved.len() || lines == 0 || lines > height {
        return;
    }
    if !lcd.logged_scroll {
        serial_log(format_args!(
            "LCD: scroll {}x{} up {} pixels",
            width, height, lines
        ));
        lcd.logged_scroll = true;
    }
    scroll::scroll_rows(
        &mut lcd.buffer,
        &mut lcd.moved,
        stride,
        width,
        height,
        lines,
    );
}

/// Sends the lines of the buffer written in `address..address + length` to the panel.
///
/// Called by the console: nothing here may print to the console.
fn framebuffer_sync(address: usize, length: usize) {
    let Some(lcd) = (unsafe { (&raw mut ACTIVE).read().as_mut() }) else {
        return;
    };
    let base = lcd.buffer.as_ptr() as usize;
    let stride = lcd.current.info.bytes_per_scanline.max(1) as usize;
    let start = address.saturating_sub(base) / stride;
    let end = (address + length).saturating_sub(base).div_ceil(stride);
    // The normal dirty band already includes any moved pixels within it.
    let result = (|| {
        for y in 0..lcd.moved.len() {
            let span = lcd.moved[y].clone();
            if !span.is_empty() && !(start..end).contains(&y) {
                unsafe { lcd.flush_window(span, y..y + 1)? };
                lcd.moved[y] = 0..0;
            }
        }
        unsafe { lcd.flush_lines(start, end) }
    })();
    if result.is_ok() {
        lcd.moved.fill(0..0);
    } else {
        // Retry the dirty band too if a preceding window timed out.
        let height = lcd.moved.len();
        lcd.moved[start.min(height)..end.min(height)].fill(0..lcd.current.info.width as usize);
        lcd.errors = lcd.errors.saturating_add(1);
        // Not more than a few times, in case the SPI is stuck
        if lcd.errors <= 3 {
            serial_log(format_args!(
                "LCD: sync with dirty lines {}..{} timed out ({} errors)",
                start, end, lcd.errors
            ));
        }
    }
}

impl GraphicsOutputDevice for Lcd {
    fn modes(&self) -> &[ModeInfo] {
        &self.mode
    }

    fn current_mode(&self) -> &CurrentMode {
        &self.current
    }

    fn preferred_graphics_mode(&self) -> Option<PreferredGraphicsMode> {
        Some(self.mode[0].into())
    }

    fn set_mode(&mut self, mode: ModeIndex) -> Result<(), ()> {
        if mode != ModeIndex(0) {
            return Err(());
        }
        // The console clears the screen and sends it
        Ok(())
    }

    fn detach(&mut self) {
        self.buffer.fill(0);
        self.moved.fill(0..0);
        let height = self.current.info.height as usize;
        if unsafe { self.flush_lines(0, height) }.is_err() {
            self.errors = self.errors.saturating_add(1);
        }
    }

    fn framebuffer_scroll(&self) -> Option<FramebufferScroll> {
        Some(framebuffer_scroll)
    }

    fn framebuffer_sync(&self) -> Option<FramebufferSync> {
        Some(framebuffer_sync)
    }
}
