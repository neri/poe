//! BSC (I2C master) of BCM2835 and later, polled
//!
//! Only reads and writes of one 8-bit register are supported. The caller does the pin muxing.
//! No heap is used, so this can be used before the memory manager is initialized.

use crate::mem::mmio::{Mmio32, Mmio32Reg};
use crate::platform::arm64dt::counter_us;

/// 100 kHz or slower whatever the core clock is (250 or 400 MHz on BCM2837)
pub const DIV_100K_SAFE: u32 = 4000;

/// Upper limit of one register access
const TIMEOUT_US: u64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The address or a data byte was not acknowledged
    Nack,
    /// The slave held SCL longer than CLKT allows
    ClockStretch,
    Timeout,
}

/// How to read a register: the register number is written first, then the data is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegisterRead {
    /// The write ends with STOP and the read starts with a new START
    StopStart,
    /// The read follows the write with a repeated START
    RepeatedStart,
}

pub struct Bsc {
    base: usize,
}

impl Bsc {
    /// Offset of BSC1 (on GPIO 2/3, ALT0) from the peripheral base
    pub const BSC1_OFFSET: usize = 0x0080_4000;

    const C: usize = 0x00;
    const S: usize = 0x04;
    const DLEN: usize = 0x08;
    const A: usize = 0x0c;
    const FIFO: usize = 0x10;
    const DIV: usize = 0x14;
    const CLKT: usize = 0x1c;

    const C_I2CEN: u32 = 1 << 15;
    const C_ST: u32 = 1 << 7;
    const C_CLEAR: u32 = 0b11 << 4;
    const C_READ: u32 = 1 << 0;

    const S_DONE: u32 = 1 << 1;
    const S_TXW: u32 = 1 << 2;
    const S_TXD: u32 = 1 << 4;
    const S_RXD: u32 = 1 << 5;
    const S_ERR: u32 = 1 << 8;
    const S_CLKT: u32 = 1 << 9;
    /// Write 1 to clear
    const S_W1C: u32 = Self::S_DONE | Self::S_ERR | Self::S_CLKT;

    #[inline]
    pub const fn new(base: usize) -> Self {
        Self { base }
    }

    #[inline]
    fn reg(&self, offset: usize) -> Mmio32Reg {
        Mmio32Reg(self.base + offset)
    }

    pub fn enable(&self, div: u32) {
        unsafe {
            self.reg(Self::C).write(0);
            self.reg(Self::DIV).write(div);
            self.reg(Self::CLKT).write(0x40);
            self.reg(Self::S).write(Self::S_W1C);
            self.reg(Self::C).write(Self::C_I2CEN | Self::C_CLEAR);
        }
    }

    pub fn disable(&self) {
        unsafe {
            self.reg(Self::C).write(Self::C_CLEAR);
            self.reg(Self::S).write(Self::S_W1C);
            self.reg(Self::C).write(0);
        }
    }

    pub fn read_reg(&self, addr: u8, reg: u8, mode: RegisterRead) -> Result<u8, Error> {
        let deadline = counter_us() + TIMEOUT_US;
        self.start(addr, 1, 0);
        match mode {
            RegisterRead::StopStart => {
                self.wait_for(Self::S_TXD, deadline)?;
                unsafe { self.reg(Self::FIFO).write(reg as u32) };
                self.finish(deadline)?;
                self.start(addr, 1, Self::C_READ);
            }
            RegisterRead::RepeatedStart => {
                // TXW with the FIFO empty means the write is active. Queue the read
                // right after the register number, before the STOP.
                self.wait_for(Self::S_TXW, deadline)?;
                unsafe {
                    self.reg(Self::FIFO).write(reg as u32);
                    self.reg(Self::DLEN).write(1);
                    self.reg(Self::C)
                        .write(Self::C_I2CEN | Self::C_ST | Self::C_READ);
                }
            }
        }
        self.wait_for(Self::S_RXD, deadline)?;
        let value = unsafe { self.reg(Self::FIFO).read() } as u8;
        self.finish(deadline)?;
        Ok(value)
    }

    pub fn write_reg(&self, addr: u8, reg: u8, val: u8) -> Result<(), Error> {
        let deadline = counter_us() + TIMEOUT_US;
        self.start(addr, 2, 0);
        for byte in [reg, val] {
            self.wait_for(Self::S_TXD, deadline)?;
            unsafe { self.reg(Self::FIFO).write(byte as u32) };
        }
        self.finish(deadline)
    }

    fn start(&self, addr: u8, len: u32, direction: u32) {
        unsafe {
            self.reg(Self::C).write(Self::C_I2CEN | Self::C_CLEAR);
            self.reg(Self::S).write(Self::S_W1C);
            self.reg(Self::A).write(addr as u32);
            self.reg(Self::DLEN).write(len);
            self.reg(Self::C)
                .write(Self::C_I2CEN | Self::C_ST | direction);
        }
    }

    fn finish(&self, deadline: u64) -> Result<(), Error> {
        self.wait_for(Self::S_DONE, deadline)?;
        unsafe { self.reg(Self::S).write(Self::S_DONE) };
        Ok(())
    }

    fn wait_for(&self, flag: u32, deadline: u64) -> Result<(), Error> {
        loop {
            let s = unsafe { self.reg(Self::S).read() };
            if s & Self::S_ERR != 0 {
                return self.abort(Error::Nack);
            }
            if s & Self::S_CLKT != 0 {
                return self.abort(Error::ClockStretch);
            }
            if s & flag != 0 {
                return Ok(());
            }
            if s & Self::S_DONE != 0 || counter_us() >= deadline {
                return self.abort(Error::Timeout);
            }
            core::hint::spin_loop();
        }
    }

    fn abort(&self, e: Error) -> Result<(), Error> {
        unsafe {
            self.reg(Self::C).write(Self::C_I2CEN | Self::C_CLEAR);
            self.reg(Self::S).write(Self::S_W1C);
        }
        Err(e)
    }
}
