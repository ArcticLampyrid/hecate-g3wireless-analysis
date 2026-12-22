---
type: article
title: "Jieli Bootloader Entry, Discovery, and SRAM Loader Handoff"
local: false
description: "Bootloader entry into UBOOT1.00, host SCSI/volume discovery, and SRAM loader handoff."
tags:
  - jieli
  - bootloader
  - uboot100
  - bot-scsi
  - br28
  - sh55
  - flashing
  - windows
eager: off
---

## Overview

Before any flash erase or write occurs, the host updater transitions the target into the `4C4A:3442` (`UBOOT1.00`) USB Mass Storage Bulk-Only Transport (BOT) bootloader, discovers the SCSI target, and uploads a two-stage SRAM loader (`usb.bin` / `ota.bin` / family `LOADER` resource) plus runtime configuration. Once the SRAM loader executes, the host proceeds to image selection and flash programming as described in [[firmware/jieli-flash-programming-pipeline.md|Jieli flash programming pipeline]] over the [[protocol/uboot-protocol.md|Jieli UBOOT protocol]].

## 1. Bootloader Entry Paths (`enter_uboot_mode`)

A Jieli target enters `UBOOT1.00` (`4C4A:3442`) through either an application-initiated HID command or a forced maskrom fallback:

- **HID `Enter Firmware Upgrade Mode`:** Sending the main-channel upgrade-entry command ([[protocol/hecate-hid-protocol.md|HECATE HID protocol]]) transitions either device from its normal composite audio/HID personality (`35BB:A21F` or `35BB:A220`) into `4C4A:3442`. Because both paths tear down the running application, neither returns an application-level HID reply.
- **Forced maskrom / blank flash:** When SPI NOR flash is blank or fails boot validation, the Jieli mask ROM falls back directly to `UBOOT1.00` (`4C4A:3442`) on USB reset without requiring an application-level HID command.

```text
enter_uboot_mode(target):
    send_hid_enter_upgrade_mode(target)
    if target == dongle:
        log("mbz_usb_hid_in_usb_updata")
        call_low_address_boot_helper()          # ROM-side helper; application RAM torn down immediately
        spin_until_reset()
    if target == headset:
        schedule_one_shot(1000 ms, boot_state_wrapper)

boot_state_wrapper():                           # executes from SRAM after 1000 ms
    nvram_set_boot_state(2)                     # mask-ROM helper sets UBOOT boot flag
    hardware_reset()
```

The dongle enters `UBOOT1.00` immediately, whereas the headset schedules a 1,000 ms one-shot timer before invoking the SRAM wrapper that sets the mask-ROM boot state and resets the core.

## 2. Host Storage Discovery and the Identity Waiver

```text
discover_and_program(package, product):
    require JL_loadUfwData(package)                 # sets global UFW-loaded flag (-18 if skipped)
    send_hid_enter_upgrade_mode(product)
    candidates = []

    for letter in C: .. Y:                          # sequential Windows drive-letter scan
        drive = open(letter)
        if not is_usb_bus(drive): continue
        if scsi_inquiry(drive).product != "UBOOT1.00": continue

        (vid, pid) = JL_queryDevicePidVid(drive)    # uploads loader, runs handshake & product check
        if (vid, pid) == product.connect_infos:
            return JL_upgradeDevice(drive, ...)     # product identity confirmed
        candidates.append(drive)

    if candidates and product in skip_verify_upgrade_items:
        return JL_upgradeDevice(candidates[0], ...) # identity check waived: first UBOOT drive wins

    fail(ERR_NO_MATCHING_DRIVE)                     # closes handle without resetting target
```

Key operational rules for host implementations:
1. **Prerequisite state:** `JL_queryDevicePidVid` checks a global package-loaded flag before opening a drive handle and returns `-18` (`ERR_UFW_NOT_LOAD`) if `JL_loadUfwData` has not succeeded.
2. **Optional waiver hazard:** If no `UBOOT1.00` drive matches the expected product VID/PID in `devices/010_g3wirelessthx.json`, `HECATE.exe` consults `skip_verify_upgrade_items.json`. Any product listed there bypasses the product check and flashes the first `UBOOT1.00` USB drive found. Although the bundled file in `HECATE` `1.1.43` does not list the G3 Wireless, a safe reimplementation must never adopt silent identity waivers.
3. **No automatic reset on mismatch:** If `JL_queryDevicePidVid` finishes or rejects a target, the DLL closes the storage handle without sending a reset CDB. The device remains in `4C4A:3442` with the RAM loader active until programmed, explicitly reset, or power-cycled.
4. **Whole-disk vs. mounted-volume access:** A physical `4C4A:3442` target exposes no mounted FAT volume, so `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` fails with `"The device is not ready"`. [[controller/jieli-flasher-cli-specification.md|Cross-platform Jieli flasher]] (`jieli-flasher`) opens `\\.\PhysicalDriveN` (Windows) or `/dev/sgN` (Linux) directly and uses volume extents only when given a drive letter.

