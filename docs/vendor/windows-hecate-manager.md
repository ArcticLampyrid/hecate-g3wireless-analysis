---
type: article
title: "Windows HECATE Manager Architecture and Firmware-Version Check Defect"
local: false
description: "HECATE.exe three-layer host architecture, device vs. host feature boundary, and the query_status relay timeout UI defect."
tags:
  - windows
  - hecate-exe
  - usb-hid
  - eq-dsp
  - rf-24g
eager: off
---

# Windows HECATE Manager Architecture and Firmware-Version Check Defect

## 1. Three-layer host architecture

The official Windows control application (**HECATE** `1.1.43`, `HECATE.exe`) presents a unified UI for the G3 Wireless THX headset, but internally splits control across three separate layers:

1. **Device-side USB HID and firmware updates** (`Connecter_G5Max` inside `HECATE.exe`, `hidapi.dll`, and `JLSDK/jl_firmware_upgrade_x64.dll`), which communicate with the headset (`35BB:A21F`), dongle (`35BB:A220`), and bootloader (`4C4A:3442`).
2. **Host-side Windows Core Audio** (`IAudioEndpointVolume`), which controls speaker and microphone volume and mute on the Windows endpoint.
3. **Host-side THX Spatial Audio service and APO** (`ThxService` via TLS gRPC `/thx.proto.ThxAudioProperties/` and `ThxV3APO.dll` `4.2.35.1506`), which performs all 10-band playback EQ, spatial binaural rendering, 5-channel stereo upmix, bass boost, dialog clarity, volume leveling, and microphone DSP on the Windows CPU before sending ordinary stereo PCM to the USB audio driver (see [[vendor/thx-spatial-apo-and-pipewire.md|THX Spatial APO and PipeWire]]).

```text
                      HECATE.exe (Windows host, Qt6)
          ┌───────────────────┼───────────────────────┐
          │                   │                       │
   1. device control   2. endpoint volume     3. THX gRPC client (TLS)
      Connecter_G5Max    IAudioEndpoint…        /thx.proto.ThxAudio…
          │                   │                       │
          ▼                   ▼                       ▼
   Vendor USB HID         Windows audio         ThxService ──► ThxV3APO.dll
   35BB:A21F headset       endpoint               APO in the audio engine
   35BB:A220 dongle       (volume, mute)                   │
   4C4A:3442 UBOOT                                         │ stereo PCM
          │                                                │
          └───────────── USB Audio Class ◄─────────────────┘
                    (MI_01 stereo out, MI_02 mono in)
```

### 1.1 Component inventory

| Component | Role | Notes |
|---|---|---|
| `HECATE.exe` (Qt6, MSVC x64) | Main GUI, `DeviceMgr`, `Connecter_G5Max`, and an embedded `grpc_core` TLS client | Reads `devices/010_g3wirelessthx.json`, `extrainfo.ini`, and `deviceresource/g3wirelessthx/` |
| `hidapi.dll` | Standard HID transport (`hid_open_path`, `hid_write`, `hid_read_timeout`) | Opens `mi_03&col02` (`35BB:A21F`) and `mi_03&col03` (`35BB:A220`) |
| `JLSDK/jl_firmware_upgrade_x64.dll` | Jieli UFW upgrade engine | Exports `JL_loadUfwData`, `JL_queryDevicePidVid`, `JL_upgradeDevice`, etc. (see [[firmware/jieli-flash-programming-pipeline.md\|Jieli flash programming pipeline]]) |
| `C:/ProgramData/thx/hecate_g3wireless/thx_properties.tcp` | Local THX service discovery file | JSON containing the dynamic `localhost:<port>` and the local PEM TLS certificate |
| `ThxV3APO.dll` (`4.2.35.1506`) | Windows Audio Engine SFX/MFX/EFX Audio Processing Object | Bound by `thx_hecate_g3wireless_usb_direct.inf` and `dongle.inf` to `MI_00` (`headphones` and `microphone` signal flows) |
| Embedded `thx_audio_properties.proto` descriptor | Interface contract of the THX service | Defines 35 messages and 17 RPC methods under `/thx.proto.ThxAudioProperties/` (`GetVersion`, `GetProperty`, `SetProperty`, preset RPCs) |
| `upgrade_device.ufw` (`1.1.4`) | Headset firmware container | Served to `4C4A:3442` through the JLSDK engine; its `stream.bin` carries the onboard graph tables |

