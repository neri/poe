//! Keyboard of M5Stack CardputerZero: layers and the Shift / Fn / Sym keys
//!
//! This module has no hardware dependency.
//!
//! The keyboard is a TCA8418 matrix (5 rows x 10 columns on CardputerZero). The device tree
//! gives three maps of Linux key codes, as M5Stack's Linux driver `tca8418_keypad_m5stack.c`
//! uses them: `linux,keymap` (normal), `linux,keymap1` (Sym) and `linux,keymap2` (Fn).
//! The key codes of the Sym layer are not what they say: M5Stack's console key map turns them
//! into the symbols printed on the keys (e.g. 26, `KEY_LEFTBRACE`, is `!`), see [`sym_char`].
//!
//! Shift, Fn and Sym are not modifiers of the matrix but keys with a state each, the same as
//! M5Stack's driver:
//!
//! - held: the layer is on while the key is down
//! - tapped (released within [`TAP_US`] without another key): the layer is on for the next key
//! - tapped twice within [`TAP_US`]: locked until the key is tapped again
//!
//! Sym cannot be combined with Shift or Fn. Shift and Fn can be combined.
//! Different from M5Stack's driver, a key pressed while the layer key is down, or while a tap
//! is pending, uses up the tap, so that "tap Shift, type `a`" does not shift the next key too.

use libhid::layouts::KeyStroke;
use libhid::{Modifier, Usage};

/// Limits of TCA8418
pub const MAX_ROWS: usize = 8;
pub const MAX_COLUMNS: usize = 10;

/// Within this a release is a tap, and the second tap locks
pub const TAP_US: u64 = 300_000;

/// What a key press produces
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    /// A key with the modifiers held at the moment
    Key(KeyStroke),
    /// A symbol of the Sym layer
    Char(char),
}

/// The state of a layer key, for its LED
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Indicator {
    Off,
    /// Held, or the layer is on for the next key
    On,
    /// Tapped: the layer is on for the next key
    OneShot,
    Locked,
}

/// The layer keys, in the order of M5Stack's driver
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerKey {
    Sym = 0,
    Shift = 1,
    Fn = 2,
}

impl LayerKey {
    pub const ALL: [Self; 3] = [Self::Sym, Self::Shift, Self::Fn];
}

/// Linux key codes of the matrix, indexed by `[row][column]`; 0 is no key
pub type Map = [[u16; MAX_COLUMNS]; MAX_ROWS];

/// Builds a map from the cells of `linux,keymap`: row in bits 24..31, column in bits 16..23,
/// the key code in bits 0..15. Cells out of the matrix are ignored.
pub fn map_from_cells(cells: impl Iterator<Item = u32>, rows: usize, columns: usize) -> Map {
    let mut map = [[0; MAX_COLUMNS]; MAX_ROWS];
    for cell in cells {
        let row = (cell >> 24) as usize;
        let column = ((cell >> 16) & 0xff) as usize;
        if row < rows.min(MAX_ROWS) && column < columns.min(MAX_COLUMNS) {
            map[row][column] = cell as u16;
        }
    }
    map
}

/// The position of a layer key from `*-button-code` (row << 4 | column, as M5Stack's driver)
#[inline]
pub const fn position_from_button_code(code: u32) -> (usize, usize) {
    ((code >> 4) as usize, (code & 0x0f) as usize)
}

/// The position of a TCA8418 key event (`1..=80`, from the FIFO), as (row, column)
#[inline]
pub const fn position_from_event(code: u8) -> Option<(usize, usize)> {
    match code {
        1..=80 => {
            let index = (code - 1) as usize;
            Some((index / MAX_COLUMNS, index % MAX_COLUMNS))
        }
        _ => None,
    }
}

