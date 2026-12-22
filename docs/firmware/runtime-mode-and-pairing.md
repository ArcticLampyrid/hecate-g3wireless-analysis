---
type: article
title: "Tri-Mode Switching, 2.4 GHz AT+ RF Bridge, and Pairing"
local: false
description: "Mode-switch arbitration, 2.4 GHz AT+ RF control bridge, cross-transport dongle binding, and deferred bond-clear/reset state machine."
tags: ["jieli", "br28", "rf-24g", "pairing", "ble", "usb-hid"]
eager: off
---

Internal mechanics of mode-switch arbitration (2.4 GHz vs. Bluetooth vs. USB sound card), the 2.4 GHz proprietary `AT+` radio control bridge between the `35BB:A220` dongle and the headset, cross-transport dongle binding (USB HID and BLE-assisted), the dongle-local pair-tool channel, and the deferred Bluetooth bond-clear / factory-reset state machine.

For physical IC topology, transport VID/PIDs, and storage boundaries, see [[hardware/g3-wireless-architecture.md|HECATE G3 Wireless architecture]]. For wire-level report layouts and opcodes, see [[protocol/hecate-hid-protocol.md|HECATE HID protocol]] and [[protocol/edifier-bluetooth-protocol.md|EDIFIER Bluetooth protocol]].

---

## 1. Mode-Switch Arbitration

The headset operates in three mutually exclusive digital modes: **2.4 GHz mode**, **Bluetooth mode**, and **USB sound card mode**.

- **Explicit mode selection (USB HID):** Main-channel `connection_mode` (`0x0B`) accepts `00` (2.4 GHz), `01` (Bluetooth), or `02` (USB sound card). Completing the HID write only initiates an asynchronous transition; clients must poll or re-enumerate on the destination transport to confirm readiness.
- **Toggle arbitration (Bluetooth):** `setInputSource` (`62`) with payload `14 02` posts internal event `6C`, which **toggles** the wireless mode flag between Bluetooth and 2.4 GHz rather than assigning 2.4 GHz unconditionally. Payload `14 01` is a no-op. Never retry `14 02` blindly to force 2.4 GHz mode.
- **BLE availability across modes:** The dual-mode Bluetooth controller can continue advertising its BLE GATT control service while the headset's active audio mode is 2.4 GHz, enabling dual-transport telemetry and BLE-assisted dongle binding.

---

## 2. Architecture of the 2.4 GHz `AT+` RF Control Bridge

In 2.4 GHz mode, the host exchanges 64-byte USB HID reports with the `35BB:A220` dongle, while the dongle and headset communicate over a proprietary Jieli wireless link that multiplexes audio, standard `AT+` volume updates (`+VGS`, `+VGM`), and compact vendor control frames.

| Direction | Frame size | Structure | Producer |
|---|---:|---|---|
| Host → Dongle | 64 B | USB HID main-channel, lighting-namespace, or dongle-local report | Host controller |
| Dongle → Headset | 11 B | `\r\n+` + 6 request bytes + `\r\n` | Dongle `forward_report_to_rf` |
| Headset → Dongle | 12 B | `AT+` + command byte + up to 7 compact payload bytes + `\r` | Headset `build_at_reply` |
| Dongle → Host | 64 B | Reconstructed USB HID main-channel or lighting report | Dongle `forward_at_vendor_reply` |

~~~text
 Host                   Dongle (35BB:A220)                   Headset
  │  64 B USB HID report │                                      │
  ├─────────────────────►│ pending_report_id := report.id       │
  │                      │ "\r\n+" + request6 + "\r\n" (11 B)   │
  │                      ├─────────────────────────────────────►│ Rewrite dongle ID → headset ID
  │                      │                                      │ Dispatch command
  │                      │         "AT+" + cmd + data7 + "\r"   │ Build 12 B reply
  │                      │◄─────────────────────────────────────┤
  │                      │ if host_type == WINDOWS:             │
  │  64 B USB HID report │   rebuild 64 B USB HID report        │
  │◄─────────────────────┤ else:                                │
  │                      │   drop vendor reply                  │
~~~

### 2.1 Forward Path (`forward_report_to_rf`)

When the host writes a main-channel or lighting-namespace report to the dongle:

1. The dongle records the incoming report ID (`pending_report_id`) so the eventual wireless reply can be reshaped into the matching USB HID collection.
2. It extracts the 6-byte request prefix and wraps it in `\r\n+` ... `\r\n` (11 bytes total) for RF transmission.
3. On receipt, the headset's RF parser (`rewrite_d0_to_e0`) normalizes the dongle report ID (`D0`) to the headset report ID (`E0`), allowing wireless-proxied commands and direct USB commands to share a single dispatch table.

