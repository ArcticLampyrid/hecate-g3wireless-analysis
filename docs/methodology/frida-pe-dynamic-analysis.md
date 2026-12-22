---
type: article
title: "Frida-Based Dynamic Analysis of PE Files"
local: false
description: "Trace Windows binaries with Frida and isolated fake-HID probes."
tags: ["binary-analysis", "windows", "pe", "frida", "usb-hid"]
eager: short
---

## Overview

Static analysis of a Windows PE binary ([[methodology/pe-static-analysis.md|PE static analysis]]) recovers individual frame builders, vtable slots, and embedded schemas, but three classes of questions are faster and safer to answer at runtime:

1. **Composite UI workflows:** proving which sequence of calls a GUI control emits when a single user action coordinates multiple subsystems (such as a local gRPC/IPC service and a USB HID report).
2. **Hardwareless protocol capture:** exercising destructive or state-changing features (factory reset, dongle pairing, firmware update) against a synthetic transport shim without risking physical hardware.
3. **Transient internal state:** inspecting pre-encryption buffers, sequence counters, or handshake verdicts that are transformed before reaching the wire.

This article presents a reusable dynamic analysis workflow for `x86-64` Windows PE applications using [Frida](https://frida.re/) (`pip install frida frida-tools`) inside an isolated Windows 11 guest lab ([[environment/windows-vm.md|Windows VM analysis environment]]). For physical bus verification and hardware-safe probing rules once candidate commands are recovered, see [[methodology/wire-capture-and-probing.md|Wire capture and probing]]. Companion scripts live in `docs/methodology/frida-pe-dynamic-analysis.assets/`:
- [`controller_fake_capture.py`](frida-pe-dynamic-analysis.assets/controller_fake_capture.py) — spawns a target PE application in a suspended state, applies a scene configuration (`--config`, CLI flags, or a built-in preset), verifies pre-resume isolation guards, drives optional internal setter sweeps or probes, and writes a JSONL transcript.
- [`controller_fake_hid.js`](frida-pe-dynamic-analysis.assets/controller_fake_hid.js) — configurable Frida agent that installs Win32/Winsock/DLL isolation guards, shims `hidapi.dll` with a synthetic device and rule-based responder, and exposes RPC helpers for internal method invocation, one-shot observation probes, and signature-based in-memory gates.

```text
 Spawn Target PE Process (suspended)
   │
   ├─ 1. Install Isolation Guards   ──► block KernelBase device paths, IOCTLs, sockets, registry, upgrade DLLs
   ├─ 2. Configure Transport & Probes ─► populate synthetic hid_device_info, reply rules, gates, and breakpoints
   ├─ 3. Verify Pre-Resume Audit    ──► require all guard flags active before calling device.resume(pid)
   └─ 4. Capture & Drive Session    ──► log passive UI frames or invoke internal builders to JSONL transcript
```

## 1. Process-Local Fake-HID Shim

Peripheral managers typically access USB HID devices through a user-space transport DLL such as `hidapi.dll`. Replacing that boundary inside a suspended process lets the application believe a target device is attached while keeping all traffic process-local.

### Step 1: Hook module loads dynamically and fence external side effects

GUI applications often delay-load transport or firmware-upgrade libraries after `main()`. Registering `Process.attachModuleObserver({ onAdded })` inside [`controller_fake_hid.js`](frida-pe-dynamic-analysis.assets/controller_fake_hid.js) intercepts each module as the loader maps it and installs five isolation layers before the main thread is resumed:

| Guarded boundary | Hooked exports | Isolation behavior |
|---|---|---|
| **Kernel device namespaces** | `KernelBase.dll!CreateFileA`, `CreateFileW` | Rejects `\\?\` and `\\.\` device opens (`INVALID_HANDLE_VALUE`) while forwarding normal `\\?\X:\` filesystem paths so the app can still load its own assets and Qt plugins |
| **Raw device / storage control** | `KernelBase.dll!DeviceIoControl`, `CreateProcessW` | Blocks SCSI pass-through IOCTLs and helper-process spawning |
| **Outbound network & IPC** | `WS2_32.dll!WSASocketA/W`, `socket`, `connect`, `WSAConnect` | Prevents telemetry, cloud auto-updaters, or local daemon sockets from firing during capture |
| **Persistent registry state** | `Advapi32.dll!RegSetValueExW` | Blocks registry mutations with `ERROR_ACCESS_DENIED` (`5`) |
| **Vendor upgrade entry points** | Configurable `guards.blockedDllExports` map | Stubs destructive flashing exports (such as `JL_upgradeDevice`) to return `-1` immediately |

[`controller_fake_capture.py`](frida-pe-dynamic-analysis.assets/controller_fake_capture.py) queries `rpc.exports.state()` while the process is still suspended and aborts without calling `device.resume(pid)` if any required guard flag (`hid`, `fileGuard`, `ioctlGuard`, `network`) is missing.

### Step 2: Satisfy `hid_enumerate` admission predicates

Desktop managers rarely open a device by VID and PID alone; they iterate the `struct hid_device_info` linked list returned by `hid_enumerate` and filter on multiple fields. On 64-bit Windows, `buildHidDeviceInfo()` populates an 80-byte structure with the exact fields inspected by the application:

| Offset | Field | Type | Common application admission check |
|---:|---|---|---|
| `+0x00` | `path` | `char *` | Substring check for interface and collection numbers (for example `mi_03&col02`) |
| `+0x08` | `vendor_id` | `uint16_t` | Exact match against target USB Vendor ID |
| `+0x0A` | `product_id` | `uint16_t` | Exact match against dongle or headset USB Product ID |
| `+0x10` | `serial_number` | `wchar_t *` | Non-null wide string pointer |
| `+0x18` | `release_number` | `uint16_t` | `bcdDevice` release code (for example `0x0100`) |
| `+0x20` | `manufacturer_string` | `wchar_t *` | Returned by both the struct and `hid_get_manufacturer_string` |
| `+0x28` | `product_string` | `wchar_t *` | Case-folded brand/model substring check (for example requiring `"hecate"`) |
| `+0x30` | `usage_page` | `uint16_t` | Vendor-specific HID usage page (such as `0xFF02`) |
| `+0x32` | `usage` | `uint16_t` | Vendor collection usage ID (such as `0x0002`) |
| `+0x34` | `interface_number` | `int32_t` | USB composite interface index |
| `+0x38` | `next` | `hid_device_info *` | `NULL` (`0`) to terminate the single-device list |
| `+0x40` | `bus_type` | `int32_t` | `1` (`HID_API_BUS_USB`) |

### Step 3: Drive the session via passive UI capture or internal builder sweeps

Once `hid_open_path` accepts the synthetic path, incoming `hid_write` reports are logged as `controller_write` events and matched against `hid.framing` (`header`, `lengthOffset`, `commandOffset`, per-command `replies`, and `defaultAckPayload`) to queue synthetic input reports for `hid_read_timeout`:

- **Passive UI mode (`--passive`):** useful when exploring an unfamiliar binary for the first time. The shim answers startup status queries while the analyst clicks UI controls or observes periodic polling for `--wait` seconds:

  ```powershell
  # Adapting to a new hidapi-based application with CLI overrides:
  python docs/methodology/frida-pe-dynamic-analysis.assets/controller_fake_capture.py `
      --app C:/lab/VendorManager.exe `
      --output C:/lab/passive-capture.jsonl `
      --vid 0x35bb --pid 0xa21f --product "HECATE G3 FAKE ONLY" `
      --passive --wait 30
  ```

- **Automated internal builder sweep (`--config` or `--preset`):** after static analysis identifies the recurring query routine and the property setter RVA, the agent attaches a hook on the query routine to capture the live `this` connector pointer (`rcx`) and invokes the setter across a parameter matrix via `NativeFunction` (supporting either raw integer arguments or `Qt6Core.dll!QVariant` wrappers):

  ```powershell
  # Running the built-in HECATE G3 Wireless reference preset:
  python docs/methodology/frida-pe-dynamic-analysis.assets/controller_fake_capture.py `
      --app C:/Users/alampy/hecate-controller-lab/HECATE.exe `
      --output C:/Users/alampy/hecate-controller-lab/fake-hid-capture.jsonl
  ```

For a new target binary with its own framing or setter RVAs, pass a JSON scene file via `--config scene.json` overriding `agent_config.hid`, `agent_config.guards`, `agent_config.driver`, and `sweep`.

## 2. One-Shot Observation Breakpoints

When an internal value is encrypted or digested before reaching the transport API—such as a 16-byte SCSI CDB sequence counter or an internal product-check verdict inside a firmware upgrade DLL—use a bounded observation probe:

1. **Anchor at a known RVA:** locate the target function or instruction offset statically ([[methodology/pe-static-analysis.md|PE static analysis]]) and compute `Process.getModuleByName(module).base.add(rva)` at runtime.
2. **Snapshot Windows x64 ABI state without mutation:** in `onEnter`, record the register arguments (`rcx`, `rdx`, `r8`, `r9`) on `this`; in `onLeave`, emit a structured `probe_hit` event including the return value (`retval`) and any output struct fields. **Never mutate register values, return codes, or conditional flags** when collecting ground-truth behavior.
3. **Auto-detach after `maxHits`:** call `listener.detach()` as soon as the required number of observations is reached so hooks inside polling or packet-encoding loops do not stall the process.

`controller_fake_capture.py` exposes this pattern via repeatable `--probe <module>!<rva>[:max_hits]` arguments:

```powershell
python docs/methodology/frida-pe-dynamic-analysis.assets/controller_fake_capture.py `
    --app C:/Users/alampy/hecate-controller-lab/HECATE.exe `
    --output C:/Users/alampy/hecate-controller-lab/probe-capture.jsonl `
    --passive --wait 15 `
    --probe jl_firmware_upgrade_x64.dll!0x8f21:1 `
    --probe jl_firmware_upgrade_x64.dll!0xceb4:1
```

## 3. Signature-Based In-Memory Gates

Vendor applications frequently block valid test scenarios in the UI—for example disabling the "Update" button when the connected device already runs the bundled firmware version. To exercise those code paths without modifying binaries on disk:

1. **Scan `.text` by full instruction signature (`Memory.scanSync`), not raw file offset:** match the comparison instruction and surrounding context bytes (supporting `??` wildcards for displacement bytes) so the script refuses to patch if a different binary build is loaded.
2. **Enforce match uniqueness and expected opcode verification:** require `matches.length === 1` (unless explicit multi-site patching is requested) and verify that `match.address.add(patchOffset).readU8()` equals `expectedByte`.
3. **Relax only the equality branch in process memory:** use `Memory.patchCode` to rewrite a single conditional jump byte—for example changing `jge rel8` (`0x7D`) to `jg rel8` (`0x7F`) after `cmp [rax+0x80], ecx` (`39 88 80 00 00 00`) so equal firmware versions reach the built-in overwrite confirmation dialog while downgrade rejection (`<`) and device-presence checks remain intact:

```powershell
python docs/methodology/frida-pe-dynamic-analysis.assets/controller_fake_capture.py `
    --app C:/Users/alampy/hecate-controller-lab/HECATE.exe `
    --output C:/Users/alampy/hecate-controller-lab/gate-capture.jsonl `
    --passive `
    --gate "HECATE.exe!39 88 80 00 00 00 7d 3a@6:0x7d->0x7f"
```

## Appendix: Case Study — HECATE G3 Wireless Instrumentation Profile

The built-in `hecate-g3` preset in [`controller_fake_capture.py`](frida-pe-dynamic-analysis.assets/controller_fake_capture.py) and `DEFAULT_CONFIG` in [`controller_fake_hid.js`](frida-pe-dynamic-analysis.assets/controller_fake_hid.js) target the official Windows package (**HECATE** `1.1.43`, see [[methodology/pe-static-analysis.md|PE static analysis]] and [[firmware/jieli-flash-programming-pipeline.md|Jieli flash programming pipeline]]):

| Binary artifact | Version | Image base | SHA-256 |
|---|---|---:|---|
| `HECATE.exe` | `1.1.43` (PE `1.0.0.0`) | `0x140000000` | `f6f3189e1a99ad3fe5e8334b2ba8943679b3b4ea7e224822b73bd43a66c7f92d` |
| `JLSDK/jl_firmware_upgrade_x64.dll` | `2.2` | `0x180000000` | `fc5ad455aabc8d2a66647cfe1e3997766717e5aaa96f7601f167dced5715e0b1` |

### Target instrumentation points

| Binary | Target point | Virtual address / RVA | Role |
|---|---|---|---|
| `HECATE.exe` (`1.1.43`) | HID product-string filter | `0x1402F1DC0` (RVA `0x2F1DC0`) | Requires case-folded product string to contain `"hecate"` (`DEFAULT_CONFIG` sets `"HECATE G3 FAKE ONLY"` on `0x35BB:0xA21F`, interface `3`, usage `0xFF02:0x0002`) |
| `HECATE.exe` (`1.1.43`) | `Connecter_G5Max` query context hook | `0x1400A6870` (RVA `0xA6870`) | Captures live `this` connector pointer (`rcx`) and device index (`edx`) once fake HID connects |
| `HECATE.exe` (`1.1.43`) | `Connecter_G5Max` property setter | `0x1400A6DC0` (RVA `0xA6DC0`) | Invoked with `Qt6Core.dll!QVariant(int)` for property IDs `6, 7, 8, 10, 11, 12, 13, 14, 28` ([[protocol/hecate-hid-protocol.md\|HECATE HID protocol]]) |
| `HECATE.exe` (`1.1.43`) | Same-version upgrade gates | RVAs `0x1BFC4C` (branch `0x1BFC52`) and `0x1BC822` (branch `0x1BC828`); force-overwrite dialog `0x1BCEC2` | `cmp [rax+0x80], ecx; jge rel8` relaxed in memory to test same-version reflash |
| `jl_firmware_upgrade_x64.dll` (`2.2`) | CDB sequence counter increment | `0x180008F21` (RVA `0x8F21`) | Observed via one-shot probe: counter increments to `1` before encoding the first CDB |
| `jl_firmware_upgrade_x64.dll` (`2.2`) | Product-check verification | `0x18000CEB4` (RVA `0xCEB4`) | Inspects decoded product-check status and candidate header CRCs |
