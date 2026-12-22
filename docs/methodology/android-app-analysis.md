---
type: article
title: "Android Application Analysis"
local: false
description: "A guide to analyzing Android application"
tags: ["binary-analysis", "android", "ble", "rfcomm"]
eager: short
---

## Overview

When a multi-mode peripheral supports both USB and Bluetooth, the Windows desktop manager often implements only the USB HID control plane while delegating Bluetooth control (Classic RFCOMM and BLE GATT) to a mobile companion application. Analyzing the Android APK alongside the MCU firmware is the fastest way to recover the Bluetooth framing, capability flags, and command surface.

```text
 Android Companion APK
   │
   ├─ 1. Packer & DEX Inspection (jadx)     ──► verify whether Java/Kotlin classes remain in cleartext DEX
   ├─ 2. Asset Catalog Decryption           ──► recover AES key/IV in CryptUtil & decrypt products_release.json
   ├─ 3. Transport & Framing Extraction     ──► locate SPP RFCOMM UUID, BLE GATT UUIDs, and frame builders
   └─ 4. Capability & Parser Mapping        ──► map per-model capability bitmasks to command builders/parsers
```

## 1. Inspect DEX Packing Before Native Unpacking

Commercial Android applications frequently include native packer libraries (such as `libjiagu.so`) in their `lib/` directory or filename. Before setting up runtime DEX dumping on an Android device:

1. Run [jadx-headless-mcp](https://github.com/1013503897/jadx-headless-mcp) and inspect the decompiled package via `mcp__jadx_headless` tools.
2. Many builds ship a packer wrapper library for integrity checks while leaving the application's primary `classes*.dex` files unencrypted.
3. If the domain packages (`connect`, `command`, `product`, `viewmodel`) decompile cleanly to readable Java/Kotlin source, the entire protocol and asset decryption logic can be recovered statically.

## 2. Decrypt Bundled Product Catalogs

Multi-product companion apps avoid hard-coding per-model UI layouts in code by shipping an encrypted JSON or SQLite catalog under `assets/`:

1. **Locate asset readers:** search decompiled classes for references to `assets/` filenames (such as `products_release.json`) and trace the byte stream into the application's decryption helper (typically a `Cipher.getInstance("AES/CBC/PKCS5Padding")` wrapper).
2. **Extract the key and IV:** recover the static key and IV bytes from the helper class and decrypt the asset offline.
3. **Index target model capabilities:** each product entry in the decrypted catalog specifies:
   - The internal product ID and display name.
   - Which transport class connects to the device (Classic RFCOMM vs. BLE GATT).
   - Feature-gate booleans and layout selectors (such as whether OTA firmware updates, custom EQ, or game-mode toggles are enabled for that model).

## 3. Recover Transport Identities and Frame Builders

Once the product entry identifies the connector class, trace three layers in the decompiled source:

| Layer | What to locate in decompiled classes | Protocol output |
|---|---|---|
| **Transport identity** | RFCOMM SPP service UUID (`createRfcommSocketToServiceRecord`) and BLE GATT service, write-characteristic, and notify-characteristic UUIDs | Connection parameters for Linux BlueZ and Windows Winsock/GATT |
| **Frame envelope** | Request builder (`CommandBean`), header bytes, application code, payload-length endianness, and checksum calculation (`CommandUtil`) | Frame layout and validation rules |
| **Command catalog** | Symbolic command index (`CommandIndex` / `ECCommand`) and per-feature ViewModels (EQ, Scene, Prompt Volume, Timer, Pairing) | Request opcodes, payload encoders, and reply parsers |

## 4. Reconcile APK Capabilities with MCU Firmware

A mobile companion application serves dozens of headset and earbud models across multiple chip vendors, so its command enum contains many opcodes that a specific headset ignores:

1. **Never assume every APK method is supported by the target hardware:** cross-check every candidate opcode recovered from the APK against the target MCU firmware's Bluetooth command dispatcher ([[methodology/jieli-mcu-analysis.md|Jieli MCU program analysis]]).
2. **Trace capability-bitmap decoders:** locate the handler for the device capability query (such as `D8Bean`) to see how each bit in the device's reply enables or hides UI controls in the app.
3. **Verify on the wire:** confirm active queries, readback-verified setters, and deferred mode/binding commands with `btmon` HCI captures ([[methodology/wire-capture-and-probing.md|Wire capture and probing]] and [[protocol/edifier-bluetooth-protocol.md|EDIFIER Bluetooth protocol]]).

## 5. Applied Case Study

For the concrete application of this workflow to **Edifier Connect** (`com.edifier.edifierconnect` v8.5.3)—including the decrypted `assets/products_release.json` entry `564` (`G3无线版`), `D8Bean` capability group mappings, ViewModel command discrepancies, and APK SHA-256 digest—see [[vendor/android-edifier-connect-app.md|Android Edifier Connect companion analysis]].