~~~text
forward_report_to_rf(report):
    pending_report_id = report.report_id
    request6 = extract_six_byte_request(report)
    send_rf(b"\r\n+" + request6 + b"\r\n")

dispatch_rf_request(rf_frame):
    request6 = rf_frame[3:9]
    if request6.report_id == DONGLE_MAIN_REPORT_ID:
        request6.report_id = HEADSET_MAIN_REPORT_ID
    dispatch_usb_hid_command(request6)
~~~

### 2.2 Headset Reply Builder (`build_at_reply`)

The headset constructs a fixed **12-byte** `AT+` reply buffer terminated by `\r`:

- **Combined status (`combined_info`, `0x00`):** Packs 3 live bytes—RF link state (`1` = linked), battery percentage (`0..100`), and raw power state—leaving the remaining 4 data bytes zero.
- **Lighting status (`lighting_status`, `ED 00`):** Packs the 7 active lighting configuration bytes, omitting the leading constant zero status byte used on direct USB so the entire state fits into the 7-byte `AT+` data window.

~~~text
build_at_reply(command_tag, compact_payload):
    frame = zero_filled(12)
    frame[0:3]  = b"AT+"
    frame[3]    = command_tag
    frame[4:11] = compact_payload[:7]
    frame[11]   = 0x0D                      # trailing '\r'
    return frame

enqueue_rf_reply(frame):
    require command_queue_initialized()     # requires >= 1 MiB SPI NOR flash at init
    enqueue_internal_op(length = 12, payload = frame)
~~~

The reply is placed on an internal controller command queue whose worker resolves the default peer record and transmits over RF. During boot, the firmware installs the command-queue state pointer only when the SPI NOR flash JEDEC capacity check reports at least 1 MiB.

### 2.3 Dongle Vendor Reply Gate (`forward_at_vendor_reply`)

The dongle's incoming `AT+` parser handles standard volume notifications (`+VGS`, `+VGM`) unconditionally, then passes vendor reply frames to `forward_at_vendor_reply`. That routine checks the `host_type` value latched during USB enumeration ([[firmware/usb-descriptor-host-classifier.md|Dongle USB descriptor quirk]]):

~~~text
forward_at_vendor_reply(remote_reply, pending_report_id):
    if remote_reply.is_volume_notification():
        apply_volume_locally(remote_reply)
        return

    if host_type != HOST_WINDOWS:
        drop(remote_reply)                  # silent suppression on non-Windows enumeration
        return

    if pending_report_id == DONGLE_MAIN_REPORT_ID:
        usb_report = rebuild_status_reply(remote_reply)     # appends dongle-local version tuples
    else if pending_report_id == LIGHTING_REPORT_ID:
        usb_report = rebuild_lighting_reply(remote_reply)   # re-inserts leading zero byte
    send_usb_hid(usb_report)
~~~

Only replies reconstructed from a wireless `AT+` packet pass through the `host_type` gate. Locally synthesized replies bypass the gate entirely:

| Dongle state | `combined_info` (main channel) | `device_mac` (main channel) | `CMD_GET_VENSION` (dongle-local) |
|---|---|---|---|
| `host_type == WINDOWS`, RF link up | Forwarded headset status + dongle-local version tuples | 6-byte peer MAC from live SRAM | Local dongle version |
| `host_type == WINDOWS`, RF link down | Dongle-local link-down fallback payload | No reply (forwarded to RF; times out) | Local dongle version |
| `host_type != WINDOWS`, RF link up | **Dropped at gate → host timeout** | 6-byte peer MAC from live SRAM | Local dongle version |
| `host_type != WINDOWS`, RF link down | Dongle-local link-down fallback payload | No reply (forwarded to RF; times out) | Local dongle version |

### 2.4 Architectural Consequences and Relay Timeout Constraint

1. **Version tuples in `combined_info` are dongle-local constants:** Because the 12-byte wireless `AT+` reply carries only link state, battery, and power state, `rebuild_status_reply` appends hardcoded headset (`1.1.4`) and dongle (`1.0.8`) version triplets from dongle flash. To read the dongle's version when `combined_info` is suppressed, query dongle-local `CMD_GET_VENSION`.
2. **`device_mac` reflects live SRAM link state, not persistent storage:** The dongle's `answer_peer_mac` handler checks bit 0 of the active RF link state. While linked, it returns the 6-byte headset MAC populated during the RF handshake—even if `host_type != WINDOWS`. When the RF link is down, it falls through to `forward_report_to_rf` and produces no USB reply.
3. **Three distinct MAC storage locations:**
   - `device_mac` reads the live RF peer address in SRAM (`state + 0x276`).
   - Persistent RF bond data lives in non-volatile storage (`VM_INDEX 0x55`, copied into internal RF address bytes at `state + 0x282`).
   - Dongle-local `CMD_GET_DEVICE_MAC` copies 16 bytes from a reserved SRAM buffer (`state + 0x554`) that remains all zeros in the shipped dongle firmware.
