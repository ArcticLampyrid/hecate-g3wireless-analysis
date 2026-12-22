---
type: article
title: "Android Edifier Connect (com.edifier.edifierconnect) Architecture and Catalog Analysis"
local: false
description: "Reverse-engineered architecture, encrypted product catalog, capability bitmap, and command ViewModels of the Android Edifier Connect companion app."
tags:
  - android
  - edifier
  - ble
  - rfcomm
  - eq-dsp
  - pairing
eager: off
---

# Android Edifier Connect (`com.edifier.edifierconnect`) Architecture and Catalog Analysis

## Overview

While the Windows desktop manager ([[vendor/windows-hecate-manager.md|HECATE Gaming Center]]) implements only the USB HID and THX APO host audio planes, Edifier delegates Bluetooth control (Classic RFCOMM and BLE GATT) to the mobile companion application **Edifier Connect** (`com.edifier.edifierconnect`, analyzed at version `8.5.3` build `300`).

Static decompilation of the APK (see [[methodology/android-app-analysis.md|Android application analysis]]) recovers the encrypted 345-product catalog, the G3 Wireless model definition (catalog ID `564`), the EDIFIER v2 framing layer, and the capability-driven UI ViewModels that generate the [[protocol/edifier-bluetooth-protocol.md|EDIFIER Connect Bluetooth protocol]].

```text
com.edifier.edifierconnect (v8.5.3)
  │
  ├─ 1. Catalog Layer (ProductDataSource / CryptUtil)
  │      └── AES-CBC decrypts assets/products_release.json ──► Model 564 ("G3无线版")
  │
  ├─ 2. Transport Layer (ConnectManager / SPPManager / BTConnectConfig)
  │      ├── Classic RFCOMM: UUID edf00000-edfe-dfed-fedf-edfedfedfedf (JL_SPP)
  │      └── BLE GATT:       Service 48094103-1a48-11e9-ab14-d663bd873d93
  │
  ├─ 3. Framing & Capability Layer (CommandManager / D8Bean / CommandParserHelper)
  │      └── AA|BB|CC EC <cmd> <len_be> <payload> <sum8>, 26-byte D8 capability vector
  │
  └─ 4. Feature ViewModels (ComEqViewModel / SceneViewModel / ControlSettingViewModel)
         └── Preset EQ (group 21), 4-band Custom EQ, Scene (group 10), Timer (group 1), Dongle Bind
```

## 1. Encrypted Product Catalog (`assets/products_release.json`)

Rather than hardcoding model-specific screens in Java/Kotlin, `product.ProductDataSource` and `product.ProductManager` load an AES-CBC-encrypted JSON catalog (`assets/products_release.json`) through `utile.CryptUtil.aesCBCDecrypt`.

Decrypting `assets/products_release.json` yields **345 product definitions**. Entry **`564`** defines the HECATE G3 Wireless (`G3无线版`):

| Catalog field | Value on G3 Wireless (`ID = 564`) | Operational consequence |
|---|---|---|
| Display name | `G3无线版` (`HECATE G3 Wireless`) | Matches the default UTF-8 name returned by `getDeviceNameCommand` (`C9`) |
| Protocol generation | EDIFIER `v2` (`APP = 0xEC`) | Uses plaintext payloads with 2-byte big-endian length and additive modulo-256 checksum |
| `IsFirmwareUpdate` | `false` | Disables OTA firmware updates over Bluetooth; firmware updates require USB `UBOOT1.00` ([[firmware/jieli-bootloader-and-sram-loader.md\|Jieli bootloader and SRAM loader]]) |
| Supported transports | Classic SPP (`RFCOMM`) and BLE GATT | Shares identical `EC` frames across both transports |

## 2. Transport and Session Orchestration

`connect.BTConnectConfig`, `connect.ConnectManager`, and `connect.spp.SPPManager` manage dual-transport connectivity:

- **Classic RFCOMM (`SPPManager`):** Resolves the vendor UUID `edf00000-edfe-dfed-fedf-edfedfedfedf` via SDP (`createRfcommSocketToServiceRecord`) rather than hardcoding RFCOMM channel `10` (`JL_SPP`), avoiding collisions with standard SPP (`00001101-0000-1000-8000-00805f9b34fb` on channel `1`).
- **BLE GATT (`BTConnectConfig`):** Scans for advertisements carrying service UUID `00004103-0000-1000-8000-00805f9b34fb` (`EDIFIER BLE`) and company ID `0x07E0` (which embeds the 6-byte Classic BR/EDR MAC in display order followed by `02 00`), then binds to primary service `48094103-1a48-11e9-ab14-d663bd873d93` (notify characteristic `48090001-...`, write characteristic `48090002-...`).

## 3. Capability Vector (`D8Bean`) and Option Groups (`CommandParserHelper`)

Upon connection, `CommandManager` issues `getSupportFunctionCommand` (`D8`) and parses the 26-byte reply in `command.bean.base.D8Bean` and `CommandParserHelper` to dynamically enable UI panels:

