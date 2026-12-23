//! MiniOS Execution Environment

use core::fmt;
use core::iter::Iterator;
use core::mem::MaybeUninit;
use core::ops::Range;
#[cfg(not(test))]
use core::panic::PanicInfo;
use core::ptr::NonNull;
use core::time::Duration;

pub use bootprot::PlatformType;
use guid::Guid;

use crate::io::fonts;
use crate::io::graphics::display::FbDisplay8;
use crate::io::graphics::fbcon::FbCon;
use crate::io::graphics::{GraphicsOutputDevice, PreferredGraphicsMode};
use crate::io::tty::{SimpleTextInput, SimpleTextOutput};
use crate::mem::MemoryManager;
use crate::null::NullTty;
use crate::platform::*;
use crate::task::event::{Event, PollResult};
use crate::*;

static mut SYSTEM: MaybeUninit<System> = MaybeUninit::zeroed();
// This environment currently runs services on one foreground core.  Avoid an
// atomic RMW here: before the MMU establishes Normal-memory attributes,
// AArch64 exclusive accesses to RAM raise a data abort on real Raspberry Pis.
static mut SERVICES_POLLING: bool = false;

static mut NULL: NullTty = NullTty {};

/// MiniOS Execution Environment
pub struct System {
    info: SsblInfo,
    config_table: Vec<ConfigurationTableEntry>,

    stdin: NonNull<dyn SimpleTextInput>,
    stdout: NonNull<dyn SimpleTextOutput>,
    console_controller: ConsoleController,

    device_tree: Option<fdt::DeviceTree<'static>>,
    services: ServiceRegistry,
}

/// A bounded background service. Implementations must return promptly and must
/// not register or remove services while they are being polled.
pub trait SystemService {
    fn poll(&mut self) -> Result<(), ServiceError>;

    /// Stops the device's DMA and interrupts before another OS takes over,
    /// without allocating or freeing. Services that own no DMA have nothing
    /// to do.
    fn quiesce(&mut self) -> Result<(), ServiceError> {
        Ok(())
    }

    /// Returns true when the service cannot make progress while the CPU is
    /// asleep waiting for an interrupt.
    fn requires_continuous_polling(&self) -> bool {
        false
    }

    /// Writes a human-readable report of the service's state.
    fn describe(&self, _out: &mut dyn core::fmt::Write) -> core::fmt::Result {
        Ok(())
    }

