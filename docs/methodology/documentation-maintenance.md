---
type: article
title: "Documentation Maintenance"
local: false
description: "Documentation organization, authoring conventions, and Hyalo checks."
tags: ["governance", "hyalo", "documentation"]
eager: full
---

## Overview

This guide defines the single-source layout, authoring rules, and [Hyalo](https://github.com/ractive/hyalo) checks for the `docs/` vault.

## 1. Vault Layout

| Location | Git status | Purpose | Content |
| --- | --- | --- | --- |
| `.hyalo.toml` | Tracked | Schema | Config for Hyalo |
| `docs/<domain>/<article>.md` | Tracked | Reusable wiki articles, wire-format specifications, and companion assets (`docs/<domain>/<article>.assets/`) | Portable procedures, architecture, download/repo URLs, reconstruction commands, analysis scripts, and the synthetic USB/IP lab |
| `docs/<domain>/<note>.local.md` | Ignored | Optional workstation-local records | Host paths, VM and snapshot UUIDs, serials and MACs, local environment state, and workstation-specific precautions |
| `docs/status/progress.local.md` | Ignored | Single source of local state | Active project and environment status and open items for this machine |

1. One wire specification per transport
2. No duplicated opcodes or layouts: Cite commands by semantic name when possible; link to protocol articles for wire formats. Only when necessary, for example the command tables, write binary/hex strings.
3. Portable vs. local boundary:
   - Portable (`local: false`): Git-tracked articles; must work in a clean clone.
   - Local (`local: true`): workstation notes named `<name>.local.md` alongside portable articles. Git ignores `*.local.md` and `*.local/`; `docs/.ignore` includes them in local Hyalo scans.
   - One-way links: local records may link to portable articles, never the reverse. Never `git add -f` local files or publish output containing them. Record live workstation state only in `docs/status/progress.local.md`.
4. Companion assets: files owned by `<domain>/<name>.md` live in `<domain>/<name>.assets/` (or `<domain>/<name>.local.assets/` for local records, keeping normal filenames inside). Markdown files inside `*.assets/` are excluded from Hyalo scans.
5. External resources: Keep VM disks, ISOs, secrets, and unpacked vendor binaries outside Git. Write reconstruction commands and download URLs in the relevant article.
6. Present-tense facts, not logs: edit articles in place in the present tense. Mention a rejected approach only when it proves a technical constraint.
7. Links and navigation:
   - In-vault: use vault-root wikilinks (`[[protocol/hecate-hid-protocol.md|HECATE HID protocol]]`, escaping `\|` in tables); requires a wikilink-aware viewer such as Obsidian.
   - Assets, URLs, and out-of-vault files (including root READMEs): use standard Markdown links.
   - No manual catalogs: link only where a dependency exists. Hyalo handles search and backlinks.
8. Make documentation atomic: split independent parts into separate articles, and link them together. Avoid long monolithic articles with multiple unrelated things.
9. You are free to create new domains and reorganize articles. You decide what it should look like, and you’ll be the one maintaining it going forward.

## 2. Conventions

| Scene | Structure and conventions |
|---|---|
| Methodology | Reusable analytical workflows in the main text; target binary versions, SHA-256 digests, upstream URLs, build instructions, and virtual addresses in the Appendix (never commit third-party tool archives). |
| Submodule / Sub-domain Analysis | Approach, feature blocks, and conclusions using semantic names in prose and pseudocode; raw addresses, versions, and SHA-256 digests in the Appendix. |
| Selection & Survey Report | Problem statement, numbered constraints and trade-offs, candidate pros/cons matrix, and selected architecture. |
| Protocol Specification | Progressive developer guide retaining all wire opcodes and field layouts: summary → transport identity → frame layout & validation → exchange rules → command tables & field semantics → misreadings → open items → Appendix. |
| Mechanism & Architecture | Macro-level data flowcharts, state tables, and readable pseudocode instead of raw code dumps; split independent mechanisms into separate sections or articles. |

## 3. Hyalo Workflow

```sh
# Homebrew
brew trust --formula ractive/tap/hyalo && brew install ractive/tap/hyalo
# Arch Linux (AUR)
paru -S hyalo-bin
# Windows (WinGet)
winget install ractive.hyalo
# Cargo
cargo install hyalo-cli
```

`.hyalo.toml` binds every vault article to the `article` schema:

| Field | Required | Type | Purpose |
|---|---|---|---|
| `title` | Yes | `string` | Article title. |
| `local` | Yes | `boolean` | `true` for Git-ignored workstation records; `false` for tracked portable articles. |
| `description` | Yes | `string` | Single-line summary (no newlines). |
| `tags` | Yes | `list` | YAML list of lowercase kebab-case tags. |
| `eager` | No | `"off"` \| `"short"` \| `"full"` | Startup context mode (`"off"` when omitted; see [[methodology/eager-context.md\|Eager context injection]]). |

### Domain Directory Layout (`docs/<domain>/`)

| Domain | Scope and Non-Overlapping Boundary |
|---|---|
| `hardware` | Physical IC/board topology, electrical/bus interfaces, and host-side Linux USB bus/interposer remediation. |
| `firmware` | Code and data executing *on the Jieli BR28 MCUs*: runtime mode/pairing state machines, `AT+` RF bridge, onboard `stream.bin` DSP/EQ, USB descriptor host classifier, `.ufw` containers, and `UBOOT1.00` bootloader/flashing. |
| `protocol` | Pure wire-format specifications (one per transport: USB HID, Bluetooth RFCOMM/BLE, `UBOOT1.00` SCSI/BOT). |
| `vendor` | Analyzed proprietary vendor host and mobile applications (Windows `HECATE.exe`, Windows `ThxV3APO.dll`, Android `Edifier Connect` APK). |
| `controller` | PRD and TRD specifications for the self-developed open-source Rust/Slint controller and `jieli-flasher` CLI. |
| `usbip` | Virtual testing lab, USB redirection architecture survey, and VirtualBox USB/IP driver defects. |
| `methodology` | Reusable workflows and project engineering governance. |
| `environment` / `status` | Environment and status records. |

```sh
hyalo summary                                      # Vault overview
hyalo find 'pairing'                               # Full-text search (scans working tree directly)
hyalo find -g 'protocol/*.md'                      # Filter by directory
hyalo find --tag br28                              # Filter by tag
hyalo find --property local=true                   # List workstation-local records
hyalo backlinks protocol/hecate-hid-protocol.md    # Inspect incoming links
hyalo read hardware/g3-wireless-architecture.md    # Read an article via CLI
```

For moves and renames, preview with `hyalo mv --dry-run`, review ambiguous rewrites, move companion asset folders, update out-of-vault references in the same change, and run validation.

## 4. Validation

Run after documentation changes:

```sh
hyalo lint
python3 docs/methodology/documentation-maintenance.assets/lint_docs.py
```

To auto-fix (partially effective), run from the repository root:

```sh
hyalo lint --fix --no-hints
```
