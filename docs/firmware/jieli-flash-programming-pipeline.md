---
type: article
title: "Jieli Flash Programming Pipeline and Image Preparation"
local: false
description: "Target image selection, decryption, flash layout expansion, and crash-safe programming."
tags:
  - jieli
  - ufw
  - br28
  - sh55
  - ac690x
  - flashing
  - encryption
  - bot-scsi
eager: off
---

## Overview

Once the target enters `UBOOT1.00` and executes the SRAM loader ([[firmware/jieli-bootloader-and-sram-loader.md|Jieli bootloader and SRAM loader]]), the updater selects the matching flash image slot from the `.ufw` container ([[firmware/jieli-ufw-container-format.md|Jieli UFW container format]]) and transforms that image in host memory before writing a single sector to SPI NOR flash. It decrypts and validates the candidate image and `params_flash.bin` records, injects JEDEC-matched NOR timing parameters into `otp_cfg`, optionally expands a second application bank, applies the `EOFFSET` prefix and dual-UBOOT backup, and finally executes a crash-safe erase, write, and verify plan over the [[protocol/uboot-protocol.md|Jieli UBOOT protocol]].

The standalone Rust crate and CLI ([[controller/jieli-flasher-cli-specification.md|Cross-platform Jieli flasher]], `hecate-g3wireless-controller/jieli-flasher/`) implement this complete pipeline without proprietary DLL dependencies or silent identity waivers.

```text
 .ufw container
   │
   ├─ 1. select_ufw_image_slot    ──► 2×3 matrix lookup via device alignment & EOFFSET
   ├─ 2. decrypt & validate       ──► CRC16 checks, package key derivation, ENC-XOR / SFC decode
   ├─ 3. inject_jedec_otp_cfg     ──► patch otp_cfg slot in RAM from params_flash.bin
   ├─ 4. expand_dual_app_bank     ──► pad to app_dir_head2 and duplicate application tail
   ├─ 5. apply_eoffset_prefix     ──► shift image by EOFFSET; insert dual-UBOOT backup if 0x10000
   ├─ 6. apply_optional_footer    ──► optional 7-byte SDK marker in final 16 bytes (--footer dll22)
   └─ 7. program_image            ──► stage header → erase → write tail & body high-to-low → commit header last
```

## 1. Target Image Selection (`select_ufw_image_slot`)

The flasher never selects an image by filename (`flash.bin` vs. `flash2.bin`). Instead, it populates a 2×3 matrix of candidate images keyed by **descriptor-declared alignment** (`256` or `4096` bytes) and **`EOFFSET` class** (`0`, `0x1000`, or `0x10000`), then queries the target during the UBOOT product-check phase to select the matching row.

```text
 load_package(package)
    │
    ├─ for each entry with type in {0, 0x20..0x24}:
    │      A = decoded_image_header[0x0D]     # 0x01 → 256; 0x10 or 0xFF → 4096
    │      V = app_dir_head.word[2]           # 0xFFFF → 0; 0x00FF → 0x1000;
    │                                         # 0x0FFF or 0xFF00 → 0x10000
    │      slot[(A, V)] = entry
    │
    ├─ canonical_eoffset = inner_isd_config["EOFFSET"].first_value_byte << 12   # default 0
    │
    ├─ device_alignment = read_device_alignment(product_check_reply)            # 256 or 4096
    │
    └─ return slot[(device_alignment, canonical_eoffset)]
         └─ empty → fail(NO_IMAGE_FOR_LAYOUT)
```

### 1.1 Populate the 2×3 slot matrix from package headers

For each candidate image entry, the parser decrypts the 32-byte flash header at offset `0x00` and the 32-byte `app_dir_head` record at offset `0x60`:

| `A` (decoded header byte `0x0D`) | `V` (record word `2` at `0x62`) | Slot alignment row | `EOFFSET` column |
|---:|---:|---:|---:|
| `0x01` | `0xFFFF` | `256` | `0` |
| `0x10` or `0xFF` | `0xFFFF` | `4096` | `0` |
| `0x01` | `0x00FF` | `256` | `0x1000` |
| `0x10` | `0x00FF` | `4096` | `0x1000` |
| `0x01` | `0x0FFF` or `0xFF00` | `256` | `0x10000` |
| `0x10` | `0x0FFF` or `0xFF00` | `4096` | `0x10000` |

The package's canonical `EOFFSET` column is read from the inner binary `isd_config.ini` key `EOFFSET` (`first_value_byte << 12`, defaulting to `0` when the key is absent).

### 1.2 Resolve the device alignment row from the product-check reply

```text
read_device_alignment(product_check_reply):
    decoded = session_decode_512(product_check_reply)
    require crc16(decoded[2:0xC4]) == decoded[0:2]      # [2:0x104] on BR21
    require decoded.status == 0
    if family == BR22 or (family == BR21 and pdc_extension):
        return 4096
    for offset in (0x04, 0x44, 0x84):                   # three encrypted 32-byte header candidates
        header = enc_xor(decoded[offset : offset + 32], 0xFFFF)
        if crc16(header[2:32]) == header[0:2]:
            return normalize_alignment(header[0x0D] << 8)   # 256 or 4096
    return 4096
```

