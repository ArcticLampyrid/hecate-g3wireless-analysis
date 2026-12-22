---
type: article
title: "Cross-Platform Controller: Localization Conventions"
local: false
description: "Localization (i18n) conventions and Slint translation rules for the Rust controller."
tags:
  - rust
  - slint
  - i18n
eager: short
---

# Cross-Platform Controller: Localization Conventions

This guide defines localization rules for the [[controller/controller-technical-architecture.md|cross-platform Rust and Slint controller]], following the project's general [[methodology/programming-style.md|programming style]].

## Rules

1. **Source language:** English is the project source language.
2. **Project Fluent:** Use Project Fluent (`fl!` macros and `i18n/<lang>/*.ftl` catalogs) for pluralization, gender, and language-specific grammar rules.
3. **Typed state inside the core:** State and controller modules (`src/message.rs`, `src/state.rs`) carry typed enums and structs, never display strings. `src/i18n/` renders localized strings with `fl!` only at the Slint UI bridge or CLI output boundary.
4. **Catalog parity and Slint bindings:** Every new user-facing string requires a message entry in every `i18n/<lang>/*.ftl` catalog (`i18n/en-US/` and `i18n/zh-CN/`). Static window text maps to a `Texts` property in `ui/i18n.slint` backed by a `ui-*` Fluent message; avoid dynamic string interpolation inside Slint property bindings.
5. **Uncatalogued diagnostics:** Internal diagnostics, `thiserror` error variants, and `clap` CLI argument errors remain in English and are not placed in Fluent catalogs.
