---
type: article
title: "USB Redirection Survey and Operational Workflow"
local: false
description: "USB redirection constraints, route trade-offs, and sing-usbip workflow."
tags:
  - usbip
  - usb
  - linux
  - windows
  - virtualbox
  - qemu
eager: short
---

# USB Redirection Survey and Operational Workflow

## Overview

Analyzing Windows-only device managers and firmware updaters from a Linux workstation requires presenting three USB device personalities to an unmodified Windows 11 guest while preserving their host-classification state, periodic interrupt/isochronous scheduling, and hot bootloader handoff:

| Identity | Personality | Guest software | Redirection requirements |
|---|---|---|---|
| `35BB:A21F` | Composite USB Audio + vendor HID headset | `HECATE.exe`, `ThxV3APO.dll`, USBPcap | Descriptor exchange, HID interrupt endpoints, 1 ms isochronous audio |
| `35BB:A220` | Composite USB Audio + vendor HID 2.4 GHz dongle | `HECATE.exe`, `ThxV3APO.dll`, USBPcap | All of the above, plus preserving the `host_type == 1` classification latched at enumeration |
| `4C4A:3442` | USB Mass Storage Bulk-Only Transport (`UBOOT1.00`) | `jl_firmware_upgrade_x64.dll` | SCSI pass-through, dynamic detachment of `35BB:*` and attachment of `4C4A:3442` mid-session |

This survey evaluates three candidate redirection routes against eight operational constraints and defines the selected `sing-usbip` workflow. For the source-level VirtualBox and `usbip-win2` defects that eliminate direct passthrough and unshimmed hypervisor USB/IP, see [[usbip/virtualbox-usb-passthrough-quirks.md|VirtualBox USB passthrough quirks]]. For the synthetic USB/IP target used in destructive flashing tests, see [[usbip/synthetic-usbip-lab.md|Synthetic USB/IP testing lab]].

## 1. Constraints (C1–C8)

| # | Constraint | Why it exists | Consequence if violated |
|---|---|---|---|
| **C1** | Preserve initial descriptor-length classification (`host_type == 1`) | The dongle and headset latch `host_type` from the first configuration-descriptor read after a bus reset ([[firmware/usb-descriptor-host-classifier.md\|Dongle USB descriptor quirk]]). | Wireless status replies are dropped or vendor HID collections are omitted, triggering a false "firmware too old" error in `HECATE.exe`. |
| **C2** | Preserve 1 ms isochronous and interrupt scheduling | Audio endpoints run 1 ms frames; HID interrupt endpoints require a positive `bInterval`. | Audio dropouts or `-EINVAL` URB failures on every HID interrupt transfer. |
| **C3** | Survive dynamic Mass Storage handoff | Entering upgrade mode detaches `35BB:*` and enumerates `4C4A:3442` while the guest updater polls. | The updater times out before the `UBOOT1.00` storage device appears. |
| **C4** | Keep the guest binaries unmodified | Findings must reflect the shipped Windows application and DLL. | Results cannot be reproduced on a stock installation. |
| **C5** | Keep both host and guest layers observable | Control, audio, and storage traffic must be capturable via `usbmon` and USBPcap. | Redirection-induced drops are misdiagnosed as device bugs. |
| **C6** | Scriptable and reversible lifecycle | Automated tests attach and detach targets repeatedly. | Wedged virtual ports block subsequent runs. |
| **C7** | Avoid custom hypervisor rebuilds | Workarounds should live in user-space shims or scripts rather than a forked VirtualBox binary. | Every host hypervisor update requires rebuilding from source. |
| **C8** | Support live isochronous audio capture | Verifying host APO DSP requires capturing stereo PCM packets on the USB wire. | Signal-processing boundaries remain unproven. |

## 2. Candidate Trade-Off Matrix

| Constraint | Route A: Hypervisor Passthrough (VirtualBox Direct Linux) | Route B: VirtualBox Host USB/IP Backend | Route C: Host `sing-usbip` + Guest `usbip-win2` / Linux `vhci_hcd` |
|---|---|---|---|
| **C1** `host_type == 1` preserved | **No** — forces an unconditional `USBDEVFS_RESET` and swallows guest `SET_CONFIGURATION` | **Yes** — descriptor path preserves host state | **Yes** — descriptors come from the quirk-enumerated Linux host with no reset on attach |
| **C2** 1 ms periodic scheduling | **Yes** — host kernel schedules real endpoints | **No (stock)** — zeroes `u32Interval`; **Yes** with host interval shim | **Yes** — endpoint intervals forwarded intact |
| **C3** Hot UBOOT handoff | **Yes** — persistent filter matches `4C4A:3442` | **Yes** — hypervisor filter re-matches | **Yes** — re-attach the new bus ID via CLI |
| **C4** Unmodified guest binaries | **Yes** | **Yes** | **Yes** — stock signed client driver |
| **C5** Observability | **Yes** | **Yes** | **Yes** — clean guest virtual root hub for USBPcap |
| **C6** Scriptable lifecycle | **Partial** — reset on close | **Partial** — tied to VM config | **Yes** — deterministic CLI attach/detach |
| **C7** Stock hypervisor | **Yes** | **Yes** (with host-side exporter shim) | **Yes** |
| **C8** Live isochronous audio | **Yes** | **Limited** by virtual USB controller | **Yes** — full isochronous URB streaming |

## 3. Selected Architecture and `sing-usbip` Workflow

- **Route C (`sing-usbip` on Linux host + `usbip-win2` in Windows 11 guest, or `vhci_hcd` on Linux)** is the primary route for composite HID/audio analysis, live THX waveform capture, and physical firmware flashing.
- **Route B (VirtualBox USB/IP backend + host `bInterval` shim)** is retained when guest network isolation or zero guest-driver installation is required for HID-only tasks ([[usbip/virtualbox-usb-passthrough-quirks.md|VirtualBox USB passthrough quirks]]).
- **Route A (VirtualBox direct Linux passthrough)** is **excluded** for `35BB:A220` and `35BB:A21F` because it destroys `host_type == 1`, though it remains usable for pure `4C4A:3442` mass-storage sessions.

### `sing-usbip` operational procedure

1. **Inventory the target from sysfs before exporting:** Read `idVendor`, `idProduct`, `serial`, `busnum`, `devnum`, and the cached `descriptors` blob under `/sys/bus/usb/devices/<busid>/`, and record the descriptor SHA-256 so a later session can prove it saw the same personality.
2. **Ensure the host quirk is active:** Verify `usbcore.quirks=35bb:a220:r,35bb:a21f:r` (or `2d99:a101:k` for the BR28 dongle) is active on the Linux host so the physical device enumerates with `host_type == 1`.
3. **Export and attach:** Export the target on the host and attach it in the Windows guest (provisioned with `usbip-win2` per [[environment/windows-vm.md|Windows VM analysis environment]]) from an elevated PowerShell (or via `usbip` + `vhci_hcd` on Linux):

```sh
# Linux host
sing-usbip run --server 127.0.0.1:3240 --device <vid:pid>

# Windows guest (elevated PowerShell)
sing-usbip run --client <gateway>:3240 --device <vid:pid>
```

4. **Clean detach and bootloader handoff:** Always detach in the guest before stopping the host exporter. Across a bootloader handoff, attach the newly enumerated `4C4A:3442` bus ID explicitly.