On the two G3 Wireless packages, this resolution selects different entries from the same container format:

| Package | Target-reported alignment | Selected entry | `EOFFSET` | Prepared image size |
|---|---:|---|---:|---:|
| `upgrade_dongle.ufw` (dongle `1.0.8`) | `256` | `flash2.bin` (472,832 B) | `0` | 472,832 B |
| `upgrade_device.ufw` (headset `1.1.4`) | `4096` | `flash.bin` (778,240 B) | `0` | 778,240 B |

Selecting the image from the target's reported flash alignment guarantees that a single multi-slot `.ufw` package can safely serve hardware revisions with different sector alignments without hard-coding filenames or product tables.

## 2. Image Preparation: Decryption, Key Derivation, and Layout Expansion

Before programming, the host verifies container CRC16s, derives the 16-bit package key from `tail.bin`, decrypts `params_flash.bin` in 32-byte `ENC-XOR` blocks ([[firmware/jieli-ufw-container-format.md|Jieli UFW container format]]), and decrypts any ciphered payload regions in the selected JLFS image. It then applies three in-memory transformations.

### 2.1 JEDEC `otp_cfg` parameter injection (`inject_jedec_otp_cfg`)

To support multiple SPI NOR flash vendors within a single firmware build, the updater queries the target's live JEDEC ID during the UBOOT session and patches the matching timing/configuration record from `params_flash.bin` into the top-level `otp_cfg` JLFS slot in host RAM:

```text
inject_jedec_otp_cfg(image, params_flash, session):
    otp = find_top_level_record(image, "otp_cfg")
    if otp is None or otp.size == 0:
        return image                                    # no otp_cfg slot in this image

    flash_info = query_flash_info(session)              # UBOOT device query
    jedec_id = flash_info.jedec_id                      # e.g. 0xCD7015, 0xEF4016, or 0x856016
    record = params_flash.lookup(jedec_id)
    if record is None:
        return image                                    # unknown chip: preserve packaged bytes

    image.write(otp.slot_offset, record.payload)
    return image
```

Despite the entry name `otp_cfg`, this step is strictly a host-RAM patch to the NOR flash image before programming; no hardware OTP or eFuse write command is ever issued.

### 2.2 Dual-application bank expansion (`expand_dual_app_bank`)

When dual-application mode is enabled (the default in the official SDK) and the JLFS top-level directory declares both `app_dir_head` and `app_dir_head2`, the updater duplicates the application tail into a second bank and fills the gap between banks with erased-flash `0xFF` bytes:

```text
expand_dual_app_bank(image, dual_app_enabled):
    n = len(image)
    head1 = find_record(image, "app_dir_head")
    head2 = find_record(image, "app_dir_head2")
    if not dual_app_enabled or head1 is None or head2 is None:
        return image

    a = head1.offset - 32
    b = head2.offset - 32
    if not (0 < a < n <= b):
        return image                                    # layout does not describe a second bank

    return image + b"\xFF" * (b - n) + image[a:n]
```

```text
 packaged image         [ 0 ................. A ................ N )
                        │◄──── shared prefix ────►│◄─── app tail ───►│

 expanded image         [ 0 ................. A ................ N ) [ 0xFF … B ) [ A .. N )
                        └──────── original ──────┘  └─ pad ─┘        └─ second bank ─┘
```

The bounds check `0 < a < n <= b` prevents corruption when a single-bank image leaves stale or zeroed values in `app_dir_head2`. The HECATE G3 Wireless images contain only a single `app_dir_head` and therefore pass through unchanged.

### 2.3 `EOFFSET` prefix and dual-UBOOT backup (`apply_eoffset_prefix`)

`EOFFSET` shifts the prepared image upward by a fixed erase-block offset so bootloader metadata can reside at the bottom of flash. When `EOFFSET == 0x10000` and dual-UBOOT mode is enabled, a backup copy of the first `0x8000` bytes is placed at `0x1000`:

| `EOFFSET` | Dual-UBOOT mode | Resulting prepared physical layout |
|---:|---|---|
| `0` | any | `image` |
| `0x1000` | any | `0xFF * 0x1000` ‖ `image` |
| `0x10000` | disabled | `0xFF * 0x10000` ‖ `image` |
| `0x10000` | enabled (default) | `0xFF * 0x1000` ‖ `image[0:0x8000]` ‖ `0xFF * 0x7000` ‖ `image` |

```text
apply_eoffset_prefix(image, eoffset, dual_uboot):
    if eoffset == 0x1000:
        return pad(0xFF, 0x1000) + image
    if eoffset == 0x10000 and not dual_uboot:
        return pad(0xFF, 0x10000) + image
    if eoffset == 0x10000 and dual_uboot:
        return pad(0xFF, 0x1000) + image[0:0x8000] + pad(0xFF, 0x7000) + image
    return image
```