/// HID usage of a Linux key code (`include/uapi/linux/input-event-codes.h`).
///
/// Only the keys that the console uses. Media keys and so on are `None`.
pub const fn usage_of(code: u16) -> Option<u8> {
    Some(match code {
        1 => 0x29,                           // ESC
        2..=10 => 0x1e + (code - 2) as u8,   // 1..9
        11 => 0x27,                          // 0
        12 => 0x2d,                          // MINUS
        13 => 0x2e,                          // EQUAL
        14 => 0x2a,                          // BACKSPACE
        15 => 0x2b,                          // TAB
        16 => 0x14,                          // Q
        17 => 0x1a,                          // W
        18 => 0x08,                          // E
        19 => 0x15,                          // R
        20 => 0x17,                          // T
        21 => 0x1c,                          // Y
        22 => 0x18,                          // U
        23 => 0x0c,                          // I
        24 => 0x12,                          // O
        25 => 0x13,                          // P
        26 => 0x2f,                          // LEFTBRACE
        27 => 0x30,                          // RIGHTBRACE
        28 => 0x28,                          // ENTER
        29 => 0xe0,                          // LEFTCTRL
        30 => 0x04,                          // A
        31 => 0x16,                          // S
        32 => 0x07,                          // D
        33 => 0x09,                          // F
        34 => 0x0a,                          // G
        35 => 0x0b,                          // H
        36 => 0x0d,                          // J
        37 => 0x0e,                          // K
        38 => 0x0f,                          // L
        39 => 0x33,                          // SEMICOLON
        40 => 0x34,                          // APOSTROPHE
        41 => 0x35,                          // GRAVE
        42 => 0xe1,                          // LEFTSHIFT
        43 => 0x31,                          // BACKSLASH
        44 => 0x1d,                          // Z
        45 => 0x1b,                          // X
        46 => 0x06,                          // C
        47 => 0x19,                          // V
        48 => 0x05,                          // B
        49 => 0x11,                          // N
        50 => 0x10,                          // M
        51 => 0x36,                          // COMMA
        52 => 0x37,                          // DOT
        53 => 0x38,                          // SLASH
        54 => 0xe5,                          // RIGHTSHIFT
        56 => 0xe2,                          // LEFTALT
        57 => 0x2c,                          // SPACE
        58 => 0x39,                          // CAPSLOCK
        59..=68 => 0x3a + (code - 59) as u8, // F1..F10
        87 => 0x44,                          // F11
        88 => 0x45,                          // F12
        97 => 0xe4,                          // RIGHTCTRL
        100 => 0xe6,                         // RIGHTALT
        102 => 0x4a,                         // HOME
        103 => 0x52,                         // UP
        104 => 0x4b,                         // PAGEUP
        105 => 0x50,                         // LEFT
        106 => 0x4f,                         // RIGHT
        107 => 0x4d,                         // END
        108 => 0x51,                         // DOWN
        109 => 0x4e,                         // PAGEDOWN
        110 => 0x49,                         // INSERT
        111 => 0x4c,                         // DELETE
        125 => 0xe3,                         // LEFTMETA
        126 => 0xe7,                         // RIGHTMETA
        _ => return None,
    })
}

