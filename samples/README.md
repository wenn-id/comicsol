# Official Comic Sol examples

These are the reference projects for "what does Comic Sol actually produce, and how
Sunlight Courier includes review-bound outputs. The two deterministic examples contain editable inputs.

Start with the catalog, then read the evidence tiers and the
[showcase evidence contract](../docs/showcase.md) before drawing conclusions about
image quality from any example. The separate
[opt-in creator dogfood program](../docs/dogfood.md) explains why deterministic samples
and maintainer samples do not count as adoption evidence.

## Catalog

| Example | Pages | Panels | Layouts | Cast | Tier |
|---|---:|---:|---|---:|---|
| [`first-light-signal`](first-light-signal) | 1 | 3 | `hero-top-two-bottom` | 1 | Deterministic |
| [`sunlight-courier`](sunlight-courier) | 2 | 4 | `two-horizontal` ×2 | 1 | Live-generated |
| [`the-quiet-ledger`](the-quiet-ledger) | 4 | 11 | `full-page`, `three-horizontal`, `four-grid`, `two-top-hero-bottom` | 2 | Deterministic |

`first-light-signal` is the smallest complete project. `the-quiet-ledger` is the
largest supported scope: four pages, eleven panels, two recurring characters, four
distinct layouts, and one authored sound effect.


## Evidence limits

The deterministic plans demonstrate structure and layout only. Their original
placeholder generator is archived. For Sunlight Courier, use the [native
replay](../docs/native.md#reproduce-sunlight-courier) to reconstruct compatibility
copies in an empty destination. It verifies both page bindings before applying
the retained records. Never reuse those judgments for changed pixels.