    /// The USB bus this service drives, if it is one.
    #[cfg(feature = "usb")]
    fn usb_bus(&self) -> Option<&dyn crate::io::usb::inventory::UsbBus> {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceError {
    Failed,
    Busy,
}

#[derive(Default)]
struct ServiceRegistry {
    services: Vec<Box<dyn SystemService>>,
    polling: bool,
    failures: u64,
    /// Quiesced for the handoff; no longer polled
    stopped: bool,
}

impl ServiceRegistry {
    fn register(&mut self, service: Box<dyn SystemService>) -> Result<(), ServiceError> {
        if self.polling {
            return Err(ServiceError::Busy);
        }
        self.services.push(service);
        Ok(())
    }

    fn poll(&mut self) {
        if self.polling || self.stopped {
            return;
        }
        self.polling = true;
        for service in &mut self.services {
            if service.poll().is_err() {
                self.failures = self.failures.saturating_add(1);
            }
        }
        self.polling = false;
    }

    fn requires_continuous_polling(&self) -> bool {
        self.services
            .iter()
            .any(|service| service.requires_continuous_polling())
    }

    fn describe(&self, out: &mut dyn core::fmt::Write) -> core::fmt::Result {
        for service in &self.services {
            service.describe(out)?;
        }
        Ok(())
    }

    #[cfg(feature = "usb")]
    fn usb_buses(&self) -> Vec<crate::io::usb::inventory::BusSnapshot> {
        self.services
            .iter()
            .filter_map(|service| service.usb_bus())
            .enumerate()
            .map(|(index, bus)| crate::io::usb::inventory::BusSnapshot {
                number: index + 1,
                controller: bus.controller(),
                devices: bus.devices(),
            })
            .collect()
    }

    /// Quiesces every service, even after one fails, and stops polling.
    fn quiesce(&mut self) -> Result<(), ServiceError> {
        if self.stopped {
            return Ok(());
        }
        self.stopped = true;
        let mut result = Ok(());
        for service in &mut self.services {
            if let Err(err) = service.quiesce() {
                result = Err(err);
            }
        }
        if result.is_err() {
            // Tried again on the next call; a stopped device stays stopped
            self.stopped = false;
        }
        result
    }
}

/// Configuration table entry
#[repr(C)]
#[derive(Debug, Clone)]
pub struct ConfigurationTableEntry {
    pub guid: Guid,
    pub address: NonNullPhysicalAddress,
}

impl System {
    pub const DEFAULT_STDOUT_ATTRIBUTE: u8 = 0x07;

    /// Initialize with SSBL info
    #[inline]
    pub unsafe fn init(info: &SsblInfo, arg: usize, main: fn() -> ()) -> ! {
        unsafe {
            let env = System {
                info: info.clone(),
                config_table: Vec::new(),
                stdin: NonNull::new(&raw mut NULL).unwrap(),
                stdout: NonNull::new(&raw mut NULL).unwrap(),
                console_controller: ConsoleController::new(),
                device_tree: None,
                services: ServiceRegistry::default(),
            };

            (&mut *(&raw mut SYSTEM)).write(env);

            MemoryManager::init();

            CurrentPlatform::init(arg);
        }
        Self::_init(main)
    }

    /// Initialize with device tree blob
    #[cfg(feature = "device_tree")]
    #[inline]
    pub unsafe fn init_dt(dtb: usize, arg: usize, main: fn() -> ()) -> ! {
        unsafe {
            let mut shared = System {
                info: SsblInfo {
                    platform_type: PlatformType::DeviceTree,
                    bios_boot_drive: BiosDriveSpec(0),
                    x86_real_memory_size: 0,
                    reserved: 0,
                    start_conventional_memory: 0,
                    conventional_memory_size: 0,
                },
                config_table: Vec::new(),
                stdin: NonNull::new(&raw mut NULL).unwrap(),
                stdout: NonNull::new(&raw mut NULL).unwrap(),
                console_controller: ConsoleController::new(),
                device_tree: None,
                services: ServiceRegistry::default(),
            };
            shared.device_tree = fdt::DeviceTree::parse(dtb as *const u8).ok();
            (&mut *(&raw mut SYSTEM)).write(shared);

            let dt = Self::device_tree().unwrap();

            CurrentPlatform::init_dt_early(&dt, arg);

            MemoryManager::init_dt(&dt, |builder| {
                CurrentPlatform::dt_memory_in_use(&dt, builder)
            });

            if let Some(dt) = NonNullPhysicalAddress::from_ptr(dt.as_ptr()) {
                System::add_config_table_entry(&fdt::DTB_TABLE_GUID, dt);
            }

            CurrentPlatform::init(arg);
        }
        Self::_init(main)
    }

    /// Initialize in UEFI environment
    #[cfg(feature = "uefi")]
    #[inline]
    pub unsafe fn init_uefi(arg: usize, main: fn() -> ()) -> ! {
        unsafe {
            let shared = System {
                info: SsblInfo {
                    platform_type: PlatformType::UefiNative,
                    bios_boot_drive: BiosDriveSpec(0),
                    x86_real_memory_size: 0,
                    reserved: 0,
                    start_conventional_memory: 0,
                    conventional_memory_size: 0,
                },
                config_table: Vec::new(),
                stdin: NonNull::new(&raw mut NULL).unwrap(),
                stdout: NonNull::new(&raw mut NULL).unwrap(),
                console_controller: ConsoleController::new(),
                device_tree: None,
                services: ServiceRegistry::default(),
            };
            (&mut *(&raw mut SYSTEM)).write(shared);

            CurrentPlatform::init(arg);
        }
        Self::_init(main)
    }

    #[inline(always)]
    fn _init(main: fn() -> ()) -> ! {
        main();

        panic!("The system has halted");
    }

    #[inline]
    fn shared<'a>() -> &'a Self {
        unsafe { (&*(&raw mut SYSTEM)).assume_init_ref() }
    }

    #[inline]
    unsafe fn shared_mut<'a>() -> &'a mut Self {
        unsafe { (&mut *(&raw mut SYSTEM)).assume_init_mut() }
    }

    /// Returns boot information
    #[inline]
    pub fn boot_info<'a>() -> &'a SsblInfo {
        let shared = Self::shared();
        &shared.info
    }

    /// Returns boot information (mutable)
    #[inline]
    pub unsafe fn boot_info_mut<'a>() -> &'a mut SsblInfo {
        unsafe {
            let shared = Self::shared_mut();
            &mut shared.info
        }
    }

    /// Returns current platform type
    #[inline]
    pub fn platform_type() -> PlatformType {
        Self::boot_info().platform_type
    }

    /// Returns device tree if available
    #[inline]
    pub fn device_tree<'a>() -> Option<&'a fdt::DeviceTree<'a>> {
        if cfg!(feature = "device_tree") {
            let shared = Self::shared();
            shared.device_tree.as_ref()
        } else {
            None
        }
    }

    /// Stops the background services' DMA before control passes to another OS.
    ///
    /// Call this before [`MemoryManager::finalize_map`]. The display keeps
    /// what it shows. An error means that some device could not be confirmed
    /// stopped: the handoff must not go ahead.
    pub fn prepare_exit() -> Result<(), ServiceError> {
        unsafe {
            if SERVICES_POLLING {
                return Err(ServiceError::Busy);
            }
            Self::shared_mut().services.quiesce()
        }
    }

    /// Ends MiniOS before control passes to another OS.
    ///
    /// Runs [`Self::prepare_exit`] if it has not succeeded yet, freezes the
    /// memory map if [`MemoryManager::finalize_map`] has not, then lets the
    /// platform stop the rest (interrupts, timers). Nothing is allocated or
    /// freed from here on. If a device cannot be stopped, the system halts
    /// here instead of returning, so that it never jumps to the OS with DMA
    /// still running.
    ///
    /// # Safety
    ///
    /// After calling this function, all minios functions will cease to function.
    /// The code and the stack that jump to the OS must not be in memory the
    /// OS reuses before the jump.
    pub unsafe fn exit_minios() {
        unsafe {
            if Self::prepare_exit().is_err() {
                println!("exit: a device could not be stopped; halted");
                Hal::cpu().halt();
            }
            MemoryManager::freeze();

            CurrentPlatform::exit();

            *(&mut *(&raw mut SYSTEM)) = MaybeUninit::zeroed();
        }
    }

    /// Resets the system
    pub fn reset_system() {
        CurrentPlatform::reset_system();
    }

    /// Get current stdin
    #[inline]
    pub fn stdin<'a>() -> &'a mut dyn SimpleTextInput {
        unsafe {
            let shared = Self::shared_mut();
            shared.stdin.as_mut()
        }
    }

    /// Get current stdout
    #[inline]
    pub fn stdout<'a>() -> &'a mut dyn SimpleTextOutput {
        unsafe {
            let shared = Self::shared_mut();
            shared.stdout.as_mut()
        }
    }

    /// Returns console controller
    #[inline]
    pub fn conctl<'a>() -> &'a mut ConsoleController {
        unsafe {
            let shared = Self::shared_mut();
            &mut shared.console_controller
        }
    }

    /// Wait for any of the events to be signaled and returns the signaled event.
    #[inline(never)]
    pub fn wait_for_events<'a, 'b, 'c>(
        events: &'a mut [&'b mut Event<'c>],
    ) -> &'a mut &'b mut Event<'c> {
        let index = 'main: loop {
            Self::poll_services();
            for (i, event) in events.iter_mut().enumerate() {
                match event.poll() {
                    PollResult::Ready => {
                        break 'main i;
                    }
                    PollResult::Pending => {}
                }
            }
            if Self::shared().services.requires_continuous_polling() {
                // A polled device has no interrupt with which to wake us.
                // Keep giving services foreground time while an input event
                // is pending instead of sleeping forever in WFI.
                core::hint::spin_loop();
            } else {
                Hal::cpu().wait_for_interrupt();
            }
            Self::poll_services();
        };
        events.get_mut(index).unwrap()
    }

    /// Registers a background service. Registration during polling is rejected.
    pub fn register_service(service: Box<dyn SystemService>) -> Result<(), ServiceError> {
        unsafe {
            if SERVICES_POLLING {
                return Err(ServiceError::Busy);
            }
        }
        unsafe { Self::shared_mut().services.register(service) }
    }

    /// Gives each registered service one bounded foreground polling opportunity.
    pub fn poll_services() {
        unsafe {
            if SERVICES_POLLING {
                return;
            }
            SERVICES_POLLING = true;
            Self::shared_mut().services.poll();
            SERVICES_POLLING = false;
        }
    }

    /// Writes each registered service's state report to `out`.
    pub fn describe_services(out: &mut dyn core::fmt::Write) -> core::fmt::Result {
        unsafe {
            if SERVICES_POLLING {
                return Ok(());
            }
            Self::shared().services.describe(out)
        }
    }

    /// Every USB bus with the devices on it, numbered from 1.
    #[cfg(feature = "usb")]
    pub fn usb_buses() -> Vec<crate::io::usb::inventory::BusSnapshot> {
        unsafe {
            if SERVICES_POLLING {
                return Vec::new();
            }
        }
        Self::shared().services.usb_buses()
    }

    /// True while [`Self::poll_services`] is running a service.  Code that
    /// would otherwise wait for a service to make progress has to fail
    /// instead: the service it is waiting for cannot run until it returns.
    pub fn is_polling_services() -> bool {
        unsafe { SERVICES_POLLING }
    }

    pub fn service_failure_count() -> u64 {
        Self::shared().services.failures
    }

    /// Returns configuration table entries
    #[inline]
    pub fn config_table<'a>() -> &'a [ConfigurationTableEntry] {
        let shared = Self::shared();
        shared.config_table.as_slice()
    }

    /// Finds configuration table entry by GUID
    #[inline]
    pub fn find_config_table_entry(guid: &Guid) -> Option<&'static ConfigurationTableEntry> {
        let shared = Self::shared();
        for entry in &shared.config_table {
            if &entry.guid == guid {
                return Some(entry);
            }
        }
        None
    }

    /// Adds a configuration table entry
    #[inline]
    pub unsafe fn add_config_table_entry(guid: &Guid, address: NonNullPhysicalAddress) {
        unsafe {
            let shared = Self::shared_mut();
            shared.config_table.push(ConfigurationTableEntry {
                guid: *guid,
                address,
            });
        }
    }

    #[inline]
    pub unsafe fn set_stdin(stdin: &'static mut dyn SimpleTextInput) {
        unsafe {
            let shared = Self::shared_mut();
            shared.stdin = NonNull::new_unchecked(stdin);
        }
    }

    #[inline]
    pub unsafe fn set_stdout(stdout: &'static mut dyn SimpleTextOutput) {
        unsafe {
            let shared = Self::shared_mut();
            shared.stdout = NonNull::new_unchecked(stdout);
            shared.console_controller.text_out = NonNull::new_unchecked(stdout);
        }
    }

    #[inline]
    unsafe fn _set_stdout(stdout: &'static mut dyn SimpleTextOutput) {
        unsafe {
            let shared = Self::shared_mut();
            shared.stdout = NonNull::new_unchecked(stdout);
        }
    }

    /// Helper function to convert a duration to timer ticks.
    pub fn duration_to_ticks_helper32(duration: Duration, nanos_per_tick: u32) -> u64 {
        let nanos = duration.subsec_nanos();
        let ticks_nanos = ((nanos + nanos_per_tick - 1) / nanos_per_tick).max(1);

        let ticks_per_sec = (1_000_000_000 / nanos_per_tick) as u64;
        let secs = duration.as_secs();
        let ticks_secs = if secs == 0 {
            0
        } else {
            secs.saturating_mul(ticks_per_sec)
        };

        ticks_secs.saturating_add(ticks_nanos as u64)
    }

    /// Sets graphics mode if the platform recommends graphics mode
    pub fn set_graphics_mode_if_recommended() {
        if CurrentPlatform::recommended_console_mode() == RecommendedConsoleMode::Graphics
            && let Some(mode) = Self::conctl().preferred_graphics_mode()
        {
            let _ = Self::conctl().set_graphics_mode(mode);
        }
    }
}

