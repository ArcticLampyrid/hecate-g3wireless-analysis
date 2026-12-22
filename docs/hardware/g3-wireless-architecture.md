---
type: article
title: "HECATE G3 Wireless — Hardware Topology and State Boundaries"
local: false
description: "Dual-MCU AC701N/BR28 topology, transport VID/PIDs, operating modes, and storage boundaries."
tags: ["jieli", "br28", "topology", "persistence"]
eager: short
---

Physical and logical architecture of the HECATE G3 Wireless THX headset and its 2.4 GHz USB dongle: dual-MCU topology, USB transport VID/PIDs and endpoints, operating modes, physical controls, and volatile vs. non-volatile storage boundaries.

For mode-switch arbitration, the 2.4 GHz `AT+` RF control bridge, cross-transport dongle binding, and the deferred bond-clear / factory-reset state machine, see [[firmware/runtime-mode-and-pairing.md|Tri-mode switching and pairing]].

---

## 1. Dual-MCU Hardware Topology

The **HECATE G3 Wireless THX** gaming headset is built around two **Jieli AC701N (`BR28`)** system-on-chips: one inside the headset and one inside its 2.4 GHz USB dongle. Neither MCU exposes a register-level host interface; all host interaction runs as structured messages over four transport planes.

| Target | Normal USB VID:PID | Composite USB interfaces | Bootloader VID:PID | Bundled firmware | MCU family |
|---|---|---|---|---|---|
| Headset (USB sound card mode) | `35BB:A21F` | USB Audio (`MI_00`..`MI_02`) + Vendor HID (`MI_03`) | `4C4A:3442` (`BR28 / UBOOT1.00`) | `1.1.4` (`upgrade_device.ufw`) | Jieli AC701N (`BR28`) |
| 2.4 GHz dongle | `35BB:A220` | USB Audio (`MI_00`..`MI_02`) + Vendor HID (`MI_03`) | `4C4A:3442` (`BR28 / UBOOT1.00`) | `1.0.8` (`upgrade_dongle.ufw`) | Jieli AC701N (`BR28`) |

The 2.4 GHz dongle acts as an audio sink and command bridge rather than an independent controller: headset state originates in the headset firmware and reaches the host either forwarded over the 2.4 GHz RF link or synthesized locally by the dongle.

### 1.1 Transport Planes and Endpoints

| Plane | Endpoint / Interface | Role | Wire specification |
|---|---|---|---|
| Direct USB HID | Headset `35BB:A21F` (`MI_03`, `SET_REPORT` on `EP0` / interrupt IN `0x82`) | Direct main-channel (`E0`) and lighting-namespace (`ED`) control | [[protocol/hecate-hid-protocol.md\|HECATE HID protocol]] |
| Proxied USB HID | Dongle `35BB:A220` (`MI_03`, interrupt OUT `0x02` / interrupt IN `0x82`) | Wireless-proxied main/lighting control (`D0`/`ED`) and dongle-local pair-tool channel (`02`) | [[protocol/hecate-hid-protocol.md\|HECATE HID protocol]] |
| Bluetooth Control | Headset Classic RFCOMM (`JL_SPP`, channel 10) and BLE GATT (`48094103-...`) | Bidirectional wireless settings queries, setters, and 4-band custom EQ control | [[protocol/edifier-bluetooth-protocol.md\|EDIFIER Bluetooth protocol]] |
| Flash Programming | Bootloader `4C4A:3442` USB Mass Storage BOT (`01` OUT / `81` IN) | Authenticated SRAM-loader upload and SPI NOR flash programming | [[protocol/uboot-protocol.md\|Jieli UBOOT protocol]] |

---

## 2. Operating Modes and Physical Controls

### 2.1 Quad-Mode Marketing vs. Three Firmware Modes

Product documentation markets the headset as a "quad-mode" device by counting two physical connector arrangements for the 2.4 GHz dongle alongside Bluetooth and wired USB:

1. **2.4 GHz wireless via USB Type-C** — dongle plugged directly into a Type-C host port.
2. **2.4 GHz wireless via USB-A adapter** — dongle plugged into the bundled Type-C-to-USB-A adapter.
3. **Bluetooth wireless** — Classic Bluetooth audio (`A2DP`/`HFP`) plus RFCOMM and BLE GATT vendor control.
4. **USB sound card mode** — wired audio and direct HID control over the Type-C charging/data cable (`35BB:A21F`).

The headset has **no 3.5 mm analog audio jack**. In firmware, those four connection arrangements correspond to **three digital operating modes**: **2.4 GHz mode**, **Bluetooth mode**, and **USB sound card mode**.

### 2.2 Physical Controls and Gestures

