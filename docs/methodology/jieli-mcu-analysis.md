---
type: article
title: "Jieli MCU Program Analysis"
local: false
description: "Unpack and analyze Jieli MCU firmware and runtime memory layouts."
tags: ["binary-analysis", "jieli", "q32s", "br28", "sh55", "firmware"]
eager: off
---

## Overview

Jieli audio SoCs (such as the `AC701N` / `BR28` family used in both the headset and the 2.4 GHz dongle) run on a proprietary 32-bit DSP/MCU architecture (`pi32v2` with the `q32s` instruction set). Raw firmware slices extracted from a `.ufw` container or a host upgrade DLL carry no ELF headers or symbol tables, and generic disassemblers do not support the variable-length `q32s` instruction encoding or its parallel execution bundles.

This article documents how to acquire the vendor LLVM toolchain, unpack `.ufw` and bootloader containers, reconstruct the runtime virtual-address load map, and disassemble `q32s` application and bootloader images with resolved cross-segment call targets.

```text
 Jieli Firmware & Loader Artifacts
   │
   ├─ 1. Unpack .ufw / JLFS (jl-misctools) ──► app.bin, stream.bin, uboot.boot, inner isd_config.ini
   ├─ 2. Decompress / Deobfuscate Loaders   ──► LZ4 + mask-ROM dictionary (uboot.boot) & PE LOADER payload
   ├─ 3. Reconstruct Runtime Load Map       ──► Flash (0x06000100), Fast SRAM (0x0014ACA0), Loader (0x00120000)
   ├─ 4. Wrap (.incbin) & Link (ld.lld)     ──► ELF object mapped at exact runtime virtual addresses
   └─ 5. Disassemble (llvm-objdump -mcpu=q32s) & Parse DSP Tables (stream.bin)
```

## 1. Toolchain and Upstream Reference Acquisition

Fetch the official Jieli Linux LLVM toolchain and community container utilities into a temporary scratch workspace:

| Tool / Repository | Upstream location | Role |
|---|---|---|
| Jieli `pi32v2` / `q32s` LLVM toolchain (`jieli-linux-toolchains-20260730.1`) | <https://doc.zh-jieli.com/Tools/zh-cn/other_info/index.html> | Provides `pi32v2/bin/clang`, `ld.lld`, and `llvm-objdump` supporting `-mcpu=q32s` |
| `fw-Bootloader` | <https://github.com/Jieli-Tech/fw-Bootloader> (commit `ff3b9299d1b94d834b995fd858b3f75e2faa9840`) | Official family-to-bootloader mapping and UBOOT upgrade protocol documentation |
| `jl-misctools` | <https://github.com/kagaimiq/jl-misctools> | `firmware/fwunpack_newfw.py` for unpacking new-format `.ufw` and JLFS images |
| `jl-uboot-tool` | <https://github.com/kagaimiq/jl-uboot-tool> (commit `adb3f18889e88ac512ce0a3c4d8cc3d3cb30696a`) | Reference `jluboottool.py` UBOOT SCSI client |

## 2. Unpack `.ufw` Containers and Bootloader Payloads

1. **Unpack the JLFS filesystem tree:** run `fwunpack_newfw.py` against the `.ufw` package to decrypt the outer container and extract the nested JLFS files ([[firmware/jieli-ufw-container-format.md|Jieli UFW container format]]):

   ```sh
   python3 jl-misctools/firmware/fwunpack_newfw.py \
       hecate-g3wireless-controller/resources/firmware/upgrade_device.ufw \
       /tmp/upgrade_device.ufw_unpack
   python3 jl-misctools/firmware/fwunpack_newfw.py \
       hecate-g3wireless-controller/resources/firmware/upgrade_dongle.ufw \
       /tmp/upgrade_dongle.ufw_unpack
   ```

