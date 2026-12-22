---
type: article
title: "Wire Capture and Hardware-Safe Probing"
local: false
description: "Capture USB HID, Bluetooth, and BOT/SCSI traffic with safe probing tiers and cross-layer attribution."
tags: ["binary-analysis", "usb-hid", "bluetooth", "bot-scsi", "probing"]
eager: short
---

## Overview

Dynamic API traces ([[methodology/frida-pe-dynamic-analysis.md|Frida dynamic analysis]]) show what a host application hands to a transport library, whereas wire captures and hardware probes verify what crosses the bus and how the device reacts.

This guide defines transport capture hygiene across USB HID, Bluetooth, and USB Mass Storage (`UBOOT1.00`), hardware-safe probing tiers, and cross-layer diagnostic attribution rules.

## 1. Transport Wire Capture

### USB HID and Audio (`USBPcap`, `usbmon`, `tshark`)

1. Inventory which `USBPcapN` root hub (Windows) or `usbmonN` bus (Linux) owns the target device before recording, and stop the capture cleanly before copying `.pcapng` files.
2. In `tshark`, query `usb.capdata`, `usbhid.data`, and `usb.data_fragment` simultaneously (taking the first non-empty field), because `SET_REPORT` control transfers and interrupt transfers populate different dissector fields depending on whether the HID report descriptor was captured at enumeration.
3. Validate captured HID report framing against [[protocol/hecate-hid-protocol.md|HECATE HID protocol]].
4. To prove whether audio DSP (such as THX Spatial Audio) runs on the host CPU or on the headset MCU, capture the 1 ms isochronous USB Audio Class packets over `sing-usbip` ([[usbip/usb-redirection-survey.md|USB redirection survey]]) while rendering unit impulses ([[vendor/thx-spatial-apo-and-pipewire.md|THX Spatial APO and PipeWire]]).

### Bluetooth (`btmon` HCI Snoop)

Capture Classic RFCOMM/SPP and BLE GATT exchanges on Linux with `btmon` to confirm active queries, readback-verified setters, and deferred mode or dongle-binding commands against [[protocol/edifier-bluetooth-protocol.md|Edifier Bluetooth protocol]].

### USB Mass Storage (`UBOOT1.00` SCSI/BOT CDBs)

Capture Bulk-Only Transport (BOT) CBW/CSW exchanges carrying vendor-specific `0xFC`/`0xFB`/`0xFD` SCSI CDBs ([[protocol/uboot-protocol.md|Jieli UBOOT protocol]]). Validate flash-planning sequences against the [[usbip/synthetic-usbip-lab.md|Synthetic USB/IP lab]] before running them on physical hardware.

## 2. Hardware-Safe Probing Tiers

Classify every hardware probe into one of three tiers before executing it:

| Tier | Operation class | Execution rule |
|---|---|---|
| **Tier 1: Read-only queries** | Version, battery, EQ readback, and capability queries | Safe to run repeatedly once exclusive endpoint ownership is confirmed |
| **Tier 2: Volatile state mutations** | Runtime EQ preview, sidetone, or mic-gain toggles | Snapshot and restore the **entire property dictionary** in a `finally` block, and verify restoration with a post-restore readback |
| **Tier 3: Destructive or deferred commands** | Mode switches, bond clear, factory reset, dongle binding, and `UBOOT1.00` flash erase/write | Validate first against synthetic shims ([[methodology/frida-pe-dynamic-analysis.md\|Frida dynamic analysis]], [[usbip/synthetic-usbip-lab.md\|Synthetic USB/IP lab]]); never auto-retry |

Follow these operational rules for all hardware probes:

1. Select targets by USB serial number or Bluetooth MAC address, never by transient bus numbers or drive letters.
2. Stop the official vendor manager before probing so two readers never compete on the same interrupt IN endpoint.
3. Never treat an ACK status byte (`0x00`) as proof of a setting change; require an independent getter readback or cross-transport observation.

## 3. Cross-Layer Diagnostic Attribution Pitfalls

| Pitfall | How it manifests | Prevention rule |
|---|---|---|
| **Framework symbols mistaken for device logic** | C++ classes or strings from gRPC, Qt, or OpenSSL attributed to the headset protocol | Trace every suspect routine to its IAT transport import (`hid_write`, `DeviceIoControl`, `send`) first ([[methodology/pe-static-analysis.md\|PE static analysis]]) |
| **Host enumeration fault mistaken for broken firmware** | Wireless status queries time out on Linux or after VM passthrough while working on Windows | Check `host_type` enumeration state ([[firmware/usb-descriptor-host-classifier.md\|Dongle USB descriptor quirk]], [[hardware/linux-usb-enumeration-remediation.md\|Linux USB enumeration remediation]]) before blaming firmware or RF link |
| **Dongle-local constants mistaken for live telemetry** | Firmware version fields in the dongle's status reply never change when headset firmware changes | Cross-check whether the field is populated from dongle ROM constants ([[firmware/runtime-mode-and-pairing.md\|Tri-mode switching and pairing]]) |
| **ACK mistaken for readback** | Write-only HID setters return status `0x00` even when a parameter is ignored or clamped | Require an independent getter query or cross-transport verification |
| **Deferred mode/reset action treated as synchronous** | Mode-switch, bond-clear, and factory-reset commands return an ACK (or disconnect) before the 150–1,000 ms timer fires | Wait for re-enumeration or target-transport readback; never auto-retry a reset command ([[hardware/g3-wireless-architecture.md\|G3 Wireless architecture]], [[firmware/onboard-dsp-and-eq.md\|Headset onboard DSP and EQ]]) |
| **1-in-256 CRC8 false positive in BOT traces** | Plain RAM-stage CDB misclassified as a coded CDB by a bare CRC8 check | Check plain RAM address/length bounds alongside CRC8 and sequence continuity ([[protocol/uboot-protocol.md\|Jieli UBOOT protocol]]) |
