//! Platform dependent module for 64-bit Arm machines with a device tree
//!
//! One kernel image supports the machines below. Devices are discovered from the device tree,
//! and the machine specific parts are used only when the device tree has them.
//!
//! - QEMU virt machine
//! - Raspberry Pi 3 / 4 (`rpi`: peripheral base, UART0 pins and clock, mailbox framebuffer,
//!   local interrupt controller of Raspberry Pi 3, reset through the watchdog),
//!   including M5Stack CardputerZero (CM0; the built-in LCD
//!   in place of HDMI, the built-in keyboard together with UART and USB)
//! - Chromebooks (`cros`: coreboot table, VPD, ChromeOS EC) with RK3399 (`rk3399`: SPI, VOP)
//!
//! Requirements: GICv2, GICv3 or the local interrupt controller of Raspberry Pi 3, Generic Timer.
//! Optional: PL011 UART (the console is discarded without it),
//! framebuffer from the VideoCore mailbox or the coreboot table (the console is shown on it),
//! ChromeOS EC on SPI (display backlight, keyboard as stdin in preference to UART,
//! with the layout from the VPD).

use core::arch::asm;
use core::ffi::c_void;
use core::time::Duration;

use cros::cros_ec::CrosEc;
use rk3399::rk_spi::RkSpi;
use spi::SpiDevice;

use super::{CurrentPlatform, MonotonicTimerPoller, Platform};
use crate::mem::{EarlyMapBuilder, MapError, MemoryType, PhysRange, RegionAttrs};
use crate::*;

pub mod cros;
pub mod dt;
pub mod fb;
pub mod irq;
#[cfg(feature = "usb")]
pub mod pci;
pub mod pl011;
pub mod psci;
pub mod rk3399;
pub mod rpi;
pub mod spi;
pub mod trap;
#[cfg(feature = "usb")]
pub mod xhci_pci;

unsafe extern "C" {
    unsafe static _image_start: c_void;
    unsafe static _end: c_void;
}

impl Platform for CurrentPlatform {
    unsafe fn init_dt_early(dt: &fdt::DeviceTree, _arg: usize) {
        unsafe {
            let is_rpi = rpi::init_early(dt);

            // Without UART, stdin and stdout remain the null device.
            let uart_base = dt::find_reg(dt, &["arm,pl011"], 0).map(|(base, _size)| base);
            if let Some(uart_base) = uart_base {
                let baud_rate = if is_rpi { rpi::init_uart0() } else { None };
                pl011::Pl011::init(uart_base, baud_rate);
                System::set_stdin(pl011::Pl011::shared());
                System::set_stdout(pl011::Pl011::shared());
            }

            trap::init();

            // depthcharge turns off the backlight when it blanks the screen before the handoff
            let backlight = find_cros_ec(dt)
                .map(|ec| ec.set_display_backlight(cros::cros_ec::DEFAULT_BACKLIGHT));

            let boot_info = System::boot_info_mut();
            if is_rpi {
                boot_info.platform_type = PlatformType::RaspberryPi;
            }

            psci::init(dt);

            let irq_info = irq::init(dt);
            irq::enable(arch::gic::IRQ_CNTV);
            arch::timer::GenericTimer::init();

            println!("-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-");
            {
                let currentel: usize;
                asm!("mrs {}, currentel", out(reg)currentel);
                println!("Current EL is EL{}", (currentel & 0xC) >> 2);

                if is_rpi {
                    println!("Machine Type: {:?}", rpi::current_machine_type());
                }
                println!("Model: {}", dt.root().model());
                for item in dt.root().compatible().unwrap() {
                    println!("compatible: {}", item);
                }
                println!("UART: {:08x}", uart_base.unwrap_or_default());
                match backlight {
                    Some(Ok(())) => println!("Backlight: on"),
                    Some(Err(err)) => println!("Backlight: EC error {:?}", err),
                    None => {}
                }
                println!("{}", irq_info);
            }
        }
    }

