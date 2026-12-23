//! Keyboard of M5Stack CardputerZero: TCA8418 on I2C1 (0x34), polled
//!
//! The event FIFO of the TCA8418 is read when the input is read, at most once per
//! `POLL_INTERVAL_US`, without its interrupt (GPIO 27). Keys are not repeated.
//! The input that was stdin before (UART) is kept and read as well, so that both can be used;
//! USB keyboards are added on top of this by `UsbTextInputMux`.

use core::ptr::NonNull;

use super::keymap::{self, Indicator, Keypad, LayerKey, Output};
use super::m5ioe1::{LedMode, M5ioe1};
use super::serial_log;
use crate::io::hid_mgr::{HidManager, KeyStroke};
use crate::platform::arm64dt::counter_us;
use crate::platform::arm64dt::rpi::i2c::{self, Bsc, RegisterRead};
use crate::*;

pub const COMPATIBLE: &str = "m5stack,tca8418c";

const REG_CFG: u8 = 0x01;
const REG_INT_STAT: u8 = 0x02;
const REG_KEY_LCK_EC: u8 = 0x03;
const REG_KEY_EVENT_A: u8 = 0x04;
const REG_KP_GPIO1: u8 = 0x1d;
const REG_DEBOUNCE_DIS1: u8 = 0x29;

const CFG_INT_CFG: u8 = 1 << 4;
const CFG_OVR_FLOW_IEN: u8 = 1 << 3;
const CFG_KE_IEN: u8 = 1 << 0;

const INT_STAT_OVR_FLOW: u8 = 1 << 3;
const INT_STAT_K_INT: u8 = 1 << 0;

const KEY_EVENT_PRESSED: u8 = 0x80;
const KEY_EVENT_CODE: u8 = 0x7f;
/// Depth of the event FIFO
const FIFO_DEPTH: usize = 10;

/// What the device tree gives for the keyboard
pub struct Config {
    pub address: u8,
    pub keypad: Keypad,
    /// M5IOE1 registers of the LED modes, indexed by [`LayerKey`]
    pub leds: [Option<u8>; 3],
}

impl Config {
    /// Reads the keyboard node (`m5stack,tca8418c`). Returns `None` if something is missing.
    pub fn from_node(node: &fdt::Node, expander: Option<fdt::PHandle>) -> Option<Self> {
        let u32_prop = |name| node.get_prop_u32(fdt::PropName::new(name));
        let address = u32_prop("reg")?;
        let rows = u32_prop("keypad,num-rows")? as usize;
        let columns = u32_prop("keypad,num-columns")? as usize;
        if address > 0x7f
            || rows == 0
            || rows > keymap::MAX_ROWS
            || columns == 0
            || columns > keymap::MAX_COLUMNS
        {
            return None;
        }
        let map = |name| {
            let words = node.get_prop(fdt::PropName::new(name))?.words();
            Some(keymap::map_from_cells(
                words.iter().map(|v| v.as_u32()),
                rows,
                columns,
            ))
        };
        let button = |name| u32_prop(name).map(keymap::position_from_button_code);
        let keypad = Keypad::new(
            rows,
            columns,
            map("linux,keymap")?,
            map("linux,keymap1")?,
            map("linux,keymap2")?,
            [
                button("sym-button-code")?,
                button("shift-button-code")?,
                button("fn-button-code")?,
            ],
        );

        // `<&m5ioe1 register>`, only when it points to the expander in use
        let led = |name| {
            let words = node.get_prop(fdt::PropName::new(name))?.words();
            match words {
                [phandle, reg] if Some(fdt::PHandle(phandle.as_u32())) == expander => {
                    u8::try_from(reg.as_u32()).ok()
                }
                _ => None,
            }
        };
        Some(Self {
            address: address as u8,
            keypad,
            leds: [
                led("tables-sel-led-mode"),
                led("capslock-led-mode"),
                led("fn-led-mode"),
            ],
        })
    }
}

pub struct CardputerKeyboard {
    bus: Bsc,
    mode: RegisterRead,
    address: u8,
    expander: M5ioe1,
    keypad: Keypad,
    leds: [Option<u8>; 3],
    led_modes: [LedMode; 3],
    keys: heapless::Deque<InputKey, 16>,
    fallback: NonNull<dyn SimpleTextInput>,
    next_poll: u64,
    overflows: u32,
}

impl CardputerKeyboard {
    const POLL_INTERVAL_US: u64 = 10_000;
    /// Interval after an I2C error, not to slow down the system with timeouts
    const RETRY_INTERVAL_US: u64 = 1_000_000;

    /// Sets up the TCA8418 and uses it as stdin together with the current stdin.
    ///
    /// The bus must be enabled and its pins muxed. Nothing is installed on an error.
    pub unsafe fn install(
        bus: Bsc,
        mode: RegisterRead,
        expander: M5ioe1,
        config: Config,
    ) -> Result<(), (&'static str, i2c::Error)> {
        let mut keyboard = Self {
            bus,
            mode,
            address: config.address,
            expander,
            keypad: config.keypad,
            leds: config.leds,
            led_modes: [LedMode::On; 3],
            keys: heapless::Deque::new(),
            fallback: NonNull::from(System::stdin()),
            next_poll: 0,
            overflows: 0,
        };

        // Also the check that the TCA8418 is there
        keyboard.read(REG_KEY_LCK_EC).map_err(|e| ("probe", e))?;
        keyboard.configure().map_err(|e| ("configure", e))?;
        // The LEDs start in an unknown state
        keyboard.update_leds();

        println!("Keyboard: TCA8418 at {:02x}", keyboard.address);
        let keyboard = Box::leak(Box::new(keyboard));
        unsafe {
            System::set_stdin(keyboard);
        }
        Ok(())
    }