## 3. Two-Stage SRAM Loader Deployment and `BR28` Re-Entry

During the plain SRAM upload stage, the host concatenates the family-specific RAM loader (`usb.bin` / `ota.bin`, 22,528 B on `BR28`) with the inner binary `isd_config.ini` ([[firmware/jieli-ufw-container-format.md|Jieli UFW container format]]), zero-padded to a 512-byte boundary (23,040 B total), and uploads it to SRAM before issuing the execute CDB.

In the official Windows workflow, `HECATE.exe` calls `JL_queryDevicePidVid` (which uploads and runs the 23,040-byte `BR28` RAM loader + config to read the product identity) and then calls `JL_upgradeDevice` (which uploads and executes the same RAM loader a **second** time without an intervening reset). Disassembly of the resident `uboot.boot` stage-1 bootloader and the `BR28` RAM loader explains why re-uploading works seamlessly:

```text
 0x00100000 ┌──────────────────────────────┐
            │ resident BR28 UBOOT (16 KiB) │  survives application reset
 0x00104000 ├──────────────────────────────┤
            │ unallocated SRAM gap         │
 0x00120000 ├──────────────────────────────┤
            │ uploaded RAM loader + config │  23,040 B, executes from 0x00120000
 0x00126C00 ├──────────────────────────────┤
            │ loader BSS                   │
            └──────────────────────────────┘
```

1. **Disjoint SRAM regions:** The resident stage-1 UBOOT runs at `0x00100000..0x00103FFF`, whereas the uploaded RAM loader links at `0x00120000` and zeroes only its own BSS above `0x00125800`.
2. **Resident MSC hook:** The running RAM loader installs a USB Mass Storage hook that recognizes plain RAM-stage write CDBs, delegates the memory writes through the resident UBOOT storage handler, and jumps back to `0x00120000` on the execute CDB.

Because other Jieli chip families place their resident UBOOT and RAM loader at different SRAM offsets, `jieli-flasher` performs optional `--vid`/`--pid` verification and flash programming within a **single** loader session, avoiding redundant loader re-entry while remaining wire-compatible with the programming phase.

## Appendix: Target Binaries, Versions, and Key Addresses

| Artifact | Version | Size | SHA-256 |
|---|---|---:|---|
| `HECATE.exe` | `1.1.43` (image base `0x140000000`) | 28,632,576 B | `f6f3189e1a99ad3fe5e8334b2ba8943679b3b4ea7e224822b73bd43a66c7f92d` |
| `jl_firmware_upgrade_x64_installed.dll` | `2.2` (image base `0x180000000`) | 734,240 B | `fc5ad455aabc8d2a66647cfe1e3997766717e5aaa96f7601f167dced5715e0b1` |

### `jl_firmware_upgrade_x64_installed.dll` (image base `0x180000000`)

| Reconstructed symbol | Address | Role |
|---|---|---|
| `JL_queryDevicePidVid` | `0x18000A510` (UFW-loaded flag `0x18004B770`) | Uploads loader and extracts product VID/PID |

### `HECATE.exe` (image base `0x140000000`) and Firmware Handoff

| Reconstructed symbol | Address | Role |
|---|---|---|
| `GetDriveLetter` | `0x1401C1070` (caller `0x1401BF700`–`0x1401C2270`) | Sequential `C:..Y:` USB `UBOOT1.00` scan |
| `check_or_waive_identity` | `0x1401C1400`–`0x1401C1B90` (waiver load `0x1401C18A0`) | Matches `connect_infos` or consults `skip_verify_upgrade_items.json` |
| Dongle `enter_uboot_mode` | `0x060046E6`–`0x06004714` → `0x0600498A` (helper `0x0011304C`) | Immediate dongle transition to `4C4A:3442` |
| Headset `enter_uboot_mode` | `0x060127BA` (timer `0x06012A38`, SRAM wrapper `0x0014B84C`) | 1,000 ms delayed headset transition via `nvram_set_boot_state(2)` (`0x0001FDF0`) |
| `BR28` resident UBOOT & loader | UBOOT `0x00100000..0x00103FFF`; loader `0x00120000..0x00126C00` | Disjoint SRAM regions; loader MSC re-entry hook at `0x001200AB6` |
