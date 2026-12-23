//! M5Stack CardputerZero: the built-in LCD and keyboard
//!
//! CardputerZero is a Raspberry Pi CM0 on M5Stack's carrier board. Its devices hang off
//! I2C1 (BSC1 on GPIO 2/3): the M5IOE1 (an I/O expander MCU at 0x4F, for the Grove 5V rail,
//! the reset of the LCD, the backlight and the keyboard LEDs) and the TCA8418 keyboard (0x34).
//! The LCD (ST7789V3, 320x170) is on SPI0.
//!
//! Leave the Grove switch (GPIO 4) and 5V supply (M5IOE1 IO4) as the bootloader left them.
//!
//! ## LCD and keyboard ([`init_devices`], with the heap, before USB)
//!
//! Each is set up only if the device tree has it (`cardputerzero,st7789v_lcd` below an
//! enabled `brcm,bcm2835-spi`, `m5stack,tca8418c` below the enabled I2C controller of the
//! M5IOE1), and a failure of one does not stop the other. The LCD is used instead of HDMI.
//!
//! ## Identification
//!
//! GPIO 2/3 of an ordinary Raspberry Pi are header pins with arbitrary user hardware on them,
//! so nothing is done unless two independent checks pass:
//!
//! 1. the firmware reports the board type as CM0 (the revision code from the mailbox)
//! 2. the M5IOE1 answers at 0x4F with its REV register reading 0x5A
//!    (the same check as M5Stack's Linux driver `m5ioe1.c`)
//!
//! On anything other than CM0, no GPIO and no I2C is touched. On CM0 without the M5IOE1,
//! GPIO 2/3 are put back as they were.
//!
//! Confirmed on the real CardputerZero (2026-12-12).

use core::fmt;

use super::gpio::{Function, Gpio};
use super::i2c::{self, Bsc, RegisterRead};
use super::spi::BcmSpi;
use super::{mbox, mmio_base};
use crate::platform::arm64dt::{dt, pl011};
use crate::*;

pub mod keyboard;
pub mod keymap;
pub mod lcd;
pub mod m5ioe1;

use m5ioe1::M5ioe1;

/// Board type field of a new-style revision code (bits 4..11)
const REV_TYPE_CM0: u32 = 0x1b;
const REV_NEW_STYLE: u32 = 1 << 23;

#[inline]
fn is_cm0(revision: Option<u32>) -> bool {
    revision.is_some_and(|rev| rev & REV_NEW_STYLE != 0 && (rev >> 4) & 0xff == REV_TYPE_CM0)
}

/// Looks for the M5IOE1 on BSC1 with GPIO 2/3 as I2C1. Returns the transfer format it answered to.
///
/// If it does not answer, GPIO 2/3 are put back and the bus is disabled.
/// Otherwise GPIO 2/3 stay I2C1 and the bus is left enabled.
fn find_expander(base: usize) -> Option<RegisterRead> {
    let saved = (Gpio::SDA1.current_function(), Gpio::SCL1.current_function());
    Gpio::SDA1.function(Function::ALT0);
    Gpio::SCL1.function(Function::ALT0);
    let bus = Bsc::new(base);
    bus.enable(i2c::DIV_100K_SAFE);

    // The read-only ID check before changing anything
    let mode = [RegisterRead::StopStart, RegisterRead::RepeatedStart]
        .into_iter()
        .find(|&mode| M5ioe1::new(Bsc::new(base), mode).read(m5ioe1::REV) == Ok(m5ioe1::REV_ID));
    if mode.is_none() {
        bus.disable();
        Gpio::SDA1.function(saved.0);
        Gpio::SCL1.function(saved.1);
    }
    mode
}

/// What [`init_devices`] set up
#[derive(Debug, Clone, Copy, Default)]
pub struct Devices {
    /// This is CardputerZero (the HDMI framebuffer is not used even if the LCD fails,
    /// so that the console stays on UART)
    pub board: bool,
    /// The LCD is the graphics output device
    pub lcd: bool,
    /// The keyboard is (part of) stdin
    pub keyboard: bool,
}

