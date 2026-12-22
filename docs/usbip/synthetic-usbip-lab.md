---
type: article
title: "Synthetic USB/IP Testing Lab and Multi-Family Flash Acceptance"
local: false
description: "Synthetic USB/IP devices for end-to-end firmware flashing tests."
tags:
  - usbip
  - jieli
  - flashing
  - uboot100
  - br28
  - sh55
  - ac690x
  - testing
eager: short
---

# Synthetic USB/IP Testing Lab and Multi-Family Flash Acceptance

## Overview

Testing a firmware flasher against physical hardware risks bricking the device if an erase boundary, `EOFFSET` shift, or session cipher IV is wrong, while pure unit tests never exercise the operating system's USB Mass Storage, `SG_IO`, or `IOCTL_SCSI_PASS_THROUGH_DIRECT` driver stacks.

The synthetic USB/IP lab (`docs/usbip/synthetic-usbip-lab.assets/`, built as `sing-usbip-synthetic`) bridges that gap by exporting an **OS-visible virtual USB/IP device** over TCP. Both the unmodified Windows updater (`HECATE.exe` + `jl_firmware_upgrade_x64.dll`) and the standalone flasher ([[controller/jieli-flasher-cli-specification.md|Cross-platform Jieli flasher]], `hecate-g3wireless-controller/jieli-flasher/`) attach to the synthetic target through the real OS kernel driver stack (`vhci_hcd` on Linux, `usbip-win2` on Windows) without model flags or test overrides.

```text
 Unmodified Client (HECATE.exe / jieli-flasher / Rust controller)
        │  standard OS handles (/dev/sgN, \\.\PhysicalDriveN, hidraw)
        ▼
 OS Kernel Stack (vhci_hcd / usbip2_ude, usb-storage, sd / sg, usbhid)
        │  TCP USB/IP wire protocol (port 3241)
        ▼
 sing-usbip-synthetic (docs/usbip/synthetic-usbip-lab.assets/)
   ├── Personality "FAKEG3-app"   ──► 35BB:A21F composite HID/audio + upgrade handoff
   └── Personality "FAKEG3-uboot" ──► 4C4A:3442 Bulk-Only Transport + UBOOT engine + 4 MiB NOR model
```

## 1. Exporter Architecture and Opaque Test Boundary