| Control | Gesture | Firmware behavior |
|---|---|---|
| Power key | Hold 1.5 s (from off) / 3 s (from on) | Power on / power off |
| Power key | Single click | Play/pause media, or answer/hang up call |
| Power key | Hold 2 s (incoming call) | Reject call |
| Power key | Double-click | Cycle operating mode (`2.4 GHz → Bluetooth → USB sound card`) |
| Power key | Triple-click | Play local voice prompt announcing battery percentage |
| Volume `+` / `-` | Single click | Increment / decrement local playback gain |
| Volume `+` / `-` | Hold 1.5 s | Next track (`+`) / previous track (`-`) |
| Microphone key | Single click | Toggle local microphone mute (`set_mic_mute`) |
| FPS / multi-function key | Single click | Toggle onboard audio scene (`FPS` / balanced) |
| FPS / multi-function key | Hold 8 s from power-off until red/blue LEDs blink 3 times | Manual hardware factory reset |

---

## 3. Volatile vs. Non-Volatile Storage and State Boundaries

### 3.1 Storage Boundaries (SRAM vs. SPI NOR VM)

Headset and dongle state is split between volatile SRAM (cleared on power cycle or USB bus reset) and Jieli VM records in SPI NOR flash:

| Domain | Storage class | Location / Index | Lifetime and behavior |
|---|---|---|---|
| USB host classification (`host_type`) | Volatile SRAM (dongle) | `state + 0x260` | Latched once per USB enumeration from initial descriptor `wLength` values; cleared only by USB reset |
| Active 2.4 GHz peer MAC | Volatile SRAM (dongle) | `state + 0x276` | Populated during live RF link handshake; read by `device_mac` (`0x02`) |
| Reserved dongle device MAC buffer | Volatile SRAM (dongle) | `state + 0x554` | 16 zero bytes on shipped firmware `1.0.8`; read by `CMD_GET_DEVICE_MAC` (`0x80`) |
| Persistent 2.4 GHz RF bond | Non-volatile VM (flash) | `VM_INDEX 0x55` (backup `0x1C`, state `0x1D`) | Survives power cycles; copied into internal RF address bytes (`state + 0x282`) at init |
| Onboard EQ / gaming flags | Non-volatile VM (flash) | `VM_INDEX 0x0E` (bytes 0–1), `VM_INDEX 0x17` | Stores `reported_gaming_flag`, `regular_eq_selector`, and 4-band custom EQ coefficients |
| Lighting configuration | Non-volatile VM (flash) | `VM_INDEX 0x0A` | Stores LED mode, speed, brightness, and color components |
| RF command-queue enable gate | Boot-time JEDEC check | SPI NOR flash (>= 1 MiB) | Headset installs internal command-queue state pointer only when SPI NOR capacity >= 1 MiB |

### 3.2 Orthogonal State Boundaries

Physical cable presence, active operating mode, stored pairing records, discoverability, and host transport readiness are independent state variables. Treating one as a proxy for another causes false diagnostic conclusions:

| State dimension | Common misconception | Actual hardware behavior |
|---|---|---|
| **USB cable attachment vs. active mode** | Absence of `35BB:A21F` on the USB bus means the headset is unplugged or powered off. | Connecting the USB Type-C cable supplies charging power without forcing USB sound card mode. A tethered headset remains in 2.4 GHz or Bluetooth mode until switched explicitly. |
| **Stored Bluetooth bonds vs. discoverability** | Switching to Bluetooth mode always makes the headset discoverable to a new host. | The headset enters open Classic Bluetooth pairing automatically **only** when its stored peer list is empty. When a bonded peer exists, it attempts reconnection and stays non-discoverable even if that peer is offline. |
| **BLE visibility vs. active audio mode** | Seeing the BLE GATT service means the headset is in Bluetooth audio mode. | The dual-mode Bluetooth controller can continue advertising its BLE GATT control service while the headset's active audio mode is 2.4 GHz. |
| **Mode-switch command vs. target link readiness** | Completing a `switch_mode` write over HID or Bluetooth means the destination transport is connected. | A mode-switch write only initiates the asynchronous transition. Clients must poll or re-enumerate on the destination transport to confirm readiness. |

---

## 4. Cross-Protocol Capability Summary

The USB HID and Bluetooth control planes expose overlapping headset features with different readback guarantees. Detailed wire opcodes and payload layouts are defined in [[protocol/hecate-hid-protocol.md|HECATE HID protocol]] and [[protocol/edifier-bluetooth-protocol.md|EDIFIER Bluetooth protocol]].