/// Sets up the LCD and the keyboard of CardputerZero, if this is one.
///
/// Call this after the memory manager is up and before USB, so that USB keyboards are added
/// on top of the built-in one. Nothing is done on other machines.
pub unsafe fn init_devices(dt: &fdt::DeviceTree) -> Devices {
    let mut devices = Devices::default();

    if !is_cm0(mbox::board_revision()) {
        return devices;
    }
    let bsc1 = mmio_base() + Bsc::BSC1_OFFSET;
    let Some(mode) = find_expander(bsc1) else {
        return devices;
    };
    devices.board = true;
    let expander = M5ioe1::new(Bsc::new(bsc1), mode);

    // The I2C controller that has the M5IOE1, and the M5IOE1's phandle for the references
    let i2c = dt::find_map(dt, |controller, map| {
        if !controller.is_compatible_with("brcm,bcm2835-i2c") {
            return None;
        }
        let expander = controller.children().find(|v| {
            v.status_is_ok()
                && v.is_compatible_with(m5ioe1::COMPATIBLE)
                && v.get_prop_u32(fdt::PropName::REG) == Some(m5ioe1::ADDR as u32)
        })?;
        let (base, _size) = map.reg(controller, 0)?;
        Some((base, expander.phandle()))
    });
    let Some((i2c_base, expander_phandle)) = i2c else {
        expander.bus().disable();
        println!("CardputerZero: no M5IOE1 in the device tree");
        return devices;
    };
    if i2c_base != bsc1 {
        expander.bus().disable();
        // The pins muxed are those of BSC1
        println!("CardputerZero: M5IOE1 on I2C {:08x}, not BSC1", i2c_base);
        return devices;
    }
    if let Err(err) = expander.write(m5ioe1::READY, 1) {
        println!("CardputerZero: M5IOE1 READY failed: {:?}", err);
    }

    // LCD
    let lcd = dt::find_map(dt, |controller, map| {
        if !controller.is_compatible_with(BcmSpi::COMPATIBLE) {
            return None;
        }
        let node = controller
            .children()
            .find(|v| v.status_is_ok() && v.is_compatible_with(lcd::COMPATIBLE))?;
        let (base, _size) = map.reg(controller, 0)?;
        Some(lcd::Config::from_node(dt, base, &node, expander_phandle))
    });
    match lcd {
        Some(Some(config)) => match unsafe { lcd::Lcd::install(&config, &expander) } {
            Ok(()) => devices.lcd = true,
            Err(reason) => println!("LCD disabled: {}", reason),
        },
        Some(None) => println!("LCD disabled: unsupported device tree node"),
        None => println!("LCD: not in the device tree"),
    }

    // Keyboard
    let keyboard = dt::find_map(dt, |controller, map| {
        if !controller.is_compatible_with("brcm,bcm2835-i2c")
            || map.reg(controller, 0).map(|v| v.0) != Some(i2c_base)
        {
            return None;
        }
        let node = controller
            .children()
            .find(|v| v.status_is_ok() && v.is_compatible_with(keyboard::COMPATIBLE))?;
        Some(keyboard::Config::from_node(&node, expander_phandle))
    });
    match keyboard {
        Some(Some(config)) => {
            match unsafe {
                keyboard::CardputerKeyboard::install(Bsc::new(i2c_base), mode, expander, config)
            } {
                Ok(()) => devices.keyboard = true,
                Err((stage, err)) => println!("Keyboard disabled: {} {:?}", stage, err),
            }
        }
        Some(None) => println!("Keyboard disabled: unsupported device tree node"),
        None => println!("Keyboard: not in the device tree"),
    }

    devices
}

/// Prints to UART only (not to the console), for the details while the console may be drawing.
pub(super) fn serial_log(args: fmt::Arguments) {
    struct Serial;
    impl fmt::Write for Serial {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            let uart = pl011::Pl011::shared_raw();
            for byte in s.bytes() {
                if byte == b'\n' {
                    uart.write_byte(b'\r');
                }
                uart.write_byte(byte);
            }
            Ok(())
        }
    }
    if pl011::Pl011::is_initialized() {
        let _ = fmt::Write::write_fmt(&mut Serial, format_args!("{}\n", args));
    }
}
