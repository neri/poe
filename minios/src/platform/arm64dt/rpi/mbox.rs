use core::arch::asm;
use core::marker::PhantomData;
use core::sync::atomic::{Ordering, compiler_fence};

use crate::mem::mmio::Mmio32;
use crate::*;

#[allow(dead_code)]
#[allow(non_camel_case_types)]
#[derive(Debug, Clone, Copy)]
pub enum Mbox {
    POWER = 0,
    FB = 1,
    VUART = 2,
    VCHIQ = 3,
    LEDS = 4,
    BTNS = 5,
    TOUCH = 6,
    COUNT = 7,
    PROP = 8,
}

impl Mbox {
    #[inline]
    pub const fn fixed<const N: usize>(&self) -> MboxContext<Request, FixedMbox<N>> {
        MboxContext::fixed(*self)
    }

    #[inline]
    pub fn alloc(&self, n: usize) -> MboxContext<Request, DynamicMbox> {
        MboxContext::alloc(*self, n)
    }
}

pub struct MboxContext<CONTEXT: MboxContextType, BUFFER: MboxBuffer> {
    buffer: BUFFER,
    chan: Mbox,
    index: usize,
    _phantom: PhantomData<CONTEXT>,
}

impl<CONTEXT: MboxContextType, BUFFER: MboxBuffer> MboxContext<CONTEXT, BUFFER> {
    const REQUEST: u32 = 0x0000_0000;
    const RESPONSE: u32 = 0x8000_0000;
    const FULL: u32 = 0x8000_0000;
    const EMPTY: u32 = 0x4000_0000;

    #[inline]
    pub fn mbox_addr(&self) -> u32 {
        let p = self.buffer.as_slice().as_ptr() as usize as u32;
        p | (self.chan as u32)
    }
}

impl<const N: usize> MboxContext<Request, FixedMbox<N>> {
    #[inline]
    pub const fn fixed(chan: Mbox) -> Self {
        assert!(N >= 6);
        let mut mbox = Self {
            buffer: FixedMbox([0; N]),
            chan,
            index: 2,
            _phantom: PhantomData,
        };
        mbox.buffer.0[1] = Self::REQUEST;
        mbox
    }
}

impl MboxContext<Request, DynamicMbox> {
    #[inline]
    pub fn alloc(chan: Mbox, n: usize) -> Self {
        assert!(n >= 6);
        let fixup = 1023;
        let n = n.checked_add(fixup).unwrap() & !fixup;
        let mut mbox = Self {
            buffer: DynamicMbox::new(n),
            chan,
            index: 2,
            _phantom: PhantomData,
        };
        mbox.buffer.as_slice_mut()[1] = Self::REQUEST;
        mbox
    }
}

impl<BUFFER: MboxBuffer> MboxContext<Request, BUFFER> {
    #[inline]
    pub fn append(&mut self, tag: Tag) -> Result<usize, ()> {
        tag.append_to(self)
    }

    #[inline]
    fn _push(&mut self, val: u32) -> Result<usize, ()> {
        match self.buffer.as_slice_mut().get_mut(self.index as usize) {
            Some(p) => {
                *p = val;
                self.index += 1;
                Ok(self.index)
            }
            None => Err(()),
        }
    }

    #[inline]
    fn _push_slice(&mut self, data: &[u32]) -> Result<usize, ()> {
        for val in data {
            self._push(*val)?;
        }
        Ok(self.index)
    }

    #[inline]
    fn _push_dummy(&mut self, len: usize) -> Result<usize, ()> {
        for _ in 0..len {
            self._push(0)?;
        }
        Ok(self.index)
    }

    #[inline]
    unsafe fn flush(&self) {
        compiler_fence(Ordering::SeqCst);
        unsafe {
            asm!("dc civac, {}", in(reg) self.buffer.as_slice().as_ptr());
        }
        compiler_fence(Ordering::SeqCst);
    }

