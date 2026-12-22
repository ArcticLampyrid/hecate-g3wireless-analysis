---
type: article
title: "Jieli UFW Container Format and JLFS Hierarchy"
local: false
description: "Binary specification of Jieli .ufw containers, JLFS entries, and key derivation."
tags:
  - jieli
  - ufw
  - br28
  - sh55
  - ac690x
  - container
  - flashing
eager: off
---

## Overview

Firmware updates for Jieli-based audio hardware—including the HECATE G3 Wireless headset (`upgrade_device.ufw`) and 2.4 GHz dongle (`upgrade_dongle.ufw`)—package flash images, configuration metadata, and SPI NOR timing parameters inside **new-format Jieli UFW (`.ufw`)** containers.

Rather than selecting a flash image by filename, a compliant updater parses the outer container, walks the inner Jieli Filesystem (JLFS) directory tree, builds a 2×3 matrix of candidate images keyed by flash alignment and boot offset (`EOFFSET`), and queries the connected `UBOOT1.00` target over the [[protocol/uboot-protocol.md|Jieli UBOOT protocol]] to select the matching slot. Once selected, the image undergoes in-memory parameter injection, layout expansion, and crash-safe programming as described in [[firmware/jieli-flash-programming-pipeline.md|Jieli flash programming pipeline]].

```text
 .ufw container
   ├── 64-byte header + 80-byte entry table (ENC-XOR, seed 0xFFFF)
   ├── flash.bin / flash2.bin / flash3.bin / flash4.bin   ──► 2×3 candidate slot matrix
   │     └── JLFS top-level directory (ENC-XOR)
   │           ├── uboot.boot                             ──► stage-1 SRAM bootloader
   │           ├── inner binary isd_config.ini            ──► runtime config & EOFFSET
   │           ├── otp_cfg / key_mac                      ──► reserved NOR metadata slots
   │           └── app_dir_head ──► app_area_head (SFC)
   │                                  ├── app.bin         ──► main pi32v2 (q32s) application
   │                                  ├── stream.bin      ──► onboard audio graph & EQ tables
   │                                  ├── tone_en/*       ──► voice prompt assets
   │                                  └── VM / PRCT / BTIF
   ├── outer text isd_config.ini (type 52)                ──► build reference INI (not uploaded)
   ├── params_flash.bin (type 238)                        ──► JEDEC SPI NOR parameter records
   └── tail.bin (type 255)                                ──► derives 16-bit package key
```

## 1. Outer UFW Container and Entry Table

A new-format `.ufw` file begins with a 64-byte file header followed by 80-byte entry descriptors. Both structures are encoded with `ENC-XOR` (the Jieli 16-bit LFSR stream cipher with polynomial `0x1021`) using initial seed `0xFFFF`.

| 80-byte UFW entry bytes | Field meaning |
|---|---|
| `0..8` | Entry type and flags (`0` and `0x20..0x24` identify candidate flash images; `52` identifies the outer text `isd_config.ini`; `238` identifies `params_flash.bin`; `255` identifies `tail.bin`) |
| `8..12` | File offset of the member payload (`LE32`) |
| `12..16` | Logical payload length used for CRC validation (`LE32`) |
| `16..20` | Allocated byte span inside the container (`LE32`) |
| `20..24` | Encrypted region start offset within the member (`LE32`) |
| `24..28` | Encrypted region byte length (`LE32`) |

The two bundled HECATE G3 Wireless packages both target the `AC701N` (`BR28`, CPU tag `9`) family and populate the candidate image entries below:

| Entry name | Outer type | Slot alignment | `EOFFSET` class | `upgrade_dongle.ufw` (10 entries) | `upgrade_device.ufw` (13 entries) |
|---|---:|---:|---:|---:|---:|
| `flash.bin` | `0` (`0x00`) | `4096` | `0` | 475,136 B | 778,240 B (`0xBE000`) |
| `flash2.bin` | `32` (`0x20`) | `256` | `0` | 472,832 B (`0x73700`) | 774,912 B |
| `flash3.bin` | `33` (`0x21`) | `4096` | `0x1000` | absent | 778,240 B |
| `flash4.bin` | `34` (`0x22`) | `256` | `0x1000` | absent | 774,912 B |

## 2. Inner Binary vs. Outer Text `isd_config.ini`

A `.ufw` package contains two distinct objects named `isd_config.ini`. Confusing them breaks both RAM-loader initialization and product-identity verification.