    unsafe fn dt_memory_in_use(
        dt: &fdt::DeviceTree,
        builder: &mut EarlyMapBuilder,
    ) -> Result<(), MapError> {
        // The boot stack is at the end of the BSS, before `_end`
        let image = PhysRange::new(
            &raw const _image_start as usize as u64,
            &raw const _end as usize as u64,
        )
        .ok_or(MapError::InvalidRange)?;
        builder.add_protected(image, MemoryType::Loader, RegionAttrs::empty())?;

        // Chromebooks: the coreboot table and CBMEM, read later for the VPD
        cros::coreboot::for_each_firmware_region(
            dt,
            |base, size| match PhysRange::from_base_size(base, size)? {
                Some(range) => {
                    builder.add_protected(range, MemoryType::OtherFw, RegionAttrs::FIRMWARE)
                }
                None => Ok(()),
            },
        )?;

        // The firmware screen stays on and is used as the console
        if let Some(fb) = unsafe { firmware_framebuffer(dt) }
            && let Some(range) = PhysRange::from_base_size(fb.base as u64, fb.size() as u64)?
        {
            builder.add_protected(range, MemoryType::Framebuffer, RegionAttrs::FIRMWARE)?;
        }
        Ok(())
    }

    unsafe fn init(_arg: usize) {
        println!("-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-");

        unsafe {
            Hal::cpu().enable_interrupt();

            if let Some(dt) = System::device_tree() {
                #[cfg(feature = "virtio")]
                crate::io::virtio::init(dt);
                #[cfg(feature = "sd")]
                if rpi::is_detected() {
                    if let Err(reason) = rpi::sd::init() {
                        println!("SD disabled: {:?}", reason);
                    }
                }
                // Before USB, which adds USB keyboards on top of the built-in one
                let cardputer = if rpi::is_detected() {
                    rpi::init_cardputer(dt)
                } else {
                    rpi::cardputer::Devices::default()
                };

                #[cfg(feature = "usb")]
                if rpi::current_machine_type() == rpi::MachineType::RaspberryPi3 {
                    if let Err(reason) = rpi::usb::init(dt) {
                        println!("USB disabled: {}", reason);
                    }
                } else if rpi::current_machine_type() == rpi::MachineType::RaspberryPi4 {
                    // Bring the BCM2711's PCIe link up and start USB on the
                    // VL805 (stage 5 of docs/USB_HOST_RPI4_PLAN.md, proven on
                    // a Raspberry Pi 400).  Diagnostic builds first print what
                    // the firmware left behind; the report is what found that
                    // the bootloader hands the bridge over in reset.
                    rpi::pcie::report(dt);
                    if let Err(reason) = rpi::pcie::init_usb(dt) {
                        println!("USB disabled: {}", reason);
                    }
                } else if xhci_pci::is_available(dt) {
                    // Only reported when the machine actually has an xHCI on
                    // its PCI bus, so a board without one stays quiet.
                    // Keyboards on it feed the console like the Pi 4's do.
                    if let Err(reason) = xhci_pci::init(dt) {
                        println!("xHCI disabled: {}", reason);
                    }
                }

                // The keyboard of Chromebooks is used in preference to UART
                if let Some(ec) = find_cros_ec(dt) {
                    cros::install_keyboard(dt, ec);
                }

                GRAPHICS_AVAILABLE = if cardputer.board {
                    // The built-in LCD only, not HDMI. Without the LCD, the console stays on UART.
                    cardputer.lcd
                } else if rpi::is_detected() {
                    rpi::init_graphics();
                    true
                } else {
                    #[cfg(feature = "virtio")]
                    if crate::io::virtio::gpu::available() {
                        true
                    } else {
                        init_firmware_framebuffer(dt)
                    }
                    #[cfg(not(feature = "virtio"))]
                    {
                        init_firmware_framebuffer(dt)
                    }
                };
            }
        }
    }

    unsafe fn exit() {
        // The services have stopped their DMA (`System::exit_minios`). The
        // display keeps scanning out: the firmware framebuffer and the
        // mailbox one are left alone, and the MMU and the data cache are
        // already off, so nothing is left only in the cache. What remains is
        // to stop interrupts reaching this kernel.
        unsafe {
            Hal::cpu().disable_interrupt();
            arch::timer::GenericTimer::stop();
        }
    }

    fn reset_system() -> ! {
        unsafe {
            psci::system_reset();
            // The standard firmware of Raspberry Pi does not provide PSCI
            rpi::reset_system();
        }
        Self::halt();
    }