    pub fn call(mut self) -> Result<MboxContext<Response, BUFFER>, ()> {
        unsafe {
            self._push(RawTag::End.as_u32())?;
            self.buffer.as_slice_mut()[0] = self.index as u32 * 4;

            self.flush();

            let mbox_addr = self.mbox_addr();

            while (Regs::STATUS.read() & Self::FULL) != 0 {
                Hal::cpu().no_op();
            }

            compiler_fence(Ordering::SeqCst);
            Regs::WRITE.write(mbox_addr);
            compiler_fence(Ordering::SeqCst);

            loop {
                while (Regs::STATUS.read() & Self::EMPTY) != 0 {
                    Hal::cpu().no_op();
                }

                if Regs::READ.read() == mbox_addr {
                    break;
                }
            }

            self.flush();

            if self.buffer.as_slice()[1] == Self::RESPONSE {
                Ok(MboxContext {
                    buffer: self.buffer,
                    chan: self.chan,
                    index: self.index,
                    _phantom: PhantomData,
                })
            } else {
                Err(())
            }
        }
    }
}

impl<BUFFER: MboxBuffer> MboxContext<Response, BUFFER> {
    #[inline]
    #[track_caller]
    pub fn slice(&self) -> &[u32] {
        &self.buffer.as_slice()[..self.index]
    }

    #[inline]
    #[track_caller]
    pub fn response(&self, index: usize) -> u32 {
        self.slice()[index]
    }

    #[inline]
    #[track_caller]
    pub fn response_slice<const M: usize>(&self, index: usize) -> &[u32; M] {
        self.slice()[index..index + M].try_into().unwrap()
    }
}

pub trait MboxContextType {}

pub struct Request;

impl MboxContextType for Request {}

pub struct Response;

impl MboxContextType for Response {}

pub trait MboxBuffer {
    fn as_slice(&self) -> &[u32];

    fn as_slice_mut(&mut self) -> &mut [u32];
}

#[repr(align(16))]
pub struct FixedMbox<const N: usize>([u32; N]);

impl<const N: usize> MboxBuffer for FixedMbox<N> {
    #[inline]
    fn as_slice(&self) -> &[u32] {
        &self.0
    }

    #[inline]
    fn as_slice_mut(&mut self) -> &mut [u32] {
        &mut self.0
    }
}

/// A mailbox buffer the VideoCore can reach: the mailbox takes the ARM
/// address as it is, which the VideoCore sees only in the first 1 GiB.
pub struct DynamicMbox {
    ptr: core::ptr::NonNull<u32>,
    len: usize,
}

impl DynamicMbox {
    const VC_WINDOW: (u64, u64) = (0, 0x4000_0000);

    fn new(len: usize) -> Self {
        let window = crate::mem::PhysRange::new(Self::VC_WINDOW.0, Self::VC_WINDOW.1).unwrap();
        let ptr = crate::mem::MemoryManager::alloc_dma(len * 4, 16, window)
            .expect("no mailbox buffer below 1 GiB");
        Self {
            ptr: ptr.cast(),
            len,
        }
    }
}

impl Drop for DynamicMbox {
    fn drop(&mut self) {
        let _ = unsafe { crate::mem::MemoryManager::free_dma(self.ptr.cast(), self.len * 4) };
    }
}

