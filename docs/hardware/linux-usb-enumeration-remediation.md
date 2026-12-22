---
type: article
title: "Linux USB Enumeration Remediation for HECATE G3 Wireless"
local: false
description: "Why user-space USB resets fail in Linux hub.c, usbcore.quirks=35bb:a220:r,35bb:a21f:r remediation, and USB interposer proxy."
tags: ["jieli", "br28", "usb", "enumeration", "linux", "kernel-quirk"]
eager: off
---

Linux kernel remediation and hardware-interposer workarounds for the USB descriptor-length host classifier in the HECATE G3 Wireless 2.4 GHz dongle (`35BB:A220`) and wired headset (`35BB:A21F`).

For the firmware `host_type` state machine, HID descriptor omission, and cross-platform symptom matrix, see [[firmware/usb-descriptor-host-classifier.md|Dongle USB descriptor quirk]].

---

## 1. Why `usbcore.quirks=…:r` Works

In the Linux kernel (<https://github.com/torvalds/linux>, commit `24a19b953e2a3d0ea5a8c4951a0ab8f32720c907` and tag `v6.12`; `drivers/usb/core/config.c`, `usb_get_configuration`, and `drivers/usb/core/quirks.c`):

- Stock Linux calls `usb_get_descriptor(dev, USB_DT_CONFIG, i, desc, USB_DT_CONFIG_SIZE)` with `USB_DT_CONFIG_SIZE == 9`, producing the `18 / 9 / 283` (dongle) or `18 / 9 / 288` (headset) sequence.
- When the `usbcore` quirk flag **`r`** (`USB_QUIRK_CONFIG_INTF_STRINGS`) is set for a VID:PID, `usb_get_configuration` allocates a **255-byte** buffer and requests **`wLength = 255`** on the very first configuration descriptor read, producing the exact `18 / 255 / 283` (dongle) or `18 / 255 / 288` (headset) sequence required for `host_type = 1`.

```text
 stock Linux                              with usbcore.quirks=35bb:a220:r
 ─────────────                            ──────────────────────────────
 GET_DESCRIPTOR(DEVICE,        18)        GET_DESCRIPTOR(DEVICE,        18)
 GET_DESCRIPTOR(CONFIGURATION,  9)        GET_DESCRIPTOR(CONFIGURATION, 255)
 GET_DESCRIPTOR(CONFIGURATION, 283)       GET_DESCRIPTOR(CONFIGURATION, 283)
 SET_CONFIGURATION(1)                     SET_CONFIGURATION(1)
        └─► host_type = 2                        └─► host_type = 1
```

### 1.1 Persistent Boot Configuration

To apply the quirk automatically at boot for both the dongle and the direct headset, add to the kernel command line (or `/etc/modprobe.d/` when `usbcore` is a module):

```text
usbcore.quirks=35bb:a220:r,35bb:a21f:r
```

### 1.2 Scoped Runtime Re-Enumeration Without Unplugging

Writing to `/sys/module/usbcore/parameters/quirks` only affects **future** enumerations; an already-enumerated device keeps its cached descriptors and `host_type` until its USB port is cycled:

```bash
# 1. Merge the quirk into /sys/module/usbcore/parameters/quirks
printf '35bb:a220:r,35bb:a21f:r\n' | sudo tee /sys/module/usbcore/parameters/quirks

# 2. Resolve and cycle only the verified target port (e.g. /sys/bus/usb/devices/<bus>-<port>/port/disable)
PORT=$(readlink -e /sys/bus/usb/devices/<bus>-<port>/port)
echo 1 | sudo tee "$PORT/disable"
sleep 1
echo 0 | sudo tee "$PORT/disable"
```

**Important sysfs cleanup rule:** to clear `/sys/module/usbcore/parameters/quirks` back to empty after a temporary test, write a single newline (`printf '\n'`), **not** zero bytes (`""`). A zero-byte write to sysfs returns `0` without modifying the kernel parameter.

---

## 2. Why User-Space Resets and `Always-Reset` Fail in Linux `hub.c`

Because the two lengths are latched on the very first nonzero descriptor reads after a bus reset and evaluated at `SET_CONFIGURATION`, user-space resets and driver rebinds cannot repair an already-enumerated device:

| Action on an already-enumerated device | Why it fails to restore `host_type = 1` |
|---|---|
| `USBDEVFS_RESET` / `usbreset` / `libusb_reset_device` | `usb_reset_and_verify_device` in `drivers/usb/core/hub.c` reads a 9-byte `USB_DT_CONFIG_SIZE` header directly via `usb_get_descriptor` during post-reset verification; the `:r` (`255`) path in `usb_get_configuration` only runs on fresh device enumeration (`usb_new_device`) |
| `authorized` `0 → 1` or `usbhid` / `snd-usb-audio` unbind/rebind | Rebinds host drivers against the kernel's cached descriptors without issuing a fresh post-reset `18 / 255` USB control sequence |
| Late `GET_DESCRIPTOR(CONFIGURATION, wLength = 255)` or `SET_CONFIGURATION` | Dongle firmware latches `first_config_wLength` only while it is `0`; once `9` was latched after reset, later `255` reads are ignored |

```text
 USBDEVFS_RESET (no port power cycle)
        │
        ├─ dongle sees a bus reset                   → host_type := 255
        ├─ kernel reads DEVICE 18, CONFIGURATION 9   → latches 18 / 9
        ├─ kernel issues SET_CONFIGURATION(1)        → host_type := 2
        └─ kernel keeps its cached HID report descriptor
             └─ descriptor and device state disagree until the next port cycle
```

- **Port power cycle vs. kernel fix:** Either use sysfs port `disable` (`1` → `0`) so the device goes through a full disconnect and fresh `usb_new_device` → `usb_get_configuration` path, or extend `usb_reset_and_verify_device` in `drivers/usb/core/hub.c` to request `255` bytes when `USB_QUIRK_CONFIG_INTF_STRINGS` is set on the device's quirk flags.

---

## 3. Dual-Port MCU USB Interposer Proxy

On locked-down USB hosts (such as macOS without custom DriverKit entitlements, or unpatched Android kernels), a lightweight USB interposer (a Linux SBC with dual USB Host + Gadget controllers, an RP2040-PIO-USB board, or a Facedancer/Cynthion device) placed between the host and `35BB:A220` / `35BB:A21F` normalizes enumeration:

```text
  locked-down OS              interposer                   35BB:A220 / 35BB:A21F
        │                          │                                │
        │  GET_DESCRIPTOR(…, 18)   │                                │
        ├─────────────────────────►│  DEVICE,            18         │
        │                          ├───────────────────────────────►│
        │                          │  CONFIGURATION,     255        │
        │                          ├───────────────────────────────►│
        │                          │  CONFIGURATION,     wTotalLen  │
        │                          │  SET_CONFIGURATION(1)          │
        │  cached descriptors      │                                │
        │◄─────────────────────────┤  host_type = 1 in device SRAM  │
```

1. **Downstream (interposer host → physical `35BB:*`):** on every bus reset, the interposer always issues `GET_DESCRIPTOR(DEVICE, wLength = 18)`, `GET_DESCRIPTOR(CONFIGURATION, wLength = 255)`, `GET_DESCRIPTOR(CONFIGURATION, wLength = wTotalLength)`, and `SET_CONFIGURATION(1)`, guaranteeing `host_type = 1` and the full 109-byte (`A220`) or 53-byte (`A21F`) HID report descriptor in dongle/headset SRAM.
2. **Upstream (locked-down OS → interposer gadget):** the interposer answers whatever descriptor read sequence the upstream OS prefers (`18 / 9 / 283` on macOS/Android, or `8 / 9` on iOS) from cached full descriptors and forwards all upstream HID (`MI_03`) and UAC (`MI_00`..`MI_02`) transfers without modification.

---

## See Also

- [[firmware/usb-descriptor-host-classifier.md|Dongle USB descriptor quirk]]: firmware `host_type` classifier, HID descriptor omission, and platform matrix
- [[controller/controller-technical-architecture.md|Cross-platform Rust and Slint controller]]: automated Linux `usbcore.quirks` detection and port-cycle workflow
- [[usbip/usb-redirection-survey.md|USB redirection survey]]: preserving `host_type = 1` across `sing-usbip` redirection into a Windows VM
- [[usbip/virtualbox-usb-passthrough-quirks.md|VirtualBox USB passthrough quirks]]: why VirtualBox `USBDEVFS_RESET` breaks `host_type`