| Object | Location | Size in G3 packages | Runtime role |
|---|---|---:|---|
| **Inner binary `isd_config.ini`** | Inside the type-`0` JLFS top-level directory | 76 B (dongle) / 92 B (headset) | **Active runtime configuration:** appended to the RAM loader upload and used to build the product-check request payload |
| **Outer text `isd_config.ini`** | Container entry of type `52` | 865 B (dongle) / 1,064 B (headset) | **Build-time reference metadata:** INI text encrypted with the `tail.bin` package key; never sent to the device |

### Inner binary structure

Walking the encrypted 32-byte top-level JLFS directory records locates the inner binary `isd_config.ini`:

- **Bytes `0..32`:** binary header encoding the chip key (`0xAA47` on `BR28`).
- **Bytes `32..34`:** little-endian CRC16 (`0xEDF1`).
- **Bytes `34..end`:** length-prefixed `[value_len: u8][key_ascii][NUL][value_bytes]` tuples defining hardware pinout and flash layout parameters (`SPI = 2_3_0_0`, `UTTX = PB02`, `UTBD = 1000000`, `UTRX = PB05`, and optional `EOFFSET`).

During a programming session ([[protocol/uboot-protocol.md|Jieli UBOOT protocol]]), this binary blob serves two roles:
1. It is appended directly after the chip-family RAM loader (`loader + inner_config`, zero-padded to a 512-byte boundary) during the plain SRAM upload stage.
2. Its first 34 bytes populate the 256-byte product-check request record (`config[32:34] + config[0:32] + zero padding`).

## 3. JLFS Hierarchy Inside a Flash Image

Inside a `BR28` JLFS image (`flash.bin` or `flash2.bin`), top-level directory records are decoded with `ENC-XOR`, whereas the nested application area (`app_dir_head` → `app_area_head`) uses SFC address-dependent decoding keyed by the chip key (`0xAA47`):

| JLFS level | Entry name | Role in G3 Wireless images |
|---|---|---|
| Top-level (`ENC-XOR`) | `uboot.boot` | 5,487 B `BANKCB`/LZ4-compressed stage-1 bootloader linked at the bottom of SRAM |
| Top-level (`ENC-XOR`) | `isd_config.ini` | 76 B (dongle) / 92 B (headset) runtime binary configuration |
| Top-level (`ENC-XOR`) | `app_dir_head` | Pointer descriptor to `app_area_head` (its size field is `0xFFFFFFFF`, not a byte length) |
| Top-level (`ENC-XOR`) | `key_mac` / `otp_cfg` | Reserved region descriptors (`otp_cfg` receives JEDEC-matched NOR parameters in RAM before flashing) |
| Nested (`app_area_head`, SFC) | `app.bin` | Main `pi32v2` (`q32s`) application binary (415,392 B dongle / 671,724 B headset) |
| Nested (`app_area_head`, SFC) | `stream.bin` | Onboard audio processing graph and parametric biquad filter tables ([[firmware/onboard-dsp-and-eq.md\|Headset onboard DSP and EQ]]) |
| Nested (`app_area_head`, SFC) | `VM`, `PRCT`, `BTIF` | Non-volatile virtual-memory, protection, and Bluetooth interface region descriptors |
| Nested (`app_area_head`, SFC) | `tone_en/*` | Voice prompt and tone assets (`power_off.*`, `reset.*`, `game_in.*`, `game_out.*`, …) |

## 4. Bundled Package Inventory and Loader Resource Obfuscation

### 4.1 Package inventory in `HECATE` `1.1.43`

The official Windows installation (`C:/Program Files/HECATE/data/deviceresource/`) ships 26 `.ufw` packages:
- **21 full-image packages** (11 `BR28` and 10 `BR50` targets across headsets, dongles, and regional variants) contain a type-`0` JLFS image and program over the USB Mass Storage `UBOOT1.00` interface.
- **5 OTA-only packages** (such as `gx03/upgrades/upgrade_device.ufw`) omit the type-`0` full image and use a separate wireless update path rather than the UBOOT storage engine.

### 4.2 DLL string-table and loader resource obfuscation

