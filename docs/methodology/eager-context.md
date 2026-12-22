---
type: article
title: "Eager Context Injection"
local: false
description: "Load selected document summaries or full text as startup context."
tags: ["governance", "hyalo", "documentation"]
eager: off
---

Run the [collector](eager-context.assets/collect_eager.py) before working for startup context, as required by [[methodology/agent-guidance.md|Agent guidance]]. See [[methodology/documentation-maintenance.md|Documentation maintenance]] for frontmatter schema rules.

## Collection

```sh
python3 docs/methodology/eager-context.assets/collect_eager.py
```

Output shape:

```xml
<eager-context>
  <document path="docs/methodology/example.md" title="Example guide"
            local="false" eager="short">
    <description>A short summary of the guide.</description>
  </document>
</eager-context>
```

## Locality

By default, collection includes every marked document, including Git-ignored records. The XML may therefore contain workstation identifiers and access details. Do not commit or publish that output.

To select only documents whose metadata says `local: false`:

```sh
python3 docs/methodology/eager-context.assets/collect_eager.py --portable-only
```

## Selection

The optional `eager` frontmatter field has three values (`off` when omitted):

| Value | Included in XML |
|---|---|
| `off` (or omitted) | Nothing; the document remains available through normal Hyalo search. |
| `short` | The existing one-line `description`, plus the document's path, title, and local flag. |
| `full` | The Markdown body (without frontmatter), plus the same identifying attributes and `description`. |

For example:

```yaml
title: Example guide
local: false
description: A short summary of the guide.
tags: ["governance"]
eager: short
```
