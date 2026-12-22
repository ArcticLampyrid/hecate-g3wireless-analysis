---
type: article
title: "Static Analysis of PE Files"
local: false
description: "Analyze PE binaries, interfaces, resources, and embedded schemas."
tags: ["binary-analysis", "windows", "pe", "static-analysis", "protobuf"]
eager: short
---

## Overview

Proprietary Windows peripheral managers and firmware upgrade libraries typically ship as stripped `x86-64` MSVC PE32+ binaries that statically link large third-party frameworks (such as Qt, `grpc_core`, OpenSSL, and protobuf) into the same executable image as the hardware control logic. Because framework internals share the `.rdata` string table with device connector code, unguided keyword searches frequently misattribute TLS framing, IPC serialization, or UI state machines to the hardware wire protocol.

This article presents a reusable, file-only static analysis workflow for `x86-64` PE binaries using mature open-source tools and one standalone schema-carving utility:
- **[radare2](https://rada.re/)** (`rabin2`, `r2`, `pacman -S radare2`) and **[radare2-mcp](https://github.com/radareorg/radare2-mcp)** (`mcp__radare2`) — PE section/directory inspection, Import/Export table indexing, `.pdata` function disassembly and decompilation, MSVC 64-bit RTTI class/vtable recovery, and PE resource extraction.
- **[`extract_protobuf_schemas.py`](pe-static-analysis.assets/extract_protobuf_schemas.py)** and **`protoc`** (`pacman -S protobuf`) — dependency-free carving and reconstruction of all serialized `google.protobuf.FileDescriptorProto` schemas embedded in `.rdata` into `.proto` IDL files, JSON schemas, and `FileDescriptorSet` bundles (`descriptor_set.pb`).

```text
 Stripped x86-64 PE32+ Binary (.exe / .dll)
   │
   ├─ 1. Section, IAT & Export Pass (rabin2 / r2mcp)      ──► map sections & anchor at OS transport calls
   ├─ 2. Xref & .pdata Disassembly Pass (r2 / r2mcp)      ──► resolve RIP-relative operands & function bounds
   ├─ 3. MSVC RTTI & Vtable Pass (r2 avr / acll / acg)    ──► recover C++ class hierarchies & vtable slots
   ├─ 4. Embedded Protobuf Pass (extract_protobuf_schemas) ──► carve FileDescriptorProto blobs to .proto IDL
   └─ 5. PE Resource & Cipher Pass (r2 iu / ixu)          ──► extract raw resources & decode custom wrappers
```

## 1. Map Sections, Transport Imports, and Export Tables

Before inspecting internal classes, map the PE section layout and identify the exact boundary where the binary crosses into the operating system or a companion DLL:

1. **Inspect section mappings and binary metadata (`rabin2 -I -S` / `mcp__radare2__list_sections`):** verify the preferred image base (`0x140000000` for executables, `0x180000000` for DLLs), virtual-to-physical section mappings (`.text`, `.rdata`, `.data`, `.pdata`, `.rsrc`), and entry point:

   ```sh
   rabin2 -I -S <binary.exe>
   ```

2. **Walk the PE Import Directory (`rabin2 -i` / `mcp__radare2__list_imports`):** index every imported thunk address (`vaddr`) to its `dll!symbol` name:

   ```sh
   rabin2 -i <binary.exe> | grep -E 'hid_|DeviceIoControl|send'
   ```

   - Hardware control paths must eventually reach a transport primitive such as `hidapi.dll!hid_write`, `hidapi.dll!hid_read_timeout`, `KERNEL32.dll!DeviceIoControl`, or `WS2_32.dll!send`.
   - Any routine or class (for example gRPC's `FrameProtector`) that never reaches a hardware transport thunk in its call graph belongs to host-side middleware rather than the device wire protocol.
3. **Walk the PE Export Directory (`rabin2 -E` / `mcp__radare2__list_exports`):** for companion upgrade or protocol DLLs, list exported ordinals, virtual addresses, and symbol names directly from the PE header without loading the DLL into a Windows process:

   ```sh
   rabin2 -E <library.dll>
   ```

## 2. Bound Functions via `.pdata` and Annotate RIP-Relative Operands

Every non-leaf function in an `x86-64` PE32+ binary has an unwind entry in the `.pdata` section, and 64-bit MSVC code addresses globals, strings, vtables, and IAT thunks via 32-bit RIP-relative displacements (`target_va = next_instruction_va + disp32`).

1. **Locate string anchors and resolve cross-references (`rabin2 -z`, `r2 axt` / `mcp__radare2__xrefs_to`):** scan data sections for ASCII or UTF-16LE string literals (`rabin2 -z` for data sections, `-zz` for the full binary), then resolve instruction cross-references with `r2` (passing `-e bin.relocs.apply=true` so IAT relocations resolve cleanly):

   ```sh
   rabin2 -z <binary.exe> | grep -i hecate
   r2 -q -e bin.relocs.apply=true -c 'aa; aar; axt @ <target_va>' <binary.exe>
   ```

2. **Disassemble functions and contiguous spans (`pdf` / `pD` / `mcp__radare2__disassemble_function`):** use `af; pdf` to disassemble a function with resolved RIP-relative strings, stack variables, and `sym.imp.*` IAT annotations. Because MSVC can split cold error paths into separate `.pdata` unwind entries or omit leaf routines that make no stack allocation, use `pD <byte_len> @ <start_va>` (or `mcp__radare2__disassemble`) when a routine branches outside its initial unwind interval:

   ```sh
   # Disassemble a function with resolved imports, strings, and control-flow edges
   r2 -q -e bin.relocs.apply=true -c 's <func_va>; af; pdf' <binary.exe>

   # Disassemble an explicit contiguous byte span [start_va, end_va)
   r2 -q -e bin.relocs.apply=true -c 'pD <end_va - start_va> @ <start_va>' <binary.exe>
   ```

| Target category | How it appears in disassembly | What it reveals |
|---|---|---|
| **`.rdata` string literals** | `lea rdx, [str.<name>]` pointing to ASCII or UTF-16LE text | Log prefixes, USB device paths, JSON keys, and property identifiers |
| **Virtual method tables (vtables)** | `lea rax, [vtable_va]` stored into `[rcx]` during object construction | Maps each vtable slot offset to a concrete per-model connector or transport method ([[vendor/windows-hecate-manager.md\|Windows HECATE manager]]) |
| **IAT thunks and `FF 25` stubs** | `call qword [sym.imp.<dll>_<func>]` or direct call to a 6-byte `jmp [rip + disp32]` stub | Identifies the exact OS or DLL call (`hid_write`, `DeviceIoControl`) |
| **Jump-table bases** | `mov eax, dword [r8 + rcx*4 + disp32]` followed by `add rax, r8; jmp rax` | Enumerates all valid switch cases (such as property IDs or command selectors) |

## 3. Recover C++ Class Hierarchies and Vtables via MSVC RTTI

Even when symbol tables are stripped, MSVC binaries compiled with C++ Run-Time Type Information (RTTI) place a pointer to an `_RTTICompleteObjectLocator` structure immediately before every virtual method table at `[vtable_va - 8]`. Its `typeDescriptorAddr` points to the mangled C++ class name (`".?AV<ClassName>@@"`), and its `classDescriptorAddr` lists the complete base-class inheritance hierarchy.

`radare2` parses MSVC 64-bit RTTI structures natively:

```sh
# Inspect the RTTI Complete Object Locator, base-class chain, and method pointers at a known vtable VA
r2 -q -e bin.relocs.apply=true -c 'avr @ <vtable_va>; pxq 0x60 @ <vtable_va>' <binary.exe>

# Recover all C++ classes, virtual method tables, and the ASCII inheritance graph across a module
r2 -q -e bin.relocs.apply=true -c 'aaa; acll; acg' <library.dll>
```

- On `HECATE.exe`, `avr @ 0x141869690` recovers `.?AVConnecter_G5Max@@ : .?AVDeviceConnecter@@ : .?AVQObject@@` and its 42 virtual method slots.
- On `jl_firmware_upgrade_x64.dll`, `aaa; acll; acg` recovers `jl_usb_scsi_common : jl_usb_scsi_windows, jl_error` at `0x18003E010` and maps its 8 SCSI transport slots (`virtual_0`..`virtual_56`).

## 4. Recover Embedded Protobuf Schemas from `.rdata`

Compiled C++, Go, and Rust protobuf/gRPC applications embed serialized `google.protobuf.FileDescriptorProto` wire blobs inside `.rdata` to support descriptor registration and reflection. Because `FileDescriptorProto` itself uses a fixed protobuf wire schema (`google/protobuf/descriptor.proto`), every embedded `.proto` contract can be recovered directly from the binary without external dependencies:

1. **Scan for descriptor headers:** locate every length-delimited field 1 header (`0x0A <varint_len> "<path>.proto"`) where the declared length matches a printable `.proto` path.
2. **Walk wire fields in monotonic tag order:** step through top-level `FileDescriptorProto` wire tags (`1: name`, `2: package`, `3: dependency`, `4: message_type`, `5: enum_type`, `6: service`, `7: extension`, `8: options`, `9: source_code_info`, `10..11: public/weak_dependency`, `12: syntax`, `14: edition`), validating identifier syntax on nested messages, fields, enums, and RPC methods until padding (`0x00`) or the next `.proto` header is reached.
3. **Separate application contracts from middleware schemas:** a single statically linked gRPC binary often embeds dozens of infrastructure descriptors (`google/protobuf/*`, `grpc/*`, `envoy/*`, `xds/*`) alongside the target application schema. Listing all descriptors first immediately isolates the domain-specific contract:

   ```sh
   # List all embedded .proto descriptors with file offsets, VAs, and message/RPC counts
   python3 docs/methodology/pe-static-analysis.assets/extract_protobuf_schemas.py --binary <binary.exe> --list

   # Export all embedded descriptors (protos/*.proto, protos/*.json, protos/*.desc, and descriptor_set.pb)
   python3 docs/methodology/pe-static-analysis.assets/extract_protobuf_schemas.py --binary <binary.exe> --out <output-dir>

   # Filter to a specific package/filename or decode the combined FileDescriptorSet with protoc
   python3 docs/methodology/pe-static-analysis.assets/extract_protobuf_schemas.py --binary <binary.exe> --filter '*thx*' --out <output-dir>
   protoc --decode=google.protobuf.FileDescriptorSet google/protobuf/descriptor.proto < <output-dir>/descriptor_set.pb
   ```

In `HECATE.exe`, `--list` discovers 101 embedded descriptors in `.rdata` (100 `grpc_core`, Envoy xDS, and `google.protobuf` schemas plus `thx_audio_properties.proto`); how the 35 messages and 17 RPC methods in `thx_audio_properties.proto` govern the host audio pipeline is documented in [[vendor/thx-spatial-apo-and-pipewire.md|THX Spatial APO and PipeWire]].

## 5. Extract PE Resources and Decode Obfuscated Payloads

Vendor firmware-upgrade DLLs frequently obscure internal strings (such as bootloader identifiers, resource names, and device paths) and embed per-family RAM loaders or firmware images inside custom PE resource types:

1. **Inventory and extract raw PE resources (`r2 iu` / `ixu`):** walk `IMAGE_DIRECTORY_ENTRY_RESOURCE` and dump all embedded resource payloads directly with `radare2`:

   ```sh
   # List all PE resources with RVAs, file offsets, sizes, and language IDs
   r2 -q -c 'iu' <library.dll>

   # Extract all raw resource blobs into <output-dir>
   mkdir -p <output-dir> && r2 -q -c 'ixu <output-dir>' <library.dll>
   ```

2. **Trace the internal string and resource wrapper decoders:** locate callers of `FindResourceA` / `LoadResource` (`r2 -q -e bin.relocs.apply=true -c 'aa; aar; axt @ sym.imp.KERNEL32.dll_FindResourceA' <library.dll>`) and the string-table decoder (`s <decoder_va>; af; pdf`) to recover the stream cipher, block size, and inner container checksum rules.

For `jl_firmware_upgrade_x64.dll`, `r2 -q -c 'ixu ...'` extracts the 17 family `LOADER` resources (`103..125`, language `2052`); how to apply the 32-byte block `ENC-XOR` wrapper (`seed = (((0x7117 + offset) >> 2) ^ 0x7117) & 0xFFFF`) and verify the inner `CRC-CCITT` container headers is detailed in [[methodology/jieli-mcu-analysis.md|Jieli MCU program analysis]] and [[firmware/jieli-ufw-container-format.md|Jieli UFW container format]].

## Appendix: Target PE Binaries and Key Addresses

Official Windows software package (**HECATE** `1.1.43`), downloadable from <https://www.edifier.com/cn/zh/support>:

| Binary artifact | Version | Image base | Size | SHA-256 |
|---|---|---:|---:|---|
| `HECATE.exe` | `1.1.43` (PE `1.0.0.0`) | `0x140000000` | 28,632,576 B | `f6f3189e1a99ad3fe5e8334b2ba8943679b3b4ea7e224822b73bd43a66c7f92d` |
| `JLSDK/jl_firmware_upgrade_x64.dll` | `2.2` | `0x180000000` | 734,240 B | `fc5ad455aabc8d2a66647cfe1e3997766717e5aaa96f7601f167dced5715e0b1` |

### Key recovered PE structures

| Binary | Symbol or structure | Virtual address / offset | Role |
|---|---|---|---|
| `HECATE.exe` | HID product-string filter | `0x1402F1DC0` (`0x1402F1DC0..0x1402F1F5D`) | Requires case-folded USB product string to contain `"hecate"` (`0x140BFC160`) |
| `HECATE.exe` | `Connecter_G5Max` vtable (`.?AVConnecter_G5Max@@`) | `0x141869690` (42 slots; RTTI COL at `0x1418C3AE0`) | Per-model USB HID connector dispatch table |
| `HECATE.exe` | 101 embedded `FileDescriptorProto` schemas (`thx_audio_properties.proto` primary) | `.rdata` `0xABCCA0..0xBF8D91` (`thx_audio_properties.proto` at file offset `0xBF7900`, VA `0x140BF8D00`, 5,265 B) | 100 gRPC/Envoy/protobuf schemas + 1 THX contract (35 messages, 17 RPCs) |
| `jl_firmware_upgrade_x64.dll` | String-table decoder | `0x180003AF0` (table at `0x180003C80`) | 32-byte block `ENC-XOR` hex string deobfuscator |
| `jl_firmware_upgrade_x64.dll` | Resource loader & wrapper parser | `0x180007120`, `0x180006180` | Extracts PE `LOADER` resources (IDs `103..125`, language `2052`) |
| `jl_firmware_upgrade_x64.dll` | Embedded 17-family loader table | `.rdata` `0x1800253A0..0x18008819F` (decoder `0x180015920`) | Chip-key block-ciphered family loaders |
| `jl_firmware_upgrade_x64.dll` | SCSI transport vtable (`.?AVjl_usb_scsi_common@@`) | `0x18003E010` (8 slots; RTTI COL at `0x18003FF98`) | Wraps `IOCTL_SCSI_PASS_THROUGH_DIRECT` (`0x0004D014`) |