/// Panic handler
#[cfg(not(test))]
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    let stdout = System::stdout();
    stdout.set_attribute(0xcf);
    println!("{}", info);

    loop {
        Hal::cpu().halt();
    }
}

#[cfg(test)]
mod service_tests {
    use alloc::boxed::Box;
    use alloc::rc::Rc;
    use core::cell::Cell;

    use super::*;

    struct Counter(Rc<Cell<u32>>, bool);
    impl SystemService for Counter {
        fn poll(&mut self) -> Result<(), ServiceError> {
            self.0.set(self.0.get() + 1);
            if self.1 {
                Err(ServiceError::Failed)
            } else {
                Ok(())
            }
        }
    }

    struct Continuous;
    impl SystemService for Continuous {
        fn poll(&mut self) -> Result<(), ServiceError> {
            Ok(())
        }

        fn requires_continuous_polling(&self) -> bool {
            true
        }
    }

    #[test]
    fn one_failure_does_not_skip_other_services() {
        let count = Rc::new(Cell::new(0));
        let mut registry = ServiceRegistry::default();
        registry
            .register(Box::new(Counter(count.clone(), true)))
            .unwrap();
        registry
            .register(Box::new(Counter(count.clone(), false)))
            .unwrap();
        registry.poll();
        assert_eq!(count.get(), 2);
        assert_eq!(registry.failures, 1);
    }

