---
type: article
title: "Instruction Emulation Analysis with Unicorn"
local: false
description: "Emulate isolated Windows routines to verify firmware transformations."
tags: ["binary-analysis", "unicorn", "emulation", "audio-dsp", "thx-apo"]
eager: off
---

## Overview

When reimplementing proprietary binary algorithms—such as container key derivation, per-block stream ciphers, dual-bank flash layout expansion, and crash-safe sector erase/write ordering—static disassembly alone is error-prone. A single misread shift count, endianness conversion, or loop boundary in a flash planner can corrupt a device's boot sector.

Offline instruction emulation with [Unicorn Engine](https://www.unicorn-engine.org/) executes the exact machine-code routines inside the shipped PE binary on any host OS without loading Windows drivers or attaching hardware. Combined with recorded API vectors and the [[usbip/synthetic-usbip-lab.md|Synthetic USB/IP testing lab]], it forms a three-layer verification oracle.

```text
 Three-Layer Reimplementation Oracle
   │
   ├─ Layer 1: Unicorn Instruction Emulation  ──► proves per-routine mathematical parity across edge cases
   ├─ Layer 2: Recorded API Byte Vectors      ──► proves wire-level CDB and AES/LFSR cipher parity
   └─ Layer 3: Synthetic USB/IP Device Lab    ──► proves end-to-end OS storage stack and 4 MiB NOR image parity
```

## 1. Mapping a PE32+ Image into Unicorn

To emulate routines inside an `x86-64` PE DLL (such as `jl_firmware_upgrade_x64.dll`) on Linux:

1. **Map PE sections at their preferred image base:** parse the PE header (`0x180000000` image base), allocate a contiguous region in `Uc(UC_ARCH_X86, UC_MODE_64)`, and copy each section's raw bytes (`raw_offset..raw_offset + raw_size`) to `image_base + virtual_address`.
2. **Allocate dedicated stack, heap, and scratch arenas:** map a 1 MiB stack region (initializing `RSP` near the top with 16-byte alignment plus an 8-byte return-address slot following the Windows x64 ABI), a bump-allocated heap arena, and a scratch region for input/output buffers.
3. **Plant a sentinel return address:** write a known stop address (`STOP_VA`) at `[RSP]` before starting `emu_start(func_va, STOP_VA)` so the emulator halts cleanly as soon as the target routine executes `ret`.

## 2. Stubbing CRT and OS Imports via IAT Hooks

Self-contained algorithmic routines inside a DLL rarely call complex Win32 GUI APIs, but they routinely call C runtime memory helpers (`malloc`, `calloc`, `free`, `memcpy`, `memset`, `memcmp`) through the Import Address Table:

1. Map a stub page for unresolved IAT thunks and write a single `ret` (`0xC3`) instruction at each thunk target.
2. Register a `UC_HOOK_CODE` callback on the stub page that inspects `RIP`:
   - **`malloc(rcx)` / `calloc(rcx, rdx)`:** advance the bump-heap pointer by `rcx` (zero-filling the span for `calloc`) and return the allocated VA in `RAX`.
   - **`free(rcx)`:** no-op.
   - **`memcpy(rcx, rdx, r8)` / `memset(rcx, edx, r8)`:** read/write the emulated memory range directly via `uc.mem_read` and `uc.mem_write`, setting `RAX = rcx`.

## 3. Emulating Pure Transformation Routines

With the PE sections mapped and CRT memory helpers stubbed, individual container and layout functions can be called directly using the Windows x64 calling convention (`RCX`, `RDX`, `R8`, `R9`, plus stack arguments at `[RSP + 0x28]`):

| Target routine | Emulated inputs | Verified output oracle |
|---|---|---|
| **Package key derivation (`derive_ufw_package_key`)** | 64-byte `tail.bin` buffers (valid, weak-sum clamped, and malformed CRC cases) | 16-bit package key in `EAX` ([[firmware/jieli-ufw-container-format.md\|Jieli UFW container format]]) |
| **Flash parameter table decoder (`decode_params_flash`)** | Encrypted `params_flash.bin` slice, file offset, and 16-bit package key | Decrypted 16-byte JEDEC parameter records |
| **Dual-application bank expansion (`expand_dual_app_bank`)** | Synthetic JLFS images with `app_dir_head` and `app_dir_head2` across boundary conditions (`a < n <= b` vs. `b < n`) | Expanded image buffer and length |
| **`EOFFSET` and dual-UBOOT prefix (`apply_eoffset_prefix`)** | Image buffer with `EOFFSET` in `{0, 0x1000, 0x10000}` and `dual_uboot` in `{0, 1}` | Prefixed physical flash layout ([[firmware/jieli-flash-programming-pipeline.md\|Jieli flash programming pipeline]]) |

## 4. Emulating the Stateful Flash Planner (`flash_engine`)

The flash programming engine (`0x180010C90`–`0x180011531`) decides the exact order of 4 KiB sector erases, 256-byte tail erases, staging writes, descending body writes, header commits, and CRC16 verification reads ([[protocol/uboot-protocol.md|Jieli UBOOT protocol]]). Rather than emulating the lower-level Windows SCSI `DeviceIoControl` call:

1. **Hook the internal vendor-command primitives** (`sector_erase_routine`, `tail_erase_routine`, `flash_write_routine`, `region_crc_routine`, and `device_reset_routine`).
2. **Record each primitive invocation** as a structured tuple `(op, address, length, crc16)` and update an in-memory NOR flash array inside the hook so subsequent `region_crc_routine` calls return the exact CRC16 the engine expects.
3. **Compare the recorded plan step-for-step** against the clean-room Rust planner (`hecate-g3wireless-controller/jieli-flasher/src/plan.rs`) across `EOFFSET = 0`, `0x1000`, `0x10000`, `BR21`/`BR22` staging metadata, and `--erase-extend` configurations.

## Appendix: Emulated Routine Addresses in `jl_firmware_upgrade_x64.dll`

All addresses refer to `jl_firmware_upgrade_x64.dll` version `2.2` (image base `0x180000000`, SHA-256 `fc5ad455aabc8d2a66647cfe1e3997766717e5aaa96f7601f167dced5715e0b1`):

| Reconstructed symbol | Virtual address | Role in emulation harness |
|---|---|---|
| `derive_ufw_package_key` | `0x180003F10` | Computes 16-bit package key from 64-byte `tail.bin` |
| `decode_params_flash` | `0x180013939` | Decrypts 32-byte blocks of `params_flash.bin` |
| `select_ufw_image_slot` | `0x180014133`, `0x18000CF76` | Populates and resolves the 2×3 `(alignment, EOFFSET)` slot matrix |
| `inject_jedec_otp_cfg` | `0x18000D134`–`0x18000D2C9` (`0x180014A80`) | Injects JEDEC-matched NOR parameters into `otp_cfg` |
| `expand_dual_app_bank` | `0x18000D2C9`–`0x18000D305` | Expands second application bank at `app_dir_head2` |
| `apply_eoffset_prefix` | `0x18000D306`–`0x18000D3C5` | Prepends `EOFFSET` padding and dual-UBOOT backup |
| `flash_engine` | `0x180010C90`–`0x180011531` | Emits ordered staging, erase, descending write, commit, and verify steps |
| Hooked UBOOT transfer primitives | `0x180011770` (4K erase), `0x180011540` (256B erase), `0x180010B10` (write), `0x180010960` (CRC16), `0x180012020` (reset) | Intercepted to record the exact flash plan and simulate NOR CRC readbacks |
