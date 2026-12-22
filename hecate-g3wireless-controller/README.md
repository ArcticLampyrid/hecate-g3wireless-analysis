# HECATE G3 Wireless Controller

A fast, standalone desktop controller for the **Edifier HECATE G3 Wireless** gaming headset on **Linux and Windows**. Designed with a clean Fluent interface and zero external dependencies, it gives you full access to your headset's audio tuning, wireless pairing, power settings, and firmware updates—all in one place.

## Feature Tour

### Bluetooth & 4-Band Custom Equalizer

![Bluetooth Headset View](assets/screenshots/bluetooth-eq.png)

View live battery level and firmware version, customize your Bluetooth device name, switch between **Music** and **Game** sound modes, choose **Pop**, **Classical**, or **Rock** presets, or dial in your own signature sound with the **4-Band Custom Equalizer** (100 Hz Bass, 500 Hz Low mids, 2 kHz High mids, and 8 kHz Treble) with per-band gain and Q controls.

### USB Headset & Onboard EQ Bypass

![USB Headset View](assets/screenshots/usb-headset.png)

Switch effortlessly between multiple connected devices in the sidebar, toggle **Light / Dark** themes, and switch languages on the fly. Turn the headset's onboard equalizer on or off with a single click—ideal when you prefer system-wide or spatial audio equalizers—while managing voice prompt volume, auto-off timers, and wireless mode switching.

### 2.4 GHz Wireless Dongle Control

![2.4G Dongle View](assets/screenshots/dongle-24g.png)

Monitor both the 2.4 GHz USB receiver and your linked wireless headset from a single dashboard. Check link status and headset battery, control onboard EQ, voice prompt volume, and auto-off timers over the wireless link, or trigger 2.4 GHz pairing and factory reset whenever needed.

### Built-In Firmware Updates

![Firmware Update View](assets/screenshots/firmware-update.png)

Update your headset or USB dongle with confidence. Put your device into update mode straight from the app, use the bundled official firmware or select a local `.ufw` file, review automatic package verification, and flash with live progress updates.

### One-Click Linux USB Setup

![Linux USB Compatibility View](assets/screenshots/linux-setup.png)

On Linux, the built-in **Linux USB Compatibility** assistant checks device permissions and USB compatibility at a glance. Click **Fix now** for an immediate session fix or **Write persistent configuration** to keep everything ready across reboots—no manual terminal edits required.

## Features at a Glance

| Feature | USB Headset | 2.4 GHz Dongle | Bluetooth |
|---|---|---|---|
| Live connection, battery & firmware status | Yes | Yes (dongle + linked headset) | Yes |
| Custom device name | — | — | Yes |
| Sound mode (Music / Game) | Voice prompt trigger | Voice prompt trigger (when linked) | Full scene switching |
| Onboard EQ on/off switch (passthrough for system EQ) | Yes | Yes (when linked) | — |
| Equalizer presets (Pop / Classical / Rock) | — | — | Yes |
| 4-Band custom equalizer (Gain & Q) | — | — | Yes |
| Voice prompt volume & auto-off timer | Yes | Yes (when linked) | Yes (with live readback) |
| Wireless mode switching & 2.4 GHz pairing | Yes | Yes | Yes |
| One-click firmware update mode | Yes | Yes | — |

## Quick Start

### Linux

```sh
cd hecate-g3wireless-controller
cargo run --release
```

> **Linux Tip:** On first launch, open **Linux USB Compatibility** in the bottom-left sidebar and click **Fix now** (or **Write persistent configuration**) to set up USB permissions and device compatibility in one click.

### Windows (PowerShell)

```powershell
cd hecate-g3wireless-controller
cargo run --release
```

## Languages

The interface supports **English** and **Simplified Chinese (简体中文)**. By default, the app automatically follows your operating system language, and you can switch between **Auto (System)**, **English**, and **简体中文** anytime from the sidebar header.

## Disclaimer & Technical Docs

This is an independent, unofficial open-source application and is not affiliated with or endorsed by Edifier or HECATE.

For contributors and developers interested in product design and implementation details, see the [Product Requirements (PRD)](../docs/controller/controller-product-requirements.md) and [Technical Architecture (TRD)](../docs/controller/controller-technical-architecture.md).