    #[test]
    fn registration_is_rejected_while_polling() {
        let mut registry = ServiceRegistry::default();
        registry.polling = true;
        let count = Rc::new(Cell::new(0));
        assert_eq!(
            registry.register(Box::new(Counter(count, false))),
            Err(ServiceError::Busy)
        );
    }

    struct Quiesce(Rc<Cell<u32>>, bool);
    impl SystemService for Quiesce {
        fn poll(&mut self) -> Result<(), ServiceError> {
            Ok(())
        }
        fn quiesce(&mut self) -> Result<(), ServiceError> {
            self.0.set(self.0.get() + 1);
            if self.1 {
                Err(ServiceError::Failed)
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn every_service_is_quiesced_and_then_not_polled() {
        let count = Rc::new(Cell::new(0));
        let polled = Rc::new(Cell::new(0));
        let mut registry = ServiceRegistry::default();
        registry
            .register(Box::new(Quiesce(count.clone(), true)))
            .unwrap();
        registry
            .register(Box::new(Quiesce(count.clone(), false)))
            .unwrap();
        registry
            .register(Box::new(Counter(polled.clone(), false)))
            .unwrap();
        // One failure is reported, but the others are still stopped
        assert_eq!(registry.quiesce(), Err(ServiceError::Failed));
        assert_eq!(count.get(), 2);
        registry.services.remove(0);
        assert_eq!(registry.quiesce(), Ok(()));
        registry.poll();
        assert_eq!(polled.get(), 0);
    }

    #[test]
    fn continuous_polling_requirement_is_reported() {
        let mut registry = ServiceRegistry::default();
        assert!(!registry.requires_continuous_polling());
        registry.register(Box::new(Continuous)).unwrap();
        assert!(registry.requires_continuous_polling());
    }
}

/// Boot information from Second Stage Boot Loader
#[repr(C)]
#[derive(Debug, Clone)]
pub struct SsblInfo {
    /// Platform type
    pub platform_type: PlatformType,
    /// BIOS boot drive secifier (for x86 PC platforms)
    pub bios_boot_drive: BiosDriveSpec,
    /// Real memory size in paragraphs (for x86 PC platforms)
    pub x86_real_memory_size: u16,
    /// Reserved
    pub reserved: u32,
    /// Start address of conventional memory (from the SSBL; 0 on device tree
    /// platforms, whose memory is only in [`MemoryManager`])
    pub start_conventional_memory: u32,
    /// Size of conventional memory in bytes (from the SSBL; 0 on device tree platforms)
    pub conventional_memory_size: u32,
}

impl SsblInfo {
    #[inline]
    pub fn conventional_memory_range(&self) -> Range<u64> {
        self.start_conventional_memory as u64
            ..(self.start_conventional_memory + self.conventional_memory_size) as u64
    }
}

#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct BiosDriveSpec(pub u8);

impl fmt::Debug for BiosDriveSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "BiosDriveSpec(0x{:02x})", self.0)
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version<'a> {
    versions: u32,
    rel: &'a str,
}

impl Version<'_> {
    #[inline]
    pub const fn new<'a>(maj: u8, min: u8, patch: u16, rel: &'a str) -> Version<'a> {
        let versions = ((maj as u32) << 24) | ((min as u32) << 16) | (patch as u32);
        Version { versions, rel }
    }

    #[inline]
    pub const fn as_u32(&self) -> u32 {
        self.versions
    }

    #[inline]
    pub const fn maj(&self) -> usize {
        ((self.versions >> 24) & 0xFF) as usize
    }

    #[inline]
    pub const fn min(&self) -> usize {
        ((self.versions >> 16) & 0xFF) as usize
    }

    #[inline]
    pub const fn patch(&self) -> usize {
        (self.versions & 0xFFFF) as usize
    }

    #[inline]
    pub const fn rel(&self) -> &str {
        &self.rel
    }
}