| Option group | `D8` byte index & value | Decoded UI options in `CommandParserHelper` |
|---|---|---|
| **EQ group `21`** (`33` dec) | Index `13 = 0x21` | `0` Pop, `1` Classical (or Blues skin patch), `2` Rock, `3` Custom 4-band EQ (distinct from the Windows 10-band THX catalog; see [[firmware/onboard-dsp-and-eq.md\|Onboard DSP and EQ]]) |
| **Scene group `10`** (`16` dec) | Index `17 = 0x70` | `0` Balanced (Music), `1` FPS (Game) via `queryGameState` (`08`) / `setSceneModeState` (`09`) |
| **Input group `14`** (`20` dec) | Index `19 = 0x11` | `1` Bluetooth, `2` 2.4 GHz mode toggle via `setInputSource` (`62 14 02`) |
| **Timer group `1`** | Index `9 = 0x01` | Off (`00 00`), `10`, `20`, `30`, `60`, and `90` minutes via `getTimedShutdown` (`D3`) / `setTimedShutdown` (`D1`) |
| **Control layout `67`** (`0x43`) | Index `16 = 0x43` | Short (`0A`), double (`05`), and triple (`06`) multifunction button press mappings (`F0` / `F1`) |
| **Dongle bind UI** | Index `25 = 0x01` | Exposes BLE-assisted 2.4 GHz dongle binding (`setDongleBind`, `BD`; see [[firmware/runtime-mode-and-pairing.md\|Runtime mode and pairing]]) |

## 4. Feature ViewModels vs. Firmware Reality

Because `com.edifier.edifierconnect` serves 345 models across multiple SoC vendors, several methods present in `ECCommand` and the ViewModels behave differently or are unimplemented on the G3 Wireless (`BR28` firmware `1.1.4`):

| APK ViewModel / Method | Opcode | Actual G3 Wireless (`1.1.4`) firmware behavior |
|---|---|---|
| `ComEqViewModel` (`setEq`, `getCustomEq`, `setCustomEq`) | `C4`, `43..47` | Updates onboard `stream.bin` biquad filter records (`VM_INDEX 0x0E` and `0x17`); rejected with `FF` while `reported_gaming_flag != 0` |
| `ControlSettingViewModel` (`getTipLevel` vs `getTipVol`) | `05` vs `F9` | `getTipLevel` (`05`) returns prompt volume `0..15`; `getTipVol` (`F9`) has no firmware handler and times out |
| `ControlSettingViewModel` (`setClearPair`) | `C7` | Routes to `unadvertised_noop_handler` (`0x0600F052`); does not clear bonds |
| `ControlSettingViewModel` (`setDongleBind`) | `BD` | Persists RF mode and bind records, then calls `drop_bluetooth_transport` in RAM before the ATT response is sent |

## Appendix: Target APK Digest and Key Classes

Official Android companion application downloadable from <https://www.edifier.com/cn/zh/app-download>:

| Artifact | Version | Size | SHA-256 |
|---|---|---:|---|
| `EC_v8.5.3_300-jiagu_1791626658.apk` | `8.5.3` (build `300`) | 295,123,772 B | `346270d7a8d924a204f96f4cb011f9b4819df79fc609454cd651470d75571229` |

| Reconstructed / decompiled class | Role |
|---|---|
| `product.ProductDataSource`, `product.ProductManager`, `utile.CryptUtil` | Loads and AES-CBC decrypts `assets/products_release.json` (345 product entries; G3 Wireless is catalog ID `564`) |
| `connect.BTConnectConfig`, `connect.ConnectManager`, `connect.spp.SPPManager` | Establishes Classic RFCOMM (`edf00000-edfe-dfed-fedf-edfedfedfedf`) and BLE GATT (`48094103-1a48-11e9-ab14-d663bd873d93`) sessions |
| `command.CommandBean`, `command.CommandManager`, `command.CommandIndex`, `command.ECCommand`, `utile.CommandUtil` | Implements the EDIFIER v2 frame envelope, modulo-256 checksum, and command dispatch |
| `command.bean.base.D8Bean`, `CommandParserHelper` | Decodes the 26-byte capability bitmap and group-specific option payloads |
| `ComEqViewModel`, `SceneViewModel`, `ControlSettingViewModel` | Encodes preset EQ, 4-band custom EQ, scene mode, prompt volume, shutdown timer, and 2.4 GHz dongle binding requests |

## See Also

- [[methodology/android-app-analysis.md|Android application analysis]]: reusable APK decompilation and asset decryption workflow
- [[protocol/edifier-bluetooth-protocol.md|EDIFIER Connect Bluetooth protocol]]: wire-level framing and command tables
- [[firmware/onboard-dsp-and-eq.md|Onboard DSP and EQ]]: headset biquad filter engine controlled by `ComEqViewModel`
- [[controller/controller-product-requirements.md|Controller product requirements (PRD)]]: how the cross-platform controller unifies Bluetooth and USB HID controls
