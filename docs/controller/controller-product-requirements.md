---
type: article
title: "Cross-Platform Controller — Product Requirements and UX Specification (PRD)"
local: false
description: "Product scope, cross-transport capability matrix, mode-adaptive workspace UX rules, and destructive-action confirmation gates for the cross-platform controller."
tags:
  - rust
  - slint
  - linux
  - windows
  - usb-hid
  - ble
  - rfcomm
  - audio-dsp
eager: short
---

# Cross-Platform Controller — Product Requirements and UX Specification (PRD)

## 1. Product Scope and Boundaries

`hecate-g3wireless-controller` is a standalone, native Linux and Windows hardware controller that replaces the split vendor ecosystem ([[vendor/windows-hecate-manager.md|Windows HECATE Gaming Center]] for USB HID and [[vendor/android-edifier-connect-app.md|Android Edifier Connect]] for Bluetooth) in a single application with zero proprietary binary dependencies.

- **In scope (device-side control planes):**
  1. [[protocol/hecate-hid-protocol.md|HECATE USB HID]] for the wired USB Headset (`35BB:A21F`) and 2.4 GHz USB Dongle (`35BB:A220`).
  2. [[protocol/edifier-bluetooth-protocol.md|EDIFIER v2 Bluetooth]] over Classic RFCOMM (`JL_SPP`) and BLE GATT.
  3. [[protocol/uboot-protocol.md|Jieli UBOOT1.00]] firmware inspection and flashing (via the embedded [[controller/jieli-flasher-cli-specification.md|jieli-flasher]] crate).
  4. One-click and persistent [[hardware/linux-usb-enumeration-remediation.md|Linux USB enumeration quirk and udev permission remediation]].
- **Out of scope (host-side virtual surround DSP):**
  - Host-side 7.1 spatial convolution ([[vendor/thx-spatial-apo-and-pipewire.md|THX Spatial APO]]) is delegated to the OS audio graph (such as Linux PipeWire `filter-chain`), while the controller provides the hardware **Onboard EQ gate** (`06 00` passthrough vs. `06 01` enabled) required to prevent double-equalization ([[firmware/onboard-dsp-and-eq.md|Onboard DSP and EQ]]).
  - Controls advertised in vendor protocols that lack physical hardware on the G3 Wireless (RGB lighting `ED` and custom button gesture remapping `F0`/`F1`) are implemented in the protocol codecs for completeness but omitted from the window.

Technical implementation details live in [[controller/controller-technical-architecture.md|Controller technical architecture (TRD)]] and [[controller/controller-i18n-specification.md|Controller localization specification]].

## 2. Cross-Transport Capability Matrix

| Capability | USB Headset (`35BB:A21F`) | USB Dongle (`35BB:A220`) | Bluetooth (`RFCOMM` / `BLE`) | UBOOT (`4C4A:3442`) |
|---|---|---|---|---|
| **Sidebar badge** | `USB Headset` | `2.4G Dongle` | `Bluetooth Headset` | `Firmware Update Mode` |
| **Multi-device identity key** | USB serial string (`usb-headset:<serial>`) | USB serial string (`usb-dongle:<serial>`) | Classic peer MAC (`bt:<mac>`) | OS storage node (`uboot:<path>`) |
| **Telemetry & readback** | Status (`D0 00`), FW (`D0 01`), MAC (`D0 02`); audio/timer setters are write-only | Local FW (`83`), RF link & battery (`D0 00`), linked headset FW (`D0 01`), link-gated peer MAC (`D0 02`) | Full readback (`C6`, `D0`, `C8`, `C9`, `05`, `08`, `D5`, `43`, `D3`) | Chip family, Flash JEDEC ID, CRC16 verification (`FC 13`) |
| **Sound mode / Scene** | Voice-prompt triggers only (`06 02` Music prompt, `06 03` Game prompt) | Voice-prompt triggers when RF-linked (`06 02`, `06 03`) | Scene mode (`09 00` Music, `09 01` Game) with `08` readback | — |
| **Onboard EQ gate** | `Turn on onboard EQ (06 01)` / `Turn off onboard EQ (06 00)` | `Turn on onboard EQ (06 01)` / `Turn off onboard EQ (06 00)` (RF-linked) | Always uses onboard EQ (`C4` / `43..47`) | — |
| **Preset & 4-Band Custom EQ** | — | — | `Pop` / `Classical` / `Rock` / `Custom` (`C4`) + 4-band parametric EQ (`100 Hz`, `500 Hz`, `2 kHz`, `8 kHz`) | — |
| **Prompt volume & Auto-off timer** | Stateless write (`07 <0..15>`, `04 <min>`) | Stateless write when RF-linked (`07 <0..15>`, `04 <min>`) | Read & write (`05`/`06`, `D3`/`D1`/`D2`) | — |
| **Pairing & mode switching** | Mode switch (`0B`), pairing (`0A`), bond clear (`09`), factory reset (`05`) | Standalone dongle pairing (`0A`), local reset (`82`), remote mode switch (`0B 01` BT / `0B 02` USB when RF-linked) | Mode toggle (`62 14 02`), 2.4G binding (`BD`), re-pair (`CF`), disconnect (`CD`), power-off (`CE`) | — |
| **Firmware update (`.ufw`)** | `Put headset into update mode` (`03` handoff) | Standalone `Put dongle into update mode` (`03` handoff) | Not supported over Bluetooth | Bundled (`upgrade_device.ufw` / `upgrade_dongle.ufw`) or custom `.ufw` |

