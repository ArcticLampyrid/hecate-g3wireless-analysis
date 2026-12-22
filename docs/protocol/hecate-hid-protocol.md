---
type: article
title: "HECATE G3 Wireless HID Protocol Specification"
local: false
description: "HECATE USB HID reports, commands, replies, and transport rules."
tags: ["hecate", "usb-hid", "protocol", "jieli", "br28"]
eager: off
---

This specification defines the USB HID wire format and command surface of the HECATE G3 Wireless headset, the 2.4 GHz USB dongle, and the dongle-local vendor channel. Other documents refer to commands by semantic name and link here for wire encodings.

- **Reference implementation:** [hecate-g3wireless-controller/src/hid/protocol.rs](../../hecate-g3wireless-controller/src/hid/protocol.rs)
- **Separate Bluetooth transport:** [[protocol/edifier-bluetooth-protocol.md|EDIFIER Bluetooth protocol]] provides genuine setting getters over RFCOMM and BLE; the HID readback limitations below do not apply to Bluetooth.

**Reading guide.** Levels 0–2 define the transport, frame layout, and structural validation rules. Level 3 defines request/reply exchange discipline. Levels 4–6 provide the authoritative opcode and field tables for the main channel, the lighting settings namespace, and the dongle-local channel. Levels 7–8 cover common misreadings and open items. Target binary digests and virtual addresses live in [the appendix](#appendix-target-binary-versions-and-key-addresses).

**Evidence labels.** *Live* = observed in hardware captures or live queries. *Static* = recovered from firmware or the official Windows application. *Fake controller* = emitted by the process-local test harness rather than physical hardware.

## Level 0 — Summary

- Every message is a single **64-byte HID report**.
- Each report begins with a **1-byte Report ID**, a **2-byte magic header**, a **1-byte logical length** (`LEN`), and a **1-byte command opcode** (`CMD`), followed by `LEN - 1` payload bytes and zero padding.
- There is **no checksum, CRC, or sequence number**. Validation relies strictly on the Report ID, magic bytes, length bounds, echoed command opcode, and expected reply length.
- Three logical channels exist:
  1. **Main channel** (`E0` on direct headset, `D0` on dongle, magic `35 BB`)
  2. **Settings namespace** (`ED` on headset or dongle, magic `35 BB`)
  3. **Dongle-local channel** (`02` on dongle, magic `AA 55`)
- Setter replies with a zero status byte are **acknowledgements only**, never setting readbacks.
- A peer MAC reply (`device_mac`) proves that the dongle's SRAM peer buffer was populated during an active radio link; by itself, it is not standalone proof of an active bidirectional control session.

## Level 1 — Devices and Report IDs

| Role | USB VID:PID | Windows collection | Report ID | Usage Page : Usage | Observed endpoints (OUT / IN) |
|---|---|---|---|---|---|
| Direct headset (main) | `35BB:A21F` | `MI_03 Col02` | `E0` | `FF02:0002` | `SET_REPORT` on `EP0` / interrupt `0x82` |
| Direct headset (settings) | `35BB:A21F` | `MI_03` | `ED` | `FF02:0002` | `SET_REPORT` on `EP0` / interrupt `0x82` |
| 2.4 GHz dongle (main) | `35BB:A220` | `MI_03 Col03` | `D0` | `FF02:0002` | interrupt `0x02` / interrupt `0x82` |
| 2.4 GHz dongle (local) | `35BB:A220` | `MI_03 Col02` | `02` | `FF01:0001` | interrupt `0x02` / interrupt `0x82` |

- Each vendor control collection declares a 1-byte Report ID plus 63-byte input and output fields (64 bytes total per report).
- Linux exposes multiple HID report collections behind a single `hidraw` node, and both the dongle and headset classify the host OS by USB configuration-descriptor `wLength` during enumeration (see [[firmware/usb-descriptor-host-classifier.md|Dongle USB descriptor quirk]]). Always select devices by exact USB identity and verified report descriptors rather than taking the first `VID:PID` match.

## Level 2 — Frame Layout and Validation

```text
Offset   0      1..2     3       4       5 .. (3 + LEN)      (4 + LEN) .. 63
        +------+--------+-------+-------+-------------------+---------------+
        | RID  | MAGIC  |  LEN  |  CMD  |      PAYLOAD      |    PADDING    |
        +------+--------+-------+-------+-------------------+---------------+
```

| Offset | Field | Specification |
|---|---|---|
| `0` | `RID` | `E0` (direct headset main), `D0` (dongle main), `ED` (settings namespace), or `02` (dongle-local) |
| `1..2` | `MAGIC` | `35 BB` on `E0`, `D0`, and `ED`; `AA 55` on dongle-local `02` |
| `3` | `LEN` | Byte count of `CMD + PAYLOAD` (`1..60`). This is a byte length, **not** an opcode |
| `4` | `CMD` | Command opcode within the channel's namespace |
| `5..(3+LEN)` | `PAYLOAD` | Command-specific parameters or reply fields (`0..59` bytes) |
| `(4+LEN)..63` | `PADDING` | Zero-padded on transmit; ignored on parse (captured `D0` frames sometimes carry `06` at offset `63`) |

### Structural Validation Order

1. **Report ID:** Must match the target channel (`E0`, `D0`, `ED`, or `02`).
2. **Magic bytes:** Must equal `35 BB` (`E0`/`D0`/`ED`) or `AA 55` (`02`).
3. **Length bounds:** `LEN` must be in `1..=60`, and the buffer must hold at least `4 + LEN` bytes.
4. **Command and shape:** `CMD` and `LEN` must match the expected reply row in Level 4, 5, or 6.

### Worked Frame Example (`combined_info` reply on direct headset)

```text
E0 | 35 BB | 0A | 00 | 00 64 02 01 01 04 01 00 08 | 00 ... 00
RID  MAGIC   LEN  CMD  9-byte payload (offsets 5..13)  padding (offsets 14..63)
```

## Level 3 — Exchange Discipline

1. **Single request in flight:** Serialize all HID I/O per device handle and close competing HID readers first.
2. **Pre-request drain:** Drain stale unread input reports before transmitting a new request.
3. **Full-report writes:** Always write a 64-byte report starting with the channel's Report ID.
4. **Bounded read loop:** Poll for a reply within a bounded timeout (~500 ms for status queries) and discard frames that fail Level 2 validation for the active command.
5. **Acknowledgement vs. readback:** A 1-byte zero status payload (`LEN = 02`, payload `00`) only acknowledges command receipt.
6. **No automatic retries on state transitions:** Never automatically retry `usb_upgrade_entry`, `reset_device`, `bind_dongle_and_headset`, or `connection_mode`.
7. **Official startup sequence:** `HECATE.exe` opens a session by issuing `combined_info`, `device_mac`, `startup_exchange_generic_echo` (twice), and `device_mac`.

## Level 4 — Main Channel Commands (`E0` / `D0`)

In the table below, **Request** lists `LEN`, `CMD`, and `PAYLOAD` (omitting `RID` and `MAGIC`).

| Opcode | Name | Request: length, opcode, payload | Reply / behaviour | Evidence level |
|---|---|---|---|---|
| 0x00 | `combined_info` | 01 00 | 0A 00 + nine info bytes; RF-linked or fallback | live + static |
| 0x01 | `battery_status` | 01 01 | direct: two battery/power bytes; dongle: command-only reply | live + static |
| 0x02 | `device_mac` | 01 02 | 07 02 + six MAC bytes; stored MAC alone is not link proof | live + static |
| 0x03 | `usb_upgrade_entry` | 01 03 | dongle/headset USB-update handoff captured; re-enumerates as UBOOT | static + fake-controller encoding + exact-target physical handoff |
| 0x04 | `auto_off_minutes` | 02 04 mm | ACK 02 04 00; minutes 0/10 captured, other offered values not all tested | live + fake controller |
| 0x05 | `default_dispatch_slot` | unknown | shared default dispatch; not an implemented feature | static table only |
| 0x06 | `onboard_sound_and_eq_gate` | 02 06 vv | 00 table 4 (flat); 01 table 0 (flat) or table 1 (Gaming) by live gaming flag; 02 reported flag 0 and prompt game_out; 03 reported flag 1 and prompt game_in; ACK 02 06 00 | live + fake controller |
| 0x07 | `prompt_volume` | 02 07 vv | prompt volume 0..15; ACK 02 07 00 | live + fake controller |
| 0x08 | `reset_device` | 02 08 vv | 0 clear Bluetooth bonds; 1 factory reset; both enter the context-dependent Bluetooth-mode transition; factory branch continues to normal power-off; direct trials disconnect without HID ACK; erasure/defaults unverified | UI/static + fake controller + firmware path trace + direct live delivery/disconnect + manual observations |
| 0x09 | `generic_key_function_default_in_g3` | 03 09 aa bb | generic key-function pair; headset shared default, not confirmed G3 support | controller/static only |
| 0x0a | `bind_dongle_and_headset` | 01 0A | two-sided USB flow; BLE BD plus dongle 0A verified on different dongle, with post-port-cycle RF link/MAC | capture + fake controller + BLE/USB different-dongle trial |
| 0x0b | `connection_mode` | 02 0B vv | 0 2.4G; 1 Bluetooth (direct USB and dongle transitions with Classic readback); 2 wired/USB (physical transition unvalidated) | UI/static trace + fake controller + direct/dongle HID transcripts and Bluetooth readback |
| 0x0e | `generic_alternate_connection_mode` | 02 0E vv | generic alternate mode setter; outside bundled headset dispatch range | controller/static + fake encoding |
| 0xef | `startup_exchange_generic_echo` | 01 EF | 01 EF; generic out-of-range echo on headset, not a dedicated getter | capture + fake startup + firmware trace + direct live reply |

### Onboard sound selectors (command 06)

`onboard_sound_and_eq_gate` (`0x06`) has two distinct behavior families selected by its 1-byte payload. Every variant returns the same acknowledgement (`02 06 00`). Detailed DSP graph and cross-mode interactions are covered in [[firmware/onboard-dsp-and-eq.md|Headset onboard DSP and EQ]].

| Payload | Wire request | Device actions | Result |
|---|---|---|---|
| `00` | `02 06 00` | `load_graph_table(node, 4)` loads table 4 (flat). If `live_gaming_flag` is set: `apply_gaming_graph_state(0, 0, 300)`, `push_live_eq_update(0)`, `set_reported_gaming_flag(1)` | Flat curve; if `live_gaming_flag == 1`, sets `reported_gaming_flag = 1` |
| `01` | `02 06 01` | If `live_gaming_flag == 0`: loads table 0 (flat). If `live_gaming_flag == 1`: loads table 1 (Gaming curve), then runs `apply_gaming_graph_state(0, 1, 300)`, `push_live_eq_update(0)`, `set_reported_gaming_flag(1)` | Flat or Gaming curve depending on `live_gaming_flag` |
| `02` | `02 06 02` | `set_reported_gaming_flag(0)`; `play_prompt("tone_en/game_out.*")` | Prompt only; reported flag `0`; no table change |
| `03` | `02 06 03` | `set_reported_gaming_flag(1)`; `play_prompt("tone_en/game_in.*")` | Prompt only; sets `reported_gaming_flag = 1`, which blocks Bluetooth regular-EQ selection (`setEq`) |

- **Target graph node:** `onboard_sound_command_handler` targets `EQ111` when `is_pc_usb_mode()` (`current_application_id == 5`) is true, and `EMusicEqBt` otherwise.
- **Regular EQ independence:** No payload of `onboard_sound_and_eq_gate` modifies `regular_eq_selector` (VM record `0x0E` byte 1); that field is written only over Bluetooth ([[protocol/edifier-bluetooth-protocol.md#level-7--custom-eq|EDIFIER Bluetooth protocol]]).
- **Response latency:** On direct USB (firmware `1.1.4`), payload `00` replies in ~49.5 ms while `01..03` reply in ~78–99 ms; the cause of the `00` vs. `01` timing split remains open.

### Reset-Device Delivery and Disconnect Behavior (`reset_device`, `0x08`)

- **Payloads:** `00` = clear Bluetooth bonds; `01` = factory reset.
- **Transport behavior:** On direct USB, the control transfer completes and the headset immediately transitions away from USB mode without emitting a HID reply report. Callers must **not** require a setter acknowledgement or retry on disconnect.
- **Firmware execution (`reset_request_transition_entry` → `deferred_reset_worker`):**
  1. Both payloads request the same mode transition as `connection_mode` with payload `01` (Bluetooth): transition `5` (`transition_pc_usb`) when `current_application_id == 5`, or transition `2` (`transition_default`) otherwise.
  2. `pending_reset_state` is set to `1` (`00`) or `2` (`01`), and `deferred_reset_worker` is scheduled (`2000` ms from PC/USB context, `3000` ms otherwise).
  3. State `1` issues internal operation `0x104`, calls `clear_peer_records(1)`, and sets `reset_completion_flag`. State `2` plays `tone_en/reset.*`, runs `factory_reset_callback`, and invokes `request_power_off(0)`.

### `HECATE.exe` Internal Property ID Mapping

`HECATE.exe` (`query_builder` and `settings_builder`) maps internal UI property IDs to main-channel wire requests:

| Property ID | Property name | Logical request (`LEN CMD ...`) | Firmware support on G3 Wireless |
|---:|---|---|---|
| `6` | `Upgrade` | `01 03` | Supported (`usb_upgrade_entry`) |
| `7` | `ResetDevice` | `02 08 <00\|01>` | Supported (`reset_device`) |
| `10` (`0x0A`) | `OnboardSound` | `02 06 <00..03>` | Supported (`onboard_sound_and_eq_gate`) |
| `12` (`0x0C`) | `Bind` | `01 0A` | Supported (`bind_dongle_and_headset`) |
| `13` (`0x0D`) | `ConnectType` | `02 0B <00\|01\|02>` | Supported (`connection_mode`: `00` 2.4G, `01` Bluetooth, `02` USB) |
| `14` (`0x0E`) | Alternate `ConnectType` | `02 0E <vv>` | Unsupported; falls into out-of-range generic echo |
| `16` (`0x10`) | `KeyFunction` | `03 09 <aa> <bb>` | Unsupported; routes to shared default slot |
| `28` (`0x1C`) | Unmapped `ConnectType` | *none* | Rejected by `settings_builder` (`returns false`) |

### Settings Namespace (Report ID `ED`)

Report ID `ED` (magic `35 BB`) is a separate HID report collection rather than an opcode on the main channel. On the headset it drives the **LED lighting subsystem** (`lighting_status_builder`, `lighting_enable_handler`, `lighting_compound_write_handler`). Because the retail G3 Wireless headset has no user-visible RGB LEDs, the desktop controller hides lighting controls in the UI while supporting the codec on direct headset connections.

| Opcode | Name | Request: length, opcode, payload | Reply / behaviour | Evidence level |
|---|---|---|---|---|
| 0x00 | `lighting_status` | 01 00 | lighting status; direct eight-byte and RF seven-byte layouts differ; see field table | direct live readback + raw dongle read + static |
| 0x01 | `settings_command_only_reply` | 01 01 (direct headset tested) | command-only reply; no setting payload or traced apply call | static + direct live reply |
| 0x02 | `lighting_enable` | one state byte read | headset lighting enable/off with remembered mode through apply/save path | static |
| 0x03 | `ignored_settings_opcode` | unknown | ignored in the traced headset/dongle ED handlers | static rejection branches |
| 0x04 | `ignored_settings_opcode` | unknown | ignored in the traced headset/dongle ED handlers | static rejection branches |
| 0x05 | `ignored_settings_opcode` | unknown | ignored in the traced headset/dongle ED handlers | static rejection branches |
| 0x06 | `ignored_settings_opcode` | unknown | ignored in the traced headset/dongle ED handlers | static rejection branches |
| 0x07 | `ignored_settings_opcode` | unknown | ignored in the traced headset/dongle ED handlers | static rejection branches |
| 0x0f | `settings_compound_write` | headset: mode, speed, brightness, reserved, three components; dongle differs | headset lighting apply/save with command-only reply; dongle also mutates association state | static + direct-headset brightness/readback/restoration |

### Headset ED lighting fields

Offsets below are relative to the `PAYLOAD` slice (starting at frame offset `5`). The direct USB `lighting_status` (`0x00`) reply carries 8 payload bytes (baseline `01 02 08 0A 00 00 FF FF`); the headset's `AT+` RF reply builder omits payload byte `4` and carries 7 bytes.

| Direct payload offset | Field | Specification and evidence |
|---:|---|---|
| `0` | Enabled flag | `01` enabled, `00` disabled (static) |
| `1` | Lighting mode | `00` steady, `01` breathing, `02` palette cycling, `FF` off; baseline `02` (static) |
| `2` | Animation speed | Accepted range `1..10`; baseline `08` (`validate_brightness_and_speed`) |
| `3` | Brightness / 10 | Wire byte is multiplied by 10 (`1..10` → internal `10..100`); baseline `0A` (live readback verified) |
| `4` | Reserved zero | Constant `00` on direct USB; omitted in 7-byte RF layout |
| `5..7` | Color components | Three LED channel bytes (`scale_rgb_components`); baseline `00 FF FF` |

- **Headset compound write (`settings_compound_write`, `0x0F`):** Consumes 7 payload bytes (`mode`, `speed`, `brightness`, `reserved`, and three component bytes), saves VM record `0x0A` via `lighting_apply_and_save`, and returns a command-only reply (`LEN = 01`).
- **Dongle `ED 0F` hazard:** On the 2.4 GHz dongle (`35BB:A220`), `dongle_association_write_handler` intercepts `settings_compound_write` and copies 6 bytes starting at frame offset `6` into its peer association-address state. **Never send `settings_compound_write` to the dongle.**

## Level 5 — Information, MAC, and Link State

### Combined Info Reply (`combined_info`, `0x00`)

| Frame offset | Payload offset | Field | Meaning |
|---:|---:|---|---|
| `5` | `0` | RF link flag | `01` = RF link up (on dongle), `00` = unlinked or direct USB (`info_reply_parser` treats direct USB as connected regardless) |
| `6` | `1` | Battery % | `0..100` (`0x00..0x64`). Meaningful only on direct USB or when RF link flag is `01` |
| `7` | `2` | Power state | Raw byte from GPIO/power-presence flags (`2` if `power_presence_flag_a != 0`, `1` if `power_presence_flag_b != 0`, else `0`) |
| `8..10` | `3..5` | Headset version | `major.minor.patch` (e.g. `1.1.4`) |
| `11..13` | `6..8` | Dongle version | `major.minor.patch` (hardcoded `1.0.8` inside the headset's direct reply builder; not an independent dongle query) |

On the dongle (`D0`), `combined_info` returns a hardcoded fallback payload with RF link flag `00` when the radio link is down. When the link is up, the dongle forwards the query over the `AT+` RF bridge and returns the headset's reply — provided `host_type == 1` at `host_type_reply_gate` (see [[firmware/runtime-mode-and-pairing.md|Tri-mode switching and pairing]]).

### Peer MAC Query (`device_mac`, `0x02`) and Link Proof

- **Headset (`E0`):** Returns `LEN = 07`, `CMD = 02`, and the 6-byte Bluetooth/RF MAC in display order.
- **Dongle (`D0`):** `dongle_mac_query_handler` checks `link_up_flag`.
  - When `link_up_flag == 1`, the dongle locally builds the 6-byte reply from `peer_mac_buffer` (populated during the RF link handshake by `rf_handshake_peer_address_writer`) and sends it via `send_usb_reply(1)`, bypassing `host_type_reply_gate`.
  - When `link_up_flag == 0`, the handler branches to the RF forwarding path without building a USB reply, so the host read times out.
- **Link proof rule:** Because `device_mac` on the dongle bypasses `host_type_reply_gate` whereas `combined_info` requires both an active RF exchange and `host_type == 1`, a `device_mac` reply while `combined_info` times out indicates that the RF link is up but `host_type != 1` suppressed the forwarded reply. Conversely, verifying a new binding requires **both** `combined_info` reporting RF link `01` **and** `device_mac` returning the expected 6-byte peer address in the same session.

## Level 6 — Dongle-Local Channel (Report ID `02`)

The dongle-local channel uses Report ID `02` and magic `AA 55`. Command names below match the exact ASCII diagnostic literals in the dongle firmware (including the vendor spelling `CMD_GET_VENSION`).

| Opcode | Name | Request: length, opcode, payload | Reply / behaviour | Evidence level |
|---|---|---|---|---|
| 0x80 | `CMD_GET_DEVICE_MAC` | 01 80 | logical length 0x12: status + 16-byte raw record; not decoded MAC | read + exact firmware label |
| 0x81 | `CMD_PAIR_BOND` | one state byte; full contract undecoded | writes pairing-state byte; no verified new binding | exact firmware label + static |
| 0x82 | `CMD_FACTORY_RESET` | 01 82 | live: 02 AA 55 02 82 01, followed by USB disconnect/re-enumeration; post-reset record and version unchanged in observed state; whole-flash erase unproven | exact firmware label + static + live dongle command/re-enumeration |
| 0x83 | `CMD_GET_VENSION` | 01 83 | 08 83 + V1.0.8 NUL | read + exact firmware label |
| 0x84 | `CMD_MODE_DUT` | shape not exposed | DUT scheduling; ultimate callback is rts in this image | exact firmware label + static |

- **Authoritative dongle version (`CMD_GET_VENSION`, `0x83`):** Returns `LEN = 08`, `CMD = 83`, and the NUL-terminated ASCII version string (`"V1.0.8\0"`). Always use this command rather than `combined_info` to read the dongle's own firmware version.
- **Local MAC record (`CMD_GET_DEVICE_MAC`, `0x80`):** Copies 16 bytes from `device_mac_record` (all zeros in firmware `1.0.8`, returning status `01` plus 16 zero bytes). It does **not** read the persistent RF peer bond record (`VM_INDEX 0x55`).

## Level 7 — Common Misreadings

| Misreading | Actual behavior |
|---|---|
| Treating byte `3` (`LEN`) as a read/write sub-opcode | Byte `3` is strictly the byte length of `CMD + PAYLOAD`. Sending `01 06` or `01 07` does not read settings; the handler still reads frame offset `5` (`00` padding) and overwrites the setting with `0`. |
| Treating a `02 <cmd> 00` reply as a setting readback | `00` is a constant status acknowledgement. Main-channel HID has no getters for prompt volume, auto-off timer, or onboard sound mode. |
| Treating `startup_exchange_generic_echo` (`0xEF`) as an identity getter | `0xEF` is outside the `0x00..0x0B` main dispatch table and hits the headset's generic out-of-range echo slot. |
| Assuming `onboard_sound_and_eq_gate` payloads `02`/`03` switch DSP tables | Payloads `02` and `03` only play game-mode voice prompts and set `reported_gaming_flag`; payloads `00` and `01` load `stream.bin` tables according to `live_gaming_flag`. |
| Using `combined_info` on the dongle to verify dongle firmware version | Dongle `combined_info` returns hardcoded fallback bytes when unlinked and headset-provided bytes when linked. Use `CMD_GET_VENSION` on Report ID `02`. |

## Level 8 — Limits and Open Items

- **No main-channel setting getters:** Prompt volume (`prompt_volume`), auto-off timer (`auto_off_minutes`), and onboard sound (`onboard_sound_and_eq_gate`) cannot be read back over USB HID; use the [[protocol/edifier-bluetooth-protocol.md|EDIFIER Bluetooth protocol]] when readback is required.
- **Host vs. device audio processing:** Master volume, 10-band EQ, and spatial audio run on the host in `HECATE.exe` and `ThxV3APO.dll` ([[vendor/windows-hecate-manager.md|Windows HECATE Gaming Center]] and [[vendor/thx-spatial-apo-and-pipewire.md|THX Spatial APO and PipeWire]]), whereas the headset's internal biquad graphs are controlled by `onboard_sound_and_eq_gate` and Bluetooth EQ commands ([[firmware/onboard-dsp-and-eq.md|Headset onboard DSP and EQ]]).
- **Bootloader handoff:** `usb_upgrade_entry` (`0x03`) switches the target into the Jieli mass-storage bootloader specified in [[protocol/uboot-protocol.md|Jieli UBOOT protocol]].

## Appendix: Target Binary Versions and Key Addresses

Reference images for the facts above. Addresses are virtual addresses in the mapped image; the firmware is linked at `0x06000100` from a file offset of zero, so file offset = address − `0x06000100` for these application images.

| Image | Version | Mapping base | SHA-256 |
|---|---|---:|---|
| Headset application (`hecate-g3wireless-controller/resources/firmware/upgrade_device.ufw`, inner `app.bin`) | `1.1.4` | `0x06000100` | `17543347f84ac38c57e128d1bacd137512f12ba5e1a3eaf1241a2c803b872c49` (UFW) / `b2f325058a61c45e63946d2654affb45f20f7913d0326cd1c40617d24cec0ede` (app) |
| Dongle application (`hecate-g3wireless-controller/resources/firmware/upgrade_dongle.ufw`, inner `app.bin`) | `1.0.8` | `0x06000100` | `a0d366edb92386062b36919312e377f823c7ec2c8253e3d01ac969f95848a637` (UFW) / `3942236e13fedf72ca0a48d32f4cf0347455461f5d01c54ac81381879de1379d` (app) |
| `HECATE.exe` (Windows manager) | `1.1.43` | `0x140000000` | `f6f3189e1a99ad3fe5e8334b2ba8943679b3b4ea7e224822b73bd43a66c7f92d` |

### Headset application image (`app.bin`, base `0x06000100`)

| Reconstructed symbol | Address | Role |
|---|---|---|
| `current_application_id` | `0x060022BE` | Returns the current application ID; `5` is PC/USB mode |
| `is_pc_usb_mode` | `0x06012504` | Tests `current_application_id == 5` |
| `main_channel_dispatch_table` | `0x060125A6` | Entry `6` reaches the onboard-sound handler |
| `generic_dispatch_table` | `0x06012578` | Out-of-range `00..0B` slot, answers the generic echo |
| `onboard_sound_command_handler` | `0x0601277E` | Command `06` |
| `live_gaming_flag_getter` | `0x06008F94` | Reads `live_gaming_flag` |
| `update_live_gaming_flag` | `0x0601877A` | Writes `live_gaming_flag` |
| `apply_gaming_graph_state` | `0x0601A892` | Gaming-graph transition and delayed work |
| `push_live_eq_update` | `0x0601B4BC` | Pushes live EQ state to node `EQ11` |
| `set_reported_gaming_flag` | `0x0600F7F6` | Only writer of `reported_gaming_flag` |
| `set_regular_eq_guard` | `0x0600F7DC` | Refuses Bluetooth `C4` while the reported flag is nonzero |
| `load_graph_table` | `0x0602154C` | Loads a `stream.bin` graph table onto a node |
| `stream_bin_section_lookup` | `0x0605F67C` | Section 5 lookup in `stream.bin` |
| `send_node_control` | `0x06021488` | Node control message sender |
| `read_graph_eq_cache` | `0x06002DF8` | Graph creation reading the cached table |
| `play_prompt` | `0x06007A98` | Prompt playback by resource name |
| `physical_gaming_toggle` | `0x0600961A` | Keymap actions `0x11` / `0x38` |
| `graph_node_eq111` | `0x06087AEC` | Node name `EQ111` (USB/PC) |
| `graph_node_emusiceqbt` | `0x06087D7D` | Node name `EMusicEqBt` |
| `reset_request_transition_entry` | `0x060127E2` | Command `08` transition request |
| `deferred_reset_worker` | `0x06012ACC` | Deferred clear / factory-reset work |
| `transition_table` | `0x06008D94` | Transition `5` at `0x06008E58`, transition `2` at `0x06008DA0` |
| `application_registration_table` | `0x060985F4` | PC audio-mode registration, `0x060854F4`, operations `0x0601CD40` / `0x0601CF34` |
| `issue_internal_operation` | `0x06003D98` | Issues internal operation `0x104` |
| `clear_peer_records` | `0x06012A8C` | Clear-path helper |
| `factory_reset_callback` | `0x06019C1E` | Factory-reset configuration helpers |
| `request_power_off` | `0x06006454` | Normal shutdown path (`0x0601C8C8` → `0x0601C93C` → app entry `0x0601CAB0` → `0x0601CA94` → `0x060660D8`) |
| `lighting_status_builder` | `0x06012694` | `ED 00` reply builder |
| `lighting_enable_handler` | `0x060126F6` | `ED 02` |
| `lighting_compound_write_handler` | `0x06012966` | `ED 0F` |
| `lighting_config_snapshot` | `0x06012886` | Lighting status source |
| `lighting_apply_and_save` | `0x0600E1A8` | Apply and persist lighting state |
| `apply_lighting_output` | `0x06028A6C` | LED GPIO and prompt path |
| `lighting_pattern_dispatch` | `0x060289A8` | Steady / breathing / palette |
| `scale_rgb_components` | `0x0602868E`, `0x060286C0` | 24-bit three-LED scaling |
| `lighting_speed_scale` | `0x06028742`, `0x06028846` | Speed field scaling |
| `validate_brightness_and_speed` | `0x06028AA4`–`0x06028ADA` | Brightness `1..100`, speed `1..10` |

Headset state fields (`device_state` = `0x001471B0`):

| Reconstructed field | Address | Offset |
|---|---|---|
| `device_state` | `0x001471B0` | base |
| `reported_gaming_flag` | `0x001471BD` | `+0x0D`, VM record `0x0E` byte 0 |
| `regular_eq_selector` | `0x001471BE` | `+0x0E`, VM record `0x0E` byte 1 |
| `graph_eq_kind` | `0x001471DF` | `+0x2F` |
| `graph_eq_table` | `0x001471E0` | `+0x30` |
| `power_presence_flag_b` | `0x00147490` | `+0x2E0` |
| `power_presence_flag_a` | `0x001474A0` | `+0x2F0` |
| `live_gaming_flag` | `0x00147E75` | `+0xCC5` |

The shutdown-scoped reset fields live outside `device_state`: `pending_reset_state` is `global_base + 0x11` and `reset_completion_flag` is `global_base + 0x194`.

### Dongle application image (`app.bin`, base `0x06000100`)

| Reconstructed symbol | Address | Role |
|---|---|---|
| `dongle_mac_query_handler` | `0x06004734` | Command `02` |
| `send_usb_reply` | `0x060045EE` | Builds and submits a USB report |
| RF forwarding path (link down) | `0x06004834` → `0x06004840` | No USB reply is built |
| `host_type_reply_gate` | `0x0601126A` | `host_type == 1` conversion gate |
| `CMD_GET_DEVICE_MAC` handler | `0x060056C4` | Dongle-local `80` |
| `bond_record_reader` | `0x0600452C` | `VM_INDEX 0x55` peer record |
| `rf_handshake_peer_address_writer` | `0x0600D22A` | Fills `peer_mac_buffer` |
| `dongle_association_write_handler` | `0x060047CE` | `ED 0F`; writes association state |

Dongle state fields (`dongle_state` = `0x10D820`):

| Reconstructed field | Address | Offset |
|---|---|---|
| `dongle_state` | `0x10D820` | base |
| `link_up_flag` | `0x10D8CC` | `+0xAC`, bit 0 |
| `peer_mac_buffer` | `0x10DA96` | `+0x276` |
| `rf_peer_address` | `0x10DAA2` | `+0x282` |
| `device_mac_record` | `0x10DD74` | `+0x554`, zero in this image |
| `usb_report_staging_buffer` | `0x001073F4` | `0x00107370 + 0x84` |

### `HECATE.exe` (image base `0x140000000`)

| Reconstructed symbol | Address | Role |
|---|---|---|
| `query_builder` | `0x1400A6870` | Read/query frame builder |
| `settings_builder` | `0x1400A6DC0` | Setter frame builder |
| `info_reply_parser` | `0x1400A7C90` | Command `00` reply parser |
| `reset_device_property_name` | `0x1400A2E52` | `ResetDevice` name literal |
| Settings builders, by property ID | `Upgrade` `0x1400A7510`; `ResetDevice` `0x1400A754E`; `OnboardSound` `0x1400A739E`; `Bind` `0x1400A75D0`; `ConnectType` `0x1400A7610`; alternate `ConnectType` `0x1400A7650`; `KeyFunction` `0x1400A7690` | One builder per property |
| UI callers | Bluetooth-clear `0x1401D5950`; factory reset `0x1401D5B50`; combo-cache reset `0x1401DA520`; bind vtable slot `0x1400ADD10` | Command `08` / `0A` call sites |

## See also

- [[protocol/edifier-bluetooth-protocol.md|EDIFIER Bluetooth protocol]]: Bluetooth vendor control, the separate transport
- [[protocol/uboot-protocol.md|Jieli UBOOT protocol]]: firmware-update vendor channel entered by command 03
- [[firmware/jieli-bootloader-and-sram-loader.md|Jieli bootloader and SRAM loader]]: `enter_uboot_mode` handoff and SRAM loader staging
- [[firmware/jieli-flash-programming-pipeline.md|Jieli flash programming pipeline]]: UBOOT flash programming pipeline
- [[hardware/g3-wireless-architecture.md|HECATE G3 Wireless architecture]]: hardware topology and orthogonal mode/pairing state boundaries
- [[firmware/runtime-mode-and-pairing.md|Tri-mode switching and pairing]]: `AT+` wireless control framing, `host_type_reply_gate`, and USB/BLE binding flows
- [[firmware/usb-descriptor-host-classifier.md|Dongle USB descriptor quirk]]: descriptor-length `host_type` classifier and wireless reply gate
- [[hardware/linux-usb-enumeration-remediation.md|Linux USB enumeration remediation]]: `usbcore.quirks` and port-cycle remediation
- [[vendor/windows-hecate-manager.md|Windows HECATE Gaming Center]]: `HECATE.exe` architecture and EQ master coordination
- [[vendor/thx-spatial-apo-and-pipewire.md|THX Spatial APO and PipeWire]]: `ThxV3APO.dll` spatial DSP pipeline
- [[firmware/onboard-dsp-and-eq.md|Headset onboard DSP and EQ]]: `stream.bin` filter tables, gaming flags, and EQ state machine across USB and Bluetooth
- [[controller/controller-technical-architecture.md|Cross-platform Rust and Slint controller]]: the Rust codec and descriptor-probing transport built from this specification
- [[usbip/usb-redirection-survey.md|USB redirection survey]]: composite HID/audio redirection constraints and routes
- [[usbip/virtualbox-usb-passthrough-quirks.md|VirtualBox USB passthrough quirks]]: VirtualBox `USBDEVFS_RESET` trap and interval shim
- [[usbip/synthetic-usbip-lab.md|Synthetic USB/IP testing lab]]: OS-visible synthetic USB/IP target (`FAKEG3-app` and `FAKEG3-uboot`)
- [[methodology/pe-static-analysis.md|Static analysis of PE files]]: `.pdata` function bounds and `Connecter_G5Max` vtable recovery
- [[methodology/frida-pe-dynamic-analysis.md|Frida-based dynamic analysis of PE files]]: process-local fake-HID lab, USBPcap/`usbmon` dissection, and hardware-safe probing
- [[methodology/jieli-mcu-analysis.md|Jieli MCU program analysis]]: `pi32v2` (`q32s`) firmware load-map disassembly and jump-table recovery
- [[methodology/documentation-maintenance.md|Documentation maintenance]]: single-source wire-specification rules and Hyalo link validation
- [Reference codec](../../hecate-g3wireless-controller/src/hid/protocol.rs)
