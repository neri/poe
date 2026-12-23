# 🧸 The POE project 🧸

* An Experimental Project for Early OS Development.

## POE is Not an Operating System

* The main functions operate in Supervisor mode.
* No multitasking
* Minimal memory protection
* The system will stop when an exception occurs.
* In UEFI environments, `ExitBootServices` is not called until POE is exited.

## Platforms

* risc-v
  * rv32imac virt machine
  * rv64gc virt machine
  * StarFive VisionFive 2
  * Milk-V Duo & Duo 256M
* x86
  * IBM PC Compatible
  * NEC PC-98 Series Computer
  * Fujitsu FM TOWNS
  * UEFI (x86-64)
* arm64
  * virt machine
  * Raspberry Pi 3 & 4, Cardputer Zero
  * RK3399 Chromebook (ASUS Chromebook Flip C101PA)

* **NOTE**: It may not work or may need to be adjusted as it has not been fully verified on actual hardware.

## Status

✅ implemented / ❌ not yet / — not applicable

### RISC-V

| Feature           |      virt      | VisionFive 2 | Milk-V Duo | Milk-V Duo 256M |
| ----------------- | :------------: | :----------: | :--------: | :-------------: |
| Boot              |       ✅        |      ✅       |     ✅      |        ✅        |
| Serial console    |     ✅ SBI      |    ✅ SBI     |   ✅ SBI    |      ✅ SBI      |
| Graphical console |  ✅ VirtIO GPU  |    ✅ HDMI    |     ❌      |        ❌        |
| Keyboard          |     ✅ USB      |    ✅ USB     |   ✅ USB    |      ✅ USB      |
| Timer             |       ✅        |      ✅       |     ✅      |        ✅        |
| Panic handler     |       ✅        |      ✅       |     ✅      |        ✅        |
| Block device      | ✅ USB / VirtIO | ✅ USB / SD  | ✅ USB / SD |   ✅ USB / SD   |

### x86

| Feature           |  PC/AT   | PC-98  | FM TOWNS | UEFI (x86-64) |
| ----------------- | :------: | :----: | :------: | :-----------: |
| Boot              |    ✅     |   ✅    |    ✅     |       ✅       |
| Serial console    | ✅ 16550* |   ❌    |    ❌     |       ❌       |
| Text-mode console |  ✅ CGA   |   ✅    |    ✅     |    ✅ UEFI     |
| Graphical console |  ✅ VESA  | ✅ PEGC |  ✅ SVGA  |     ✅ GOP     |
| Keyboard          |  ✅ PS/2  | ✅ BIOS |    ✅     |    ✅ UEFI     |
| Timer             |  ✅ PIT   | ✅ PIT  |  ✅ PIT   |       ✅       |
| Panic handler     |    ✅     |   ✅    |    ✅     |       ❌       |
| Block device      |  ✅ BIOS  | ✅ BIOS |  ✅ BIOS  |    ✅ UEFI     |

### Arm64

| Feature           |      virt      |  RPi 3/4  |   Cardputer Zero  | Chromebook bob |
| ----------------- | :------------: | :-------: | :---------------: | :------------: |
| Boot              |       ✅        |     ✅     |        ✅         |       ✅        |
| Serial console    |    ✅ PL011     |  ✅ PL011  |     ✅ PL011*     |       ❌        |
| Graphical console |  ✅ VirtIO GPU  | ✅ mailbox |  ✅ Built-in LCD  | ✅ coreboot FB  |
| Keyboard          |     ✅ USB      |   ✅ USB   | ✅ Built-in / USB | ✅ ChromeOS EC  |
| Timer             |       ✅        |     ✅     |        ✅         |       ✅        |
| Panic handler     |       ✅        |     ✅     |        ✅         |       ✅        |
| Block device      | ✅ USB / VirtIO | ✅ USB / SD |    ✅ USB / SD    |       ❌        |

* RV32 virt runs on minisbi, the bundled SBI implementation.
* The PC/AT 16550 serial console is implemented but disabled in the default build.
* On Cardputer Zero, the serial console requires Grove to be set to UART with 5V power enabled before MiniOS starts.
* USB mass storage is read-only; VirtIO block devices and SD cards support reads and writes.
* SD block I/O has been verified on Raspberry Pi 3/4, VisionFive 2, and Milk-V Duo 64M/256M. Raspberry Pi 3/4 also pass QEMU SDSC/SDHC tests.
* Raspberry Pi 5 is not supported.

### Not yet

* [ ] Better memory manager
* [ ] Paging
* [ ] Running after `ExitBootServices` on UEFI
* [ ] Filesystem

## History

### 2025-06-11

* Renewal

### 2021-01-06

* Initial Commit

## License

MIT License

&copy; 2002, 2021 MEG-OS project