impl MboxBuffer for DynamicMbox {
    #[inline]
    fn as_slice(&self) -> &[u32] {
        unsafe { core::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }

    #[inline]
    fn as_slice_mut(&mut self) -> &mut [u32] {
        unsafe { core::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
    }
}

#[allow(dead_code)]
#[allow(non_camel_case_types)]
#[derive(Debug, Clone, Copy)]
enum Regs {
    READ = 0x00,
    POLL = 0x10,
    SENDER = 0x14,
    STATUS = 0x18,
    CONFIG = 0x1C,
    WRITE = 0x20,
}

impl Regs {
    #[inline]
    pub fn base_addr() -> usize {
        super::mmio_base() + 0x0000_B880
    }
}

unsafe impl Mmio32 for Regs {
    #[inline]
    fn addr(&self) -> usize {
        Self::base_addr() + *self as usize
    }
}

#[allow(dead_code)]
#[repr(u32)]
#[derive(Debug, Clone, Copy)]
pub enum RawTag {
    End = 0,

    GetBoardRevision = 0x00010002,
    GetSerial = 0x00010004,

    SetPower = 0x00028001,

    GetClockState = 0x00030001,
    SetClockState = 0x00038001,
    GetClockRate = 0x00030002,
    GetMaxClockRate = 0x00030004,
    SetClockRate = 0x00038002,
    GetEdid = 0x00030020,
    /// Asks the VideoCore to load the VL805's firmware after a PCIe reset.
    NotifyXhciReset = 0x00030058,

    GetFb = 0x00040001,
    GetPhysicalWH = 0x00040003,
    SetPhysicalWH = 0x00048003,
    SetVirtualWH = 0x00048004,
    SetDepth = 0x00048005,
    SetPixelOrder = 0x00048006,
    GetPitch = 0x00040008,
    GetVirtualOffset = 0x00040009,
    SetVirtualOffset = 0x00048009,
    GetOverscan = 0x0004000A,
    SetOverscan = 0x0004800A,

    GetPalette = 0x0004000B,
    SetPalette = 0x0004800B,
}

impl RawTag {
    #[inline]
    pub const fn as_u32(&self) -> u32 {
        *self as u32
    }
}

#[allow(dead_code)]
#[repr(u32)]
#[allow(non_camel_case_types)]
#[derive(Debug, Clone, Copy)]
pub enum ClockId {
    EMMC = 0x01,
    UART = 0x02,
    ARM = 0x03,
    CORE = 0x04,
    V3D = 0x05,
    H264 = 0x06,
    ISP = 0x07,
    SDRAM = 0x08,
    PIXEL = 0x09,
    PWM = 0x0a,
    HEVC = 0x0b,
    EMMC2 = 0x0c,
    M2MC = 0x0d,
    PIXEL_BVB = 0x00e,
}

#[allow(dead_code)]
pub enum Tag<'a> {
    GetBoardRevision,
    SetPower(PowerDevice, PowerState),
    SetClockRate(ClockId, u32, u32),
    GetMaxClockRate(ClockId),
    GetPhysicalWH,
    SetPhysicalWH(u32, u32),
    SetVirtualWH(u32, u32),
    GetVirtualOffset,
    SetVirtualOffset(u32, u32),
    SetDepth(u32),
    SetPixelOrder(PixelOrder),
    GetFb(u32),
    GetPitch,
    GetEdid(u32),
    GetOverscan,
    SetOverscan(u32, u32, u32, u32),
    GetPalette,
    SetPalette(&'a [u32; 256]),
    /// The PCI address of the VL805, encoded bus << 20 | slot << 15 | func << 12.
    NotifyXhciReset(u32),
}

impl Tag<'_> {
    #[inline]
    const fn info(&self) -> (RawTag, u32) {
        match self {
            Tag::GetBoardRevision => (RawTag::GetBoardRevision, 4),
            Tag::SetPower(_, _) => (RawTag::SetPower, 8),
            Tag::SetClockRate(_, _, _) => (RawTag::SetClockRate, 12),
            Tag::GetMaxClockRate(_) => (RawTag::GetMaxClockRate, 8),
            Tag::GetPhysicalWH => (RawTag::GetPhysicalWH, 8),
            Tag::SetPhysicalWH(_, _) => (RawTag::SetPhysicalWH, 8),
            Tag::SetVirtualWH(_, _) => (RawTag::SetVirtualWH, 8),
            Tag::GetVirtualOffset => (RawTag::GetVirtualOffset, 8),
            Tag::SetVirtualOffset(_, _) => (RawTag::SetVirtualOffset, 8),
            Tag::SetDepth(_) => (RawTag::SetDepth, 4),
            Tag::SetPixelOrder(_) => (RawTag::SetPixelOrder, 4),
            Tag::GetFb(_) => (RawTag::GetFb, 8),
            Tag::GetPitch => (RawTag::GetPitch, 4),
            Tag::GetOverscan => (RawTag::GetOverscan, 16),
            Tag::SetOverscan(_, _, _, _) => (RawTag::SetOverscan, 16),
            Tag::GetEdid(_) => (RawTag::GetEdid, 136),
            Tag::GetPalette => (RawTag::GetPalette, 1024),
            Tag::SetPalette(_) => (RawTag::SetPalette, 1032),
            Tag::NotifyXhciReset(_) => (RawTag::NotifyXhciReset, 4),
        }
    }

    pub fn append_to<BUFFER: MboxBuffer>(
        &self,
        slice: &mut MboxContext<Request, BUFFER>,
    ) -> Result<usize, ()> {
        let (tag, len1) = self.info();
        let new_len = slice.index + (len1 as usize + 3) / 4 + 3;

        slice._push(tag.as_u32())?;
        slice._push(len1)?;
        let result = slice._push(0)?;

        let index = match self {
            Tag::GetBoardRevision => slice._push_dummy(1),
            Tag::SetPower(device, state) => slice._push_slice(&[*device as u32, state.bits()]),
            Tag::SetClockRate(x, y, z) => slice._push_slice(&[*x as u32, *y, *z]),
            Tag::GetMaxClockRate(x) => slice._push_slice(&[*x as u32, 0]),
            Tag::SetPhysicalWH(x, y) => slice._push_slice(&[*x, *y]),
            Tag::SetVirtualWH(x, y) => slice._push_slice(&[*x, *y]),
            Tag::SetVirtualOffset(x, y) => slice._push_slice(&[*x, *y]),
            Tag::SetDepth(x) => slice._push(*x),
            Tag::SetPixelOrder(x) => slice._push(*x as u32),
            Tag::GetFb(x) => slice._push_slice(&[*x, 0]),
            Tag::GetPhysicalWH => slice._push_dummy(2),
            Tag::GetVirtualOffset => slice._push_dummy(2),
            Tag::GetPitch => slice._push_dummy(1),
            Tag::GetOverscan => slice._push_dummy(4),
            Tag::SetOverscan(a, b, c, d) => slice._push_slice(&[*a, *b, *c, *d]),
            Tag::GetEdid(x) => slice._push(*x).and_then(|_| slice._push_dummy(33)),
            Tag::GetPalette => slice._push_dummy(256),
            Tag::NotifyXhciReset(address) => slice._push(*address),
            Tag::SetPalette(data) => slice
                ._push_slice(&[0, 256])
                .and_then(|_| slice._push_slice(*data)),
        }?;

        assert_eq!(new_len, index);

        Ok(result)
    }
}

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerDevice {
    UsbHcd = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerState {
    on: bool,
    wait: bool,
}
impl PowerState {
    pub const ON_WAIT: Self = Self {
        on: true,
        wait: true,
    };
    const fn bits(self) -> u32 {
        (self.on as u32) | ((self.wait as u32) << 1)
    }
}

/// Powers the USB controller and verifies the firmware response.
pub fn power_usb_hcd() -> Result<(), ()> {
    let mut request = Mbox::PROP.fixed::<8>();
    let response_index = request.append(Tag::SetPower(PowerDevice::UsbHcd, PowerState::ON_WAIT))?;
    let response = request.call()?;
    let values = response.response_slice::<2>(response_index);
    if values[0] == PowerDevice::UsbHcd as u32 && values[1] & 1 != 0 && values[1] & 2 == 0 {
        Ok(())
    } else {
        Err(())
    }
}

/// Asks the firmware to (re)load the VL805's firmware.
///
/// After a PCIe reset the VL805 on a Raspberry Pi 4 or 400 has no firmware
/// unless it has its own EEPROM, and the VideoCore holds both the blob and the
/// loader.  Linux's `reset-raspberrypi` driver does exactly this, with the
/// device hard-wired at 01:00.0, then waits up to a millisecond.
pub fn notify_xhci_reset(pci_address: u32) -> Result<(), ()> {
    let mut request = Mbox::PROP.fixed::<8>();
    request.append(Tag::NotifyXhciReset(pci_address))?;
    request.call()?;
    Ok(())
}

#[allow(unused)]
#[repr(u32)]
#[derive(Debug, Copy, Clone)]
pub enum PixelOrder {
    BGR = 0,
    RGB = 1,
}

/// The board revision code from the firmware (`None` if the firmware did not answer it)
pub fn board_revision() -> Option<u32> {
    let mut request = Mbox::PROP.fixed::<8>();
    let response_index = request.append(Tag::GetBoardRevision).ok()?;
    let response = request.call().ok()?;
    // The tag's request/response code: bit 31 is set when the firmware has answered
    let code = response.response(response_index - 1);
    (code & 0x8000_0000 != 0).then(|| response.response(response_index))
}

/// The highest rate the firmware may set the clock to (`None` if the firmware did not answer it)
pub fn max_clock_rate(clock: ClockId) -> Option<u32> {
    let mut request = Mbox::PROP.fixed::<9>();
    let response_index = request.append(Tag::GetMaxClockRate(clock)).ok()?;
    let response = request.call().ok()?;
    let code = response.response(response_index - 1);
    (code & 0x8000_0000 != 0).then(|| response.response(response_index + 1))
}
