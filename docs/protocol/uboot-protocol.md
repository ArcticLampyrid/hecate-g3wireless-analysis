---
type: article
title: "Jieli UBOOT vendor protocol — specification"
local: false
description: "Jieli UBOOT transport, authentication, commands, and flash sessions."
tags: ["jieli", uboot100, bot-scsi, "protocol", "br28"]
eager: off
---

Wire protocol of the vendor channel that Jieli's upgrade library uses after a device has switched to its UBOOT storage personality: RAM-stage upload and execution, an authenticated session, a product check, flash erase, write and verify, then run and reset.

Wire facts come from three sources: the installed product DLL (file-only static analysis), decoded official and standalone live captures, and the Go lab codec and engine. This is a reconstruction, not a vendor document.

**Safety.** The RAM loader payload is not reproduced here and must not be executed or swapped. Anything that writes to a real device is destructive and needs explicit authorization. This specification documents the protocol; it is not a flashing procedure.

**How to read.** Level 0 is the one-page map. Levels 1–2 describe what the host sees and how a session is framed and validated. Level 3 defines the CDB encoding, Levels 4–5 the commands and the session, Levels 6–8 image layout, failure handling and open items.

**Naming.** The prose uses reconstructed semantic names for the DLL routines and loader paths — `ram_write_routine`, `product_check_read_routine`, `extract_product_identity`, `bulk_erase_loop`, `chip_reset`. Library versions, digests and virtual addresses are collected in [the appendix](#appendix-target-binary-versions-and-key-addresses); an implementer never needs an address to use the protocol.

**Evidence labels.** *DLL* = static analysis of the installed library. *Trace* = decoded live capture. *Lab* = Go synthetic model or engine, not hardware.

## Level 0 — Summary

The session is a fixed sequence. Only the first RAM-stage commands travel in plain form; everything after the handshake is encrypted.

```text
P0 enter    application command 03 hands over; device re-enumerates as UBOOT storage
P1 RAM      FB 06 upload (512-byte blocks) -> FD 07 readback -> FB 08 execute      [plain]
P2 handshake F5 01 -> 256-byte reply -> session key                                [coded]
P3 product  FC 85 record -> FC 86 response                                         [coded]
P4 query    FC 0A (media, JEDEC ID), FC 14 (transfer limit)                        [coded]
P5 program  erase / write / verify sequence                                        [coded]
P6 run      FC 0C argument 2000                                                     [coded]
```

- After the application personality hands over (main-channel command 03, [[protocol/hecate-hid-protocol.md|HECATE HID protocol]], Level 4), the device re-enumerates as **USB mass storage** with identity BR28 / UBOOT1.00. On both captured dongle and headset handoffs this was 4C4A:3442 on the same source port.
- All vendor traffic is SCSI with **16-byte CDBs**. The first byte is FB, FC, FD or F5.
- After the handshake, CDB bytes 1–14 are masked and payloads are encrypted.
- The OS performs the USB bulk-only framing. The programmer supplies a CDB, a data buffer and an expected length.

## Level 1 — Identify the target

- **Do not identify the target by VID:PID alone.** Read standard INQUIRY: the official worker requires product UBOOT1.00 at position 4, then matches the vendor and chip-family prefix. The live trace reported standard INQUIRY identity BR28 / UBOOT1.00. No VPD serial is part of the required identity. [DLL, Trace]
- The DLL requires the decoded string uboot1.00 at position 4 and matches the chip-name prefix to select a family (Level 6). [DLL]
- Windows requires bus type USB (7) in the storage property query. The drive letter is assigned at runtime (E: in the trace) and must be resolved each time. [DLL, Trace]
- This protocol does not establish that the UBOOT device is the same physical unit as the application-personality device. That continuity is an external policy.

## Level 2 — Transport (provided by the OS)

| Layer | Fact | Evidence |
|---|---|---|
| USB | bulk-only transport; endpoints 01 OUT and 81 IN on the live dongle | Trace |
| BOT | CBW is 31 bytes with signature USBC; CSW is 13 bytes with signature USBS; CSW status 0 is good | Trace, Lab |
| Host call | SCSI pass-through, direct (IOCTL 0x0004D014); CDB length 16; data-in or data-out | DLL, Lab |
| Lengths | vendor transfers are exact: the reply length must equal the requested length. INQUIRY's allocation length is a capacity, not an exact size | Lab (checkedSCSIDataIn) |
| Reset | the final FC 0C can drop the device before a CSW arrives (Level 7) | Trace |

Lab model framing, for the synthetic device only: CBW tag at bytes 4–7 (LE), data length at 8–11 (LE), flags at 12 (0x80 = data-in), LUN at 13 (0), CDB length at 14 (1–16), CDB at 15–30. CSW: signature, tag, residue (LE), status at byte 12.

## Level 3 — CDB format

### 3.1 Plain CDB (RAM stage only)

| Byte | Field | Notes |
|---:|---|---|
| 0 | opcode | FB, FC, FD or F5 |
| 1 | sub-opcode | FB 06 = RAM write, FD 07 = RAM read, FB 08 = execute |
| 2–5 | address | big-endian: RAM address, flash address or argument |
| 6–7 | size | big-endian |
| 8 | 0 | |
| 9–10 | CRC16 of payload | little-endian for RAM write FB 06; big-endian for flash write FB 04 |
| 11–14 | sequence | zero in RAM-stage CDBs |
| 15 | tail | random byte |

Plain CDBs are used only for FB 06, FD 07 and FB 08, before the handshake. [Trace, Lab]

### 3.2 Coded CDB (handshake and everything after it)

Encoding, from plain to wire:

1. t = CRC8 of plain bytes 0–14, reflected polynomial 0x8C, initial value 0.
2. seed = (t << 8) | (t XOR 0xFF), a 16-bit value.
3. wire[0] = plain[0]; wire[1..14] = XORStream(plain[1..14], seed); wire[15] = t.

Decoding reverses step 3 and checks that the CRC8 of the decoded bytes 0–14 equals wire[15].

XORStream(data, key): for each byte, output = byte XOR (key & 0xFF); then key = (key << 1) XOR 0x1021 if the top bit of key was set, otherwise key << 1, kept to 16 bits. [DLL, Lab, Trace]

Consequences:
- Byte 0 is visible on the wire; byte 1 is masked. Classify a coded CDB by decoding it, not by reading byte 1. The lab found that matching only sub-opcodes 06, 07 and 08 misclassified some encoded handshakes.
- Coded CDBs carry a 32-bit big-endian sequence counter in bytes 11–14. It is **incremented before encoding**. A first command with counter zero was rejected by the live dongle; starting from one fixed it. [Trace]

Worked example (constructed input, encoded by `hecate-g3wireless-controller/jieli-flasher/src/codec.rs`): `FC 0A`, size 16, sequence 1.

```text
plain  fc 0a 00 00 00 00 00 10 00 00 00 00 00 00 01 00
wire   fc d4 bc 78 d1 a2 44 98 31 43 a7 6f ff fe fd 21
                                                  ^ t = CRC8(plain[0..14]) = 0x21
```

The CRC16 check value of the same codec for the ASCII string "123456789" is 0x31C3, confirming its polynomial and initial value.

## Level 4 — Commands

| Command | Phase | Data | Meaning and checks | DLL routine | Evidence |
|---|---|---|---|---|---|
| FB 06 | RAM | OUT, 512 bytes per call; CRC16 LE at 9–10 | write RAM at the family base; the device checks range and CRC | `ram_write_routine` | DLL, Trace (90 official, 45 standalone) |
| FD 07 | RAM | IN, size bytes; plain | read RAM; the caller compares with the uploaded bytes | `ram_read_routine` | DLL, Trace |
| FB 08 | RAM | IN, 16 bytes; argument 1 in bytes 6–7 | execute the uploaded stage at the family base | `ram_execute_routine` | DLL, Trace (2 official, 1 standalone) |
| F5 01 | session | OUT, 16-byte coded CDB with 8-byte host nonce at 2–9; IN, 256 bytes | handshake (5.2) | — | DLL, Trace, Lab |
| FC 0A | query | IN, 16 bytes | device query: echo FC 0A; media type at 2, JEDEC ID little-endian at 4–7; NOR capacity in 5.6 | `device_query_routine` | DLL, Trace |
| FC 14 | query | IN, 16 bytes | transfer limit: big-endian uint32 at 2–5; the DLL defaults to 512 on failure | `transfer_limit_query_routine` | DLL, Lab |
| FC 85 | product check | OUT, 256 bytes; CDB size field zero | send the product check record | `product_check_send_routine` | DLL, Trace |
| FC 86 | product check | IN, 512 bytes | read product response; CRC and status checked; product identity extraction in 5.5; remaining semantics unresolved | `product_check_read_routine` | DLL, Trace |
| FB 01 | erase | none | erase one aligned 4 KiB sector; echo checked by the DLL; always followed by FC 13 over 0xFF | `sector_erase_routine` | DLL, Trace (117) |
| FB 42 | erase | none | erase one aligned 256-byte unit (the DLL's default unit is 0x100) | `tail_erase_routine` | DLL, Trace (7) |
| FB 04 | write | OUT, size at most the transfer limit; CRC16 big-endian at 9–10; payload coded with the flash address as base | program bytes; NOR flash can only clear bits | `flash_write_routine` | DLL, Trace (117) |
| FC 13 | verify | IN, 16 bytes: echo FC 13, CRC16 big-endian at 2–3 | CRC16 (initial 0, polynomial 0x1021) of a region, compared with the local value | `region_crc_routine` | DLL, Trace (241) |
| FC 0C | run/reset | argument 2000 (big-endian at 2–5) | device-side delay count then reset in the pinned BR28 loader; timing qualification in Level 7 | `device_reset_routine` | DLL, Trace (1), loader |

Standard commands used alongside: INQUIRY (0x12) for identity, without VPD serial. TEST UNIT READY and REQUEST SENSE are ordinary storage polling and are not part of the vendor protocol.

Payloads and replies after the handshake are coded (5.3). The RAM stage is not coded. The DLL's transfer routines also handle authentication state and reserved tail bytes 12–15; those are not understood and are not modelled.

## Level 5 — Session

### 5.1 Phases

| Phase | Steps | Coding | Must check |
|---|---|---|---|
| P0 enter | application command 03 hands over; the device re-enumerates as UBOOT | — | identity (Level 1), not VID:PID |
| P1 RAM stage | FB 06 writes of 512-byte blocks from the RAM base; FD 07 readback of every block; FB 08 execute | plain | every readback equals its upload before execute |
| P2 handshake | F5 01; 256-byte reply | coded | decoded header is F5 01; derive the session (5.2) |
| P3 product check | FC 85 record, then FC 86 response | coded | CRC and zero status; the lab accepts only its pinned record |
| P4 query | FC 0A and FC 14; the official worker repeats FC 0A after the product check | coded | echo; transfer limit at least 16; use the smaller of the limit and 0x1000, rounded down to 16 |
| P5 program | erase, write and verify sequence (5.4) | coded | every erase and write followed by an FC 13 check |
| P6 run | FC 0C | coded | the device may drop before a CSW (Level 7) |

### 5.2 Handshake and session key

Host CDB: F5 01, 8 random bytes at 2–9, the sequence counter at 11–14, then coded (3.2).

Device reply: 256 bytes. Decode with t = reply[255] and seed(t) from 3.2: plain = XORStream(reply[0..254], seed(t)) followed by t. Check plain[0] = F5 and plain[1] = 01. The device nonce is plain[128..135]. [DLL, Trace, Lab]

Session key:
- seed = host nonce ‖ device nonce (16 bytes)
- block = AES-128 encryption of seed with the key ASCII `jielikeji2010ipo` (one block, ECB)
- session key = XORStream(block, 0x192C)
- seedCRC = CRC16(seed), initial value 0, polynomial 0x1021

[DLL, Trace (decodes the live payloads)]

### 5.3 Payload coding (after the handshake)

Payloads are processed in 16-byte blocks. Each block at absolute offset o has its own IV: this is not a CBC chain.

- iv = blockIV(o)
- k = seedCRC XOR ((o >> 2) & 0xFFFF)
- Encode: c = XORStream(block, k); c = c XOR iv; ciphertext = AES-128 encrypt(session key, c)
- Decode: p = AES-128 decrypt(session key, block); p = p XOR iv; plain = XORStream(p, k)

blockIV(o): v = o; for i = 0 to 3, c = CRC16 of the little-endian bytes of v, v = (c | c << 16) XOR 0x20201124, and IV word i = v in little-endian. The payload length must be a multiple of 16.

The base o is the flash address for FB 04. It is 0 for every other payload, including the FC 85 record and all replies. [DLL, Trace, Lab]

### 5.4 Program order (EOFFSET 0 path, the path in the live trace)

For a prepared image, the planner emits this order. Every erase is followed by an FC 13 check against 0xFF bytes.

1. Erase the staging sector at 0x1000 and write the image's first 64 bytes there. Verify with FC 13. (BR21 and BR22 also write their staging metadata first, Level 6.)
2. Erase the header sector at 0, then erase 0x2000 up to the last full 4 KiB boundary, one sector at a time.
3. Erase the partial tail in 256-byte units (FB 42), then write the tail with one FB 04.
4. Write the body sectors in descending address order, from the last full boundary down to 0x2000.
5. Erase and write sector 0, then erase and write sector 0x1000. This makes the header the last write.
6. Verify every 4 KiB region with FC 13 (the last region may be shorter).
7. Send FC 0C with argument 2000.

With a nonzero EOFFSET (0x1000 or 0x10000) the staging address is 0, and the final two sectors are written in the order 0x1000, then 0.

Each FB 04 is split into chunks of at most the transfer limit.

### 5.5 Product identity returned by FC 86

JL_queryDevicePidVid runs a loader and product-check session and extracts product identity from the FC 86 reply. These strings are not the currently enumerated USB descriptor IDs, and the query needs no normal-mode HID transaction. [DLL, Trace]

For the ordinary response branch used by the saved G3 dongle sessions, offsets are relative to the payload **after session decoding** (5.3):

| Offset / length | Meaning |
|---|---|
| 0 / 2 | little-endian CRC16 over bytes 2 through 0xC3 inclusive, initial 0, polynomial 0x1021 |
| 2 / 2 | status, must be zero |
| 4 / 32 | first candidate product header |
| 0x44 / 32 | second candidate product header |
| 0x84 / 32 | third candidate product header |

For each candidate header at offset h, `extract_product_identity` copies the **raw** bytes at h + 4 (VID, up to 4 bytes) and h + 0x10 (PID, up to 16 bytes), bounded by caller capacities. It fills output buffers with FF before copying and converts their trailing FF bytes to NUL. Separately it applies XORStream(header, 0xFFFF) to the 32-byte header and checks its first little-endian word against CRC16 of the remaining 30 bytes. Copying happens **before** this header-level decoding: decoding the header first and then extracting identity would return different bytes. The first CRC-valid candidate succeeds; if all three fail, the return is -26. [DLL]

Both saved official-success sessions return:

- payload[8:12] = 33 35 42 42, ASCII **35BB**;
- payload[0x14:0x24] = 41 32 32 30 followed by twelve FF bytes, yielding ASCII **A220**;
- outer CRC 0xDAE0 and zero status, with a valid first-header CRC.

Thus the response exposes the normal product's identity while the USB interface itself uses its UBOOT identity. This is not a serial-number binding or a cryptographic proof of origin. The host DLL trace does not establish exactly how the proprietary loader obtains or recovers these fields internally. [Trace, DLL]

The physical headset official capture has the same ordinary record layout: outer CRC 0x8054, zero status, a CRC-valid first header, raw VID **35BB** and PID **A21F** (trailing FF bytes), and decoded alignment 4096. FC 0A reports SPI NOR / JEDEC 0xCD7015; FC 14 advertises 32768 bytes, while observed writes are capped at 4096. These values identify the captured headset target, not a family-wide default.

Other DLL branches support a 0x104-byte CRC-covered record with tagged pdc product identifiers, and a 0xC4-byte record with XOR-decoded vid: fields. Those branches precede the ordinary header fallback and do not establish the G3 layout for other families. Full product-check semantics, the remaining response fields and the loader's acceptance and recovery policy remain unresolved.

### 5.6 Optional extended erase

The DLL derives capacity from FC 0A, not from standard SCSI READ CAPACITY: `capacity_from_device_query` computes 0x10000 shifted left by (reply[4] - 0x10), equivalent to 2^reply[4] bytes. The standalone implementation enables extended erase only for SPI NOR media types 3 and 0x16 and exponents 16 through 22. It rejects an extent smaller than the prepared image and keeps the 4-MiB engine bound. It does not infer NAND or SD geometry from this NOR rule. [DLL, implementation]

With the first upgrade option nonzero, the engine (`engine_extended_erase_bounds`) uses that capacity instead of the image length; BR22 subtracts the device alignment passed as the sixth argument. `bulk_erase_loop` covers [0x2000, eraseEnd) in 4-KiB units, followed by 256-byte tail units. The staging and first-sector operations stay unchanged; only image bytes are written afterwards. Each erase is still checked against the erased-region CRC in the standalone planner. This can erase product state beyond the packaged image and is not a preservation guarantee. [DLL, implementation]

The CLI exposes this as `--erase-extend` (default false). Independently, `--download-only` (default false) omits the final FC 0C while keeping programming and verification. Inspect-only suppresses both flash programming and reset regardless of these flags. Offline regression tests exercise these choices; no extended-erase physical acceptance is claimed.

## Level 6 — Families and image layout

### 6.1 Families

The installed DLL has 17 family branches. Each has a CPU tag, a RAM base and a loader of the listed size. The tag is an internal flash-header CPU discriminator, checked against the device before RAM upload. It is a hardware-format compatibility check, not a product identity. [DLL, Lab]

| Family | CPU tag | RAM base | Loader bytes | Family | CPU tag | RAM base | Loader bytes |
|---|---:|---:|---:|---|---:|---:|---:|
| BR21 | 5 | 0x2000 | 17,188 | BD19 | 11 | 0x2000 | 22,528 |
| BR22 | 0 or 1 | 0x2000 | 26,304 | BD29 | 7 | 0x2000 | 19,968 |
| BR23 | 2 | 0x12000 | 21,504 | BD47 | 29 | 0x3F31000 | 23,552 |
| BR25 | 3 | 0x12000 | 21,504 | BD49 | 23 | 0x3F01400 | 28,160 |
| BR27 | 18 | 0x120000 | 28,160 | WL80 | 14 | 0x1C02000 | 20,480 |
| BR28 | 9 | 0x120000 | 22,528 | WL82 | 16 | 0x1C02000 | 30,208 |
| BR29 | 20 | 0x102000 | 26,624 | WL83 | 27 | 0x103000 | 33,792 |
| BR30 | 6 | 0x2000 | 20,992 | | | | |
| BR36 | 12 | 0x20000 | 20,480 | | | | |
| BR50 | 22 | 0x112000 | 36,352 | | | | |

Only BR21 and BR22 carry staging metadata (offsets 0x80 and 0xA0, sizes 0x20 and 0x40). The loader payloads are proprietary and are not reproduced here.

### 6.2 Image layout

- The prepared image is 256-byte aligned, between 8 KiB and 4 MiB (the planner's bounds).
- The package's EOFFSET selects the primary header position: 0, 0x1000 or 0x10000. A nonzero value changes the staging address and the final order (5.4).
- The first 64 bytes are the header that is staged, verified and written last.
- Image selection, dual-app and UBOOT transformations, and the otp_cfg insertion are described in [[firmware/jieli-ufw-container-format.md|Jieli UFW container format]] and [[firmware/jieli-flash-programming-pipeline.md|Jieli flash programming pipeline]].

## Level 7 — Errors, status and reset

- **BR28 reset argument:** in the decoded `BR28` loader, the `FC` dispatcher routes subcommand `0C` to `loader_reset_request`, which assembles CDB bytes `2..5` as a big-endian 32-bit delay count. Values `< 100` are clamped to `0`; values `>= 100` pass unchanged to `reset_delay_loop`, which calls `udelay_1000` `count` times before jumping to the mask-ROM `chip_reset`. `udelay_1000` programs hardware `TIMER0` with period `([boot_arg_list + 8] / 4,000,000) * 1000` and control `0x11` (matching Jieli `delay.c` `mdelay` = repeated `udelay(1000)`), so `2000` is a ~2-second device-side pre-reset delay rather than a flash offset or host timeout.
- **Stop; do not retry automatically.** Any nonzero CSW status stops the session and reports the sense data. Erase, write and reset are never retried by the project's rules.
- Stop on any of these: a CDB CRC8 mismatch; a reply length other than requested; an echo mismatch; a CRC mismatch; a RAM readback mismatch (before execute); an FC 13 mismatch. The lab also stops on any NOR write that would set a bit.
- **FC 0C is a request, not an acknowledgement.** In the live runs the device dropped during the reset. The standalone run recorded a SCSI timeout and no CSW. The Windows storage transport narrowly classifies the observed target-disconnect or semaphore timeout at this final operation as a successful programming result, while preserving `ResetAcknowledged=false` and setting `ResetDisconnected=true`. Report it as "reset requested; target disconnected", and confirm by re-enumeration when possible. The engine keeps `FlashVerified`, `ResetRequested`, `ResetAcknowledged` and `ResetDisconnected` as separate fields.

## Level 8 — Evidence and open items

| Item | State | Evidence |
|---|---|---|
| RAM stage, FB 06 / FD 07 / FB 08 | verified on the live dongle | live USB capture and DLL disassembly |
| CDB coding, masking and CRC8 | verified: the decoder accepts every live CDB | live capture and Rust/Go codec |
| Session key and payload coding | verified: decodes the live writes to the same 472,832-byte image | live capture and Unicorn emulation |
| Counter starts before encoding | verified on the live dongle | live USB capture |
| FC 85 / FC 86 meaning | **partial**: FC 86 product-identity extraction and ordinary record CRC/status checks reconstructed (5.5); remaining fields and loader acceptance/recovery policy open | DLL disassembly and live capture |
| FC 0C argument 2000 | confirmed BR28 pre-reset delay count; millisecond interpretation strongly supported, exact timer calibration unverified | BR28 loader disassembly and live capture |
| Calibration, bonds and configuration | **not established**; no full-flash backup path | static analysis |
| Power loss and recovery | **not established** | — |
| Headset UBOOT path | exact-source handoff, official and standalone physical programming/CRCs established; manual normal-mode return and vendor reads established; automatic return, audio and preservation open | live capture and standalone flasher run |
| Families other than the dongle's BR28 | mechanics extracted and matched to the DLL; no physical run | DLL disassembly and Go lab suite |
| Storage identity continuity across the transition | external policy, not protocol | — |

## Appendix: Target Binary Versions and Key Addresses

The DLL is mapped at `0x180000000`; the decoded BR28 loader at `0x00120000`. Loader and mask-ROM addresses are offsets inside the loader's own address space, not flash addresses.

| Image | Version | Mapping base | SHA-256 |
|---|---|---:|---|
| Upgrade library (`jl_firmware_upgrade_x64.dll`) | `2.2` | `0x180000000` | `fc5ad455aabc8d2a66647cfe1e3997766717e5aaa96f7601f167dced5715e0b1` |
| BR28 RAM loader payload (`hecate-g3wireless-controller/jieli-flasher/resources/loaders/br28.bin`, 22,528 B) | — | `0x00120000` | `3097b0bbc0ab6a3698dc20c9b5aee66781ea9ad20f4aecffa21a438ef62ceada` |
| Dongle application (`hecate-g3wireless-controller/resources/firmware/upgrade_dongle.ufw`, inner `app.bin`) | `1.0.8` | `0x06000100` | `a0d366edb92386062b36919312e377f823c7ec2c8253e3d01ac969f95848a637` (UFW) / `3942236e13fedf72ca0a48d32f4cf0347455461f5d01c54ac81381879de1379d` (app) |
| Headset application (`hecate-g3wireless-controller/resources/firmware/upgrade_device.ufw`, inner `app.bin`) | `1.1.4` | `0x06000100` | `17543347f84ac38c57e128d1bacd137512f12ba5e1a3eaf1241a2c803b872c49` (UFW) / `b2f325058a61c45e63946d2654affb45f20f7913d0326cd1c40617d24cec0ede` (app) |

### Upgrade library (`jl_firmware_upgrade_x64.dll`, base `0x180000000`)

| Reconstructed symbol | Address | Role |
|---|---|---|
| `ram_write_routine` | `0x180010450` | `FB 06` |
| `ram_read_routine` | `0x180010340` | `FD 07` |
| `ram_execute_routine` | `0x180010780` | `FB 08` |
| `device_query_routine` | `0x1800119A0` | `FC 0A` |
| `transfer_limit_query_routine` | `0x180011EE0` | `FC 14` |
| `product_check_send_routine` | `0x180012150` | `FC 85` |
| `product_check_read_routine` | `0x180012290` | `FC 86` |
| `sector_erase_routine` | `0x180011770` | `FB 01` |
| `tail_erase_routine` | `0x180011540` | `FB 42` |
| `flash_write_routine` | `0x180010B10` | `FB 04` |
| `region_crc_routine` | `0x180010960` | `FC 13` |
| `device_reset_routine` | `0x180012020` | `FC 0C` |
| `JL_queryDevicePidVid` | `0x18000B5D0` (RVA `0xB5D0`, ordinal 10) | Product-identity query entry |
| `extract_product_identity` | `0x18000B339`–`0x18000B554` | FC 86 header decode and VID/PID copy |
| `capacity_from_device_query` | `0x180011B72`–`0x180011BAB` | FC 0A capacity exponent |
| `engine_extended_erase_bounds` | `0x180010D21`–`0x180010D5A` | Extended-erase extent |
| `bulk_erase_loop` | `0x180011050`–`0x180011123` | 4-KiB and 256-byte erase walk |

### Decoded BR28 loader

| Reconstructed symbol | Address | Role |
|---|---|---|
| `loader_fc_dispatcher` | loader base | Selects the reset path for subcommand `0C` |
| `loader_reset_request` | `0x121F6E` | Assembles the delay count from CDB bytes 2–5 |
| `reset_delay_loop` | `0x1201BC` | Calls `udelay_1000` `count` times |
| `udelay_1000` | `0x120188` | Programs `TIMER0` (`0xFD0400`) for a 1 ms step |
| `chip_reset` | `0x0001FDF4` | Mask-ROM reset vector |

## See also

- [[protocol/hecate-hid-protocol.md|HECATE HID protocol]]: main-channel entry and handoff
- [[protocol/edifier-bluetooth-protocol.md|EDIFIER Bluetooth protocol]]: separate Bluetooth transport
- [[hardware/g3-wireless-architecture.md|HECATE G3 Wireless architecture]]: `BR28` dual-MCU hardware and bootloader identity
- [[firmware/jieli-ufw-container-format.md|Jieli UFW container format]]: UFW/JLFS container layout, binary `isd_config.ini`, and automatic 2×3 image-slot selection
- [[firmware/jieli-bootloader-and-sram-loader.md|Jieli bootloader and SRAM loader]]: UBOOT entry, BOT/SCSI discovery, and `BR28` SRAM loader handoff
- [[firmware/jieli-flash-programming-pipeline.md|Jieli flash programming pipeline]]: `otp_cfg` insertion, `EOFFSET`/dual-app layout transformations, and sequential block programming
- [[controller/jieli-flasher-cli-specification.md|Cross-platform Jieli flasher CLI]]: native `SG_IO`/`IOCTL_SCSI_PASS_THROUGH_DIRECT` implementation of this session and its synthetic-USB/IP acceptance runs
- [[usbip/usb-redirection-survey.md|USB redirection survey]]: USB/IP redirection across the `35BB:*` to `4C4A:3442` handoff
- [[usbip/virtualbox-usb-passthrough-quirks.md|VirtualBox USB passthrough quirks]]: VirtualBox passthrough traps across the handoff
- [[usbip/synthetic-usbip-lab.md|Synthetic USB/IP flashing lab]]: OS-visible synthetic USB/IP target and 25-case acceptance suite
- [[methodology/pe-static-analysis.md|Static analysis of PE files]]: `jl_firmware_upgrade_x64.dll` PE resource extraction, RTTI vtable recovery, and disassembly with `radare2`
- [[methodology/frida-pe-dynamic-analysis.md|Frida-based dynamic analysis of PE files]]: one-shot CDB counter breakpoints and BOT capture dissection
- [[methodology/jieli-mcu-analysis.md|Jieli MCU program analysis]]: `pi32v2` (`q32s`) stage-1 `uboot.boot` and stage-2 RAM loader disassembly
- [[methodology/unicorn-instruction-emulation.md|Instruction emulation analysis with Unicorn]]: offline `x86-64` emulation of the DLL's cipher and flash planner
- [[methodology/documentation-maintenance.md|Documentation maintenance]]: single-source wire-specification rules
