---
type: article
title: "VirtualBox USB Passthrough and USB/IP Endpoint Quirks"
local: false
description: "Source-level root cause of VirtualBox USBDEVFS_RESET, MaskedIfs, and u32Interval defects."
tags:
  - virtualbox
  - usbip
  - usb
  - enumeration
  - linux
  - windows
  - br28
eager: off
---

# VirtualBox USB Passthrough and USB/IP Endpoint Quirks

## Overview

Direct Linux USB passthrough and the native USB/IP client backend in VirtualBox `7.2.20` exhibit three source-level defects that break BR28 dongle enumeration (`host_type == 1`) and periodic HID interrupt transfers. These defects explain why [[usbip/usb-redirection-survey.md|USB redirection survey]] excludes direct passthrough for composite audio/HID devices and requires a host-side interval shim when using VirtualBox's native USB/IP backend.

## 1. Defect 1: Unconditional `USBDEVFS_RESET` and `SET_CONFIGURATION` Suppression

In VirtualBox `7.2.20` (`USBProxyDevice-linux.cpp` and `USBProxyDevice.cpp`), direct Linux USB passthrough corrupts the dongle's host classification ([[firmware/usb-descriptor-host-classifier.md|Dongle USB descriptor quirk]]) through three interacting behaviors:

```text
 Guest resets virtual port
        │
        ▼
 usbProxyLinuxReset (ignores fResetOnLinux flag)
        │
        ▼
 ioctl(fd, USBDEVFS_RESET) ──► physical USB bus reset clears dongle host_type
        │
        ▼
 Linux usb_reset_and_verify_device
        │  reads 9-byte / cached configuration header ──► dongle latches host_type = 2
        ▼
 Guest issues SET_CONFIGURATION
        │
        └─► swallowed while cIgnoreSetConfigs > 0 (initialized to 2 on reset)
```

```text
reset_path(dev):
    ioctl(dev.fd, USBDEVFS_RESET)      # unconditional physical bus reset
    reclaim_interfaces(dev)
    dev.cIgnoreSetConfigs = 2          # drops the next two guest SET_CONFIGURATION requests

control_transfer(dev, setup):
    if setup == SET_CONFIGURATION and dev.cIgnoreSetConfigs > 0:
        dev.cIgnoreSetConfigs -= 1
        return SUCCESS                 # never reaches the physical USB wire
    forward_to_host(dev, setup)
```

Because `usbProxyLinuxReset` ignores `fResetOnLinux` and forces `USBDEVFS_RESET`, Linux re-runs `usb_reset_and_verify_device` and triggers the `wLength != 0xFF` descriptor trap. VirtualBox then swallows the guest's next two `SET_CONFIGURATION` requests, leaving the device in `host_type = 2`.

## 2. Defect 2: `USBProxyDevice-linux.cpp` `MaskedIfs` Off-by-One Loop

Attempting to avoid the physical reset by masking out audio interfaces via VirtualBox's `MaskedIfs` extra-data property triggers an off-by-one compaction bug in `usbProxyDevEditMaskedIfs`:

```text
edit_masked_ifs(dev, MaskedIfs):
    i = 0
    while i < dev.interface_count:
        if bit_is_set(MaskedIfs, i):
            memmove(dev.interfaces + i, dev.interfaces + i + 1, ...)
            dev.interface_count -= 1
        i += 1                         # BUG: increments i after shifting, skipping the next interface
```

Because `i` increments unconditionally after `memmove` shifts the remaining interface descriptors down, adjacent masked bits skip every second interface, leaving audio interfaces proxied that the caller intended to mask.

## 3. Defect 3: `u32Interval = 0` Endpoint Rejection and Host Descriptor Shim

When VirtualBox acts as a USB/IP client (`USBProxyDevice-usbip.cpp` and `USBProxyBackendUsbIp.cpp`), control transfers on endpoint `0` succeed, but every periodic HID interrupt transfer fails on the Linux host (`drivers/usb/core/urb.c` and `drivers/usb/usbip/stub_rx.c`) with `-EINVAL`.

```text
 Guest HID driver submits interrupt IN URB
        │
        ▼
 VirtualBox USBProxyDevice-usbip.cpp
        │  periodic submission path writes ReqSubmit.u32Interval := 0
        ▼
 TCP USBIP_CMD_SUBMIT (interval == 0)
        │
        ▼
 Linux host exporter submits URB via usbfs
        │
        ▼
 Linux usb_submit_urb() rejects periodic URB with interval <= 0 ──► -EINVAL
```

### Two-sided cause and host-side normalization shim

| Component | Defect | Impact without shim |
|---|---|---|
| Host USB/IP exporter (`usbip-win2` / exporter) | `OP_REP_DEVLIST` per-endpoint summary can report `bInterval = 0` unless populated from the active configuration descriptor | Clients that trust the summary schedule periodic endpoints with interval `0` |
| VirtualBox `USBProxyDevice-usbip.cpp` | Periodic URB submission hardcodes `ReqSubmit.u32Interval = 0` instead of copying the endpoint descriptor's `bInterval` | Host kernel rejects every `USBIP_CMD_SUBMIT` on an interrupt or isochronous endpoint |

A lightweight host-side descriptor and interval sanitizer shim inside the exporter repairs both paths without rebuilding VirtualBox:

```text
on_device_list(device):
    for ep in device.endpoints:
        if ep.type in {INTERRUPT, ISOCHRONOUS} and ep.bInterval == 0:
            ep.bInterval = ep.descriptor_bInterval or 1

on_cmd_submit(cmd):
    ep = lookup_endpoint(cmd.bus_id, cmd.ep_number)
    if ep.type in {INTERRUPT, ISOCHRONOUS} and cmd.interval == 0:
        cmd.interval = ep.bInterval or 1
        log("normalized zero interval", ep, cmd)
    submit_usbfs(cmd)
```

Normalizing only `interval == 0` preserves valid device intervals while restoring full HID interrupt traffic across VirtualBox's native USB/IP backend.

To confirm the defect and the repair on a packet capture, decode the interval field directly:

```sh
tshark -r capture.pcap -d tcp.port==3240,usbip \
  -Y 'usbip.urb == 1 && usbip.interval' -T fields \
  -e frame.number -e tcp.stream -e usbip.sequence_no \
  -e usbip.endpoint_number -e usbip.endpoint_number.direction -e usbip.interval
```

A non-positive `usbip.interval` on an interrupt or isochronous endpoint confirms the zeroing path. Linux stores this wire field in a signed `urb` interval, so a value at or above `2^31` is the negative form of the same field.

## Appendix: Upstream Source References

| Repository | Version / Commit | Inspected files |
|---|---|---|
| [VirtualBox](https://github.com/VirtualBox/virtualbox) | Tag `v7.2.20` (`f2792cf44f663989818507e36d3db5f978523c5e`) | `src/VBox/Devices/USB/linux/USBProxyDevice-linux.cpp`, `src/VBox/Devices/USB/USBProxyDevice.cpp`, `src/VBox/Devices/USB/usbip/USBProxyDevice-usbip.cpp`, `src/VBox/Main/src-server/generic/USBProxyBackendUsbIp.cpp` |
| [Linux kernel](https://github.com/torvalds/linux) | Commit `24a19b953e2a3d0ea5a8c4951a0ab8f32720c907` | `drivers/usb/core/urb.c`, `drivers/usb/usbip/stub_rx.c` |