4. **RF relay timeout constraint:** When `host_type != WINDOWS` while the RF link is up, `device_mac` still succeeds while `combined_info` is dropped at `forward_at_vendor_reply` and times out on the host. On Windows, this asymmetric timeout causes `HECATE.exe` to zero its cached dongle version and misreport a version-too-low error; see [[vendor/windows-hecate-manager.md|Windows HECATE Gaming Center]] for the desktop UI bug details.

---

## 3. Cross-Transport 2.4 GHz Dongle Binding

Binding a headset to a 2.4 GHz dongle is a two-sided handshake: the headset must enter 2.4 GHz pairing mode, and the dongle must open its pairing window.

| Side | Transport | Semantic command | Role |
|---|---|---|---|
| Headset | Direct USB HID (`35BB:A21F`) | Main-channel `bind_dongle_and_headset` (`0x0A`) | Put headset into 2.4 GHz pairing mode over USB (1500 ms deferred worker) |
| Headset | Bluetooth RFCOMM or BLE GATT | Bluetooth `setDongleBind` (`0xBD`) | Put headset into 2.4 GHz pairing mode wirelessly |
| Dongle | Dongle USB HID (`35BB:A220`) | Main-channel `bind_dongle_and_headset` (`0x0A`) | Clear dongle `VM_INDEX 0x55` and open dongle pairing window (600 ms deferred worker) |

### 3.1 BLE-Assisted Binding (`bind_dongle_via_ble`)

