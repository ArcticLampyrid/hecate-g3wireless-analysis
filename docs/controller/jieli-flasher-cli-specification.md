---
type: article
title: "Cross-Platform Jieli Flasher CLI"
local: false
description: "Cross-platform Rust library and CLI (jieli-flasher) for Jieli UFW inspection and UBOOT1.00 SCSI flash programming."
tags:
  - jieli
  - rust
  - flashing
  - ufw
  - uboot100
  - bot-scsi
  - usbip
eager: short
---

# Cross-Platform Jieli Flasher CLI

## 1. Scope and device selection

`jieli-flasher/` is a standalone member of the `hecate-g3wireless-controller` Cargo workspace (see [[controller/controller-technical-architecture.md|Cross-platform controller]]). It implements a pure-Rust library and CLI for inspecting new-format Jieli `.ufw` packages and programming `UBOOT1.00` USB mass-storage bootloaders across 17 loader families: `BR21`, `BR22`, `BR23`, `BR25`, `BR27`, `BR28`, `BR29`, `BR30`, `BR36`, `BR50`, `BD19`, `BD29`, `BD47`, `BD49`, `WL80`, `WL82`, and `WL83`.

The crate embeds RAM loaders from `resources/loaders/*.bin` and contains no product, model, or firmware package definitions. It selects the loader family strictly from the live target's standard SCSI `INQUIRY` vendor field (for example `BR28`) and the package CPU tag—never from USB VID/PID, model name, or serial number.

## 2. CLI subcommands

All commands emit JSON on `stdout`, write progress and diagnostics to `stderr`, and exit `1` on command failure or `2` on argument error. Full CLI options and JSON field schemas live in [hecate-g3wireless-controller/jieli-flasher/README.md](../../hecate-g3wireless-controller/jieli-flasher/README.md).

| Subcommand | Purpose | Key behavior |
|---|---|---|
| `list` | Enumerate USB-backed SCSI devices | Scans `/sys/class/scsi_generic` + `/sys/class/block` (Linux) or `PhysicalDriveN` with `BusTypeUsb` (Windows). Uses read-only `SG_IO` `INQUIRY` on Linux, falling back to `kernel-cache` sysfs/descriptor strings on `EACCES`. |
| `inspect <ufw>` | Validate and describe a `.ufw` package offline | Reports `chip`, `image_size`, `entries` integrity, `variants`, `compatible_families`, and `eoffset`. Rejects encrypted members as not decoded. |
| `flash --device <dev> --ufw <file>` | Program one explicitly selected `UBOOT1.00` target | Uploads and executes the embedded RAM loader, checks `FC 85`/`FC 86` identity, selects the image from alignment + SPI NOR JEDEC ID, erases, programs, CRC-verifies, and requests `FC 0C` reset. |

## 3. Cross-platform BOT/SCSI backends and library layout

| Module | Responsibility |
|---|---|
| `ufw` | Bounds-checked [[firmware/jieli-ufw-container-format.md|UFW container]] and JLFS parsing, package preparation, image selection, and `inspect_ufw` |
| `loaders` | Embedded 17-family RAM loader catalog (`loaders::Family` fields encode per-family differences) |
| `plan` | Typed `FlashOp` planner and single-session `flash_package` programmer (no retry on erase/write/reset) |
| `scsi` | `ScsiTransport` trait (exact-length CDB + one-direction `DataPhase`), native `SG_IO` (Linux) and `IOCTL_SCSI_PASS_THROUGH_DIRECT` (Windows), discovery, and scripted mock |
| `codec` | CRCs, [[protocol/uboot-protocol.md|UBOOT1.00]] CDB coding, handshake, and payload coding |

## 4. Safety gates and limits

- **Container bounds:** Preparation rejects directories with more than 64 entries or more than 32 MiB of aggregate entry data, rejects image entries above 4 MiB, and checks every selectable variant against 256-byte-aligned planner geometry (8 KiB to 4 MiB).
- **Pre-erase identity and dry-run gates:** `--vid` / `--pid` verify loader-reported `FC 86` product IDs before any erase; `--inspect-only` uploads the RAM loader and checks identity/plan without erasing, writing, or resetting; `--download-only` skips the final `FC 0C` reset; `--erase-extend` extends erase to `FC 0A`-derived NOR capacity; `--footer none|dll22` and `--dual-app` / `--dual-uboot` control official layout expansion.
- **No-retry failure handling:** Failures never trigger a reset; a failure after family acceptance returns `JieliError::FlashFailure` whose `partial_report()` preserves the session state (including `flash_verified: true` if only the final reset acknowledgement failed).
- **Acceptance testing:** End-to-end multi-family acceptance runs against OS-visible targets in the [[usbip/synthetic-usbip-lab.md|synthetic USB/IP lab]].

For the underlying firmware mechanics, see [[firmware/jieli-bootloader-and-sram-loader.md|Jieli bootloader and SRAM loader]] and [[firmware/jieli-flash-programming-pipeline.md|Jieli flash programming pipeline]].
