//! M5IOE1: I/O expander MCU of M5Stack CardputerZero on I2C1 (0x4F)
//!
//! Registers as in M5Stack's Linux driver `m5ioe1.c`. IO1..IO14 are numbered 0..13 here,
//! the same as the GPIO index in the device tree (IO1..IO8 in the `_L` registers, IO9..IO14 in
//! the `_H` registers). Every write is a read-modify-write of the bits concerned only, since the
//! other bits drive the backlight, the reset of the LCD, the Grove 5V rail and so on.

use super::super::i2c::{self, Bsc, RegisterRead};
use crate::platform::arm64dt::delay_us;

pub const ADDR: u8 = 0x4f;
pub const COMPATIBLE: &str = "m5stack,m5ioe1";

pub const REV: u8 = 0x02;
pub const REV_ID: u8 = 0x5a;
/// Direction of IO1..IO8, 1: output (`_H` is the next register)
pub const GPIO_M_L: u8 = 0x03;
/// Output level of IO1..IO8
pub const GPIO_O_L: u8 = 0x05;
/// Sampled level of IO1..IO8
pub const GPIO_I_L: u8 = 0x07;
/// Drive mode of IO1..IO8, 0: push-pull
pub const GPIO_DRV_L: u8 = 0x13;
/// Duty of PWM1 (low 8 bits; `_H` has the high 4 bits, polarity and enable)
const PWM1_L: u8 = 0x1b;
const PWM_FREQ_L: u8 = 0x25;
pub const READY: u8 = 0xb0;

const PWM_EN: u8 = 1 << 7;
const PWM_POL: u8 = 1 << 6;
pub const PWM_MAX_DUTY: u32 = 4095;
const PWM_CHANNELS: u32 = 4;

/// The M5IOE1 may be asleep and miss the first transfer that wakes it
const RETRIES: u32 = 5;
const RETRY_INTERVAL_US: u64 = 1_000;

/// Mode of the keyboard's status LEDs (the registers are given by the device tree)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum LedMode {
    Off = 0,
    Blink = 1,
    Fast = 2,
    On = 3,
}

pub struct M5ioe1 {
    bus: Bsc,
    mode: RegisterRead,
}

impl M5ioe1 {
    #[inline]
    pub const fn new(bus: Bsc, mode: RegisterRead) -> Self {
        Self { bus, mode }
    }

    #[inline]
    pub fn bus(&self) -> &Bsc {
        &self.bus
    }

    #[inline]
    pub fn register_read(&self) -> RegisterRead {
        self.mode
    }

    pub fn read(&self, reg: u8) -> Result<u8, i2c::Error> {
        retry(|| self.bus.read_reg(ADDR, reg, self.mode))
    }

    pub fn write(&self, reg: u8, val: u8) -> Result<(), i2c::Error> {
        retry(|| self.bus.write_reg(ADDR, reg, val))
    }

    /// Sets or clears `mask` of the register, and returns the old value.
    pub fn update(&self, reg: u8, mask: u8, set: bool) -> Result<u8, i2c::Error> {
        let old = self.read(reg)?;
        let new = if set { old | mask } else { old & !mask };
        if new != old {
            self.write(reg, new)?;
        }
        Ok(old)
    }

    #[inline]
    const fn reg_bit(base: u8, io: u8) -> (u8, u8) {
        (base + io / 8, 1 << (io % 8))
    }

    /// The sampled level of the pin
    pub fn level(&self, io: u8) -> Result<bool, i2c::Error> {
        let (reg, bit) = Self::reg_bit(GPIO_I_L, io);
        Ok(self.read(reg)? & bit != 0)
    }

    /// Drives the pin to `high`: the level first, then the direction, so that the pin never
    /// drives the wrong way. If the pin does not reach the level (an open-drain output against
    /// a pull), it is switched to push-pull.
    ///
    /// Returns whether the pin reads back as `high`.
    pub fn drive_output(&self, io: u8, high: bool) -> Result<bool, i2c::Error> {
        let (out, bit) = Self::reg_bit(GPIO_O_L, io);
        self.update(out, bit, high)?;
        let (dir, bit) = Self::reg_bit(GPIO_M_L, io);
        self.update(dir, bit, true)?;
        if self.level(io)? == high {
            return Ok(true);
        }
        let (drv, bit) = Self::reg_bit(GPIO_DRV_L, io);
        self.update(drv, bit, false)?;
        Ok(self.level(io)? == high)
    }

    /// Starts the PWM `channel` (0..3) at `freq_hz` with `duty` out of [`PWM_MAX_DUTY`].
    ///
    /// The frequency is shared by all the channels, as in M5Stack's driver.
    pub fn set_pwm(
        &self,
        channel: u32,
        freq_hz: u32,
        duty: u32,
        inverted: bool,
    ) -> Result<(), i2c::Error> {
        if channel >= PWM_CHANNELS {
            return Err(i2c::Error::Nack);
        }
        let freq = freq_hz.min(0xffff) as u16;
        let duty = duty.min(PWM_MAX_DUTY) as u16;
        let reg = PWM1_L + channel as u8 * 2;
        self.write(PWM_FREQ_L, freq as u8)?;
        self.write(PWM_FREQ_L + 1, (freq >> 8) as u8)?;
        self.write(reg, duty as u8)?;
        let mut high = ((duty >> 8) as u8 & 0x0f) | PWM_EN;
        if inverted {
            high |= PWM_POL;
        }
        self.write(reg + 1, high)
    }
}

fn retry<T>(mut f: impl FnMut() -> Result<T, i2c::Error>) -> Result<T, i2c::Error> {
    let mut last = Err(i2c::Error::Timeout);
    for _ in 0..RETRIES {
        last = f();
        if last.is_ok() {
            break;
        }
        delay_us(RETRY_INTERVAL_US);
    }
    last
}