2. **Decompress the stage-1 bootloader (`uboot.boot`):** `uboot.boot` is wrapped in a `BANKCB` header with an LZ4-compressed payload that references a 16 KiB preset dictionary in mask ROM (`0x00108200..0x0010C200`). Supplying the mask-ROM dictionary during LZ4 decompression yields the resident stage-1 SRAM image.
3. **Extract the stage-2 RAM loader (`br28.bin`):** extract the raw PE `LOADER` resources from `jl_firmware_upgrade_x64.dll` with `radare2` (`r2 -q -c 'ixu /tmp/jl_rsrc' jl_firmware_upgrade_x64.dll`, see [[methodology/pe-static-analysis.md|PE static analysis]]), then apply the 32-byte block `ENC-XOR` wrapper (`seed = (((0x7117 + offset) >> 2) ^ 0x7117) & 0xFFFF`) and unpack entry `1` (`uboot`, verified by `binascii.crc_hqx`, see [[firmware/jieli-ufw-container-format.md|Jieli UFW container format]]):

   ```sh
   mkdir -p /tmp/jl_rsrc && r2 -q -c 'ixu /tmp/jl_rsrc' jl_firmware_upgrade_x64.dll
   python3 -c '
   import binascii, pathlib, struct
   def enc(b, k=0xffff):
       out = bytearray(b)
       for i in range(len(out)):
           out[i] ^= k & 0xff
           k = ((k << 1) ^ (0x1021 if k & 0x8000 else 0)) & 0xffff
       return bytes(out)
   raw = next(pathlib.Path("/tmp/jl_rsrc").glob("*_113_*.bin")).read_bytes()
   blob = b"".join(enc(raw[i:i+32], (((0x7117 + i) >> 2) ^ 0x7117) & 0xffff) for i in range(0, len(raw), 32))
   _, _, crc, off, size = struct.unpack_from("<BBHII", enc(blob[64:96]))
   assert binascii.crc_hqx(blob[off:off+size], 0) == crc
   pathlib.Path("/tmp/br28.bin").write_bytes(blob[off:off+size])
   '
   ```

## 3. Reconstruct the Runtime Virtual-Address Load Map

Disassembling a raw `q32s` binary at file offset `0x00000000` leaves every absolute call, literal pool load, and cross-segment jump pointing to unmapped addresses. Establish the runtime virtual address of each executable slice first:

| Executable slice | Runtime virtual address | How the base address is established |
|---|---|---|
| **Memory-mapped flash application (`app.bin`)** | `0x06000100` (image base `0x06000000`) | Entry point and absolute call targets inside `app.bin` (`file_offset = va - 0x06000100`) |
| **Startup-copied fast SRAM code (headset)** | `0x0014ACA0..0x0014EE58` (copied from flash `0x06098640..0x0609C7F8`) | Startup `memcpy` loop in `app.bin`; resolves flash-to-SRAM calls into timing-critical helpers (`nvram_set_boot_state` wrapper and SPI flash capacity check) |
| **Resident stage-1 bootloader (`uboot.boot`)** | `0x00100000..0x00103FFF` | `BANKCB` load target at the bottom of SRAM ([[firmware/jieli-bootloader-and-sram-loader.md\|Jieli bootloader and SRAM loader]]) |
| **Uploaded family RAM loader (`br28.bin`)** | `0x00120000` (on `BR28`) | Host uploader's plain RAM-stage write/execute address ([[protocol/uboot-protocol.md\|Jieli UBOOT protocol]]) |

### Wrapping and linking raw slices into mapped ELF objects

Wrap each raw binary slice in a two-line assembly stub (`.incbin`), assemble with `clang -target pi32v2 -mcpu=q32s`, link at the runtime base with `ld.lld -Ttext=<base>`, and disassemble with `llvm-objdump`:

```sh
ulimit -n 8192

# Disassemble main flash application at 0x06000100
printf '.section .text,"ax"\n.incbin "/tmp/upgrade_device.ufw_unpack/files/app.bin"\n' > /tmp/headset.S
pi32v2/bin/clang -target pi32v2 -mcpu=q32s -c /tmp/headset.S -o /tmp/headset.o
pi32v2/bin/ld.lld -Ttext=0x06000100 /tmp/headset.o -o /tmp/headset.elf
pi32v2/bin/llvm-objdump -mcpu=q32s -d /tmp/headset.elf > /tmp/headset-va.asm

# Disassemble startup-copied SRAM slice (flash 0x06098640..0x0609C7F8 -> SRAM 0x0014ACA0)
dd if=/tmp/upgrade_device.ufw_unpack/files/app.bin of=/tmp/headset-ram.bin bs=1 skip=$((0x98540)) count=$((0x41B8))
printf '.section .text,"ax"\n.incbin "/tmp/headset-ram.bin"\n' > /tmp/headset-ram.S
pi32v2/bin/clang -target pi32v2 -mcpu=q32s -c /tmp/headset-ram.S -o /tmp/headset-ram.o
pi32v2/bin/ld.lld -Ttext=0x0014ACA0 /tmp/headset-ram.o -o /tmp/headset-ram.elf
pi32v2/bin/llvm-objdump -mcpu=q32s -d /tmp/headset-ram.elf > /tmp/headset-ram.asm
```