impl fmt::Display for Version<'_> {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.rel().len() > 0 {
            write!(
                f,
                "{}.{}.{}-{}",
                self.maj(),
                self.min(),
                self.patch(),
                self.rel(),
            )
        } else if self.patch() > 0 {
            write!(f, "{}.{}.{}", self.maj(), self.min(), self.patch(),)
        } else {
            write!(f, "{}.{}", self.maj(), self.min(),)
        }
    }
}

/// Console Controller
pub struct ConsoleController {
    is_text_mode: bool,
    text_out: NonNull<dyn SimpleTextOutput>,
    graphics_out: Option<Box<dyn GraphicsOutputDevice>>,
    fbcon: Option<FbCon>,
}

impl ConsoleController {
    #[inline]
    const fn new() -> Self {
        Self {
            is_text_mode: true,
            text_out: NonNull::new(&raw mut NULL).unwrap(),
            graphics_out: None,
            fbcon: None,
        }
    }

    /// Set graphics output device.
    #[inline]
    pub fn set_graphics(&mut self, graphics_out: Box<dyn GraphicsOutputDevice>) {
        self.set_text_mode();
        self.graphics_out = Some(graphics_out);
    }

    /// Returns preferred graphics mode if available
    #[inline]
    pub fn preferred_graphics_mode(&self) -> Option<PreferredGraphicsMode> {
        self.graphics_out
            .as_ref()
            .and_then(|g| g.preferred_graphics_mode())
    }

