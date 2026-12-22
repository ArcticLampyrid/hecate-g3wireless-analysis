---
type: article
title: "Headset Onboard DSP and Equalizer State Machine"
local: false
description: "Headset internal audio graphs, onboard EQ tables, Flash VM persistence, and host EQ master coordination."
tags:
  - audio-dsp
  - eq-dsp
  - sh55
  - ats2831p
  - usb-hid
  - ble
eager: off
---

## 1. Two equalizers in series

When connected to a Windows host with the THX driver installed, the HECATE G3 Wireless THX headset has two independent equalizers in series:

1. **The host 10-band parametric EQ** rendered by `ThxV3APO.dll` on the host CPU (see [[vendor/thx-spatial-apo-and-pipewire.md|THX Spatial APO and PipeWire]]).
2. **The onboard graph tables** inside the headset firmware (`stream.bin` nodes `EQ11`, `EQ111`, and `MusicEqBt`), executed by the headset's AC701N (`BR28`) DSP.

The HID onboard-sound command selects which onboard table loads in USB mode and updates the reported gaming flag, whereas the EDIFIER Bluetooth command set selects the regular preset table and edits the four-band custom table. Wire opcodes and payload layouts are specified in [[protocol/hecate-hid-protocol.md#onboard-sound-selectors-command-06|HECATE HID protocol]] and [[protocol/edifier-bluetooth-protocol.md#level-7--custom-eq|EDIFIER Bluetooth protocol]].

```text
application stream ──► [ APO: 10-band EQ, upmix, spatial ] ──► stereo PCM ──► USB ──► [ headset graph: EQ11 / EQ111 ] ──► DAC
                                  ▲                                                          ▲
                     gRPC multi_eq_* / eq_enabled                              HID onboard-sound · Bluetooth EQ preset
```

## 2. Firmware EQ state variables

The headset firmware maintains three single-byte state variables plus a two-byte cache of the last applied graph table:

| Reconstructed handle | Meaning | Written by |
|---|---|---|
| `live_gaming_flag` (`G`) | Whether the headset considers low-latency gaming mode live; selects the Gaming curve (`Table 1`) when the HID device-curve selector loads a table | Physical FPS/gaming key toggle, Bluetooth scene gaming event, boot restore from Flash VM `0x0E` |
| `reported_gaming_flag` (`R`) | Whether the headset reports gaming mode as active; gates Bluetooth regular EQ preset selection and is cleared/set by the HID voice-prompt selectors | HID onboard-sound selector, Bluetooth scene/preset handlers |
| `regular_eq_selector` (`S`) | Selected regular preset `0..3` (`Table 0`, `Table 2`, `Table 3`, or custom table) | Bluetooth EQ preset setter only |
| `graph_cache` (`kind`, `index`) | Last table kind (`custom` or `table`) and index (`0..4`) applied; replayed when an audio graph opens | `load_graph_table` and `apply_regular_eq_selector` |

`live_gaming_flag` and `reported_gaming_flag` are deliberately separate: the HID device-curve selector chooses between `Table 0` and `Table 1` from `live_gaming_flag`, whereas the HID voice-prompt selectors only change `reported_gaming_flag`. Consequently, a voice-prompt command never alters the active filter curve, and the Game voice-prompt selector can block a subsequent Bluetooth preset write without changing what is currently playing.

## 3. Behavior by digital connection mode

| Connection mode | Audio transport | Playback graph & EQ node | Host APO / DSP | Onboard EQ control |
|---|---|---|---|---|
| **USB sound card** (`35BB:A21F`, app ID `5`) | `MI_01` stereo UAC endpoint (`S16_LE` / `S24_3LE`, 44.1 / 48 / 96 kHz) | Dedicated USB Speaker low-latency graph built by `enter_usb_audio_mode`; onboard node `EQ111` | Yes (`ThxV3APO.dll` bound via `thx_hecate_g3wireless_usb_direct.inf`) | HID flat-bypass selector loads `Table 4`; HID device-curve selector loads `Table 0` or `Table 1` by `live_gaming_flag` |
| **2.4 GHz wireless** (`35BB:A220` Type-C or USB-A adapter) | `MI_01` stereo UAC endpoint at 48 kHz | Wireless playback graph `A2DP_RX_DONGLE` with onboard node `EQ11` and a `DRC` limiter node | Yes (`ThxV3APO.dll` bound via `dongle.inf`) | Physical FPS toggle or BLE EQ commands update `EQ11`; forwarded HID onboard-sound selectors miss on node name `EMusicEqBt` (see Section 7) |
| **Bluetooth** (Classic A2DP + RFCOMM / BLE GATT) | Host Bluetooth A2DP sink | `A2DP_RX_COMMON` with node `MusicEqBt` (`Tables 0..1`) / `EQ11` plus a `DRC` limiter node | No vendor APO on Bluetooth audio endpoints | Bluetooth EQ preset command selects `Tables 0, 2, 3` or the 4-band custom EQ table |

## 4. Behavior by EQ and sound-control action

In the table below, `Table loaded` is the `stream.bin` graph table applied by the action, `Reported flag` is `reported_gaming_flag` (`R`), and `Regular selector` is `regular_eq_selector` (`S`).

| Action | Entry point | Table loaded | Reported flag (`R`) | Regular selector (`S`) | Voice prompt | Audible result |
|---|---|---|---|---|---|---|
| Windows EQ master ON | HID flat-bypass selector + gRPC `multi_eq_enabled = true`, `eq_enabled = true` | `Table 4` (flat) on `EQ111` | `1` only if `G == 1` | Unchanged | None | Host APO renders the 10-band curve; onboard curve is flat |
| Windows EQ master OFF | HID device-curve selector + gRPC `multi_eq_enabled = false`, `eq_enabled = false` | `Table 0` (flat), or `Table 1` (Gaming) when `G == 1` | `1` only if `G == 1` | Unchanged | None | Onboard flat or Gaming curve; host EQ off |
| Windows Music / Game profile | HID flat-bypass selector then Music / Game prompt selector (+ gRPC) | `Table 4`, from flat-bypass | Music → `0`; Game → `1` | Unchanged | `game_out` / `game_in` | Host APO renders curve; headset plays prompt; Game prompt blocks Bluetooth preset writes |
| HID flat-bypass selector | Direct or proxied HID main channel | `Table 4` (flat) | `1` only if `G == 1` | Unchanged | None | Flat 0 dB curve on `EQ111` |
| HID device-curve selector | Direct or proxied HID main channel | `Table 0` (`G == 0`) or `Table 1` (`G == 1`) | `1` only if `G == 1` | Unchanged | None | Flat or Gaming curve on `EQ111` |
| HID Music / Game prompt selector | Direct or proxied HID main channel | None | `0` (Music) / `1` (Game) | Unchanged | `game_out` / `game_in` | Prompt only; no table change |
| Physical FPS / gaming toggle | Keymap action → `set_live_gaming` → `apply_regular_eq_selector` | Live update to `EQ11` | Updated with gaming state | Unchanged | Scene prompt | Switches between Gaming (`Table 1`) and stored regular preset |
| Bluetooth EQ preset setter | Bluetooth preset command (selectors `0..3`) | `0` → `Table 0`, `1` → `Table 2`, `2` → `Table 3`, `3` → custom | Must be `0`; otherwise refused | Set to `0..3`; saved in VM `0x0E` | `tone_en/eq_tone.*` | Selected regular or custom table is loaded |
| Bluetooth custom EQ write / reset | Bluetooth single-band, bulk-write, or reset command | Updates `custom_eq_coefficients`; pushed to `EQ11` and `MusicEqBt` | Unchanged | Unchanged (audible when `S == 3`) | None | Updates or resets the four wire-editable bands |

Key consequences:

- **Voice-prompt selectors never load a filter table:** they only play a prompt and set or clear `reported_gaming_flag` in RAM.
- **The HID device-curve selector never chooses a regular preset:** it chooses only between `Table 0` (flat) and `Table 1` (Gaming) based on `live_gaming_flag`. `Table 2` and `Table 3` are reachable only via the Bluetooth EQ preset command.
- **HID acknowledgements are not readback:** the HID onboard-sound reply reports command completion only.

## 5. EQ master coordination with the Windows THX service

The EQ master switch in `HECATE.exe` (see [[vendor/windows-hecate-manager.md|Windows HECATE manager]]) acts on both the host APO and the headset MCU at once. Paired USBPcap recordings of the HID control channel and TLS gRPC snapshots of the THX service property store establish the coordination sequence:

```text
 EQ master switch in HECATE.exe  (set_eq_master_switch)
        │
        ├── THX gRPC over TLS ──► /thx.proto.ThxAudioProperties/SetProperty
        │        ├─ endpoint "headphones": multi_eq_enabled = enabled
        │        └─ endpoint "headphones": eq_enabled       = enabled
        │
        └── send_onboard_sound_selector(enabled ? FLAT_BYPASS : DEVICE_CURVE)
                 └─ HID main channel onboard-sound command (USB or 2.4 GHz)
                        └─ apply_onboard_sound_mode(selector) on the headset MCU
```

| Official UI action | Vendor HID action (`MI_03`) | Host THX gRPC properties (`endpoint_id = "headphones"`) |
|---|---|---|
| **EQ master ON** | Onboard-sound flat-bypass selector | `multi_eq_enabled = true` **and** `eq_enabled = true` |
| **EQ master OFF** | Onboard-sound device-curve selector | `multi_eq_enabled = false` **and** `eq_enabled = false` |
| **THX Spatial ON / OFF** | *None* | `spatial_enabled = true` / `false` |
| **THX Upmix ON / OFF** | *None* | `upmix_enabled = true` / `false` |

```text
set_eq_master_switch(enabled):                    # HECATE.exe, host side
    thx.set("headphones", multi_eq_enabled, enabled)
    thx.set("headphones", eq_enabled,       enabled)
    send_onboard_sound_selector(enabled ? FLAT_BYPASS : DEVICE_CURVE)
```

Key coordination rules:

- **Swapping active profiles rather than bypassing hardware DSP:** toggling the EQ master switch ON enables `multi_eq_enabled` and `eq_enabled` over gRPC and sends the onboard-sound flat-bypass selector so the headset loads its all-zero flat graph table (`Table 4`) while the host APO renders the 10-band curve. Toggling it OFF disables the host EQ over gRPC and instructs the headset to restore its own flat (`Table 0`) or Gaming (`Table 1`) curve.
- **Voice-prompt triggers on preset selection:** selecting a stored Music or Game profile in the Windows UI while host EQ is active sends the flat-bypass selector followed by the Music or Game voice-prompt selector. The second command exists only so the headset plays its voice prompt (`game_out` or `game_in`): the 10-band curve is rendered by the host APO, and the headset's stored preset is not modified.
- **Orthogonality with Spatial Audio:** turning on EQ and turning on THX Spatial Audio are not mutually exclusive; both can be active simultaneously on the host.
- **Snapshot discipline for preset previews:** because selecting a stored THX preset overwrites all 10 band properties in the service, any automated test or profile preview must snapshot and restore the entire endpoint property dictionary rather than individual band keys. Restoring a preset identifier alone silently discards unsaved curve edits.

## 6. Graph tables in `stream.bin` (`EQ11` and `EQ111`)

Section 5 of `stream.bin` (unpacked from `upgrade_device.ufw`) holds the onboard biquad filter tables. `EQ11` and `EQ111` share five payloads of `0xA8` bytes each (an 8-byte header plus ten 16-byte band records). `MusicEqBt` exposes only `Table 0` and `Table 1`, and `EMusicEqBt` has no entry in `stream.bin`.

| Table index | Selected by | Filter curve content |
|---:|---|---|
| `0` | Default; HID device-curve selector with `G = 0`; Bluetooth preset `0` (Default / Music) | Flat, 0 dB across all 10 bands |
| `1` | HID device-curve selector with `G = 1`; Bluetooth scene gaming mode | **Gaming curve:** global gain −2.97 dB; 1150 Hz +0.07 dB; 2320 Hz +0.73 dB; 5127 Hz +3.66 dB; 9113 Hz −2.33 dB; other bands 0 dB |
| `2` | Bluetooth preset `1` (Game preset) | **Regular preset 1:** global gain 0 dB; 20 Hz −1.00 dB (Q=1.0); 53 Hz −1.00 dB (Q=0.7); 111 Hz −5.09 dB (Q=0.8); 199 Hz −5.13 dB (Q=0.8); 409 Hz −5.00 dB (Q=0.8); 1013 Hz −0.15 dB (Q=1.0); 3040 Hz +0.30 dB (Q=1.0); 5166 Hz +0.25 dB (Q=1.2); 8907 Hz −1.14 dB (Q=0.7); 21599 Hz 0.00 dB (Q=0.7) |
| `3` | Bluetooth preset `2` (Movie preset) | **Regular preset 2:** global gain 0 dB; 20 Hz +0.10 dB (Q=0.7); 53 Hz +0.20 dB (Q=0.7); 114 Hz −4.94 dB (Q=0.9); 197 Hz −2.57 dB (Q=1.5); 401 Hz −0.30 dB (Q=0.7); 1013 Hz −0.20 dB (Q=1.0); 3040 Hz +0.30 dB (Q=1.0); 5166 Hz −2.30 dB (Q=1.2); 8643 Hz −3.20 dB (Q=0.7); 21599 Hz 0.00 dB (Q=0.7) |
| `4` | HID flat-bypass selector (host EQ active) | Flat, all-zero |

The **custom EQ table** is stored separately from `stream.bin`: ten internal 16-byte records in `custom_eq_coefficients`. Its first four records are populated from the four wire-editable bands (100 Hz, 500 Hz, 2 kHz, and 8 kHz) persisted in Flash VM record `0x17` (24 bytes, with 3-byte metadata in VM record `0x18`). Selecting Bluetooth preset `3` activates this custom table.

## 7. Sequence combinations by transport

Notation: `G` = `live_gaming_flag`, `R` = `reported_gaming_flag`, `S` = `regular_eq_selector`.

### 7.1 USB sound card mode (`35BB:A21F`, active node `EQ111`)

| Target state | Required sequence | Firmware effect |
|---|---|---|
| Flat bypass (`Table 4`, 0 dB) | Send HID flat-bypass selector | Loads `Table 4` onto `EQ111`. If `G == 1`, exits live gaming (`exit_live_gaming(0, 0, 300)`), restores `S` on `EQ11`, and sets `R = 1`. |
| Onboard Gaming curve (`Table 1`) | Set `G = 1` (via physical FPS key or prior wireless gaming state), then send HID device-curve selector (or reopen the USB playback stream) | With `G == 1`, loads `Table 1` onto `EQ111` and exits live gaming. With `G == 0`, loads `Table 0` (flat). |
| Stored regular preset (`Table 0, 2, 3`) or custom EQ | Select the preset or custom curve over Bluetooth (persisted in VM `0x0E` / `0x17`), then enter USB mode | `enter_usb_audio_mode` loads the shared cache from VM `0x0E`, and `create_audio_graph` applies it to `EQ111`. |
| Host APO with voice prompt | Send HID flat-bypass selector, then Music or Game prompt selector | `Table 4` remains on `EQ111`; headset plays `game_out` or `game_in` and updates `R`. |

### 7.2 Bluetooth Classic / BLE

| Target state | Required sequence | Firmware effect |
|---|---|---|
| Gaming curve (`Table 1`, low latency) | Press physical FPS toggle or send Bluetooth scene gaming command | Sets `G = 1` and `R = 1`, persists VM `0x0E = [1, S]`, and loads `Table 1` onto `EQ11`. |
| Regular preset (`0..2`) or custom EQ (`3`) | 1. Ensure `R == 0` (exit gaming scene or send HID Music prompt selector); 2. Send Bluetooth EQ preset setter (`0..3`); 3. Optionally write custom EQ bands | `gate_regular_eq_preset` rejects preset writes while `R != 0`. Step 2 updates `S`, persists VM `0x0E`, and calls `apply_regular_eq_selector(1)`. |

### 7.3 2.4 GHz wireless mode (`35BB:A220`)

| Target state | Required sequence | Firmware effect |
|---|---|---|
| Live wireless EQ switching | Press physical FPS toggle, or send BLE EQ preset / custom EQ commands | Targets `EQ11` directly. |
| Proxied HID onboard-sound command | Send HID onboard-sound selector to dongle | In a non-USB context on the headset, `apply_onboard_sound_mode` passes node name `EMusicEqBt` to `load_graph_table`. Because `stream.bin` has `MusicEqBt` (hash `0x0132`) but no `EMusicEqBt` (hash `0x73B7`), the table lookup misses; only side effects (exiting live gaming, playing prompts, and updating `R`) execute. |

## 8. Boot defaults, Flash VM persistence, and cross-mode transitions

| State | Boot default | Persistence | Writers |
|---|---|---|---|
| `live_gaming_flag` (`G`) | `0` | Byte 0 of 2-byte VM record `0x0E` (persisted by physical toggle, Bluetooth scene/preset handlers, or factory reset; never persisted by HID onboard-sound commands) | `set_live_gaming`, `persist_gaming_state` |
| `reported_gaming_flag` (`R`) | `0` (or restored from VM `0x0E` byte 0 at wireless startup) | RAM-only when written by HID onboard-sound commands; persisted to VM `0x0E` byte 0 by Bluetooth scene/preset handlers | `apply_onboard_sound_mode`, `dispatch_bluetooth_event` |
| `regular_eq_selector` (`S`, `0..3`) | `0` (`Table 0`) | Byte 1 of VM record `0x0E` | Bluetooth EQ preset handler |
| `graph_cache` (`kind`, `index`) | Recomputed at startup | RAM-only; rebuilt from VM `0x0E` and VM `0x17` / `0x18` on mode entry | `load_graph_table`, `apply_regular_eq_selector` |
| Custom coefficient table (10 bands; first 4 wire-editable) | Flat 0 dB ROM defaults (`load_custom_eq_rom_defaults`) | VM record `0x17` (24 B) and VM record `0x18` (3 B) | Bluetooth custom EQ write and reset handlers |

Four transition rules follow from `create_audio_graph` and the mode-entry routines:

1. **Bluetooth preset/custom edits and the physical FPS toggle persist across modes:** they update VM `0x0E` / `0x17` and the shared graph cache, which the next audio graph creation applies to the new mode's node.
2. **Wireless Gaming mode (`G = 1`) falls back to the stored regular preset on USB entry:** `enter_wireless_mode` restores gaming mode from VM `0x0E` byte 0, whereas `enter_usb_audio_mode` calls `apply_regular_eq_selector(0)` and applies VM `0x0E` byte 1.
3. **HID onboard-sound table overrides do not survive mode transitions:** they do not write VM `0x0E`, so re-entering a mode reloads the persisted VM `0x0E` preset into the shared cache.
4. **`R = 1` blocks Bluetooth preset selection after a mode change:** if the HID Game prompt selector sets `R = 1` and the headset switches to Bluetooth without clearing `R`, `gate_regular_eq_preset` refuses preset changes until gaming mode is exited or `R` is cleared.

## Appendix: Target Binaries, Versions, and Key Addresses

| Artifact | Version | Mapping base | SHA-256 |
|---|---|---:|---|
| `upgrade_device.ufw` (headset container) | `1.1.4` | — | `17543347f84ac38c57e128d1bacd137512f12ba5e1a3eaf1241a2c803b872c49` |
| Headset `app.bin` (unpacked from `hecate-g3wireless-controller/resources/firmware/upgrade_device.ufw`) | `1.1.4` | `0x06000100` (image base `0x06000000`) | `b2f325058a61c45e63946d2654affb45f20f7913d0326cd1c40617d24cec0ede` |

### Headset firmware audio and EQ routines

| Handle | Address | Role |
|---|---|---|
| `apply_onboard_sound_mode` | `0x0600F7F6` | HID onboard-sound handler; updates `reported_gaming_flag` and loads `EQ111` / `EMusicEqBt` tables |
| `set_live_gaming` | `0x0600961A` | Physical gaming toggle: sets `live_gaming_flag` and live-targets `EQ11` |
| `is_live_gaming` | `0x06008F94` | Predicate read by the HID onboard-sound handler |
| `exit_live_gaming` | `0x0601A892` | Leaves live gaming with a 300 ms transition |
| `persist_gaming_state` | `0x0601B4A0` | Writes `[gaming, selector]` to the 2-byte VM record `0x0E` |
| `apply_regular_eq_selector` | `0x0601B4BC` | Applies the cached regular selector to `EQ11` |
| `gate_regular_eq_preset` | `0x0600F7DC` | Bluetooth preset gate; returns `0xFF` while `reported_gaming_flag != 0` |
| `dispatch_bluetooth_event` | `0x0600F6F2` | Bluetooth scene (`0x69` at `0x0600F704`) and preset (`0x68` at `0x0600F722`–`0x0600F7A2`) handling |
| `select_regular_eq_preset` | `0x0600F78A` | Persists `regular_eq_selector` to VM `0x0E` |
| `write_custom_eq` | `0x0600DC88` | Applies custom EQ band data to `custom_eq_coefficients` |
| `reset_custom_eq` | `0x0600EC60` → `0x0600DF66` | Restores the four flat ROM custom-EQ records |
| `load_custom_eq_rom_defaults` | `0x0600DF66` | Copies four 16-byte records from ROM `0x060851B4` into `0x00144EC8` |
| `load_graph_table` | `0x0602154C` | Loads a `stream.bin` Section 5 table by name and index and updates the shared cache |
| `EMusicEqBt` name literal | `0x06087D7D` | Node name passed in a non-USB context; no matching `stream.bin` entry |
| `create_audio_graph` | `0x06002EFA` (via `0x06002DF8`) | Graph creation callback: applies cached table kind and index |
| `enter_usb_audio_mode` | `0x0601CD40` → `0x0601CE02` | USB entry: applies regular selector, builds USB Speaker graph (`0x06045AD8`) |
| `enter_wireless_mode` | `0x06018E00` / `0x0601902C` | Wireless startup: enters gaming mode from VM `0x0E` byte 0 |
| `read_persisted_mode` | `0x0601CCF8` → `0x0601CD3A` | Boot-time VM `0x0E` read |
| `factory_reset` | `0x06012ACC` → `0x06003418`, completion `0x06019C1E` | Clears VM `0x1D`, writes `[0, S]` to VM `0x0E`, resets audio graph, clears VM `0x3D` and `0x0D`, and powers off |

### Firmware state addresses and `stream.bin` layout

| Handle / table | Address / offsets | Notes |
|---|---|---|
| `live_gaming_flag` | `S+0xCC5` (`0x00147E75`) | 1 byte |
| `reported_gaming_flag` | `S+0x0D` (`0x001471BD`) | 1 byte |
| `regular_eq_selector` | `S+0x0E` (`0x001471BE`) | 1 byte (`0..3`) |
| `graph_cache` (`kind`, `index`) | `S+0x2F` (`0x001471DF`), `S+0x30` (`0x001471E0`) | `kind`: `1` custom, `2` table; `index`: `0..4` |
| VM `0x0E` staging | `S+0x74` / `S+0x75` (`0x00147224` / `0x00147225`) | 2 bytes: gaming flag, regular selector |
| `custom_eq_coefficients` | `0x00144EC8` | 10 × 16 bytes, selected by `S+0x298 = 1` |
| VM `0x17` / VM `0x18` staging | `0x00148B24` (24 B) / `0x00148B3C` (3 B) | Four wire-editable bands and custom metadata |
| ROM custom-EQ defaults | `0x060851B4` | Four 16-byte records: type 2, 100/500/2000/8000 Hz, gain `0`, Q `0x3F333333` |
| `stream.bin` `EQ11` (hash `0x44BD`) | Index `0x92E`–`0x9AE`; payloads `0x1352`, `0x13FA`, `0x14A2`, `0x154A`, `0x15F2` | Five `0xA8`-byte tables in `stream.bin` (unpacked from `hecate-g3wireless-controller/resources/firmware/upgrade_device.ufw`) |
| `stream.bin` `EQ111` (hash `0xDC8E`) | Index `0xA4E`–`0xACE`; same five payloads | Shared with `EQ11` |
| `stream.bin` `MusicEqBt` (hash `0x0132`) | Index `0x8EE`, `0x90E` | Tables 0 and 1 only; `EMusicEqBt` (`0x73B7`) is absent |