The synthetic target remains completely opaque to the client under test:
- **Zero client test flags:** Neither `jieli-flasher` nor `HECATE.exe` knows it is communicating with a synthetic device. All fixture parameters (chip family tag, JEDEC ID, alignment record, and initial flash contents) are configured on the exporter command line.
- **Two selectable personalities:**
  - `--mode app` (`FAKEG3-app`): presents `35BB:A21F` as a four-interface composite device (`MI_00`..`MI_03`) so Windows loads `usbccgp.sys` and creates the `&MI_03` HID children the vendor application opens by path (see [§6](#6-composite-app-personality-and-windows-hid-admission)), answers normal-mode HID queries, and records the upgrade-entry handoff command.
  - `--mode uboot` (`FAKEG3-uboot`): presents `4C4A:3442` with SCSI `INQUIRY` `"<family> / UBOOT1.00"`, a mountable FAT12 volume (so Windows assigns a drive letter `E:` for `HECATE.exe`'s `C:..Y:` scan), the full Jieli UBOOT vendor command engine ([[protocol/uboot-protocol.md|Jieli UBOOT protocol]]), and a bit-accurate 4 MiB SPI NOR flash array.
- **Configurable network and bus topology:** `--listen <host:port>` (default `127.0.0.1:3241` via `--port`) and `--busid <id>` (default `FAKEG3-<mode>`) allow running the exporter across loopback, VirtualBox NAT (`10.0.2.2`), QEMU/KVM bridges, or Hyper-V/VMware networks.

```text
serve_usbip(port):
    accept_tcp_session()
    on OP_REQ_DEVLIST / OP_REQ_IMPORT:
        return active_personality_descriptors()
    on OP_CMD_SUBMIT(urb):
        match urb.endpoint:
            EP0_CONTROL  -> serve_standard_or_hid_control(urb)
            BULK_OUT_IN  -> bot_engine(urb)
            INTERRUPT_IN -> serve_hid_interrupt(urb)
    on session_close:
        write_artifacts("synthetic-flash.bin", "synthetic-ram.bin", "transactions.jsonl")
```

## 2. Bulk-Only Transport, UBOOT Session Engine, and NOR Flash Model

Inside the `uboot` personality, `bot_engine` parses 31-byte Command Block Wrappers (CBWs), dispatches standard SCSI commands alongside vendor UBOOT opcodes, and returns 13-byte Command Status Wrappers (CSWs):

```text
handle_cbw(cbw):
    cdb = cbw.command_block
    match cdb.opcode:
        INQUIRY                  -> reply_inquiry(family_vendor_string, "UBOOT1.00")
        READ_CAPACITY, READ_10   -> reply_fat12_volume_slice()
        WRITE_10                 -> record_fat12_write()
        VENDOR_UBOOT             -> uboot_session_engine(cdb, cbw.data_payload)
    send_csw(status, residue)

uboot_session_engine(cdb, payload):
    if is_plain_ram_stage(cdb):
        require cdb.address >= family.ram_base
        sram.write_or_read_or_exec(cdb, payload)
    else:
        require crc8(decoded_cdb_prefix) == cdb.crc_byte
        plain_cdb = decode_cdb(cdb)
        require plain_cdb.sequence == expected_sequence
        expected_sequence += 1
        dispatch_coded_uboot_command(plain_cdb, payload)
```

### Bit-accurate SPI NOR flash physics

The 4 MiB simulated NOR array initializes to `0xFF` and enforces physical NOR flash constraints on every write and erase ([[firmware/jieli-flash-programming-pipeline.md|Jieli flash programming pipeline]]):

```text
nor_erase_4k(address):
    require address % 4096 == 0
    nor[address : address + 4096] = 0xFF

nor_erase_256(address):
    require address % 256 == 0
    nor[address : address + 256] = 0xFF

nor_program(address, data):
    for i, byte in enumerate(data):
        if (nor[address + i] & byte) != byte:
            fail_command("NOR bit 0->1 violation without prior erase")
        nor[address + i] &= byte
```

If a client writes to a sector before erasing it, or miscomputes an `EOFFSET` staging address and overwrites committed bytes without an erase, the NOR model immediately fails the SCSI command.

## 3. Exporter-Side Identity Fixtures

Product identity verification (`JL_queryDevicePidVid` and `jieli-flasher --vid --pid`) inspects the 512-byte `FC 86` product-check response record ([[protocol/uboot-protocol.md|Jieli UBOOT protocol]]). The exporter synthesizes valid `FC 86`, `FC 0A`, and `FC 14` responses from declarative flags, built-in presets, or JSON fixture files:

- **Default fixture (`--preset default`, or no identity flags):** Returns a valid outer CRC16 and zero status with blank (`0xFF`) candidate headers, and accepts any 256-byte `FC 85` configuration block. Clients that require a specific VID/PID reject the target cleanly, while alignment resolution falls back to the default `4096`-byte row.
- **Built-in presets and CLI overrides (`--preset headset|dongle`, `--family`, `--vid`, `--pid`, `--alignment`, `--jedec-id`, `--transfer-limit`):**
  - `--preset headset`: synthesizes a `BR28` candidate header carrying ASCII `35BB` / `A21F` with `4096`-byte (`0x1000`) alignment.
  - `--preset dongle`: synthesizes a `BR28` candidate header carrying ASCII `35BB` / `A220` with `256`-byte (`0x100`) alignment.
  - Individual flags (`--family br50`, `--vid 35BB`, `--pid A21F`, `--alignment 4096`, `--jedec-id 0xef4016`, `--transfer-limit 8192`) override preset or JSON values and automatically encode the family's `FC 86` record layout (`Headers`, `PdcBlock` for `BR21`, or `XorVidPid` for `WL80..WL83`).
- **Custom JSON fixture (`--device-config <config.json>`):** Accepts the declarative fields `family`, `flash_size`, `vid`, `pid`, `alignment`, `jedec_id`, and `transfer_limit` alongside the optional raw overrides `opaque_hash` (hex SHA-256), `opaque_reply`, `jedec_reply`, and `buffer_reply` (Base64; 512, 16 and 16 bytes). `jedec_id` accepts a decimal number or a `0x`-prefixed string, and unknown fields are rejected:

  ```json
  {
    "family": "br28",
    "vid": "35BB",
    "pid": "A21F",
    "alignment": 4096,
    "jedec_id": "0xef4016",
    "transfer_limit": 8192
  }
  ```

## 4. Multi-Family Acceptance Matrix (25 Cases)

The exporter supports all 17 Jieli chip families embedded in `jl_firmware_upgrade_x64.dll` (`BR21..BR50`, `BD19..BD49`, `WL80..WL83`). Differential acceptance runs compare the unmodified official updater against `jieli-flasher` across 25 test cases:

| Test category | Cases | Verification criteria |
|---|---:|---|
| **Bundled full-image packages** | 21 | All 11 `BR28` and 10 `BR50` full-image `.ufw` packages in `HECATE` `1.1.43`: exact 4 MiB `synthetic-flash.bin` SHA-256 parity, 128 KiB SRAM loader parity, and identical ordered `(opcode, address, size, CRC16)` command sequences |
| **Alternate JEDEC `otp_cfg` selection** | 1 | Changing the exporter's simulated JEDEC ID selects the matching `params_flash.bin` record and produces the expected `otp_cfg` bytes in NOR |
| **Product identity mismatch rejection** | 1 | Mismatched `--device-config` VID/PID aborts before any erase or write CDB is issued |
| **CPU-tag mismatch rejection** | 1 | Mismatched family CPU tag aborts before any SRAM loader upload |
| **Missing `params_flash.bin` handling** | 1 | Preserves packaged `otp_cfg` content when no JEDEC record matches |

## 5. Client Workflows and Reference Image Footer Parity

`lifecycle_host.py start` builds the exporter when its sources are newer than the binary and writes it to `temporary/synthetic-usbip-runs/bin/sing-usbip-synthetic`; set `SYNTHETIC_USBIP_RUNS_DIR` to relocate that run root, or run `python3 docs/usbip/synthetic-usbip-lab.assets/lifecycle_host.py build --force` to rebuild unconditionally.

### 5.1 Linux client workflow

```sh
sudo modprobe vhci-hcd sg
python3 docs/usbip/synthetic-usbip-lab.assets/lifecycle_host.py start \
    --name headset-run --mode uboot --preset headset

sudo usbip --tcp-port 3241 attach -r 127.0.0.1 -b FAKEG3-uboot
# Kernel binds /dev/sgN with INQUIRY "BR28 / UBOOT1.00", serial FAKE_ONLY_NOT_HARDWARE
./hecate-g3wireless-controller/target/release/jieli-flasher flash \
    --device /dev/sgN --ufw hecate-g3wireless-controller/resources/firmware/upgrade_device.ufw \
    --vid 35BB --pid A21F --footer dll22
sudo usbip detach -p 00
python3 docs/usbip/synthetic-usbip-lab.assets/lifecycle_host.py stop
```

### 5.2 Windows VM client workflow

The guest reaches a loopback-bound host exporter through the VirtualBox NAT gateway `10.0.2.2` ([[environment/windows-vm.md|Windows VM analysis environment]]). For bridged or host-only networks, start the exporter with `--listen <host-ip>:3241` and pass `--host <ip> --port <port>`. Copy [`windows_attach.py`](synthetic-usbip-lab.assets/windows_attach.py) and a `jieli-flasher.exe` build ([build instructions](../../hecate-g3wireless-controller/jieli-flasher/README.md)) into one working directory in the guest, which must already have the `usbip2_ude` driver; `lifecycle_host.py` stays on the host.

```sh
# Host: export the UBOOT personality with the headset identity fixture.
python3 docs/usbip/synthetic-usbip-lab.assets/lifecycle_host.py start \
    --name uboot-win --mode uboot --preset headset
```

```powershell
# Guest, elevated: preflight the inventory, attach, and keep the state file for detach.
python windows_attach.py preflight --mode uboot --host 10.0.2.2 --port 3241
python windows_attach.py attach --mode uboot --host 10.0.2.2 --port 3241 --state uboot-port.json
Get-PnpDevice -PresentOnly | Where-Object InstanceId -match 'VID_4C4A'   # USB Mass Storage Device, status OK
Get-CimInstance Win32_DiskDrive | Where-Object InterfaceType -eq 'USB'    # "BR28 UBOOT1.00", \\.\PHYSICALDRIVEn
Get-Volume | Where-Object { $_.FileSystem -eq 'FAT' }                     # assigned drive letter

jieli-flasher.exe flash --device '\\.\PhysicalDrive1' --ufw upgrade_device.ufw \
    --vid 35BB --pid A21F --footer dll22

python windows_attach.py detach --mode uboot --state uboot-port.json
```

```sh
# Host: stop writes the run artifacts.
python3 docs/usbip/synthetic-usbip-lab.assets/lifecycle_host.py stop
sha256sum temporary/synthetic-usbip-runs/uboot-win/synthetic-flash.bin
```

`attach` refuses to reuse an existing state file, so give every port a fresh path. Windows enumerates the attached mass-storage disk asynchronously, so wait until `Get-CimInstance Win32_DiskDrive` lists `BR28 UBOOT1.00` before opening `\\.\PhysicalDriveN`; opening it immediately fails with "the system cannot find the file specified" (os error 2). The `app` personality follows the same sequence with `--mode app` and no `--preset`; it exposes the `35BB:A21F` composite collections that answer normal-mode queries, and `windows_hid_probe.py` ([§6.3](#63-guest-side-verification)) sends one frame to a named collection. `HECATE.exe` (scanning `C:` to `Y:`) and `jieli-flasher.exe` (opening `\\.\PhysicalDriveN`) both run against the attached virtual disk.

### 5.3 Reference image digests and the `--footer dll22` marker

| Run configuration | Prepared size | Flash operations | Final 4 MiB `synthetic-flash.bin` SHA-256 |
|---|---:|---:|---|
| `upgrade_device.ufw` with `--footer dll22` (Linux & Windows) | 778,240 B | 767 | `9a75a65fa18494bb2a294aab6c3d7f2cca77ea8278eabd056756e1e378553f03` (matches official `HECATE.exe` run byte-for-byte) |
| `upgrade_device.ufw` without footer (default `Footer::None`) | 778,240 B | 767 | `2524b445e4c518fa96f42b537744825fc4c19b5ada05e8db251843e8068f1088` (differs only in the 7-byte `dll\0 22\0` marker at `0xBDFF0`) |
| `upgrade_dongle.ufw` with `--footer dll22` | 472,832 B | 483 | `9f4fcabdaac300f578282c48d789c1702b99522bf6029fabeb9aec17f59f31d5` (matches the programmed 472,832-byte span of the official dongle update) |

## 6. Composite App Personality and Windows HID Admission

The vendor application does not enumerate HID devices by VID and PID alone: it opens the direct headset collection by hardware path and matches the substring `mi_03&col02` ([[vendor/windows-hecate-manager.md|HECATE.exe]]). The `app` personality therefore has to reproduce the USB composite topology, not only the HID wire protocol ([[protocol/hecate-hid-protocol.md|HECATE HID protocol]]).

### 6.1 Four-interface configuration

| Interface | Descriptor | Endpoints | Purpose |
|---|---|---|---|
| `MI_00` | Audio 1.0 control (class `1`, subclass `1`) | none | Speaker terminal pair; the lab carries no isochronous audio |
| `MI_01`, `MI_02` | Audio 1.0 streaming (class `1`, subclass `2`) | none | Zero-bandwidth alternate setting `0` only |
| `MI_03` | HID (class `3`) | interrupt IN `0x82` | Vendor collections; output reports travel as `SET_REPORT` on `EP0`, as on the physical headset |

A single-interface configuration is not sufficient: Windows then binds `HIDClass` to the whole device, never loads `usbccgp.sys`, and never appends the `&MI_03` suffix, so the vendor path filter finds nothing. Four interfaces produce `USB\VID_35BB&PID_A21F&MI_03` and its `HID\VID_35BB&PID_A21F&MI_03&COLnn` children.

### 6.2 Collection order and descriptor validation

Windows numbers HID collection paths (`&COL01`, `&COL02`, ...) in report-descriptor declaration order, so `0xE0` reaches `&COL02` only when an earlier application collection exists:

| Collection | Report ID | Usage page : usage | Report |
|---|---|---|---|
| `COL01` | `01` | `0C:01` Consumer Control | 1-byte input |
| `COL02` | `E0` | `FF02:0002` headset channel | 63-byte input and output |
| `COL03` | `ED` | `FF02:0002` settings namespace | 63-byte input and output |

The physical headset's settings collection number is not recorded; the lab exposes it as `COL03`, and the vendor application opens only `COL02`.

Two descriptor rules fail `HIDClass` start with `CM_PROB_FAILED_START` (Code 10) and a message in `DEVPKEY_Device_DriverProblemDesc` until they are satisfied:

1. **Byte alignment:** a 1-bit consumer button is rejected with "The report is not byte aligned"; the consumer report carries an 8-bit field instead.
2. **No sparse usage ranges:** a `Usage Minimum`/`Usage Maximum` bitmap (`B0..B7`, eight 1-bit fields) is rejected as "An unknown item was found in the descriptor"; one `Usage` per report is accepted.

### 6.3 Guest-side verification

[`windows_hid_probe.py`](synthetic-usbip-lab.assets/windows_hid_probe.py) lists the present HID collections with their report sizes and sends one frame to the collection whose path contains a given substring:

```powershell
Get-PnpDevice -PresentOnly | Where-Object InstanceId -match 'VID_35BB' |
    Select-Object Status, Class, Problem, InstanceId
python windows_hid_probe.py --list
python windows_hid_probe.py --path 'mi_03&col02' --frame e035bb0100
python windows_hid_probe.py --path 'mi_03&col03' --frame ed35bb0100
```

The probe writes one output report and reads the interrupt IN reply, so a `combined_info` reply (`e035bb0a00...`) proves both the `SET_REPORT` and interrupt paths. Observed results on the Windows 11 guest with the vendor THX audio package installed:

| Device | Status |
|---|---|
| `USB\VID_35BB&PID_A21F\FAKE_ONLY_NOT_HARDWARE` | OK |
| `USB\VID_35BB&PID_A21F&MI_03` | OK |
| `HID\VID_35BB&PID_A21F&MI_03&COL01`..`COL03` | OK |
| `USB\VID_35BB&PID_A21F&MI_00` | Code 10 `CM_PROB_FAILED_START` (`0xC0000182`) |

`MI_00` binds the guest's `THX Spatial Audio` INF (`oem7.inf`), which expects the vendor audio topology that the lab does not carry; the failure stays inside the audio function. `HECATE.exe` accepts the HID channel and sends `combined_info`, `device_mac`, and `startup_exchange_generic_echo` through `MI_03&COL02`.