When the headset is untethered, a host can trigger the headset side over BLE GATT (which remains reachable even while the headset's audio mode is 2.4 GHz) and trigger the dongle side over USB HID:

~~~text
bind_dongle_via_ble(headset_ble, dongle_hid):
    # 1. Preflight verification
    require dongle_host_type == WINDOWS
    require combined_info(dongle_hid).link == 0
    require query_local_version(dongle_hid) == expected_dongle_version
    expected_mac = getBleAddressCommand(headset_ble)

    # 2. Two-sided pairing trigger
    send_without_waiting(headset_ble, setDongleBind)
    sleep(50 ms)
    send_hid(dongle_hid, bind_dongle_and_headset)

    # 3. Postflight verification (within the same session)
    poll_until(combined_info(dongle_hid).link == 1)
    require device_mac(dongle_hid) == expected_mac
~~~

- **BLE disconnect on `setDongleBind`:** `dongle_bind_handler` persists mode `01` to VM record `08`, backs up peer record `55` to `1C`, writes `01` to bind-state record `1D`, zeroes `55`, and calls `drop_bluetooth_transport` before emitting a BLE reply. Callers must send `setDongleBind` without waiting for a GATT notification reply.
- **Same-session verification:** Preflight (`link == 0`) and postflight (`link == 1` plus `device_mac == expected_mac`) must run in the same session with `host_type == WINDOWS` so both `combined_info` and `device_mac` reflect live radio state.

### 3.2 Dongle-Local Pair-Tool Channel

The dongle exposes a dedicated vendor HID collection (`MI_03 Col02`, Report ID `02`) that terminates locally on the dongle MCU and never crosses the RF bridge. Its wire framing and command table are specified in Level 6 of [[protocol/hecate-hid-protocol.md|HECATE HID protocol]].

~~~text
dispatch_pair_tool(frame):
    require valid_pair_tool_header(frame)
    require len(frame.payload) <= 64
    match frame.command:
        CMD_GET_DEVICE_MAC -> return copy_reserved_sram_mac()     # 16 zero bytes on shipped firmware
        CMD_PAIR_BOND      -> return run_pair_bond(frame.payload)
        CMD_FACTORY_RESET  -> reset_pair_state(); usb_reenumerate()
        CMD_GET_VENSION    -> return dongle_version_tuple()
        CMD_MODE_DUT       -> schedule_callback(noop_return)      # tracing stub
~~~

- **Bounded execution:** Dispatch is restricted to the five catalogued commands, payload copies are capped at 64 bytes, and no command accepts an arbitrary memory or flash address.
- **Orthogonal to `host_type`:** None of the dongle-local commands modify `host_type`, and `CMD_FACTORY_RESET` triggers a USB disconnect/re-enumeration that still requires the host to issue a Windows-style descriptor request sequence (`18 / 255`) to enable wireless reply forwarding.

---

## 4. Deferred Bluetooth Bond Clear and Factory Reset State Machine

The HID main-channel `reset_device` (`0x08`) command takes a one-byte selector distinguishing Bluetooth bond erasure (`0x00`) from a full factory reset (`0x01`). Because bond records are managed by the Bluetooth subsystem, the handler activates the Bluetooth stack before executing the reset work:

~~~text
handle_reset_request(selector):
    request_bluetooth_mode_transition()
    pending_reset = (selector == CLEAR_BONDS_SELECTOR) ? CLEAR_BONDS : FACTORY_RESET
    if bluetooth_stack_is_not_running():
        schedule_one_shot(200 ms, apply_pending_reset)
    else:
        apply_pending_reset()
    # No application-level HID reply is generated on this path

apply_pending_reset():
    if pending_reset == CLEAR_BONDS:
        clear_bluetooth_bonds()
    if pending_reset == FACTORY_RESET:
        restore_factory_defaults()
        power_off()
~~~

1. **Bluetooth transition prerequisite:** If the headset is currently in USB sound card mode or 2.4 GHz mode, `request_bluetooth_mode_transition()` brings up the Bluetooth controller (transition `5` from PC/USB context or transition `2` otherwise) and schedules `deferred_reset_worker` (`2000` ms from PC/USB context, `3000` ms otherwise; 200 ms one-shot timer when Bluetooth stack is cold) so bond storage is initialized before `apply_pending_reset()` runs.
2. **USB disconnect without HID reply:** Over direct USB (`35BB:A21F`), the host USB stack completes the control/interrupt transfer, and the headset immediately tears down its USB sound card interface as it transitions toward Bluetooth or powers off.
3. **Client handling rules:** Do not wait for an application-level HID acknowledgement after `reset_device`, never auto-retry on disconnect, and verify completion by observing the post-transition state (open Bluetooth discoverability after bond clear, or USB disappearance and power-off after factory reset).

---

## Appendix: Target Binaries, Versions, and Key Addresses

| Artifact | Version | Size | SHA-256 |
|---|---|---:|---|
| `upgrade_device.ufw` (headset) | `1.1.4` | 3,343,872 B | `17543347f84ac38c57e128d1bacd137512f12ba5e1a3eaf1241a2c803b872c49` |
| `upgrade_dongle.ufw` (dongle) | `1.0.8` | 1,153,984 B | `a0d366edb92386062b36919312e377f823c7ec2c8253e3d01ac969f95848a637` |

### Dongle Firmware (`app.bin` from `hecate-g3wireless-controller/resources/firmware/upgrade_dongle.ufw`, base `0x06000000`, state `0x0010D820`)

| Reconstructed symbol | Address or field | Role |
|---|---|---|
| `link_state_flags` | `state + 0xAC` | Bit 0 indicates active 2.4 GHz RF link |
| `host_type` | `state + 0x260` | Latched USB host classification (`1` = Windows) |
| `peer_mac_sram` | `state + 0x276` | 6-byte active headset MAC returned by `answer_peer_mac` |
| `rf_address_bytes` | `state + 0x282` | Internal RF address populated from `VM_INDEX 0x55` |
| `reserved_device_mac` | `state + 0x554` | 16-byte zero buffer copied by `CMD_GET_DEVICE_MAC` |
| `pending_usb_reply_buffer` | `0x00107370 + 0x84` | Staging buffer for rebuilt USB HID replies |
| `read_bond_record` | `0x0600452C` | Reads persistent bond record from `VM_INDEX 0x55` |
| `build_link_down_status_reply` | `0x060045B4` | Synthesizes local link-0 `combined_info` reply |
| `usb_send_reply` | `0x060045EE` | Transmits 64-byte USB HID report to host |
| `dongle_hid_bind_handler` | `0x060046A6` | Dongle HID `0x0A` bind handler (clears `VM_INDEX 0x55` at `0x06004594`, deferred worker `0x060049A2` at 600 ms) |
| `answer_peer_mac` | `0x06004734` | Answers `device_mac` when linked; forwards to RF at `0x06004834` when unlinked |
| `dispatch_pair_tool` | `0x06005612` | Dongle-local command dispatcher (`0x060056C4`–`0x060057AC`); payload cap at `0x0600371A`; DUT stub target at `0x06009C90` |
| `forward_at_vendor_reply` | `0x0601126A` | Checks `host_type == 1` (`0x0601126E` → `0x0601178A`); volume checks at `0x06010F32`, `0x06010F52` |
| `rebuild_lighting_reply` | `0x06011746` | Reconstructs 64-byte lighting reply from 12-byte `AT+` packet |
| `rebuild_status_reply` | `0x060117AA` | Reconstructs 64-byte status reply and appends version constants (`0x060117C6`, `0x060112AA`) |

### Headset Firmware (`app.bin` from `hecate-g3wireless-controller/resources/firmware/upgrade_device.ufw`, base `0x06000000`, state `0x001471B0`)

| Reconstructed symbol | Address or field | Role |
|---|---|---|
| `rewrite_d0_to_e0` | `0x06032426`–`0x0603242C` | Rewrites proxied dongle report ID to headset report ID |
| `build_at_reply_template` | `0x060126E4` | Initializes 12-byte `AT+` reply frame (`\r` table entry at `0x060977AC`) |
| `fill_combined_status` | `0x060127CE` | Reads battery (`0x0602FC70`) and power state (`0x06012512`) into `AT+` reply |
| `fill_lighting_status` | `0x0601284E` | Packs 7-byte compact lighting state into `AT+` reply |
| `enqueue_command_frame` | `0x06003D98` → `0x06003BA8` | Enqueues length-12 internal operation `0x3A` |
| `command_state_pointer` | `[0x001475D0]` (`state + 0x420`) | Installed at `0x00148CE4` by `0x0602A914` (from `0x0602E6E2`), worker `0x06036378`, cleared at `0x06019B12` |
| `flash_capacity_gate` | `0x06012CB8` → `0x0600F8C6` | Verifies SPI flash capacity >= 1 MiB (`0x0602AA66`) via RAM helper `0x0014BDA0` |
| `rf_queue_route` | `0x06035E44` → `0x06035FC4` | Routes internal op `0x1A` through `0x0602D05C` → `0x0602D220`, peer lookup `0x06003636`, profile `0x0602B274`, RF transmit `0x0602B7EC` |
| `handle_reset_request` | `0x06012594` | Main-channel `reset_device` handler |
| `request_bluetooth_mode_transition` | `0x0600DF24` | Activates Bluetooth stack before deferred bond/reset work |
| `schedule_reset_one_shot` | `0x060121CE` / `0x06012194` | 200 ms deferred execution timer when Bluetooth stack is cold |
| `clear_bluetooth_bonds` | `0x0602EB12` | Erases stored Classic Bluetooth peer records (`0x2F, 0`) |
| `power_off_after_factory_reset` | `0x06012224` | Powers down headset after factory reset |
| `headset_hid_bind_handler` | `0x060127FA`–`0x06012832` | Headset USB HID `0x0A` bind handler (deferred worker `0x06005578` at 1500 ms) |
| `dongle_bind_handler` | `0x0600E600` | Bluetooth `0xBD` bind handler; invokes `drop_bluetooth_transport` (`0x0014CC00`) |

---

## See Also

- [[hardware/g3-wireless-architecture.md|HECATE G3 Wireless architecture]]: dual-MCU hardware topology, operating modes, and storage boundaries
- [[firmware/usb-descriptor-host-classifier.md|Dongle USB descriptor quirk]]: how initial USB descriptor lengths set `host_type`
- [[hardware/linux-usb-enumeration-remediation.md|Linux USB enumeration remediation]]: restoring `host_type = 1` on Linux
- [[vendor/windows-hecate-manager.md|Windows HECATE Gaming Center]]: desktop UI "dongle firmware version too low" timeout bug details
- [[protocol/hecate-hid-protocol.md|HECATE HID protocol]]: USB HID main-channel, lighting-namespace, and dongle-local wire formats
- [[protocol/edifier-bluetooth-protocol.md|EDIFIER Bluetooth protocol]]: Bluetooth `setDongleBind`, `setInputSource`, and identity queries
- [[controller/controller-technical-architecture.md|Cross-platform Rust and Slint controller]]: desktop implementation of dongle status queries and pairing workflows
- [[methodology/android-app-analysis.md|Android application analysis]]: BLE 2.4 GHz binding command recovery
- [[methodology/frida-pe-dynamic-analysis.md|Frida-based dynamic analysis of PE files]]: USB/Bluetooth capture correlation and diagnostic pitfalls
- [[methodology/jieli-mcu-analysis.md|Jieli MCU program analysis]]: dongle and headset `AT+` RF bridge disassembly