| Capability | USB HID (`35BB:A21F` / `35BB:A220`) | EDIFIER Bluetooth (RFCOMM / BLE GATT) |
|---|---|---|
| **Firmware version & MAC readback** | `combined_info` returns combined link, battery, and version tuples; `device_mac` returns the active 2.4 GHz peer MAC while linked; dongle-local `CMD_GET_VENSION` reads the dongle version independently | Separate getters for firmware version, Classic Bluetooth MAC, and Bluetooth device name |
| **Settings readback** | Only RGB lighting (`lighting_status`) is readable over direct USB; mic mute, sound-effect selector, power-off timer, and mode have **no HID getter** | **Full readback** for prompt volume, game mode, active input source, mic mute, auto-off timer, button mapping, and active/custom EQ |
| **Onboard audio & EQ control** | 4-state `onboard_sound_and_eq_gate` selector coordinated with the Windows THX APO ([[firmware/onboard-dsp-and-eq.md\|Headset onboard DSP and EQ]]) | Scene mode toggle, 3-preset regular EQ selector, and 10-band/4-band custom EQ read/write/reset |
| **Operating-mode switch** | `connection_mode` targets `2.4 GHz`, `Bluetooth`, or `USB sound card` explicitly | Source toggle (`setInputSource`) switches between `Bluetooth` and `2.4 GHz` via a deferred event |
| **2.4 GHz dongle binding** | Headset and dongle `bind_dongle_and_headset` commands | Headset-side `setDongleBind` command, combinable with dongle HID `bind_dongle_and_headset` ([[firmware/runtime-mode-and-pairing.md\|Tri-mode switching and pairing]]) |
| **Bond clear & factory reset** | `reset_device` supports both Bluetooth bond clear and factory reset | Factory reset triggers reset/mode transition; `setClearPair` is a traced no-op on G3 firmware |

---

## Appendix: Target Binaries, Versions, and Key Addresses

| Artifact | Version | Size | SHA-256 |
|---|---|---:|---|
| `upgrade_device.ufw` (headset container) | `1.1.4` | 3,343,872 B | `17543347f84ac38c57e128d1bacd137512f12ba5e1a3eaf1241a2c803b872c49` |
| `upgrade_dongle.ufw` (dongle container) | `1.0.8` | 1,153,984 B | `a0d366edb92386062b36919312e377f823c7ec2c8253e3d01ac969f95848a637` |

Unpacking and load-map disassembly instructions (`pi32v2` `q32s` application binaries mapped at `0x06000100`, plus the startup RAM slice `0x06098640..0x0609C7F8` mapped at `0x0014ACA0..0x0014EE58`) are in [[methodology/jieli-mcu-analysis.md|Jieli MCU program analysis]].

### Headset Application (`app.bin` from `hecate-g3wireless-controller/resources/firmware/upgrade_device.ufw`, base `0x06000000`)

| Reconstructed symbol | Address or field | Role |
|---|---|---|
| `application_state_base` | `0x001471B0` | Root headset application state structure |
| `reported_gaming_flag` | `0x001471BD` | `state + 0x0D`, VM record `0x0E` byte 0 |
| `regular_eq_selector` | `0x001471BE` | `state + 0x0E`, VM record `0x0E` byte 1 |
| `flash_capacity_gate` | `0x06012CB8` → `0x0600F8C6` | Verifies SPI flash capacity >= 1 MiB (`0x0602AA66`) via RAM helper `0x0014BDA0` |

---

## See Also

- [[firmware/runtime-mode-and-pairing.md|Tri-mode switching and pairing]]: mode-switch arbitration, 2.4 GHz `AT+` RF bridge, BLE/USB dongle binding, and deferred reset state machine
- [[firmware/usb-descriptor-host-classifier.md|Dongle USB descriptor quirk]]: USB descriptor-length host classifier and cross-platform symptom matrix
- [[hardware/linux-usb-enumeration-remediation.md|Linux USB enumeration remediation]]: `usbcore.quirks` and port-cycle remediation
- [[protocol/hecate-hid-protocol.md|HECATE HID protocol]]: USB HID report framing and command catalog
- [[protocol/edifier-bluetooth-protocol.md|EDIFIER Bluetooth protocol]]: RFCOMM and BLE GATT framing and command tables
- [[protocol/uboot-protocol.md|Jieli UBOOT protocol]]: `4C4A:3442` bootloader SCSI transport and flash session
- [[vendor/windows-hecate-manager.md|Windows HECATE Gaming Center]]: host manager architecture and INI storage
- [[vendor/thx-spatial-apo-and-pipewire.md|THX Spatial APO and PipeWire]]: host spatial DSP pipeline
- [[firmware/onboard-dsp-and-eq.md|Headset onboard DSP and EQ]]: headset-side DSP graph, gaming flags, and EQ persistence
- [[controller/controller-technical-architecture.md|Cross-platform Rust and Slint controller]]: multi-transport desktop controller implementation
- [[firmware/jieli-ufw-container-format.md|Jieli UFW container format]]: UFW/JLFS firmware package structure
- [[firmware/jieli-flash-programming-pipeline.md|Jieli flash programming pipeline]]: flash image preparation and programming
- [[methodology/jieli-mcu-analysis.md|Jieli MCU program analysis]]: `pi32v2` (`q32s`) firmware load-map disassembly
