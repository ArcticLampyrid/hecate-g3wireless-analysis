---
type: article
title: "Dongle and Headset USB Descriptor-Length Host Classifier Quirk"
local: false
description: "USB GET_DESCRIPTOR wLength host classifier, HID descriptor tailoring, wireless reply suppression, and cross-platform symptom matrix."
tags: ["jieli", "br28", "usb", "enumeration", "descriptor", "linux", "windows"]
eager: off
---

Root cause and cross-environment symptom matrix for the USB descriptor-length host classifier in the HECATE G3 Wireless 2.4 GHz dongle (`35BB:A220`) and wired headset (`35BB:A21F`).

For Linux kernel remediation (`usbcore.quirks`, why user-space resets fail in `hub.c`, and USB interposer proxies), see [[hardware/linux-usb-enumeration-remediation.md|Linux USB enumeration remediation]]. For VirtualBox and USB/IP passthrough interactions, see [[usbip/virtualbox-usb-passthrough-quirks.md|VirtualBox USB passthrough quirks]].

---

## Overview

Both the **HECATE G3 Wireless 2.4 GHz dongle (`35BB:A220`)** and the **headset in USB sound card mode (`35BB:A21F`)** classify their USB host from the first descriptor requests they receive after a bus reset. The classification is latched once, kept in device state (dongle SRAM), and never re-evaluated for the life of that enumeration.

Windows issues `GET_DESCRIPTOR(DEVICE, 18)` then `GET_DESCRIPTOR(CONFIGURATION, 255)`; the firmware stores `host_type = 1` (`"windows"`). Stock Linux issues `18` then `9` (a configuration header read before the full `283`- or `288`-byte read); the firmware stores `host_type = 2` (`"android"`). iOS issues `8 / 9` and stores `3` (`"ios"`); anything else stores `0` (`"other"`).

An unexpected sequence produces two independent failures:

1. **Vendor HID descriptor omission (`35BB:A220` and `35BB:A21F`):** `MI_03` advertises only the 25-byte Consumer Control HID report descriptor instead of the full 109-byte (`A220`) or 53-byte (`A21F`) descriptor. The vendor control collections (main channel, lighting namespace, and dongle-local channel; see [[protocol/hecate-hid-protocol.md|HECATE HID protocol]]) are absent from the report descriptor, so the host OS never binds vendor HID devices for them.
2. **Wireless vendor reply suppression (`35BB:A220`):** even when the vendor HID collections are already open (for example a Windows VM attached after an `18 / 9` reset), the dongle's `AT+` reply converter ([[firmware/runtime-mode-and-pairing.md|Tri-mode switching and pairing]]) drops every forwarded `combined_info` and `lighting_status` reply from the headset. Dongle-local commands and the locally synthesized `device_mac` reply still succeed. In `HECATE.exe`, that combination—`device_mac` answered while `combined_info` times out after 2 seconds—triggers the false **"dongle firmware too old" (`接收器固件版本过低`)** error ([[vendor/windows-hecate-manager.md|Windows HECATE Gaming Center]]).

---

## 1. Mechanism: Host Classification at Enumeration

The firmware samples how the host opens the device and then tailors two separate things: the HID report descriptor it serves on `MI_03`, and whether it forwards wireless replies. Both decisions are derived from the same latched value, and neither is revisited for the life of that enumeration.

### 1.1 What the Firmware Observes

The standard USB descriptor handler serves every control request, but records only two numbers, and only the **first nonzero** value of each:

| Observation | Meaning |
|---|---|
| first nonzero `GET_DESCRIPTOR(DEVICE)` `wLength` | how much device-descriptor data the host asked for before issuing `SET_CONFIGURATION` |
| first nonzero `GET_DESCRIPTOR(CONFIGURATION)` `wLength` | how much configuration-descriptor data the host asked for first |

Later `CONFIGURATION` reads—including the full `283`/`288`-byte read—do **not** overwrite a latched value. This is why a late `255`-byte read cannot repair an enumeration that opened with `9`.

### 1.2 Latched State Machine

```text
  USB bus reset
        │
        ▼
  ┌───────────────────────────────────────────────────────────────┐
  │ host_type := 255 (unclassified)                               │
  │ first_device_wLength := 0                                     │
  │ first_config_wLength := 0                                     │
  └───────────────────────────────┬───────────────────────────────┘
                                  │  GET_DESCRIPTOR …
                                  ▼
        ┌──────────────────────────────────────────────┐
        │ DEVICE        and not yet latched?  latch    │
        │ CONFIGURATION and not yet latched?  latch    │
        │ (a latched value is never overwritten)       │
        └───────────────────────┬──────────────────────┘
                                │  SET_CONFIGURATION
                                ▼
        ┌──────────────────────────────────────────────┐
        │ host_type := classify_usb_host_type(…)       │
        │  └─ fixed for the rest of this enumeration   │
        └──────────────────────────────────────────────┘
```