## 3. User Interface and Interaction Invariants

1. **One sidebar entry per transport attachment, never one per physical product:** If a headset is attached via USB while its 2.4 GHz dongle or Bluetooth link is also active, each transport appears as an independent sidebar card so simultaneous paths can be inspected side by side.
2. **Static sidebar cards vs. live workspace telemetry:** Sidebar cards display only static identity (device name, transport badge, and `Serial` or `MAC`) because background polling never mutates unselected cards. Live connection state, battery percentage, and firmware versions reside in the selected workspace's `Device status` card.
3. **Strict link-gating on the 2.4 GHz dongle:** The dongle workspace always exposes standalone dongle actions (local firmware version `83`, local reset `82`, dongle pairing `0A`, and dongle bootloader handoff `03`). Forwarded headset controls and the peer MAC (`D0 02`) are enabled only when `D0 00` reports an active RF link ([[firmware/runtime-mode-and-pairing.md|Runtime mode and pairing]]).
4. **Honest write-only vs. readback-verified controls:**
   - On USB HID, write-only commands (`04` auto-off timer, `06` onboard EQ gate and voice-prompt triggers) are rendered as stateless one-shot action buttons that never claim a current active value.
   - On Bluetooth (and for prompt volume), sliders and selectors apply immediately once per gesture release or click—with no separate `Apply` button—and reconcile against independent getter readback.
5. **Unified firmware workflow:** Firmware flashing has no separate top-level tab. Clicking `Put headset into update mode` or `Put dongle into update mode` in a device's `Connection and maintenance` card hands the device over to `UBOOT1.00`, automatically selects the newly enumerated `4C4A:3442` entry, and preloads the matching bundled `.ufw` package.
6. **Zero hardware jargon in the GUI:** The window never exposes raw hex opcodes, USB `VID:PID` numbers, or internal Jieli chip codes (`BR28`); low-level diagnostics are emitted to `stderr` in English.

## 4. Destructive-Action Confirmation Gates

All 22 disruptive, mode-switching, or state-erasing operations are gated by a modal confirmation registry (`ConfirmAction` in `src/controller/confirm.rs`) that validates preconditions both when opening the dialog and immediately before dispatch:

| Risk tier | Covered operations | UX gate and precondition rules |
|---|---|---|
| **Standard confirmation** | Mode switches (`USB <-> 2.4G <-> Bluetooth`), entering 2.4 GHz or Bluetooth pairing mode, disconnecting Bluetooth | Summarizes transport side effects (for example, that BLE-assisted 2.4 GHz binding drops the Bluetooth connection) and verifies the target transport is still `Ready` |
| **High-risk confirmation** | Bootloader handoff (`03`), UFW flash programming, factory reset (`05` / `07`), dongle local reset (`82`), Bluetooth bond clear (`09`), device power-off (`CE`) | Styled with destructive emphasis; flashing requires both an attached `4C4A:3442` target and a prepared `.ufw` image whose family matches the target's `INQUIRY` |
