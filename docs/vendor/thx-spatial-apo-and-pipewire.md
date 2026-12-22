---
type: article
title: "THX Spatial APO Pipeline and Linux PipeWire Synthesis"
local: false
description: "ThxV3APO.dll 15-block Windows spatial DSP pipeline, USB PCM verification, and equivalent PipeWire filter-chain synthesis."
tags:
  - audio-dsp
  - thx-apo
  - windows
  - linux
  - pipewire
eager: off
---

# THX Spatial APO Pipeline and Linux PipeWire Synthesis

## 1. The 15-block headphone DSP pipeline

`ThxV3APO.dll` (`4.2.35.1506`) implements the Windows Audio Processing Object for both USB bindings (`35BB:A21F` via `thx_hecate_g3wireless_usb_direct.inf` and `35BB:A220` via `dongle.inf`). Its headphone render path is a fixed 15-block graph, built once per stream by `HeadphonesSignalFlow::prepare` and executed per process block by the flow's render entry.

```text
Windows Audio Engine (32-bit IEEE Float WAVEFORMATEXTENSIBLE, mask 0x4 / 0x3 / 0x3f / 0x60f / 0xff / 0x63f / 0x2d63f)
   │
   ▼
 1. Input debugger / tap
 2. SampleRateConversionProcessingBlock<float>  ──► resample to internal 48,000 Hz
 3. UpmixProcessingBlock                        ──► if upmix_enabled && 2ch: 5ch (FL, FR, FC, BL, BR; no LFE)
 4. DialogEnhanceBlock
 5. SpatialProcessingBlock                      ──► HRTF + room + late reverb; outputs 2ch stereo
 6. SampleConversionProcessingBlock<float,double>
 7. EqProcessingBlock<0>                        ──► 10-band parametric playback EQ (multi_eq_*)
 8. BassBoostProcessingBlock
 9. VolumeLevelingProcessingBlock<0>
10. DeviceDrcProcessingBlock                    ──► host-side device tuning (default preset: "no tuning")
11. DeviceEqProcessingBlock
12. LastResortDrcProcessingBlock
13. SampleConversionProcessingBlock<double,float>
14. SampleRateConversionProcessingBlock<float>  ──► resample from 48,000 Hz to the output stream rate
15. Output debugger / tap
   │
   ▼
Standard Windows USB Audio Class Driver (wdma_usb.inf / usbaudio.sys)
```

```text
HeadphonesSignalFlow::prepare(input_format):
    mask = input_format.channel_mask
    require mask in {MONO, STEREO, 5.1_BACK, 5.1_SIDE, 7.1_WIDE, 7.1, 7.1.4}
    chain = [InputTap, Resample(48_000)]

    if upmix_enabled and channel_count(mask) == 2:
        chain += Upmix(target = 5 channels, mask = FL|FR|FC|BL|BR)   # no LFE

    chain += [DialogEnhance,
              Spatial(hrtf = apo4_data.bin, room = freeverb(5 comb, 2 allpass)),
              Convert(f32 -> f64),
              ParametricEq(bands = multi_eq_*, enabled = eq_enabled),
              BassBoost,
              VolumeLeveling,
              DeviceDrc("no tuning"), DeviceEq, LastResortDrc,
              Convert(f64 -> f32),
              Resample(output_rate),
              OutputTap]
    return chain
```

| Block | Stage role | Controlled by |
|---|---|---|
| 3 Upmix | 2.0 → 5.0 with no LFE channel | `upmix_enabled` |
| 4 DialogEnhance | Speech/dialog emphasis | gRPC property on `headphones` |
| 5 SpatialProcessing | HRTF binaural rendering, room and reverb | `spatial_enabled` |
| 7 Eq<0> | 10-band parametric EQ | `multi_eq_*` bands, `eq_enabled` |
| 8 BassBoost | Low-shelf boost | gRPC property on `headphones` |
| 9 VolumeLeveling | Loudness normalization | gRPC property on `headphones` |
| 10–12 DeviceDrc / DeviceEq / LastResortDrc | Device tuning and final limiting | APO property file only; default `"no tuning"` |

Implementation properties of the graph:

- **Input and output masks:** the APO accepts mono (`0x4`), stereo (`0x3`), 5.1 back (`0x3f`), 5.1 side (`0x60f`), 7.1 wide (`0xff`), 7.1 (`0x63f`), and 12-channel 7.1.4 (`0x2d63f`); its output mask set is **strictly stereo (`0x3`)**. Whatever enters the APO, the Windows audio engine hands the USB endpoint two channels.
- **Binaural rendering:** `SpatialProcessingBlock` loads an HRTF dataset (a `cereal::BinaryInputArchive` over `apo4_data.bin`), models virtual speaker emitters at default azimuths of front ±30°, side ±90°, and rear ±145°, adds early reflections, and runs a 5-comb / 2-allpass `LateReverbFreeverb` network to produce the 2-channel binaural signal.
- **Upmix channel count:** despite the UI description *"Upmix stereo to 5.1 audio"*, the upmixer allocates **5 channels** (`mask = 0x37`: FL, FR, FC, BL, BR) with no LFE channel before feeding `SpatialProcessingBlock`.