```text
on_usb_reset():
    host_type             = 0xFF        # unclassified
    first_device_wLength  = 0
    first_config_wLength  = 0

on_get_descriptor(descriptor_type, wLength):
    if wLength == 0: return
    if descriptor_type == DEVICE        and first_device_wLength == 0:
        first_device_wLength = wLength
    if descriptor_type == CONFIGURATION and first_config_wLength == 0:
        first_config_wLength = wLength

on_set_configuration(configuration):
    host_type = classify_usb_host_type(first_device_wLength, first_config_wLength)

classify_usb_host_type(device_wLength, config_wLength):
    if device_wLength == 18 and config_wLength == 255: return HOST_WINDOWS   # 1
    if device_wLength == 18 and config_wLength ==  9:  return HOST_ANDROID   # 2
    if device_wLength ==  8 and config_wLength ==  9:  return HOST_IOS       # 3
    return HOST_OTHER                                                        # 0
```

### 1.3 Classification Results

| First `DEVICE` `wLength` | First `CONFIGURATION` `wLength` | Stored `host_type` | Firmware string label | Wireless reply gate | Vendor HID collections |
|---:|---:|---:|---|---|---|
| `18` | `255` | `1` | `"windows"` | **passes** (wireless status and lighting replies rebuilt and sent) | **exposed** |
| `18` | `9` | `2` | `"android"` | **rejects** | omitted on stock Linux enumeration |
| `8` | `9` | `3` | `"ios"` | **rejects** | omitted |
| any other combination | | `0` | `"other"` | **rejects** | omitted |

### 1.4 Consequence: Descriptor Tailoring

The HID report descriptor handed to the host is tailored by the same state. A stock Linux enumeration leaves the host with a Consumer Control collection only, so the vendor report collections cannot be opened—even though the firmware still accepts those report IDs internally. Descriptor omission and reply suppression therefore fail differently:

| Failure | Observable symptom | Can a client work around it? |
|---|---|---|
| Descriptor omission | `MI_03` has no vendor collections; opening a vendor report ID fails on the host | no—use Bluetooth, or re-enumerate with `usbcore.quirks` |
| Reply suppression | vendor collections open, writes succeed, wireless `combined_info` and `lighting_status` reads time out | no—reads stay suppressed for this enumeration |

---

## 2. Mechanism: Wireless Reply Suppression

The dongle converts headset `AT+` replies into USB HID reports locally, and that converter is gated on `host_type == 1`. The conversion logic, the reply matrix, and the link-state semantics of `combined_info` and `device_mac` are specified in [[firmware/runtime-mode-and-pairing.md|Tri-mode switching and pairing]]; this table summarizes what a host observes:

| Host enumerated as | `combined_info` (combined status) | `device_mac` (active peer MAC) | `CMD_GET_VENSION` (dongle-local version) |
|---|---|---|---|
| Windows (`host_type = 1`), link up | delivered | delivered | delivered |
| Windows (`host_type = 1`), link down | dongle-local fallback payload | times out | delivered |
| Linux/macOS/Android/iOS (`host_type != 1`), link up | **times out** | delivered | delivered |
| Linux/macOS/Android/iOS (`host_type != 1`), link down | dongle-local fallback payload | times out | delivered |

Client rule: on a non-Windows classification, a missing `combined_info` reply is expected and must not be reported as a firmware, radio, or pairing fault; and a successful `device_mac` reply is not evidence that the wireless reply path works.

---

## 3. Cross-Environment Symptom Matrix

### 3.1 VirtualBox and USB/IP Redirection

- **The physical enumeration sequence after the last USB reset wins:** `host_type` lives in dongle SRAM and is cleared only by a USB reset.
- **Exporting a quirk-enumerated Linux device over `sing-usbip` works** as long as the attach path does not trigger a fresh Linux-handled reset with the quirk cleared. Handing a quirk-enumerated dongle to VirtualBox direct USB passthrough causes VirtualBox to reset the port and re-enumerate it, which can lose the native Linux state if an `18 / 9` sequence reaches the wire. See [[usbip/usb-redirection-survey.md|USB redirection survey]] and [[usbip/virtualbox-usb-passthrough-quirks.md|VirtualBox USB passthrough quirks]].

### 3.2 Platform Matrix

| Platform | USB stack behavior | Consequence and workaround |
|---|---|---|
| **Windows 10 / 11** | requests `18 / 255` natively | `host_type = 1`; vendor HID and wireless status work out of the box |
| **Linux** | requests `18 / 9` by default; `18 / 255` with `usbcore.quirks=35bb:a220:r,35bb:a21f:r` | full vendor HID and wireless status restored with the `:r` quirk ([[hardware/linux-usb-enumeration-remediation.md\|Linux USB enumeration remediation]]) |
| **Android** | Linux kernel USB host (`18 / 9` unless the kernel carries `usbcore.quirks`) | audio works over USB, but vendor HID replies require either kernel `usbcore.quirks` or the [[protocol/edifier-bluetooth-protocol.md\|EDIFIER Bluetooth protocol]] instead of USB |
| **macOS** | `IOUSBHostFamily` reads the 9-byte `IOUSBConfigurationDescriptor` header first (`18 / 9`) and has no boot-arg equivalent to `USB_QUIRK_CONFIG_INTF_STRINGS` | audio works, but vendor HID control requires a USB proxy/interposer or a DriverKit reset-and-custom-enumeration path |
| **iOS / iPadOS** | matches `8 / 9` (`host_type = 3`, `"ios"`) or `18 / 9` (`host_type = 2`) | use BLE GATT ([[protocol/edifier-bluetooth-protocol.md\|EDIFIER Bluetooth protocol]]) for headset control |