    /// Returns whether the console is in text mode
    #[inline]
    pub const fn is_text_mode(&self) -> bool {
        self.is_text_mode
    }

    /// Returns whether the console is in graphics mode
    #[inline]
    pub const fn is_graphics_mode(&self) -> bool {
        !self.is_text_mode()
    }

    /// Sets text mode
    pub fn set_text_mode(&mut self) {
        if !self.is_text_mode {
            if let Some(graphics) = self.graphics_out.as_mut() {
                graphics.detach();
                unsafe {
                    System::_set_stdout(self.text_out.as_mut());
                }
                self.fbcon = None;
            }
            self.is_text_mode = true;

            System::stdout().reset();
        }
    }

    /// Returns current graphics mode if in graphics mode
    pub fn current_graphics_mode(&self) -> Option<&io::graphics::CurrentMode> {
        (self.is_graphics_mode())
            .then(|| self.graphics_out.as_ref())
            .flatten()
            .map(|v| v.current_mode())
    }

    /// Returns current draw target if in graphics mode
    pub fn current_draw_target(&mut self) -> Option<&mut FbDisplay8> {
        (self.is_graphics_mode())
            .then(|| self.fbcon.as_mut())
            .flatten()
            .map(|v| v.current_fb())
    }

    /// Sets graphics mode by index
    pub fn set_graphics_mode_by_index(&mut self, mode: io::graphics::ModeIndex) -> Result<(), ()> {
        let Some(graphics) = self.graphics_out.as_mut() else {
            return Err(());
        };
        let prev_is_text_mode = self.is_text_mode;
        let prev_graphics_mode = graphics.current_mode().current;

        let mode_info = graphics.modes().get(mode.0).ok_or(())?.clone();
        if !FbDisplay8::is_supported_pixel_format(mode_info.pixel_format) {
            return Err(());
        }

        graphics.set_mode(mode)?;

        unsafe {
            let current_mode = graphics.current_mode();
            let display = match FbDisplay8::from_graphics(current_mode) {
                Some(d) => d,
                None => {
                    // fallback
                    if prev_is_text_mode {
                        System::_set_stdout(self.text_out.as_mut());
                    } else {
                        graphics
                            .set_mode(prev_graphics_mode)
                            .expect("Failed to restore previous graphics mode");
                    }
                    return Err(());
                }
            };

            System::_set_stdout(&mut *(&raw mut NULL));

            let font = fonts::preferred_font_for(
                current_mode.info.width as u32,
                current_mode.info.height as u32,
            );
            let mut fbcon = FbCon::new(display, font);
            fbcon.set_framebuffer_scroll(graphics.framebuffer_scroll());
            if let Some(sync) = graphics.framebuffer_sync() {
                fbcon.set_framebuffer_sync(
                    sync,
                    current_mode.fb.as_usize(),
                    current_mode.info.bytes_per_scanline as usize,
                );
            }
            self.fbcon = Some(fbcon);

            // SAFETY: to avoid lifetime
            System::_set_stdout(core::mem::transmute(
                self.fbcon.as_mut().unwrap() as &mut dyn SimpleTextOutput
            ));
        }

        self.is_text_mode = false;

        System::stdout().reset();

        Ok(())
    }