## 2. Physical USB audio interface and live waveform verification

USB Audio Class descriptors read from both devices, together with live USBPcap recordings of the isochronous stream taken while rendering test impulses and multichannel material, confirm that the USB wire carries **only stereo integer PCM**:

| USB device | Playback interface (`MI_01`, EP `0x03`) | Capture interface (`MI_02`) |
|---|---|---|
| Direct headset (`35BB:A21F`) | 2 channels, `S16_LE` (alt 1) or packed `S24_3LE` (alt 2), 44.1 / 48 / 96 kHz | 1 channel (mono), `S16_LE`, 48 kHz |
| 2.4 GHz dongle (`35BB:A220`) | 2 channels, `S16_LE` (alt 1) or packed `S24_3LE` (alt 2), 48 kHz | 1 channel (mono), `S16_LE`, 48 kHz |

1. The negotiated USB stream remains 2-channel PCM (for example 48 kHz `S24_3LE`, 288 bytes per 1 ms isochronous packet) regardless of whether the application outputs 2.0, 5.1, 7.1, or 7.1.4 audio, and regardless of whether Spatial Audio or Upmix is enabled.
2. Enabling Spatial Audio or Upmix directly alters the stereo PCM samples on the USB wire — introducing binaural interaural time and level differences, HRTF spectral shaping, and room reverb decay — without sending any vendor HID command to the headset.

## 3. Host DSP synthesis on Linux and macOS

Because `35BB:A21F` and `35BB:A220` are standard 2-channel USB Audio Class 1.0 endpoints (`S16_LE` / `S24_3LE` at 48 kHz) and all 10-band EQ, stereo upmix, and binaural spatial rendering in Windows happen inside `ThxV3APO.dll` on the host CPU, **no proprietary headset DSP command is missing on Linux or macOS**.

1. **Device-side flat bypass:** when host-side EQ or spatial processing renders the curve on USB, send the HID onboard-sound flat-bypass selector (via the [[controller/controller-technical-architecture.md|cross-platform controller]]) so the headset loads its flat `Table 4` curve and does not double-equalize the signal (see [[firmware/onboard-dsp-and-eq.md|Headset onboard DSP and EQ]]).
2. **Host filter-chain architecture (48 kHz internal rate → stereo `S24_3LE` USB sink):** mirroring the recovered 15-block graph in a native PipeWire `filter-chain` (or a portable DSP library) requires four standard stages operating at 48,000 Hz:

```text
Application Stream (2.0 / 5.1 / 7.1 float32 @ 48 kHz)
  │
  ├─► [1. Optional 2.0 → 5.0 Upmixer (FL, FR, FC, BL, BR)]
  │     Extracts center (L+R mid) and surround (decorrelated L-R side) when upmix is enabled
  │
  ├─► [2. Binaural Convolver + Early/Late Reverb (SOFA / HRIR @ ±30°, ±90°, ±145°)]
  │     Convolves each virtual speaker channel with Left/Right HRIR pairs + Freeverb tail → 2ch stereo
  │
  ├─► [3. 10-Band Parametric Equalizer (32, 64, 125, 250, 500, 1k, 2k, 4k, 8k, 16k Hz)]
  │     Applies biquad peaking/shelf filters using the exact gain (-12..+12 dB) and Q parameters
  │     from the preset catalog shipped in the application's deviceresource/g3wirelessthx/ folder
  │
  └─► [4. Headroom Limiter / DRC] ──► ALSA / CoreAudio USB Sink (35BB:A220 / 35BB:A21F, 2ch S24_3LE)
```

This host-side filter chain reproduces the full Windows feature set while keeping the USB wire format identical to the official Windows driver stack. The [[controller/controller-technical-architecture.md|cross-platform Rust and Slint controller]] focuses strictly on the device-side control planes and omits host audio DSP.

## Appendix: Target Binaries, Versions, and Key Addresses

| Artifact | Version | SHA-256 |
|---|---|---|
| `ThxV3APO.dll` | `4.2.35.1506` | `ae9d8179c43fce4ef1ff63397f3c186226b20dce16d57d6c879df11ce05b2779` |

### `ThxV3APO.dll` routine map (image base `0x180000000`)

| Handle | VA | Role |
|---|---|---|
| `HeadphonesSignalFlow::prepare` | `0x1802b1d90` | Builds the 15-block render chain |
| Flow render entry | `0x1802e6810` | Executes the chain per process block |
| Input mask table | `0x1801f6c70` | Accepted channel masks (mono, stereo, 5.1 back/side, 7.1 wide, 7.1, 7.1.4) |
| Output mask table | `0x1801f6d00` | Strictly stereo (`0x3`) |
| `DialogEnhanceBlock` | `0x180295b70` | Dialog enhancement stage |
| `SpatialProcessingBlock` | `0x1802b28a0` | HRTF binaural rendering and room simulation |
| `LateReverbFreeverb` | `0x1803efef0` | 5-comb / 2-allpass reverb network |
| HRTF dataset loader | `0x1804018d0` | `cereal::BinaryInputArchive` over `apo4_data.bin` |
| `UpmixProcessingBlock` | `0x1802bc5e0` | Allocates 5 channels (`mask 0x37`) before spatialization |