/// The symbol of a key code of the Sym layer.
///
/// From M5Stack's console key map `tca8418_keypad_m5stack_keymap.map`.
pub const fn sym_char(code: u16) -> Option<char> {
    Some(match code {
        26 => '!',
        27 => '@',
        39 => '#',
        40 => '$',
        41 => '%',
        43 => '^',
        51 => '&',
        52 => '*',
        53 => '(',
        94 => ')',
        55 => '~',
        69 => '`',
        70 => '_',
        71 => '-',
        72 => '+',
        73 => '=',
        74 => '[',
        75 => ']',
        76 => '{',
        77 => '}',
        79 => ';',
        80 => ':',
        81 => '\'',
        82 => '"',
        83 => '<',
        85 => '>',
        86 => '\\',
        89 => '|',
        90 => ',',
        91 => '.',
        92 => '/',
        93 => '?',
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    /// Down. `used` prevents another one-shot on release.
    Held {
        since: u64,
        used: bool,
    },
    /// Tapped: waiting for the second tap or another key
    Tapped {
        since: u64,
    },
    /// The layer is on for the next key
    OneShot,
    /// Locked, the key that locked it still down
    Locking,
    Locked,
    /// Locked, the key that unlocks it down
    Unlocking,
}

#[derive(Debug, Clone, Copy)]
struct Layer {
    position: (usize, usize),
    state: State,
}

impl Layer {
    #[inline]
    const fn is_on(&self) -> bool {
        !matches!(self.state, State::Idle)
    }

    fn indicator(&self) -> Indicator {
        match self.state {
            State::Idle => Indicator::Off,
            State::Held { .. } | State::Tapped { .. } => Indicator::On,
            State::OneShot => Indicator::OneShot,
            State::Locking | State::Locked | State::Unlocking => Indicator::Locked,
        }
    }

    fn press(&mut self, now: u64) {
        self.state = match self.state {
            State::Idle => State::Held {
                since: now,
                used: false,
            },
            State::Tapped { since } if now.wrapping_sub(since) < TAP_US => State::Locking,
            // A second press after the double-tap window acts as a hold.
            // Releasing it cancels the pending tap even if no other key was used.
            State::OneShot => State::Held {
                since: now,
                used: true,
            },
            State::Locked => State::Unlocking,
            other => other,
        };
    }

    fn release(&mut self, now: u64) {
        self.state = match self.state {
            State::Held { since, used } => {
                if used || now.wrapping_sub(since) >= TAP_US {
                    State::Idle
                } else {
                    State::Tapped { since: now }
                }
            }
            State::Locking => State::Locked,
            State::Unlocking => State::Idle,
            other => other,
        };
    }

    /// Consume a tap as soon as the first keystroke is translated.
    fn other_pressed(&mut self, produced_output: bool) {
        match &mut self.state {
            State::Held { used, .. } => *used = true,
            State::Tapped { .. } | State::OneShot if produced_output => self.state = State::Idle,
            _ => {}
        }
    }

    fn tick(&mut self, now: u64) {
        if let State::Tapped { since } = self.state
            && now.wrapping_sub(since) >= TAP_US
        {
            self.state = State::OneShot;
        }
    }
}

pub struct Keypad {
    rows: usize,
    columns: usize,
    normal: Map,
    sym: Map,
    fn_: Map,
    /// Indexed by [`LayerKey`]
    layers: [Layer; 3],
    /// The key code chosen when each key was pressed, until it is released
    down: [[Option<(u16, bool)>; MAX_COLUMNS]; MAX_ROWS],
}

impl Keypad {
    /// `layer_keys` are the positions of Sym, Shift and Fn.
    pub fn new(
        rows: usize,
        columns: usize,
        normal: Map,
        sym: Map,
        fn_: Map,
        layer_keys: [(usize, usize); 3],
    ) -> Self {
        Self {
            rows: rows.min(MAX_ROWS),
            columns: columns.min(MAX_COLUMNS),
            normal,
            sym,
            fn_,
            layers: layer_keys.map(|position| Layer {
                position,
                state: State::Idle,
            }),
            down: [[None; MAX_COLUMNS]; MAX_ROWS],
        }
    }

    #[inline]
    pub const fn rows(&self) -> usize {
        self.rows
    }

    #[inline]
    pub const fn columns(&self) -> usize {
        self.columns
    }

    /// The LED state of each layer key, indexed by [`LayerKey`]
    pub fn indicators(&self) -> [Indicator; 3] {
        self.layers.map(|v| v.indicator())
    }

    /// Forgets every key held and turns every layer off, without reporting anything
    /// (after the event FIFO of the keypad overflowed).
    pub fn reset(&mut self) {
        self.down = [[None; MAX_COLUMNS]; MAX_ROWS];
        for layer in self.layers.iter_mut() {
            layer.state = State::Idle;
        }
    }

    /// Advances the time: a tap not followed in time becomes a one shot.
    pub fn tick(&mut self, now: u64) {
        for layer in self.layers.iter_mut() {
            layer.tick(now);
        }
    }

    #[inline]
    fn is_on(&self, key: LayerKey) -> bool {
        self.layers[key as usize].is_on()
    }

    /// Handles a press or a release of the key at `(row, column)`,
    /// and calls `f` with what a press produces.
    pub fn event(
        &mut self,
        (row, column): (usize, usize),
        pressed: bool,
        now: u64,
        mut f: impl FnMut(Output),
    ) {
        if row >= self.rows || column >= self.columns {
            return;
        }
        self.tick(now);

        if let Some(key) = LayerKey::ALL
            .into_iter()
            .find(|&key| self.layers[key as usize].position == (row, column))
        {
            if pressed {
                // Sym is not combined with Shift or Fn
                let blocked = match key {
                    LayerKey::Sym => self.is_on(LayerKey::Shift) || self.is_on(LayerKey::Fn),
                    LayerKey::Shift | LayerKey::Fn => self.is_on(LayerKey::Sym),
                };
                if !blocked || self.is_on(key) {
                    self.layers[key as usize].press(now);
                }
            } else {
                self.layers[key as usize].release(now);
            }
            return;
        }

        if pressed {
            if self.down[row][column].is_some() {
                return;
            }
            let is_sym = self.is_on(LayerKey::Sym);
            let code = if is_sym {
                self.sym[row][column]
            } else if self.is_on(LayerKey::Fn) {
                self.fn_[row][column]
            } else {
                self.normal[row][column]
            };
            if code == 0 {
                return;
            }
            self.down[row][column] = Some((code, is_sym));
            let output = self.output(code, is_sym);
            for layer in self.layers.iter_mut() {
                layer.other_pressed(output.is_some());
            }
            if let Some(output) = output {
                f(output);
            }
        } else {
            self.down[row][column] = None;
        }
    }

    /// The modifiers held: Shift from its layer, the others from the keys down
    pub fn modifier(&self) -> Modifier {
        let mut bits = 0u8;
        if self.is_on(LayerKey::Shift) {
            bits |= Modifier::LEFT_SHIFT.0;
        }
        for &(code, _) in self.down.iter().flatten().flatten() {
            if let Some(usage) = usage_of(code)
                && usage >= Usage::MOD_MIN.0
                && usage <= Usage::MOD_MAX.0
            {
                bits |= 1 << (usage - Usage::MOD_MIN.0);
            }
        }
        Modifier(bits)
    }

    fn output(&self, code: u16, is_sym: bool) -> Option<Output> {
        if is_sym && let Some(c) = sym_char(code) {
            return Some(Output::Char(c));
        }
        let usage = usage_of(code)?;
        if usage >= Usage::MOD_MIN.0 && usage <= Usage::MOD_MAX.0 {
            return None;
        }
        Some(Output::Key(KeyStroke::new(Usage(usage), self.modifier())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYM: (usize, usize) = (0, 0);
    const SHIFT: (usize, usize) = (0, 1);
    const FN: (usize, usize) = (0, 2);
    const A: (usize, usize) = (1, 0);
    const B: (usize, usize) = (1, 1);

    fn keypad() -> Keypad {
        let map = |a, b| {
            let mut map = [[0; MAX_COLUMNS]; MAX_ROWS];
            map[1][0] = a;
            map[1][1] = b;
            map
        };
        Keypad::new(
            2,
            3,
            map(30, 48),
            map(26, 27),
            map(59, 60),
            [SYM, SHIFT, FN],
        )
    }

    fn press(pad: &mut Keypad, pos: (usize, usize), now: u64) -> Option<Output> {
        let mut result = None;
        pad.event(pos, true, now, |out| result = Some(out));
        result
    }

    #[test]
    fn tap_applies_only_to_first_press_even_if_keys_overlap() {
        for (layer, first) in [
            (
                SHIFT,
                Output::Key(KeyStroke::new(Usage::KEY_A, Modifier::LEFT_SHIFT)),
            ),
            (SYM, Output::Char('!')),
            (FN, Output::Key(KeyStroke::from_usage(Usage::KEY_F1))),
        ] {
            // Exercise both the double-tap window and the later one-shot state.
            for now in [50_000, TAP_US + 50_000] {
                let mut pad = keypad();
                press(&mut pad, layer, 0);
                pad.event(layer, false, 20_000, |_| unreachable!());
                assert_eq!(press(&mut pad, A, now), Some(first));
                assert_eq!(
                    press(&mut pad, B, now + 10_000),
                    Some(Output::Key(KeyStroke::from_usage(Usage::KEY_B)))
                );
                assert_eq!(pad.indicators(), [Indicator::Off; 3]);
            }
        }
    }

    #[test]
    fn held_and_locked_shift_apply_to_both_presses() {
        for locked in [false, true] {
            let mut pad = keypad();
            press(&mut pad, SHIFT, 0);
            if locked {
                pad.event(SHIFT, false, 10_000, |_| unreachable!());
                press(&mut pad, SHIFT, 20_000);
                pad.event(SHIFT, false, 30_000, |_| unreachable!());
            }
            for (pos, usage) in [(A, Usage::KEY_A), (B, Usage::KEY_B)] {
                assert_eq!(
                    press(&mut pad, pos, 40_000),
                    Some(Output::Key(KeyStroke::new(usage, Modifier::LEFT_SHIFT)))
                );
            }
        }
    }

    #[test]
    fn holding_shift_after_a_pending_one_shot_ends_on_release() {
        let mut pad = keypad();
        press(&mut pad, SHIFT, 0);
        pad.event(SHIFT, false, 10_000, |_| unreachable!());
        press(&mut pad, SHIFT, TAP_US + 20_000);
        press(&mut pad, A, TAP_US + 30_000);
        assert_eq!(pad.indicators()[LayerKey::Shift as usize], Indicator::On);
        pad.event(SHIFT, false, TAP_US + 40_000, |_| unreachable!());
        assert_eq!(pad.indicators(), [Indicator::Off; 3]);
    }
}
