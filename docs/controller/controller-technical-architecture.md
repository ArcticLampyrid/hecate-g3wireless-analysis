---
type: article
title: "Cross-Platform Controller — Technical Architecture and Design (TRD)"
local: false
description: "Rust and Slint technical architecture (TRD): workspace layout, immutable store with diffing projection, worker-thread transport state machines, and Linux quirk repair."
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

# Cross-Platform Controller — Technical Architecture and Design (TRD)

## 1. Scope and workspace layout

This Technical Requirements Document (TRD) specifies the internal software architecture of `hecate-g3wireless-controller/`. Product scope, capability matrices, mode-adaptive UI rules, and confirmation gates are specified in [[controller/controller-product-requirements.md|Controller product requirements (PRD)]].

The controller implements the three device-side control planes — [[protocol/hecate-hid-protocol.md|HECATE USB HID]], [[protocol/edifier-bluetooth-protocol.md|EDIFIER Bluetooth]], and the [[protocol/uboot-protocol.md|Jieli UBOOT]] flasher — and deliberately omits host-side audio DSP (covered in [[vendor/thx-spatial-apo-and-pipewire.md|THX Spatial APO and PipeWire]] and [[vendor/windows-hecate-manager.md|Windows HECATE manager]]).

The Rust workspace targets Linux and Windows from a single codebase with a [Slint](https://slint.dev/) user interface:

| Workspace member | Version | Responsibility |
|---|---|---|
| `hecate-g3wireless-controller/` | `0.4.0` | Desktop controller: discovery, immutable state, Slint UI, USB HID, Bluetooth, Linux quirk repair, and firmware orchestration |
| `hecate-g3wireless-controller/jieli-flasher/` | `0.1.0` | Standalone Jieli UFW and UBOOT library plus `jieli-flasher` CLI (see [[controller/jieli-flasher-cli-specification.md\|Cross-platform Jieli flasher CLI]]); the controller depends on it, never the reverse |

Full CLI and capability references live in [hecate-g3wireless-controller/README.md](../../hecate-g3wireless-controller/README.md) and [hecate-g3wireless-controller/jieli-flasher/README.md](../../hecate-g3wireless-controller/jieli-flasher/README.md). Localization rules are specified in [[controller/controller-i18n-specification.md|Controller localization conventions]].

## 2. Technology selection and invariants

### 2.1 Problem and constraints

Vendor tooling is split across an x64 Windows Qt application (HID + THX APO) and an Android Bluetooth app (EDIFIER v2), leaving Linux unsupported and separating USB and Bluetooth controls across incompatible apps. A unified replacement must provide:

- **One self-contained native binary** for Linux and Windows without a Python/Node runtime or proprietary vendor DLLs.
- **Complete transport coverage:** USB HID (headset, dongle, and dongle-local channels), Classic RFCOMM and BLE GATT Bluetooth, Linux `usbcore.quirks` repair, and raw SCSI UBOOT flash programming.
- **Hardware-safe invariants:** exact serial/MAC/node pinning before action, independent readback verification wherever a getter exists, and a single confirmation registry for destructive or mode-switching actions.
- **Compile-time-checked UI and localization** plus headless CLI commands for scripted testing in the [[usbip/synthetic-usbip-lab.md|synthetic USB/IP lab]].

### 2.2 Candidate survey

| Candidate | Strengths | Limiting factors | Decision |
|---|---|---|---|
| **Python + Tkinter prototype** | Fast wire-codec prototyping; easy to script against captures | Requires a Python runtime; weak static typing across codecs and UI; blocking I/O freezes Tk unless manually threaded | Retired after initial protocol verification |
| **Electron / web stack** | Mature layout and i18n ecosystem | Bundles Chromium + Node; requires native N-API addons for `hidapi`, RFCOMM sockets, and SCSI pass-through on each OS | Rejected as disproportionate for a hardware utility |
| **Rust + Slint + native OS transports** | Single native binary; memory-safe parsing of untrusted device/UFW inputs; compile-time-checked Slint markup and Fluent catalogs; direct access to `hidapi`, `socket2` RFCOMM, `SG_IO`, and `IOCTL_SCSI_PASS_THROUGH_DIRECT` | Hand-written styling and explicit worker-thread design required | **Selected** |

### 2.3 Architectural invariants

1. **Zero vendor binaries:** all wire codecs, UFW/JLFS parsers, image planners, and SCSI sessions are pure Rust.
2. **Identity before action:** USB targets are pinned by exact serial string, Bluetooth peers by Classic MAC, and UBOOT targets by explicit OS storage path. Ambiguity across multiple matching devices is rejected.
3. **Readback vs. unverified acknowledgement:** Bluetooth setters pair every write with an independent getter (`Readback<T>`); write-only HID main-channel setters are presented as stateless or unverified actions.
4. **No synthetic transport in the client:** the controller and flasher talk only to real OS devices (`hidraw`, `/dev/sgN`, `\\.\PhysicalDriveN`). Synthetic testing attaches an OS-visible USB/IP target externally.

## 3. Immutable state, diffing projection, and worker threads

The UI thread and transport workers never share mutable state. Worker threads execute queued closures against their owned transport session and submit pure `&AppState -> AppState` transitions back to the store:

```text
UI thread (Slint)                       worker threads (no UI access)
  AppWindow + bridge globals              UsbBackend: HidTransport + UBOOT session
        ▲    │                                  │ HID reports, SCSI commands
        │    └───────── job closure ─► mpsc ─────┘
        │                                          BtBackend: RFCOMM / BLE session
        │                                              │ socket stream
  Store (Mutex<StoreInner>) ◄──── next AppState ───────┘
        │
        └── render: project(ui, old, new) writes only the changed bridge properties
```

```text
render(ui, old, new):                   # UI thread
    if new == old: return
    project(ui, old, new)               # write only the bridge properties whose field changed
    last_projected = new

resync(ui):                             # after a failed optimistic edit
    last_projected = None               # next render rewrites every field from state
```

- **Typed messages and i18n at the boundary:** `src/message.rs` and `src/state.rs` carry typed enums and structs rather than display strings. `src/i18n/` renders localized text with compile-time-checked `fl!` macros (`i18n/en-US/` and `i18n/zh-CN/`) only when projecting into Slint bridges or printing CLI output (see [[controller/controller-i18n-specification.md|Controller localization conventions]]).
- **Non-disruptive UI updates:** diffing projection ensures a background battery or status refresh updates only changed properties without disturbing an active slider drag or text input, while `resync` rolls back optimistic edits if an operation fails.

### 3.1 Sidebar personalities and mode-adaptive workspaces

Each transport attachment appears as its own `ConnectedDevice` sidebar entry (`usb-headset:<serial>`, `usb-dongle:<serial>`, `bt:<mac>`, `uboot:<path>`), allowing the headset and dongle—or USB and Bluetooth interfaces of the same headset—to be inspected side by side:

- **USB headset workspace:** status, battery, MAC, firmware version, write-only prompt volume and auto-off timer, [[firmware/onboard-dsp-and-eq.md|onboard-sound selectors and voice-prompt triggers]], mode switches to 2.4 GHz or Bluetooth, pairing, bond clear, factory reset, and bootloader entry.
- **USB dongle workspace:** local dongle firmware version, RF link state, local reset, dongle pairing, and standalone dongle firmware update; when the RF link is up, it unlocks the linked headset's peer MAC and proxied headset controls.
- **Bluetooth workspace:** 9-query telemetry readout, UTF-8 device rename, scene mode, onboard EQ preset selector, 4-band custom EQ editor (100 Hz, 500 Hz, 2 kHz, 8 kHz), prompt volume, shutdown timer, Bluetooth-to-2.4G mode switch, dongle binding, and disconnect/power-off actions.
- **Firmware workspace (`FirmwareView`):** package inspection and UBOOT flashing, entered either by selecting an attached `4C4A:3442` node or automatically after a confirmed bootloader handoff.

### 3.2 Confirmation registry

All 22 destructive or mode-switching operations are centralized in `ConfirmAction` (`src/controller/confirm.rs`). Each variant defines a stable identifier, a precondition over `AppState` checked both when opening the modal dialog and immediately before execution, and a risk level (ordinary confirmation for mode switches and pairing; high-risk confirmation for flash programming, factory reset, bond clear, bootloader handoff, and power-off).

## 4. Transport session management

Every transport session is bound to a pinned target identity, serialized by its worker thread, and dropped immediately on any I/O error so the next job re-verifies the target from scratch:

```text
select(id) ─► Probing ──ok──► Ready ──job──► Busy ──ok──► Ready
                 │                             │
                 │fail                    exchange failed
                 ▼                             ▼
            Unavailable                    dropped ──next job──► Probing
```

- **Descriptor-verified HID selection (`src/hid/transport.rs`):** enumerates `35BB:A21F` and `35BB:A220` nodes, deduplicates paths, reads the HID report descriptor via `hidapi` or sysfs, verifies the vendor collection signature and 64-byte input/output report sizes, and routes each typed request (`MainRequest`, `LightingRequest`, `LocalRequest`) only to its matching collection. `LightingRequest` is restricted by type to the headset so dongle association state can never be mutated by a lighting write.
- **Bounded Bluetooth stream parsing (`src/bluetooth/protocol.rs`):** `FrameStreamParser` reassembles EDIFIER v2 frames from arbitrary RFCOMM/BLE byte chunks with a fixed 70-byte maximum frame buffer, resynchronizes across malformed bytes, and pairs every setter with an independent getter readback.
- **Linux USB enumeration quirk repair (`src/linux_quirk.rs`):** inspects `/sys/module/usbcore/parameters/quirks` and attached `35BB:*` report descriptors to detect the [[firmware/usb-descriptor-host-classifier.md|dongle USB descriptor quirk]] and [[hardware/linux-usb-enumeration-remediation.md|Linux USB enumeration defect]]. Its repair recipe installs `70-hecate-g3.rules`, reloads and triggers `udev` for `hidraw`, `scsi_generic`, and `block`, merges `35bb:a220:r,35bb:a21f:r` into the active kernel parameter, and cycles the verified parent hub ports via `pkexec` in a single authorization.
- **Standalone Jieli flasher integration (`jieli-flasher`):** the controller delegates UFW preparation and UBOOT SCSI programming to the `jieli_flasher` library ([[controller/jieli-flasher-cli-specification.md|Cross-platform Jieli flasher CLI]]) using `HECATE_PREPARATION` (`dual_app: true`, `dual_uboot: true`, and `Footer::Dll22`). UFW container transformations, bootloader handoff, flash programming, and synthetic USB/IP acceptance runs are detailed in [[firmware/jieli-ufw-container-format.md|Jieli UFW container format]], [[firmware/jieli-bootloader-and-sram-loader.md|Jieli bootloader and SRAM loader]], [[firmware/jieli-flash-programming-pipeline.md|Jieli flash programming pipeline]], and [[usbip/synthetic-usbip-lab.md|Synthetic USB/IP lab]].
