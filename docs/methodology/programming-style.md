---
type: article
title: "Programming Style"
local: false
description: "Programming style guidance for ALL scripts and applications."
tags: ["governance", "coding-style", "rust", "python"]
eager: full
---

- Prefer pipeline style over imperative style when possible.
- Pay attention to data flow and state management.
- Prefer immutable data structures when possible.
- Follow SSOT (Single Source of Truth) principle. Avoid duplicating large data and logic across the codebase.
- Validate unknown values once at the boundary that owns them. Pass typed values inward instead of repeating checks. Do not defensively revalidate values already guaranteed by a schema, constructor, or internal type.
- Before adding complexity for a speculative or vanishingly unlikely race or security edge case, explain the concrete failure mode, likelihood, and complexity cost to the user and get their buy-in. Do not silently expand scope for theoretical robustness.
- Write modular code. Break down large functions into smaller, reusable functions. But avoid creating too many small functions that make the code hard to follow.
- Do not extract single-use helpers preemptively. Inline the logic at the call site unless the helper is reused, hides a genuinely complex boundary, or has a clear independent name that improves the caller.
- Keep related data and functions together. Prefer to use AoS (Array of Structures) over SoA (Structure of Arrays) when it improves code clarity.
- Keep performance in mind, but do not sacrifice code readability for minor performance gains.
- Never create functions for too short code.
- Use Fail-fast principle. Don't hesitate to throw exceptions. Don't fill two many default values.
- Move fast and break things. Don't be afraid of regression, it will be carefully tested before release.
