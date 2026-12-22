---
type: article
title: "EDIFIER Connect Bluetooth Protocol Specification"
local: false
description: "EDIFIER Bluetooth transport, framing, commands, and capabilities."
tags: ["edifier", "bluetooth", "rfcomm", ble, "protocol", "jieli"]
eager: off
---

This specification defines the vendor control protocol of the HECATE G3 Wireless headset over Bluetooth Classic RFCOMM and BLE GATT (`v2` framing, application code `EC`, plaintext payload). Unlike the [[protocol/hecate-hid-protocol.md|HECATE HID protocol]], this protocol provides genuine setting getters and readback verification. Other documents refer to Bluetooth commands by semantic name and link here for wire opcodes and payload layouts.

- **Reference implementation:** [hecate-g3wireless-controller/src/bluetooth/protocol.rs](../../hecate-g3wireless-controller/src/bluetooth/protocol.rs)
- **Target binary digests and addresses:** [Appendix](#appendix-target-binary-versions-and-key-addresses)

**Reading guide.** Levels 0–2 define discovery, transport endpoints, framing, and checksum verification. Levels 3–7 specify read commands, the capability vector, setters, button gesture mapping, and the 4-band custom EQ surface. Level 8 summarizes implementation boundaries and open items.

## Level 0 — Summary

- Two transports carry identical frames: **Bluetooth Classic RFCOMM** on the vendor service UUID (resolved via SDP, channel 10 on firmware `1.1.4`) and **BLE GATT** (write and notify characteristics).
- Every frame consists of a **1-byte header** (`AA` request, `BB` or `CC` reply), **1-byte application code** (`EC`), **1-byte command opcode**, **2-byte big-endian payload length**, **payload**, and **1-byte additive checksum** (sum of all preceding bytes modulo 256).
- Read commands take a zero-length payload and return current device state.
- For reversible setters, **independent readback** (not the immediate setter reply) is the authoritative proof that a setting changed.
- Disruptive setters (`setDongleBind`, `setBluetoothDisconnect`, `resetDeviceCommand`, `setShutDown`) can drop the link before emitting a reply.

## Level 1 — Discovery and Transport

| Transport / Role | Identifier | Specification and Evidence |
|---|---|---|
| Vendor Classic service UUID | `edf00000-edfe-dfed-fedf-edfedfedfedf` | Resolved via SDP (`vendor_sdp_record`, app `SPPManager`) |
| Vendor RFCOMM channel | Channel `10`, SDP handle `0x00010011`, service name `JL_SPP` | Resolve by UUID via SDP rather than hardcoding channel `10` |
| Standard SPP service | `00001101-0000-1000-8000-00805f9b34fb` (channel `1`) | Separate SDP record; not used for `EC` vendor control |
| BLE advertisement service UUID | `00004103-0000-1000-8000-00805f9b34fb` | Advertised by `EDIFIER BLE` (`ble_advertising_name`) |
| BLE primary GATT service | `48094103-1a48-11e9-ab14-d663bd873d93` | ATT handle `4` (`ble_primary_service_uuid`) |
| BLE read / notify characteristic | `48090001-1a48-11e9-ab14-d663bd873d93` | Value handle `6`, CCCD handle `7` (properties `0x12`); replies arrive as notifications |
| BLE write characteristic | `48090002-1a48-11e9-ab14-d663bd873d93` | Value handle `9` (properties `0x0C`) |

- **BLE-to-Classic address association:** `EDIFIER BLE` uses a distinct public BLE address from the Classic BR/EDR peer, but its manufacturer-specific advertisement data (company ID `0x07E0`) carries the 6-byte Classic MAC address in display order followed by `02 00`.
- **Notification setup:** Enable CCCD notifications on the read/notify characteristic before writing requests; an ATT Write Response only acknowledges GATT delivery.
- **Cross-mode BLE availability:** BLE GATT remains reachable while the headset is operating in 2.4 GHz RF mode, enabling dual-transport telemetry and BLE-assisted dongle binding ([[firmware/runtime-mode-and-pairing.md|Tri-mode switching and pairing]]).

## Level 2 — Frame Layout and Checksum

RFCOMM is a byte stream; parsers must accumulate bytes and frame messages using the 2-byte big-endian payload length (`total_bytes = N + 6`).

```text
Offset   0       1      2       3..4        5 .. (4 + N)      5 + N
        +-------+------+-------+-----------+-----------------+----------+
        |  HDR  | APP  |  CMD  |  LEN_BE   |     PAYLOAD     | CHECKSUM |
        +-------+------+-------+-----------+-----------------+----------+
```

| Offset | Size | Field | Rule |
|---:|---:|---|---|
| `0` | `1` | `HDR` | `AA` (host request), `BB` (device query/setter reply), `CC` (setter reply variant) |
| `1` | `1` | `APP` | Constant `EC` |
| `2` | `1` | `CMD` | Command opcode (Levels 3, 5, 6, and 7) |
| `3..4` | `2` | `LEN_BE` | Big-endian length of `PAYLOAD` in bytes (`N`) |
| `5..(4+N)` | `N` | `PAYLOAD` | Command-specific plaintext payload |
| `5+N` | `1` | `CHECKSUM` | `(sum(frame[0 .. 5+N]) & 0xFF)` (additive byte sum modulo 256; firmware `checksum_builder`) |

### Worked Frame Example (`getVersionCommand`)

```text
Request:  AA | EC | C6 | 00 00 | (empty)  | 5C    (0xAA + 0xEC + 0xC6 = 0x25C -> 0x5C)
Reply:    BB | EC | C6 | 00 03 | 01 01 04 | 76    (sum of preceding 8 bytes = 0x276 -> 0x76)
```

## Level 3 — Read Commands

All read requests below use a zero-length payload (`LEN_BE = 00 00`).

| Opcode | Semantic name (`EdifierConnect` method) | Reply payload layout | Observed baseline on G3 (`1.1.4`) |
|---|---|---|---|
| `D8` | `getSupportFunctionCommand` | 26-byte capability vector (Level 4) | 26 capability bytes |
| `C6` | `getVersionCommand` | 3-byte `major.minor.patch` | `01 01 04` (`1.1.4`) |
| `D0` | `queryElectricity` | 1-byte battery percentage (`0..100`) | `64` (`100%`) |
| `C9` | `getDeviceNameCommand` | UTF-8 device name string | `HECATE G3无线版` |
| `C8` | `getBleAddressCommand` | 6-byte Classic BR/EDR MAC in display order | Classic peer MAC (despite method name) |
| `D5` | `getEqCommand` | 1-byte regular EQ selector (`00..03` in group `21`) | `00` (Pop) |
| `05` | `getTipLevel` | 1-byte prompt volume (`0..15`) | `07` |
| `D3` | `getTimedShutdown` | 2-byte big-endian auto-off minutes (`00 00` = off) | `00 00` |
| `08` | `queryGameState` | 2 bytes: `selection` (`00` Balanced, `01` FPS), `group` (`10`) | `00 10` |
| `61` | `queryInputSource` | 2 bytes: `group` (`14`), `source` (`01` constant on Bluetooth path) | `14 01` |
| `C3` | `getA2DPStatusCommand` | 1-byte internal audio/stream state from `a2dp_status_query_handler` | `03` |
| `43` | `getCustomEq` | Custom-EQ format byte (`06`), band count (`04`), four 6-byte band records, optional ID+name suffix | 4 bands (Level 7) |
| `F2` | `queryTwsState` | 6 zero bytes on single-unit headsets | `00 00 00 00 00 00` |

### Read Command Caveats

- **`queryInputSource` (`61`) is not global mode telemetry:** `input_source_query_builder` unconditionally emits `14 01` regardless of whether the headset is in Bluetooth mode or linked to the 2.4 GHz dongle.
- **`getA2DPStatusCommand` (`C3`) internal state mapping:** Reads `classic_audio_state` (`s`) and `a2dp_stream_state` (`a`). If `s` is outside `0x33..0x35`, returns `03`; otherwise maps `a = 2, 3, 4` to `05, 04, 06`, or returns `0D` when `s == 0x35` and `03` otherwise.
- **Unimplemented `getTipVol` (`F9`):** Has no handler branch in G3 firmware and times out; always use `getTipLevel` (`05`).

## Level 4 — Capabilities

Captured `D8` payload, **zero-based** indexes:

```text
00 01 01 05 01 01 01 01 00 01 01 01 20 21 03 00
43 70 00 11 00 00 00 00 00 01
```

| Index | Value | Meaning (app `D8Bean`) |
|---:|---|---|
| 1 | `01` | Battery display supported |
| 2 / 3 | `01` / `05` | Name query supported; rename variant 5 (app limit 30 bytes) |
| 4 | `01` | Address query |
| 5 | `01` | Firmware query |
| 6 / 7 | `01` / `01` | Disconnect and re-pair UI |
| 8 | `00` | No-audio-input automatic shutdown not advertised |
| 9 | `01` | Timed-shutdown option group 1 |
| 10 / 11 | `01` / `01` | Device power-off and manual UI |
| 12 | `20` | Tap reset; Android/iOS SPP/BLE OTA bits 0–3 all clear |
| 13 | `21` | EQ option group 33 (decimal) |
| 14 | `03` | App skin selector |
| 16 | `43` | Control layout 67 (decimal); **not** the selector sent in `F0` |
| 17 | `70` | Prompt volume, reset and scene/game capabilities; LED bit clear |
| 18 | `00` | Clear-pair UI and codec selectors not supported |
| 19 | `11` | Input-source settings; show-music-info flag false |
| 25 | `01` | Dongle-related UI capability; not proof of a working RF link |

Group-specific values, decoded by `CommandParserHelper`:
- **EQ group 21:** 0 Pop, 1 Classical (label subject to the app's Classical/Blues patch), 2 Rock, 3 Custom. This is **not** the Windows ten-band THX catalog.
- **Scene group 10:** 0 Balanced, 1 FPS. Do not reuse USB sound-mode numbering.
- **Input group 14:** 1 Bluetooth, 2 2.4 GHz. The list is not a full inventory of USB or analog modes.
- **Timer group 1:** off, 10, 20, 30, 60 and 90 minutes. Distinct from the unsupported no-input timeout.

Capability bits and UI options establish advertised features only. Reversible setters are confirmed by the local write trials; none of this proves reboot persistence or acoustic effect.

## Level 5 — Setters and disruptive commands

Setter payload layout is per-command. Always verify non-disruptive setters with their corresponding Level 3 getter.

| Opcode | Semantic name (`EdifierConnect` method) | Request payload | Behavior and verification |
|---|---|---|---|
| `06` | `setTipLevel` | 1 byte (`00..0F`) | Sets prompt volume; verified via `getTipLevel` (`05`) |
| `C4` | `setEq` | 1 byte (`00..03`) | Rejected with `FF` by `set_regular_eq_guard` while `reported_gaming_flag != 0`. Otherwise maps `0`→table 0, `1`→table 2, `2`→table 3, `3`→custom 4-band EQ (`custom_eq_coefficient_source`), plays `tone_en/eq_tone.*`, and saves VM record `0x0E` |
| `09` | `setSceneModeState` | 1 byte (`00` Balanced, `01` FPS) | Verified via `queryGameState` (`08`) |
| `D1` | `setTimedShutdown` | 2-byte big-endian minutes (e.g. `00 0A`) | Verified via `getTimedShutdown` (`D3`) |
| `D2` | `cancelTimedShutdown` | Empty | Cancels active timer; `getTimedShutdown` (`D3`) returns `00 00` |
| `CA` | `setDeviceNameCommand` | UTF-8 name (up to 30 bytes) | Verified via `getDeviceNameCommand` (`C9`) |
| `CD` | `setBluetoothDisconnect` | Empty | Drops RFCOMM without reply; preserves Classic bond |
| `CF` | `setBluetoothRepair` | Empty | Shares firmware branch with `CD` |
| `C7` | `setClearPair` | Empty | Unadvertised no-op (`unadvertised_noop_handler`) |
| `07` | `resetDeviceCommand` | Empty | Drops RFCOMM without reply and triggers mode/reset transition |
| `BD` | `setDongleBind` | Empty | Headset-side 2.4 GHz dongle bind (`dongle_bind_handler`); drops BLE before ATT response |
| `62` | `setInputSource` | `14 02` (toggle) or `14 01` (no-op) | `14 02` posts deferred mode-toggle event `6C` (not idempotent!); `14 01` returns `01` without posting event `6C` |
| `CE` | `setShutDown` | Empty | Acknowledged at ATT transport layer, then powers off ~3.4 s later |

### Behavioral Rules for Setters

- **Pending-work dispatch branch:** While internal pending work is active, `request_dispatcher` uses a secondary table that omits `setSceneModeState` (`09`), `setEq` (`C4`), and gesture setter `F1`. Always confirm changes via readback.
- **Non-idempotent mode toggle (`setInputSource`, `62`):** Payload `14 02` posts internal event `6C`, which **toggles** the wireless mode flag rather than assigning 2.4 GHz unconditionally. Never retry `14 02` blindly to "ensure RF mode."
- **Dongle bind (`setDongleBind`, `BD`):** `dongle_bind_handler` persists mode `01` to VM record `08`, backs up the 6-byte peer record `55` to `1C`, writes `01` to bind-state record `1D`, zeroes record `55`, and invokes the relocated RAM helper `drop_bluetooth_transport` — severing the BLE connection before `bluetooth_reply_tail` can transmit a response. Full binding mechanics are detailed in [[firmware/runtime-mode-and-pairing.md|Tri-mode switching and pairing]].

## Level 6 — Button configuration

APK control group `43` (67 decimal) defines three gesture selectors:

| Selector | Gesture | Baseline function |
|---|---|---|
| `0A` | Short press | `01` play/pause |
| `05` | Double press | `02` Bluetooth/2.4G mode switch |
| `06` | Triple press | `03` battery prompt (app label: power-play tip) |

Each gesture offers functions `01`, `02`, `03`.

- Query `F0` takes **one gesture byte** and returns `gesture function`.
- Setter `F1` takes both bytes and echoes them.
- Both transports changed, read back and restored all three mappings. Physical button actions were not exercised.
- `F0 43` is the wrong query and times out. `gesture_selector_validator` accepts only `0A`, `05`, `06`. The `F1` state and persistence work is in `gesture_setter_state` and `gesture_setter_persistence`.

## Level 7 — Custom EQ

This surface controls the headset's onboard 4-band parametric EQ (`VM_INDEX 0x17` and `custom_eq_coefficient_source`), which is separate from the 10-band Windows THX APO equalizer. Full DSP pipeline and persistence details live in [[firmware/onboard-dsp-and-eq.md|Headset onboard DSP and EQ]].

- **Regular selector (`setEq`, `C4`):** Writes `regular_eq_selector` (VM record `0x0E` byte 1). Selecting `3` activates the custom 4-band table seeded from `custom_eq_coefficient_source` into the first four entries of `dsp_filter_records` (`dsp_filter_record_selection = 1`).
- **Read format (`getCustomEq`, `43`):** Returns format byte `06`, band count `04`, four 6-byte band records, and an optional suffix (`4-byte opaque ID` + `UTF-8 preset name`).

| Band record offset | Field | Specification |
|---:|---|---|
| `0` | Band index | `00..03` (baseline center frequencies: `100`, `500`, `2000`, `8000` Hz) |
| `1` | Filter type | `02` on readback (`00` accepted in single-band setter `44`; firmware forces filter type `2`) |
| `2..3` | Frequency (Hz) | 16-bit big-endian integer |
| `4` | Encoded gain | Firmware subtracts `6` for signed dB offset (`06` = 0 dB neutral) |
| `5` | Encoded Q | Baseline `07` |

| Opcode | Operation | Payload layout | Reply payload |
|---|---|---|---|
| `44` | Single-band write | One 6-byte band record | `01` acknowledgement |
| `46` | Bulk band write | Four 6-byte band records (24 B), plus optional 4-byte ID and UTF-8 name | Echoes written payload |
| `47` | Preset ID + name write | 4-byte opaque ID + UTF-8 name (four `00` ID bytes clear the suffix) | `01` acknowledgement |
| `45` | Reset custom EQ | Empty (`custom_eq_reset_entry` → `custom_eq_reset_apply`) | 24 default band-record bytes |

## Level 8 — Implementation boundaries and open items

- **Firmware surface.** The vendor SDP record and the BLE ATT table are static anchors; the wire facts are in Levels 1–2. The dispatcher is `request_dispatcher`: it validates a request and routes it through six command tables, bounding G3 opcodes to `BD..D8`, `43..47`, `05..09`, `61`, `62`, `6A`, `6B`, `72`, `F0`, `F1`, `F2`; unadvertised entries route to `unadvertised_noop_handler`. Symbol addresses and image digests are in [the appendix](#appendix-target-binary-versions-and-key-addresses).
- **Companion application.** The Android app `com.edifier.edifierconnect` `8.5.3` implements the same framing and capability layout. Its classes and the encrypted product catalog are listed in the appendix; they are an implementation reference, not wire evidence.
- **Read-only Linux backend:** an explicitly selected bonded Classic peer, its resolved vendor service, bounded RFCOMM reads, and the allowlisted queries in Level 3. It need not use the USB enumeration workaround or Windows DLLs. Keep Bluetooth identity and command namespaces separate from USB HID.
- **Before exposing writes in the controller:** keep identity and range checks, serialize requests, wait for independent readback, handle unmatched notifications, and report restoration failures.
- **Verified:** BLE notifications, Classic and BLE setter readback, selected reconnects.
- **Cross-protocol boundary:** the firmware has no Bluetooth dispatcher entry for the HID USB-update, wired/USB-mode, dongle-bind or HID sound/effect-gate commands. Bluetooth `06` is prompt-volume setting, not the HID main-`06` selector. The Bluetooth route to the same onboard EQ stage is `C4` (preset) and `43..47` (custom table), which call the same reload path the HID gate controls; they do not pass through the HID `06` dispatcher. Bluetooth `62` toggles the Bluetooth/RF mode event and does not expose the HID wired/USB value. Bluetooth `C7` is a traced no-op; Bluetooth `07` is reset/mode-transition work without a traced bond-clear branch. Read-only probes for APK candidates `65`, `C0` and `D7` also receive no reply. All command semantics above are verified against static firmware disassembly and hardware captures.
- **Open:** cross-platform RFCOMM APIs; concurrency with the official app; general persistence across reboot; audio impact; timer expiry; physical button and media actions; unadvertised handlers (for example `F9`); whether the `BD` success reply is ever sent.

## Appendix: Target Binary Versions and Key Addresses

The headset application image is linked at `0x06000100` from a file offset of zero, so file offset = address − `0x06000100`.

| Image | Version | Mapping base | SHA-256 |
|---|---|---:|---|
| Headset application (`hecate-g3wireless-controller/resources/firmware/upgrade_device.ufw`, inner `app.bin`) | `1.1.4` | `0x06000100` | `17543347f84ac38c57e128d1bacd137512f12ba5e1a3eaf1241a2c803b872c49` (UFW) / `b2f325058a61c45e63946d2654affb45f20f7913d0326cd1c40617d24cec0ede` (app) |
| Dongle application (`hecate-g3wireless-controller/resources/firmware/upgrade_dongle.ufw`, inner `app.bin`) | `1.0.8` | `0x06000100` | `a0d366edb92386062b36919312e377f823c7ec2c8253e3d01ac969f95848a637` (UFW) / `3942236e13fedf72ca0a48d32f4cf0347455461f5d01c54ac81381879de1379d` (app) |
| Android companion `com.edifier.edifierconnect` (`EC_v8.5.3_300-jiagu_1791626658.apk`) | `8.5.3` | — | `346270d7a8d924a204f96f4cb011f9b4819df79fc609454cd651470d75571229` |

### Headset application image (`app.bin`, base `0x06000100`)

| Reconstructed symbol | Address | Role |
|---|---|---|
| `vendor_sdp_record` | `0x06085080` | Vendor SDP record, RFCOMM channel 10 `JL_SPP` |
| `ble_primary_service_uuid` | `0x06088D1D` | BLE primary service in the ATT table |
| `ble_advertising_name` | `0x06089DDC` | `EDIFIER BLE` advertising name |
| `checksum_builder` | `0x06008FC0` | Additive checksum, `(sum + 0x5579) & 0xFF` |
| `request_dispatcher` | `0x0600E346` | Request validator and command dispatcher |
| Dispatcher tables | `0x0600E43C`, `0x0600E478`, `0x0600E4DA`, `0x0600E4E6`, `0x0600E4CC`, `0x0600E51A` | Six opcode-range tables |
| `unadvertised_noop_handler` | `0x0600F052` | Sink for unadvertised entries |
| `input_source_query_builder` | `0x0600E8FE`–`0x0600E91C` | Builds the constant `14 01` for `61` |
| `a2dp_status_query_handler` | `0x0600E632` | `C3` getter |
| `classic_audio_state` | `0x060069C4` | `s` in the `C3` mapping |
| `a2dp_stream_state` | `0x060069D6` | `a` in the `C3` mapping |
| `set_regular_eq_guard` | `0x0600F7DC` | Refuses `C4` with `0xFF` |
| `custom_eq_coefficient_source` | `0x0600DC88` | Four-band coefficient source |
| `dongle_bind_handler` | `0x0600E600` | Bluetooth `BD` |
| `bind_record_updates` | `0x0600E33E` | BD record sequence entry |
| `record_write_with_backup` | `0x0600E28A` | Record write helper |
| `mode_record_write` | `0x0600E318` | Mode-record helper |
| `config_record_read` | `0x06004EA2` | Configuration-record accessor |
| `config_record_write` | `0x06008C56` | Configuration-record accessor |
| `bluetooth_reply_tail` | `0x0600EE84` | Builds `BB EC BD 00 01 01 66` when reached |
| `conditionally_backup_peer_record` | `0x0600E2A2` | Copies record `55` to `1C` |
| `peer_record_read` | `0x060054D2` | Reads the 6-byte peer record |
| `write_bind_state_record` | `0x0600DD16` | Writes record `1D` |
| `clear_peer_record` | `0x0600E2CE` | Clears record `55` |
| `erase_peer_record_storage` | `0x06005508` | Peer-record erase |
| `drop_bluetooth_transport` | `0x0014CC00` | Relocated RAM helper; drops BLE before the ATT response |
| `call_relocated_ram_helper` | `0x0600E334` | Call site of the helper |
| `headset_hid_bind_handler` | `0x060127FA`–`0x06012832` | Headset USB HID `0A` |
| `schedule_mode_transition` | `0x06008CD6` | Mode transition request |
| `deferred_bind_worker` | `0x06005578` | Headset HID `0A` deferred work, 1500 ms |
| `gesture_selector_validator` | `0x0600EAA8` | Accepts `0A`, `05`, `06` |
| `gesture_setter_state` | `0x0600EEB6` | `F1` state work |
| `gesture_setter_persistence` | `0x0600F014`–`0x0600F034` | `F1` persistence |
| `custom_eq_reset_entry` | `0x0600EC60` | `45` entry |
| `custom_eq_reset_apply` | `0x0600DF66` | `45` apply |
| `dsp_filter_records` | `0x00144EC8` | Ten 16-byte DSP records |

Headset state fields (`device_state` = `0x001471B0`):

| Reconstructed field | Address | Offset |
|---|---|---|
| `reported_gaming_flag` | `0x001471BD` | `+0x0D`, VM record `0x0E` byte 0 |
| `regular_eq_selector` | `0x001471BE` | `+0x0E`, VM record `0x0E` byte 1 |
| `dsp_filter_record_selection` | `0x00147448` | `+0x298` |

### Dongle application image (`app.bin`, base `0x06000100`)

| Reconstructed symbol | Address | Role |
|---|---|---|
| `dongle_hid_bind_handler` | `0x060046A6` | Dongle USB HID `0A` |
| `clear_dongle_peer_record` | `0x06004594` | Clears dongle record `55` |
| `dongle_deferred_bind_worker` | `0x060049A2` | Dongle HID `0A` deferred work, 600 ms |

### Android companion application (`com.edifier.edifierconnect` `8.5.3`)

| Class | Role |
|---|---|
| `connect.spp.SPPManager` | RFCOMM socket on the vendor UUID |
| `command.CommandBean`, `command.CommandManager` | v2 framing and request dispatch |
| `command.bean.base.D8Bean` | Capability flags (Level 4) |
| `CommandParserHelper` | Group-specific option decoding |
| `CryptUtil.aesCBCDecrypt` | Decrypts the 345-entry `assets/products_release.json`; G3 Wireless is catalog ID `564`, `G3无线版`, `IsFirmwareUpdate = false` |

## See also

- [[protocol/hecate-hid-protocol.md|HECATE HID protocol]]: the separate headset and dongle transport
- [[protocol/uboot-protocol.md|Jieli UBOOT protocol]]: firmware-update vendor channel
- [[hardware/g3-wireless-architecture.md|HECATE G3 Wireless architecture]]: quad-mode hardware topology and orthogonal state boundaries
- [[firmware/runtime-mode-and-pairing.md|Tri-mode switching and pairing]]: BLE-assisted 2.4 GHz dongle binding (`setDongleBind` + dongle HID bind)
- [[firmware/usb-descriptor-host-classifier.md|Dongle USB descriptor quirk]]: USB host classification and when Bluetooth control replaces USB HID on mobile/non-Windows hosts
- [[vendor/windows-hecate-manager.md|Windows HECATE Gaming Center]]: host-side EQ and manager controls that Bluetooth does not replace
- [[vendor/thx-spatial-apo-and-pipewire.md|THX Spatial APO and PipeWire]]: host-side spatial DSP pipeline
- [[firmware/onboard-dsp-and-eq.md|Headset onboard DSP and EQ]]: interaction between Bluetooth `setEq`/custom EQ and the headset's internal biquad graphs
- [[controller/controller-technical-architecture.md|Cross-platform Rust and Slint controller]]: RFCOMM/BLE transport, bounded parser and readback-verified setters implementing this specification
- [[methodology/android-app-analysis.md|Android application analysis]]: APK decompilation, `products_release.json` decryption, and EDIFIER v2 command recovery
- [[methodology/jieli-mcu-analysis.md|Jieli MCU program analysis]]: `pi32v2` (`q32s`) Bluetooth dispatcher and `stream.bin` filter-table disassembly
- [[methodology/documentation-maintenance.md|Documentation maintenance]]: single-source wire-specification rules