## 4. Navigating `q32s` ISA Idioms

When tracing control flow in `llvm-objdump -mcpu=q32s` output, pay attention to three architectural idioms:

1. **Parallel instruction bundles (`||`):** paired sub-instructions on the same line execute in a single clock cycle and read **pre-bundle** register values. Reading `r0 = r1 || r1 = r0` sequentially as two instructions inverts data flow; it is an atomic register swap.
2. **Inline PC-relative jump tables:** command dispatchers (such as the USB HID main-channel dispatcher, the dongle-local pair-tool dispatcher, and the six EDIFIER Bluetooth opcode tables) place 16-bit signed word offsets directly in `.text` immediately after the bounds check and compute:

   ```text
   target_va = table_base_va + 2 * int16_le(table_base_va + index * 2)
   ```

   Because `llvm-objdump` disassembles those inline data words as bogus instructions, always compute the jump-table entries directly from the binary bytes at `table_base_va`.
3. **State-pointer base plus offset addressing:** firmware subsystems keep a single global struct pointer in SRAM (`0x001471B0` on the headset, `0x0010D820` on the dongle) and access flags via fixed byte/word offsets (`[r_state + offset]`). Mapping every offset against that base reconstructs the state machines documented in [[hardware/g3-wireless-architecture.md|HECATE G3 Wireless architecture]], [[firmware/runtime-mode-and-pairing.md|Tri-mode switching and pairing]], [[firmware/usb-descriptor-host-classifier.md|Dongle USB descriptor quirk]], and [[firmware/onboard-dsp-and-eq.md|Headset onboard DSP and EQ]].

## 5. Parsing Onboard Audio Graph Tables (`stream.bin`)

Jieli audio firmware stores its signal-processing topologies and filter banks in `files/stream.bin` inside the JLFS application area rather than hard-coding biquad coefficients in `.text`:

1. Locate the firmware's Section 5 table lookup helper (`stream_bin_section_lookup`), which hashes ASCII node names (`"EQ11"`, `"EQ111"`, `"MusicEqBt"`) into 16-bit node tags (`0x44BD`, `0xDC8E`, `0x0132`).
2. Walk the Section 5 index records in `stream.bin` by `(node_hash, table_index)` to locate the `0xA8`-byte biquad filter tables (10 bands × 16 bytes: filter type, center frequency in Hz, IEEE-754 float gain in dB, and float Q factor) detailed in [[firmware/onboard-dsp-and-eq.md|Headset onboard DSP and EQ]].

## Appendix: Target Firmware Images and Load Map

| Artifact | Version | Runtime base | Size | SHA-256 |
|---|---|---:|---:|---|
| `hecate-g3wireless-controller/resources/firmware/upgrade_device.ufw` | `1.1.4` | — | 3,343,872 B | `17543347f84ac38c57e128d1bacd137512f12ba5e1a3eaf1241a2c803b872c49` |
| Headset `app.bin` (unpacked from `upgrade_device.ufw`) | `1.1.4` | `0x06000100` | 671,724 B | `b2f325058a61c45e63946d2654affb45f20f7913d0326cd1c40617d24cec0ede` |
| `hecate-g3wireless-controller/resources/firmware/upgrade_dongle.ufw` | `1.0.8` | — | 1,153,984 B | `a0d366edb92386062b36919312e377f823c7ec2c8253e3d01ac969f95848a637` |
| Dongle `app.bin` (unpacked from `upgrade_dongle.ufw`) | `1.0.8` | `0x06000100` | 415,392 B | `3942236e13fedf72ca0a48d32f4cf0347455461f5d01c54ac81381879de1379d` |
| `hecate-g3wireless-controller/jieli-flasher/resources/loaders/br28.bin` | `LOADER-v1.0.0` | `0x00120000` | 22,528 B | `3097b0bbc0ab6a3698dc20c9b5aee66781ea9ad20f4aecffa21a438ef62ceada` |
