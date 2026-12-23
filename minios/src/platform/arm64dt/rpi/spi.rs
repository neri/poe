//! SPI master of BCM2835 and later (SPI0), polled
//!
//! Mode 0 (CPOL 0, CPHA 0), chip select active low, driven by the controller.
//! The caller does the pin muxing. No DMA and no interrupt.

use crate::mem::mmio::{Mmio32, Mmio32Reg};
use crate::platform::arm64dt::counter_us;
use crate::platform::arm64dt::spi::{SpiDevice, SpiTimeout};

pub struct BcmSpi {
    base: usize,
    cs: u32,
}

impl BcmSpi {
    pub const COMPATIBLE: &str = "brcm,bcm2835-spi";

    const CS: usize = 0x00;
    const FIFO: usize = 0x04;
    const CLK: usize = 0x08;

    const CS_CS_MASK: u32 = 0b11;
    const CS_CLEAR_TX: u32 = 1 << 4;
    const CS_CLEAR_RX: u32 = 1 << 5;
    const CS_TA: u32 = 1 << 7;
    const CS_DONE: u32 = 1 << 16;
    const CS_RXD: u32 = 1 << 17;
    const CS_TXD: u32 = 1 << 18;

    /// Upper limit of waiting for the FIFO without any progress
    const TIMEOUT_US: u64 = 10_000;

    #[inline]
    pub const fn new(base: usize, cs: u32) -> Self {
        Self {
            base,
            cs: cs & Self::CS_CS_MASK,
        }
    }

    /// Returns the divider for the highest SCLK not above `max_hz`, from the core clock.
    ///
    /// The divider is even, as the controller requires.
    pub const fn divider_for(core_hz: u32, max_hz: u32) -> u32 {
        let max_hz = if max_hz == 0 { 1 } else { max_hz };
        let div = core_hz.div_ceil(max_hz);
        let div = (div + 1) & !1;
        if div < 2 {
            2
        } else if div > 0xfffe {
            // 0 means 65536
            0
        } else {
            div
        }
    }

    /// Stops any transfer, clears the FIFOs and sets the clock divider.
    pub unsafe fn setup(&self, divider: u32) {
        unsafe {
            self.reg(Self::CS)
                .write(self.cs | Self::CS_CLEAR_TX | Self::CS_CLEAR_RX);
            self.reg(Self::CLK).write(divider & 0xffff);
        }
    }

    #[inline]
    fn reg(&self, offset: usize) -> Mmio32Reg {
        Mmio32Reg(self.base + offset)
    }

    /// Waits until the transfer is done, discarding the received data.
    unsafe fn flush(&self) -> Result<(), SpiTimeout> {
        let mut deadline = None;
        loop {
            let cs = unsafe { self.reg(Self::CS).read() };
            if cs & Self::CS_RXD != 0 {
                let _ = unsafe { self.reg(Self::FIFO).read() };
                deadline = None;
                continue;
            }
            if cs & Self::CS_DONE != 0 {
                return Ok(());
            }
            Self::check_deadline(&mut deadline)?;
        }
    }

    #[inline]
    fn check_deadline(deadline: &mut Option<u64>) -> Result<(), SpiTimeout> {
        // Reading the counter is slow: only while the FIFO is not ready
        let now = counter_us();
        match *deadline {
            None => *deadline = Some(now + Self::TIMEOUT_US),
            Some(limit) if now >= limit => return Err(SpiTimeout),
            Some(_) => {}
        }
        core::hint::spin_loop();
        Ok(())
    }

    /// Transmits 16-bit words high byte first without a staging buffer.
    pub(super) unsafe fn write_u16_be(&self, data: &[u16]) -> Result<(), SpiTimeout> {
        unsafe {
            self.transfer(
                core::mem::size_of_val(data),
                |i| data[i / 2].to_be_bytes()[i % 2],
                |_, _| {},
            )
        }
    }

    unsafe fn transfer(
        &self,
        len: usize,
        mut tx: impl FnMut(usize) -> u8,
        mut rx: impl FnMut(usize, u8),
    ) -> Result<(), SpiTimeout> {
        let mut sent = 0;
        let mut received = 0;
        let mut deadline = None;
        while received < len {
            let cs = unsafe { self.reg(Self::CS).read() };
            let mut progress = false;
            // Keep the RX FIFO drained: the transfer stalls when it is full
            if cs & Self::CS_RXD != 0 {
                let data = unsafe { self.reg(Self::FIFO).read() } as u8;
                rx(received, data);
                received += 1;
                progress = true;
            }
            if sent < len && sent - received < 16 && cs & Self::CS_TXD != 0 {
                unsafe { self.reg(Self::FIFO).write(tx(sent) as u32) };
                sent += 1;
                progress = true;
            }
            if progress {
                deadline = None;
            } else {
                Self::check_deadline(&mut deadline)?;
            }
        }
        unsafe { self.flush() }
    }
}

impl SpiDevice for BcmSpi {
    unsafe fn select(&self) {
        unsafe {
            self.reg(Self::CS)
                .write(self.cs | Self::CS_CLEAR_TX | Self::CS_CLEAR_RX | Self::CS_TA);
        }
    }

    unsafe fn deselect(&self) {
        unsafe {
            let _ = self.flush();
            self.reg(Self::CS).write(self.cs);
        }
    }

    unsafe fn write(&self, data: &[u8]) -> Result<(), SpiTimeout> {
        unsafe { self.transfer(data.len(), |i| data[i], |_, _| {}) }
    }

    unsafe fn read(&self, buf: &mut [u8]) -> Result<(), SpiTimeout> {
        unsafe { self.transfer(buf.len(), |_| 0, |i, data| buf[i] = data) }
    }
}