    fn recommended_console_mode() -> RecommendedConsoleMode {
        if unsafe { GRAPHICS_AVAILABLE } {
            RecommendedConsoleMode::Graphics
        } else {
            RecommendedConsoleMode::None
        }
    }

    #[inline]
    fn monotonic() -> u64 {
        arch::timer::GenericTimer::monotonic()
    }

    #[inline]
    fn create_timer_event(duration: Duration) -> Box<dyn PollingEvent> {
        let timeout = Self::monotonic() + arch::timer::GenericTimer::duration_to_ticks(duration);
        Box::new(MonotonicTimerPoller::Timeout(timeout))
    }
}

/// Whether a graphics output device is registered
static mut GRAPHICS_AVAILABLE: bool = false;

/// Finds the ChromeOS EC on a supported SPI controller.
fn find_cros_ec(dt: &fdt::DeviceTree) -> Option<CrosEc<impl SpiDevice + 'static>> {
    cros::cros_ec::find(dt, |controller, (base, _size), cs| {
        controller
            .is_compatible_with(RkSpi::COMPATIBLE)
            .then(|| RkSpi::new(base, cs))
    })
}

/// Registers the framebuffer set up by the firmware as the graphics output device.
///
/// Returns `false` if there is no framebuffer or its pixel format is not supported.
unsafe fn init_firmware_framebuffer(dt: &fdt::DeviceTree) -> bool {
    let fb = unsafe { firmware_framebuffer(dt) }.filter(|fb| fb.mode_info().is_some());
    let Some(fb) = fb else {
        return false;
    };
    println!(
        "Framebuffer: {:08x} {}x{} stride {} {}bpp",
        fb.base, fb.width, fb.height, fb.stride, fb.bits_per_pixel
    );
    unsafe {
        // The boot loader may have left lines of the framebuffer in the data cache
        arch::cache::dcache_clean_invalidate(fb.base, fb.size());
        // The firmware screen may have been stopped at the handoff
        if let Some(vop) = rk3399::vop::wake_up(dt) {
            println!(
                "VOP: {:08x} standby {} scanout {:08x}",
                vop.base, vop.was_standby, vop.scanout
            );
        }
    }
    fb::FirmwareFb::install(&fb)
}

/// Returns the framebuffer the firmware left on, if any. No heap is used.
unsafe fn firmware_framebuffer(dt: &fdt::DeviceTree) -> Option<fb::Framebuffer> {
    cros::coreboot::find_framebuffer(dt)
        .map(|mut fb| {
            // On Rockchip, the address is not in the coreboot table
            if fb.base == 0 {
                fb.base = unsafe { rk3399::vop::scanout_address(dt) }.unwrap_or(0);
            }
            fb
        })
        .filter(|fb| fb.base != 0)
}

/// Makes the device tree blob written by the boot loader visible with the data cache off.
///
/// depthcharge writes the DTB with the data cache on and turns the cache off before jumping
/// to the OS, so the DTB may still be only in the cache.
/// (Linux does not notice, since it reads the DTB after turning its own cache on.)
/// Call this before parsing the DTB.
pub unsafe fn clean_dtb_cache(dtb: usize) {
    if dtb == 0 || (dtb & 3) != 0 {
        return;
    }
    unsafe {
        arch::cache::dcache_clean_invalidate(dtb, 64);
        let totalsize = u32::from_be(((dtb + 4) as *const u32).read_volatile()) as usize;
        if totalsize > 64 && totalsize <= MAX_DTB_SIZE {
            arch::cache::dcache_clean_invalidate(dtb, totalsize);
        }
    }
}

const MAX_DTB_SIZE: usize = 0x20_0000;

/// Microseconds from the counter, available without the timer interrupt
pub(crate) fn counter_us() -> u64 {
    let cntvct: u64;
    unsafe {
        asm!("isb", "mrs {}, cntvct_el0", out(reg) cntvct);
    }
    let freq = arch::timer::GenericTimer::counter_freq().max(1) as u128;
    (cntvct as u128 * 1_000_000 / freq) as u64
}

fn delay_us(us: u64) {
    let start = counter_us();
    while counter_us().wrapping_sub(start) < us {
        core::hint::spin_loop();
    }
}