    fn read(&self, reg: u8) -> Result<u8, i2c::Error> {
        self.bus.read_reg(self.address, reg, self.mode)
    }

    fn write(&self, reg: u8, val: u8) -> Result<(), i2c::Error> {
        self.bus.write_reg(self.address, reg, val)
    }

    fn configure(&mut self) -> Result<(), i2c::Error> {
        // The same settings as M5Stack's driver (and Linux `tca8418_keypad.c`)
        let rows = (1u32 << self.keypad.rows()) - 1;
        let columns = (1u32 << self.keypad.columns()) - 1;
        let mask = rows | (columns << 8);
        for i in 0..3 {
            self.write(REG_KP_GPIO1 + i, (mask >> (8 * i)) as u8)?;
        }
        for i in 0..3 {
            self.write(REG_DEBOUNCE_DIS1 + i, (mask >> (8 * i)) as u8)?;
        }
        self.write(REG_CFG, CFG_INT_CFG | CFG_OVR_FLOW_IEN | CFG_KE_IEN)?;

        // Discard the keys pressed before
        for _ in 0..FIFO_DEPTH + 1 {
            if self.read(REG_KEY_EVENT_A)? == 0 {
                break;
            }
        }
        self.write(REG_INT_STAT, 0xff)?;
        Ok(())
    }

    fn poll(&mut self) {
        let now = counter_us();
        if now < self.next_poll {
            return;
        }
        let result = self.poll_events(now);
        self.update_leds();
        self.next_poll = now
            + if result.is_ok() {
                Self::POLL_INTERVAL_US
            } else {
                Self::RETRY_INTERVAL_US
            };
    }

    fn poll_events(&mut self, now: u64) -> Result<(), i2c::Error> {
        self.keypad.tick(now);
        let status = self.read(REG_INT_STAT)?;
        if status & (INT_STAT_K_INT | INT_STAT_OVR_FLOW) == 0 {
            return Ok(());
        }
        for _ in 0..FIFO_DEPTH + 1 {
            let event = self.read(REG_KEY_EVENT_A)?;
            let Some(position) = keymap::position_from_event(event & KEY_EVENT_CODE) else {
                break;
            };
            let keys = &mut self.keys;
            self.keypad
                .event(position, event & KEY_EVENT_PRESSED != 0, now, |output| {
                    if let Some(key) = Self::input_key(output) {
                        let _ = keys.push_back(key);
                    }
                });
        }
        if status & INT_STAT_OVR_FLOW != 0 {
            // Releases may have been lost: start over with nothing held
            self.overflows = self.overflows.saturating_add(1);
            serial_log(format_args!("Keyboard: FIFO overflow ({})", self.overflows));
            self.keypad.reset();
        }
        self.write(REG_INT_STAT, 0xff)
    }

    fn input_key(output: Output) -> Option<InputKey> {
        match output {
            Output::Key(key_stroke) => Some(InputKey::from_key_stroke(key_stroke)),
            Output::Char(c) => {
                let key_stroke = HidManager::estimate_key_stroke_from_char(c)
                    .unwrap_or(KeyStroke::from_usage(libhid::Usage(0x2c)));
                Some(InputKey::new(key_stroke, c as u16))
            }
        }
    }

    /// Shows the state of Sym, Shift and Fn on their LEDs. Errors are ignored.
    fn update_leds(&mut self) {
        let indicators = self.keypad.indicators();
        for key in LayerKey::ALL {
            let index = key as usize;
            let mode = match indicators[index] {
                Indicator::Off => LedMode::Off,
                Indicator::On => LedMode::On,
                Indicator::OneShot => LedMode::Blink,
                Indicator::Locked => LedMode::Fast,
            };
            if let Some(reg) = self.leds[index]
                && mode != self.led_modes[index]
                && self.expander.write(reg, mode as u8).is_ok()
            {
                self.led_modes[index] = mode;
            }
        }
    }
}

impl SimpleTextInput for CardputerKeyboard {
    fn reset(&mut self) {
        self.keys.clear();
        unsafe { self.fallback.as_mut() }.reset();
    }

    fn is_ready(&mut self) -> bool {
        self.poll();
        !self.keys.is_empty() || unsafe { self.fallback.as_mut() }.is_ready()
    }

    fn read_key_stroke(&mut self) -> Option<NonZeroInputKey> {
        self.poll();
        while let Some(key) = self.keys.pop_front() {
            if let Some(key) = NonZeroInputKey::from_input_key(key) {
                return Some(key);
            }
        }
        unsafe { self.fallback.as_mut() }.read_key_stroke()
    }
}