`jl_firmware_upgrade_x64.dll` obscures both its internal string literals and its embedded RAM loaders:
- **String-table obfuscation:** literals such as `"uboot1.00"`, `"br28"`, `"LOADER"`, `"pdc:"`, and `"\\?\"` are stored as hex strings and decoded in 32-byte blocks, where each block restarts `ENC-XOR` with seed `(((0x7117 + block_offset) >> 2) ^ 0x7117) & 0xFFFF`.
- **17 embedded PE `LOADER` resources** (language `2052`, resource IDs `103..125`): each resource holds the proprietary SRAM loader for one Jieli chip family (listed in Level 6 of [[protocol/uboot-protocol.md|Jieli UBOOT protocol]]). After outer wrapper decoding:
  - Four families (`BR21` ID `115`, `BR22` `108`, `WL80` `123`, and `WL82` `121`) use a raw-loader fallback directly.
  - Thirteen families (`BR23` `104`, `BR25` `103`, `BR27` `125`, `BR28` `113`, `BR29` `116`, `BR30` `111`, `BR36` `114`, `BR50` `124`, `BD19` `109`, `BD29` `110`, `BD47` `118`, `BD49` `119`, and `WL83` `122`) wrap the loader inside a 32-byte `ENC-XOR(0xFFFF)` header and two 32-byte directory entries: entry `0` (`version`, e.g. `"LOADER-v1.0.0-$-@20260910-$bd77e69"`, CRC `0x41AA`) and entry `1` (`uboot`, 22,528 B on `BR28`, CRC `0x9DD7`).

## 5. Package Key Derivation and `params_flash.bin` Decoding

Container members outside the JLFS image (the outer text `isd_config.ini` and `params_flash.bin`) are encrypted with a 16-bit package key derived from the 64-byte `tail.bin` (entry type `255`) trailer.

### 5.1 `derive_ufw_package_key`

```text
derive_ufw_package_key(tail):
    require crc16(tail[0:32]) == le16(tail[32:34])
    require tail[34:40] has expected trailer marker
    require tail[48:54] == "JLUFW\0"

    t = sum(tail[0:16]) mod 256
    t = 0x55 if t <= 16 else 0xAA if t >= 224 else t    # clamp away weak threshold values

    key = 0
    for i in 0..15:
        if (tail[15 - i] ^ tail[16 + i]) < t:
            key |= 1 << i
    return key
```

### 5.2 `decode_params_flash`

The encrypted span of `params_flash.bin` (entry type `238`) is decrypted in 32-byte blocks, restarting `ENC-XOR` at each block with a seed that mixes the member's container file offset and the 16-bit package key:

```text
decode_params_flash(entry, package_key):
    for block in range(0, entry.encrypted_span, 32):
        seed = (((entry.file_offset + block) >> 2) ^ package_key) & 0xFFFF
        plain[block : block + 32] = enc_xor(entry.data[block : block + 32], seed)
    require valid_table_header(plain[0:16])
    return parse_jedec_records(plain)   # 16-byte records: jedec_id LE32, payload offset, length
```

How the flasher matches these decoded records against the live SPI NOR JEDEC ID and injects them into `otp_cfg` is detailed in [[firmware/jieli-flash-programming-pipeline.md|Jieli flash programming pipeline]].

## Appendix: Target Binaries, Versions, and Key Addresses

| Artifact | Version | Size | SHA-256 |
|---|---|---:|---|
| `jl_firmware_upgrade_x64_installed.dll` | `2.2` (image base `0x180000000`) | 734,240 B | `fc5ad455aabc8d2a66647cfe1e3997766717e5aaa96f7601f167dced5715e0b1` |
| `upgrade_device.ufw` (headset) | `1.1.4` | 3,343,872 B | `17543347f84ac38c57e128d1bacd137512f12ba5e1a3eaf1241a2c803b872c49` |
| `upgrade_dongle.ufw` (dongle) | `1.0.8` | 1,153,984 B | `a0d366edb92386062b36919312e377f823c7ec2c8253e3d01ac969f95848a637` |
| `br28-loader-payload.bin` | `LOADER-v1.0.0` | 22,528 B | `3097b0bbc0ab6a3698dc20c9b5aee66781ea9ad20f4aecffa21a438ef62ceada` |

### `jl_firmware_upgrade_x64_installed.dll` (image base `0x180000000`)

| Reconstructed symbol | Address | Role |
|---|---|---|
| `decode_obfuscated_strings` | table `0x180003C80` → decoder `0x180003AF0` | Decodes 32-byte `ENC-XOR` string literals |
| `load_family_loader_resource` | `0x180007120` | Loads PE `LOADER` resource (`BR28` ID `113` / `0x71`, RVA `0x71DE0`, 22,688 B) |
| `parse_loader_wrapper` | `0x180006180` | Parses 32-byte header and `version` / `uboot` entries |
| `walk_jlfs_top_level_directory` | `0x180012C00` (called at `0x180013F1F`) | Extracts inner binary `isd_config.ini` and top-level descriptors |
| `derive_ufw_package_key` | `0x180003F10` | Computes 16-bit package key from `tail.bin` |
| `decode_params_flash` | `0x180013939` | Decrypts `params_flash.bin` JEDEC parameter table |
