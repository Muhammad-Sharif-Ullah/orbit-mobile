# Selectors

A selector names one element on screen.

- **A string** (`tap: "Sign in"`) matches an element whose text, content description **or**
  input hint (placeholder) is exactly that string. Flutter and Compose apps on Android often
  name input fields only by their hint (`Username`), and iOS shows the same name as the
  field's label, so `tap: Username` works on both platforms.
- **A mapping** combines fields; every field must match.

| Field | Matches | Example |
| --- | --- | --- |
| `id` | resource id (Android) / accessibility identifier (iOS). `login` also matches `com.app:id/login`. | `{ id: login }` |
| `text` | visible text | `{ text: "Sign in" }` |
| `desc` | content description / accessibility label | `{ desc: Close }` |
| `class` | widget class, short or full | `{ class: Button }` |
| `label` | text, desc **or** hint (what a bare string means) | `{ label: OK }` |
| `index` | the n-th match, 0-based | `{ text: Delete, index: 1 }` |
| `enabled` `checked` `focused` `selected` `clickable` | state | `{ id: submit, enabled: true }` |
| `below` `above` `left_of` `right_of` | position relative to another selector | `{ class: EditText, below: { text: Email } }` |
| `inside` / `contains` | descendant of / ancestor of another selector | `{ text: Buy, inside: { id: product_3 } }` |
| `point` | **last resort**: a screen position in percent | `{ point: "50%, 82%" }` |

Text fields (`id text desc class label`) accept a string (exact match) or one of
`{ regex: "^Sign ?in$" }`, `{ contains: "Sign" }`, `{ equals: "Sign in" }`. Values may contain
`${variables}`.

## Matching rules

1. Only visible elements match: on screen, non-zero size.
2. Without a relation, matches are ordered top to bottom, then left to right.
3. With a relation, matches are ordered by distance from the anchor, so `index: 0` is the
   nearest one. The anchor is the first match of the inner selector.
4. `index` picks from that order (default 0).
5. `point` cannot be combined with other fields; `validate` warns whenever it is used.

## What the recorder picks

In order of stability: a unique `id`; a unique `text`; a unique `desc`; `class` plus a relation
to a nearby unique element plus `index`; finally `point`. It warns when it falls back to `point`.

## When nothing matches

The error lists the closest elements by text, description or id (case-insensitive containment
or an edit distance of 2 or less), so a typo such as `"Sing in"` points at `"Sign in"`.