## 3. Erase Granularity and Crash-Safe Flash Programming Order

The flash planner selects between 4 KiB sector erases (`0x1000`), 64 KiB block erases (`0x10000`, when aligned spans allow), and 256-byte sub-sector tail erases, ordering erases and writes so that an interrupted update leaves the boot header erased until every body sector is in place:

```text
program_image(session, prepared, eoffset, options):
    staging = 0x1000 if eoffset == 0 else 0x0000
    erase_4k_and_verify_blank(session, staging)

    if eoffset == 0:
        write_family_staging_metadata(session, prepared)   # BR21 and BR22 only
        write_and_verify(session, staging, prepared[0:64]) # stage 64-byte primary header

    erase_4k_and_verify_blank(session, eoffset)            # clear primary header sector
    for sector in range(0x2000, full_sector_end, 0x1000):
        erase_4k_and_verify_blank(session, sector)

    erase_256_units_and_verify_blank(session, partial_tail_span)
    write_flash(session, partial_tail_span)

    for sector in descending(0x2000 .. full_sector_end):
        write_flash(session, sector)                       # body written high-to-low

    if eoffset == 0:
        erase_and_write_sector(session, 0x0000)            # commit primary header
        erase_and_write_sector(session, 0x1000)            # overwrite staging sector
    else:
        erase_and_write_sector(session, 0x1000)
        erase_and_write_sector(session, 0x0000)

    verify_crc_all_regions(session, prepared)
    if options.reset_after_update:
        request_device_reset(session, delay_ms = 2000)
```

### Footer marker and upgrade options

- **SDK footer marker (`--footer dll22`):** `jl_firmware_upgrade_x64.dll` 2.2 writes the 7-byte ASCII marker `"dll\022\0"` into the reserved final 16 bytes of the prepared image (at offset `0xBDFF0` in the 778,240-byte headset image). The standalone flashers default to leaving those bytes untouched (`0xFF`) and expose `--footer dll22` for exact byte-for-byte parity with the official Windows DLL.
- **Upgrade option flags:** `JL_upgradeDevice(drive, opt1, opt2, callback)` exposes two behavioral switches:
  - `opt1 != 0` (`--erase-extend`): erases up to the full SPI NOR capacity reported by the device query rather than stopping at the end of the prepared image.
  - `opt2 == 0` (`--download-only`): omits the final reset command after CRC verification completes.

## Appendix: Target Binaries, Versions, and Key Addresses

| Artifact | Version | Size | SHA-256 |
|---|---|---:|---|
| `jl_firmware_upgrade_x64_installed.dll` | `2.2` (image base `0x180000000`) | 734,240 B | `fc5ad455aabc8d2a66647cfe1e3997766717e5aaa96f7601f167dced5715e0b1` |
| `upgrade_device.ufw` (headset) | `1.1.4` | 3,343,872 B | `17543347f84ac38c57e128d1bacd137512f12ba5e1a3eaf1241a2c803b872c49` |
| `upgrade_dongle.ufw` (dongle) | `1.0.8` | 1,153,984 B | `a0d366edb92386062b36919312e377f823c7ec2c8253e3d01ac969f95848a637` |

### `jl_firmware_upgrade_x64_installed.dll` (image base `0x180000000`)

| Reconstructed symbol | Address | Role |
|---|---|---|
| `select_ufw_image_slot` | `0x180014133`, `0x18000CF76` | Populates and queries the 2×3 alignment/`EOFFSET` matrix |
| Slot matrix cells | `0x18004B780`, `0x18004B7A0`, `0x18004B800`, `0x18004B820`, `0x18004B840`, `0x18004B860` | Six candidate image slots |
| `read_device_alignment` | default `0x18000CC8A` | Resolves `256` vs. `4096` alignment from product-check headers |
| `upgrade_worker` | `0x18000B7F0`–`0x18000D533` | End-to-end image preparation and programming worker |
| `refresh_flash_info` | `0x18000CC24` | Queries JEDEC ID and NOR capacity |
| `inject_jedec_otp_cfg` | `0x18000D134`–`0x18000D2C9` (helper `0x180014A80`) | Writes matched `params_flash.bin` record into `otp_cfg` |
| `expand_dual_app_bank` | `0x18000D2C9`–`0x18000D305` (flag `0x180049B54`) | Duplicates application tail to `app_dir_head2` |
| `apply_eoffset_prefix` | `0x18000D306`–`0x18000D3C5` (flag `0x180049B5C`) | Applies `EOFFSET` padding and dual-UBOOT backup |
| `flash_engine` | `0x180010C90`–`0x180011531` | Staging, erase, descending body write, and header commit |
| `JL_upgradeDevice` | `0x18000D5A0` (`opt1` `0x18004BC0C`, `opt2` `0x18004BC08`) | Public upgrade entry point |