## 2. Device vs. host feature boundary

Everything the headset can do without a Windows host lives in Layer 1; everything that only changes Windows endpoint gain lives in Layer 2; and everything that shapes audio samples before the USB wire lives in Layer 3. Wire opcodes and frame layouts for Layer 1 are specified in [[protocol/hecate-hid-protocol.md|HECATE HID protocol]].

| Feature in `HECATE.exe` | Execution layer | Mechanism |
|---|---|---|
| Combined status, battery %, MAC address, firmware versions | Headset / dongle MCU | HID main-channel status/battery/MAC queries and dongle-local version query |
| Auto power-off timer, prompt volume | Headset MCU | HID main-channel shutdown-timer and prompt-volume setters |
| Onboard sound selectors and prompts | Headset MCU | HID main-channel onboard-sound selector (flat bypass, live-gaming curve selection, and voice prompts; see [[firmware/onboard-dsp-and-eq.md\|Headset onboard DSP and EQ]]) |
| Connection mode (`2.4G` / `BT` / `USB`), BT bond clear, factory reset | Headset MCU | HID main-channel mode-switch and bond-clear/factory-reset commands |
| RGB lighting (protocol namespace) | Headset MCU | HID settings/lighting channel (readback, enable, compound write) |
| Playback & microphone volume and mute | Windows Core Audio | Host endpoint volume API (no vendor HID traffic) |
| **10-band playback EQ** (32 Hz–16 kHz, ±12 dB, Q, filter type, presets) | **Windows THX service & APO** | TLS gRPC `/thx.proto.ThxAudioProperties/SetProperty` (`multi_eq_*` on `headphones`) |
| **THX Spatial Audio** (stereo vs. spatial) & **stereo upmix** | **Windows THX service & APO** | TLS gRPC `spatial_enabled` and `upmix_enabled` on `headphones` (no vendor HID traffic) |
| **Bass boost, dialog clarity, volume leveling** | **Windows THX service & APO** | TLS gRPC bool + normalized float properties on `headphones` |
| **Microphone EQ, noise cancellation, gate, clarity, leveling** | **Windows THX service & APO** | TLS gRPC `mic_*` properties on `microphone` |

Only the first five rows use the vendor HID protocol, and only the rows from the 10-band playback EQ downward require Windows. A host without `ThxV3APO.dll` can still reach every device setting, which is the boundary the [[controller/controller-technical-architecture.md|cross-platform controller]] implements.

## 3. Firmware-version check timeout UI defect

Immediately after opening the `35BB:A220` dongle, `HECATE.exe` queries `query_status` with a 2-second timeout to populate its cached headset and dongle firmware versions, then compares the dongle version against the minimum version configured in `extrainfo.ini` (`1.0.3`):

```text
check_versions_on_connect():
    reply = hid_query(query_status, timeout = 2000 ms)
    if reply is None:                           # timed out (e.g. host_type != WINDOWS)
        cached_dongle_version  = 0
        cached_headset_version = 0

    verdict = compare_version(required_minimum = "1.0.3", current = cached_dongle_version)
    if verdict != PASS:
        connection_state = FAILED               # state 3
        failure_reason   = DONGLE_TOO_OLD       # reason 4
        show_error("dongle firmware version too low")
```

When a dongle enumerates with `host_type != WINDOWS` (for example after an unquirked Linux reset prior to VM passthrough; see [[firmware/usb-descriptor-host-classifier.md|Dongle USB descriptor quirk]]) while linked to a powered-on headset:

- `query_peer_mac` succeeds (bypassing the dongle's `host_type` gate), convincing `HECATE.exe` that the dongle is present.
- `query_status` is forwarded over RF, answered by the headset, and **dropped** by `forward_at_vendor_reply` (see [[firmware/runtime-mode-and-pairing.md|Tri-mode switching and pairing]]).
- After 2 seconds, `HandleConnectTimeout` zeroes the cached versions, causing `compare_version("1.0.3", 0)` to fail with connection state `3` and failure reason `4` (**"接收器固件版本过低" / "dongle firmware version too low"**), even though the dongle runs `1.0.8`.

## Appendix: Target Binaries, Versions, and Key Addresses

| Artifact | Version | Size | SHA-256 |
|---|---|---:|---|
| `HECATE.exe` | `1.1.43` (PE `1.0.0.0`) | 28,632,576 B | `f6f3189e1a99ad3fe5e8334b2ba8943679b3b4ea7e224822b73bd43a66c7f92d` |
| `upgrade_device.ufw` (headset firmware container) | `1.1.4` | 3,343,872 B | `17543347f84ac38c57e128d1bacd137512f12ba5e1a3eaf1241a2c803b872c49` |
| `upgrade_dongle.ufw` (dongle firmware container) | `1.0.8` | 1,153,984 B | `a0d366edb92386062b36919312e377f823c7ec2c8253e3d01ac969f95848a637` |

### `HECATE.exe` routine map (image base `0x140000000`)

| Handle | VA / file offset / field | Role |
|---|---|---|
| `send_hid_report` | `0x1400B89D0` | Locked `hid_write` wrapper: validates the device handle, serializes writes, logs outgoing bytes |
| `query_device` | `0x1400A6870` | Query dispatcher: builds main-channel and settings queries from internal property IDs |
| `build_settings_frame` | `0x1400A6DC0` | Settings frame builder for main-channel setter commands |
| `Connecter_G5Max::HandleConnectTimeout` | `0x1400A6170` | Timeout handler that zeroes cached firmware versions and triggers version comparison |
| `cached_headset_version` | `record + 0x1C` | Cached headset version integer (zeroed on timeout) |
| `cached_dongle_version` | `record + 0x20` | Cached dongle version integer (zeroed on timeout) |
| `required_dongle_minimum` | `record + 0x178` | Minimum dongle version loaded from `extrainfo.ini` (`1.0.3`) |
| `compare_version_tuple` | `0x1402F38F0` | Version comparison called at `0x1400A6576` |
| `set_failure_reason_dongle_old` | `0x1400A65A8` / `0x1400A65BC` | Sets connection state `3` and failure reason `4` (UI table at `0x140320683`) |
| `parse_hid_reply` | `0x1400A7C90`–`0x1400AB51F` | HID response parser: validates replies, checks the wireless link flag, ignores bind ACKs (`0x1400AAA36`) |
| `Connecter_G5Max::BindSlot` / `pair_dongle` | `0x1401C8540` (UI), `0x1400ADD10` (bind slot `+0xE8`) | Dongle pairing trigger called from `0x1401C88B0`; starts a 10 s timer (`0x1400A7B80`) |
| `set_eq_master_switch` | `0x14027B1F0`–`0x14027B318` (OFF branch `0x14027B290`) | Writes `multi_eq_enabled` and `eq_enabled`, then sends the onboard-sound selector through `send_onboard_sound_selector` |
| `send_onboard_sound_selector` | `0x1400AE110` → `0x1400A739E` (property ID `10`) | Cached onboard-sound setter used by the EQ master switch and preset selection paths |
| Preset selection UI | `0x1401CC790`, `0x1401CE560`, `0x1401CF3E0` | Sends the flat-bypass selector then the voice-prompt selector while the host APO renders the curve |
| `Connecter_G5Max` vtable | `0x141869690` | Device manager implementation used by `DeviceMgr` |
| Embedded `thx_audio_properties.proto` | file offset `0xBF7900` (5,265 B) | `FileDescriptorProto`: 35 messages, 17 RPC methods under `/thx.proto.ThxAudioProperties/` |