---

## Appendix: Target Binaries, Versions, and Key Addresses

| Artifact | Version | Size | SHA-256 |
|---|---|---:|---|
| `HECATE.exe` | `1.1.43` (PE resource version `1.0.0.0`) | 28,632,576 B | `f6f3189e1a99ad3fe5e8334b2ba8943679b3b4ea7e224822b73bd43a66c7f92d` |
| `jl_firmware_upgrade_x64_installed.dll` | `2.2` (`Firmware Upgrade DLL 2.2`) | 734,240 B | `fc5ad455aabc8d2a66647cfe1e3997766717e5aaa96f7601f167dced5715e0b1` |
| `upgrade_device.ufw` (headset) | `1.1.4` | 3,343,872 B | `17543347f84ac38c57e128d1bacd137512f12ba5e1a3eaf1241a2c803b872c49` |
| `upgrade_dongle.ufw` (dongle) | `1.0.8` | 1,153,984 B | `a0d366edb92386062b36919312e377f823c7ec2c8253e3d01ac969f95848a637` |

### Dongle Image (`app.bin`, base `0x06000000`, application state base `0x0010D820`)

| Symbol | Address or field |
|---|---|
| `host_type` | `state + 0x260` |
| `first_device_wLength` | `state + 0x22C` |
| `first_config_wLength` | `state + 0x230` |
| `usb_reset_clear_host_state` | `0x06003E0E`–`0x06003E18` |
| `latch_first_device_length` | `0x060036A6`–`0x060036B4` |
| `latch_first_config_length` | `0x060036C4`–`0x060036D2` |
| `classify_usb_host_type` (`SET_CONFIGURATION`) | `0x06003536`–`0x060036FA` |
| Host-class strings | `"windows"` `0x0601C2A4`, `"android"` `0x0601C2D5`, `"ios"` `0x0601AEEF` |
| `forward_at_vendor_reply` gate (`host_type == 1`) | `0x0601126A`; reject branch `0x0601126E` → `0x0601178A` |
| Locally built replies that bypass the gate | `answer_peer_mac` `0x06004734`; link-0 `combined_info` fallback `0x060045B4`; `dispatch_pair_tool` `0x06005612` |
| Pending USB reply buffer | `0x00107370 + 0x84` |
| Link state bit read by `answer_peer_mac` | `state + 0xAC` bit 0 |

### Headset Image (`app.bin`, base `0x06000000`)

The headset applies the same descriptor tailoring to its own `MI_03` HID report descriptor: without the expected initial request sequence the vendor collections are absent from the descriptor, exactly as on the dongle.

### `HECATE.exe` (image base `0x140000000`)

| Symbol | Address or field |
|---|---|
| `Connecter_G5Max::HandleConnectTimeout` | `0x1400A6170` |
| Cached versions zeroed on timeout | headset `record + 0x1C`, dongle `record + 0x20` |
| Version-tuple comparison | `0x1402F38F0`, call site `0x1400A6576` |
| Failure state and reason (`state 3`, `reason 4`) | `0x1400A65A8`, `0x1400A65BC` |
| Failure-reason UI table | `0x140320683` |

---

## See Also

- [[hardware/linux-usb-enumeration-remediation.md|Linux USB enumeration remediation]]: `usbcore.quirks`, why `USBDEVFS_RESET` fails, and hardware interposer proxy
- [[hardware/g3-wireless-architecture.md|HECATE G3 Wireless architecture]]: dual-MCU topology, operating modes, and state boundaries
- [[firmware/runtime-mode-and-pairing.md|Tri-mode switching and pairing]]: wireless reply gate, desktop version-check timeout, and BLE-assisted binding
- [[vendor/windows-hecate-manager.md|Windows HECATE Gaming Center]]: `HECATE.exe` timeout and version-check failure UI bug
- [[protocol/hecate-hid-protocol.md|HECATE HID protocol]]: USB HID report collections and command specification
- [[protocol/edifier-bluetooth-protocol.md|EDIFIER Bluetooth protocol]]: Bluetooth control plane unaffected by USB descriptor classification
- [[usbip/usb-redirection-survey.md|USB redirection survey]]: USB redirection constraints and route trade-offs
- [[usbip/virtualbox-usb-passthrough-quirks.md|VirtualBox USB passthrough quirks]]: VirtualBox `USBDEVFS_RESET` trap and interval shim
- [[methodology/pe-static-analysis.md|Static analysis of PE files]]: `HECATE.exe` timeout handler disassembly
- [[methodology/frida-pe-dynamic-analysis.md|Frida-based dynamic analysis of PE files]]: `usbmon` control-transfer capture and descriptor-sequence verification
- [[methodology/jieli-mcu-analysis.md|Jieli MCU program analysis]]: dongle USB descriptor handler and `host_type` classifier disassembly
