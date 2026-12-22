---
type: article
title: "Agent Guidance"
local: false
description: "Project goals, working rules, and development guidance."
tags: ["governance", "workflow"]
eager: full
---

## Goal

- This project is to analyze an old-fashioned multi-model (USB, 2.4G, Bluetooth) headsets whose control application is Windows-only.
- The goal is to build a cross-platform (mostly Linux) hardware control application ([[controller/controller-technical-architecture.md|Cross-platform controller]]) with a simple UI — making full use of the old hardware I personally own, doing open source and normal things.
- We prefer to use Rust and existing tools and libraries, but we are not limited to them.
- We should make all things general and reusable, unless it is not possible.

## Retention

- Do not keep exploratory captures, static dumps, probe scripts, or superseded prototypes once their mechanisms are documented in `docs/` or implemented in `hecate-g3wireless-controller/`.
- If temporary unpacking or binary inspection is needed, use `temporary/<job-slug>` (ignored by `.gitignore`) and record download URLs and reconstruction commands in the relevant article.

## Code of Conduct

- Keep language concise and unambiguous, following ASD-STE100 principles for clear documentation and comments.