    /// Finds graphics mode index by resolution and pixel format
    pub fn find_graphics_mode(
        &self,
        mode: PreferredGraphicsMode,
    ) -> Option<io::graphics::ModeIndex> {
        let graphics = self.graphics_out.as_ref()?;
        for (index, item) in graphics.modes().iter().enumerate() {
            if item.width == mode.width
                && item.height == mode.height
                && item.pixel_format == mode.pixel_format
            {
                return Some(io::graphics::ModeIndex(index));
            }
        }
        None
    }

    /// Sets the best graphics mode matching the given criteria
    #[inline]
    pub fn set_graphics_mode(&mut self, mode: PreferredGraphicsMode) -> Result<(), ()> {
        let mode = self.find_graphics_mode(mode).ok_or(())?;
        self.set_graphics_mode_by_index(mode)
    }

    /// Sets the best graphics mode from the given list of candidates.
    /// The candidates should be ordered by priority.
    pub fn set_graphics_mode_from_list(
        &mut self,
        candidates: &[PreferredGraphicsMode],
    ) -> Result<usize, ()> {
        for (i, mode) in candidates.iter().copied().enumerate() {
            if let Some(mode) = self.find_graphics_mode(mode) {
                match self.set_graphics_mode_by_index(mode) {
                    Ok(()) => return Ok(i),
                    Err(()) => continue,
                }
            }
        }
        Err(())
    }
}
