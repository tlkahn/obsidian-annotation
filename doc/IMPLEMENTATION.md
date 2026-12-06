# Implementation Notes

## Architecture

Rust core parses annotation DSL, compiled to WASM. TypeScript handles Obsidian integration and CM6 rendering.

```
Document text
  │
  ▼
scanner.rs ── find <!--- ---> comments, skip code fences, emit UTF-16 offsets
  │
  ▼
parser.rs ── classify each comment (block vs compact) and dispatch
  │                     │
  ├─ compact.rs         ├─ block.rs
  │  (single-line)      │  (multi-line, --- separator)
  ▼                     ▼
Vec<Annotation> ── serialized to JSON via wasm-bindgen
  │
  ▼
bridge.ts ── loads WASM, deserializes JSON to TypeScript Annotation[]
  │
  ▼
live-mode.ts ── CM6 EditorView.decorations.compute()
  │                     │                               │
  ├─ CalloutWidget      ├─ PillWidget                   ├─ MarkerWidget
  │  (block form)       │  (compact/pill)               │  (compact/footnote)
  ▼                     ▼                               ▼
DOM widgets replace <!--- ---> in editor, expand on cursor proximity
                        │                               │
                        └──── mouseenter/mouseleave ────┘
                                      │
                                      ▼
              scope-highlight.ts ── CM6 StateEffect/StateField
                                      │
                                      ▼
              scope_resolver.rs ── resolve scope to UTF-16 range
              (via WASM)              │
                                      ▼
                              sentenza (sentence splitting)
```

## DSL Syntax

### Compact form (single-line)

```
<!--- TYPE CERTAINTY SCOPE | BODY @DATE --->
```

| Field | Syntax | Examples |
|-------|--------|---------|
| Type | `n` `q` `todo` `cf` `app` `tr` | `n` = note, `cf` = cross-ref, `tr` = translation |
| Certainty | `?` (tentative), `!` (firm), `:` (neutral) | `n?`, `todo!`, `cf:` |
| Scope | `_` (1 word), `__` (2 words), `\p` (paragraph), `\pp` (2 para), `\f` (page), `\ff` (2 pages) | Also `\p__` = `\pp`, `\f___` = `\fff` |
| Anchor | `^"text"` | `^"8th century"` |
| Body | after `\|` | `\| this is the body` |
| Date | `@YYYY-MM` or `@YYYY-MM-DD` | `@2026-03` |

Everything is optional. A comment with no recognized structure becomes a "bare" annotation.

### Block form (multi-line)

```html
<!---
TYPE CERTAINTY
SCOPE
@DATE
^"ANCHOR"
---
Markdown body here.
--->
```

Head lines (above `---`) are parsed one-per-line for type, scope, date, anchor. Body (below `---`) is arbitrary Markdown. The scanner strips the `--->` closer before block parsing, so dash runs in the body never collide with the `---` separator.

### Opt-out

Standard `<!-- -->` comments are skipped entirely -- only triple-dash `<!--- --->` comments are annotations. Annotation comments inside fenced code blocks are also skipped.

## Parsing Pipeline

### 1. Scanner (`scanner.rs`)

- Two-pass: first finds fenced code block byte ranges, then scans for `<!--- --->` outside those ranges
- Standard `<!-- -->` comments never match (`find("<!---")` requires the third dash); a `<!--- ... -->` comment with no `--->` closer is treated as unclosed
- UTF-16 offset tracking: incremental accumulation for CM6 compatibility (JS strings are UTF-16)
- Returns `Vec<RawComment>` with `char_start`, `char_end`, `inner` (trimmed), `original`

### 2. Classifier (`parser.rs`)

Simple dispatch: if `inner` contains a line that is exactly `---`, route to block parser; otherwise compact parser.

### 3. Compact parser (`compact.rs`)

Sequential greedy matching:
1. Match type keyword at start (`todo`, `app`, `cf`, `tr`, `n`, `q` -- longest first to avoid prefix conflicts)
2. Match certainty mark (`?`, `!`, `:`)
3. Match scope (regex: underscores, `\p` variants, `\f` variants)
4. Match anchor (`^"text"`)
5. Split on `|` for body
6. Extract `@date` from body

Uses `is_structured` flag: if nothing structured was found, the entire text becomes a bare annotation body. The flag is also exposed as `is_structured_annotation(inner)` (structured compact fields or block form), used by the migration tool to decide which legacy comments to convert.

### Migration tool (`migrate.rs` + `bin/migrate.rs`)

- `migrate_content(content) -> MigrationResult { output, conversions }` converts legacy structured `<!-- -->` comments to `<!--- --->`, preserving inner whitespace exactly
- Skips: already-triple-dash comments (idempotent), comments in fenced code blocks, unclosed comments, and unstructured comments (plain prose, `raw:`)
- CLI: `cargo run -p annotation-core --bin migrate -- <vault-path> [--dry-run] [--ext md]` -- recursive over the vault, skips hidden directories, reports per-file conversion counts

### 4. Block parser (`block.rs`)

1. Split on first `---` line into head and body
2. Parse head lines individually: date (`@...`), anchor (`^"..."`), scope, type+certainty
3. Body is everything after the separator, trimmed

### 5. Scope system

Generalized numeric scope with two equivalent notations:

| Notation | Scope | Count |
|----------|-------|-------|
| `_` | Words | 1 |
| `___` | Words | 3 |
| `\s` | Sentence | 1 (default) |
| `\ss` or `\s_` | Sentence | 2 |
| `\sss` or `\s__` | Sentence | 3 |
| `\p` | Paragraph | 1 |
| `\pp` or `\p_` | Paragraph | 2 |
| `\ppp` or `\p__` | Paragraph | 3 |
| `\f` | Page | 1 |
| `\ff` or `\f_` | Page | 2 |
| `\fff` or `\f__` | Page | 3 |

Letter-repetition (`\ss`) and underscore-suffix (`\s__`) are equivalent. Count = number of repeated letters (including the first) or number of underscores. When no scope is specified, the default is `\s` (one sentence).

## TypeScript Layer

### WASM Bridge (`bridge.ts`)

- Loads `.wasm` binary from plugin directory via `FileSystemAdapter.readBinary()`
- Calls `initSync()` (synchronous WASM init from bytes)
- `parseAnnotations(content) -> Annotation[]` -- parse all annotations
- `resolveScopeRange(content, charStart, scope, lang) -> ScopeRange | null` -- resolve a scope to a concrete UTF-16 range (called on demand during hover)

### Live Mode (`live-mode.ts`)

- `EditorView.decorations.compute(["doc", "selection"], ...)` recomputes on every doc change and cursor move
- `isInEditableRange()`: hides decoration when cursor is within +/-1 char buffer of the annotation, allowing the user to edit the raw source
- Routes: block -> `CalloutWidget`, compact -> `PillWidget` (default) or `MarkerWidget` (footnote mode)
- Decorations are `Decoration.replace({ widget })` that replace the full `<!--- --->` range

### Widgets (`widgets.ts`)

**CalloutWidget** (block annotations):
- Foldable callout with colored left border (4px, type-specific)
- Header: icon + type label + certainty + date + fold toggle (triangle)
- Body: Markdown-rendered via `MarkdownRenderer.render()` (async, fire-and-forget in `toDOM()`)
- Header click toggles fold; body click places cursor at annotation start
- Wikilinks and external links in body navigate instead of entering edit mode

**PillWidget** (compact annotations, default mode):
- Inline `<span>` with type-colored background tint and border
- Icon + certainty mark + body (truncated at 60 chars, Markdown-rendered) + date
- Click places cursor at annotation start (except link clicks)
- Hover highlights the scoped text range in the editor

**MarkerWidget** (compact annotations, footnote mode):
- Superscript `<sup>` with type letter + certainty mark (e.g., "N?")
- Type-colored text
- Click places cursor at annotation start
- Hover highlights the scoped text range in the editor

All widgets use `setTimeout(() => view.dispatch(...), 0)` to defer cursor placement outside the mousedown handler.

### Side Panel (`annotation-panel.ts`)

- `ItemView` registered as `"annotation-panel"`
- Lists all annotations from the active file, parsed via WASM bridge
- Each entry: type label (colored), certainty, date, line number, Markdown-rendered body
- Click navigates editor to annotation position
- Refreshed on `file-open` and `metadataCache.changed` events
- Auto-opens/closes when `inlineDisplayMode` setting changes

### Type/Color Mapping

| Type | Label | Lucide Icon | RGB |
|------|-------|-------------|-----|
| `n` (note) | Note | `lucide-pen-line` | `86, 154, 222` (blue) |
| `q` (question) | Question | `lucide-help-circle` | `236, 177, 0` (amber) |
| `todo` | Todo | `lucide-circle-check` | `72, 198, 123` (green) |
| `cf` (crossref) | Cross-ref | `lucide-arrow-up-right` | `168, 130, 214` (purple) |
| `app` (apparatus) | Apparatus | `lucide-git-branch` | `198, 120, 95` (terracotta) |
| `tr` (translation) | Translation | `lucide-languages` | `100, 180, 160` (teal) |
| bare | Annotation | `lucide-message-square` | `136, 136, 136` (gray) |

Colors are passed as CSS `--callout-color` RGB triplets, enabling `rgb()` and `rgba()` usage in stylesheets.

See [PROPOSED_TYPES.md](PROPOSED_TYPES.md) for additional philological annotation types under consideration (`nb`, `em`, `crux`, `var`, `lac`, `gl`, `par`, `sic`).

## Build System

- **Rust -> WASM**: `wasm-pack build crates/wasm --target web --release` (optional `wasm-opt -Oz`)
- **TypeScript -> JS**: esbuild, CommonJS format, externals for `obsidian`, `electron`, CM6 modules
- **Dev mode**: `concurrently` runs `cargo watch` and esbuild watch in parallel
- **Install**: `./install.sh [vault_path]` builds everything, runs tests, copies artifacts to vault's plugin directory

## Testing

- **Rust**: `cargo test -p annotation-core` -- unit tests per module (types, scanner, compact, block, scope_resolver) + integration tests in parser
- **TypeScript**: `vitest run` -- JSON deserialization tests in `src/__tests__/bridge.test.ts` (Annotation + ScopeRange)
- **Manual verification**: symlink/copy plugin into test vault, check live rendering and scope hover highlighting in edit mode

### Scope Highlight (`scope-highlight.ts`, `scope_resolver.rs`)

Hovering over a PillWidget or MarkerWidget highlights the text the annotation's scope refers to.

**CM6 mechanism** (`scope-highlight.ts`):
- `StateEffect<{from, to} | null>` to set/clear the highlight range
- `StateField<DecorationSet>` holds a `Decoration.mark({ class: "annotation-scope-highlight" })`
- Provided via `EditorView.decorations.from(field)`, independent of the main decoration compute (no re-parsing on hover)
- Helpers: `dispatchScopeHighlight(view, from, to)`, `clearScopeHighlight(view)`

**Scope resolver** (`scope_resolver.rs`):
- `resolve_scope_range(content, char_start, scope, lang) -> Option<(usize, usize)>` returns UTF-16 offsets
- Resolution per scope type:
  - `Words(n)`: walk backward from `char_start`, skip trailing whitespace, count N whitespace-delimited tokens
  - `Adjacency` (default): extract current paragraph before annotation, split with `sentenza::split_sentences(text, lang)`, take last sentence, locate via `rfind` in original text
  - `Paragraph(n)`: find N double-newline (`\n\n`) boundaries before annotation
  - `Page(n)`: find N form-feed (`\x0C`) boundaries before annotation
  - `Anchor("text")`: search the anchor string in the document gaps between annotation comments before the annotation (latest gap first), using `scanner::comment_byte_ranges()` so the spans match what `blank_comments()` treats as annotations; a standard `<!-- -->` comment, a `<!---` inside a fenced block, or an unterminated `<!---` stays searchable, and an anchor found only inside annotations resolves to `None` (#16)
- UTF-16/byte offset conversion via `utf16_to_byte()` helper; reuses `scanner::utf16_len()` for byte-to-UTF-16

**WASM export** (`crates/wasm/src/lib.rs`):
- `resolve_scope_range(content, char_start, scope_json, lang) -> String` -- accepts scope as JSON, returns `{"start":N,"end":N}` or `"null"`
- Called on demand per hover event (not during annotation parsing)

**Widget integration** (`widgets.ts`):
- `addScopeHoverHandlers(el, view, annotation, charStart, bridge)` attaches `mouseenter`/`mouseleave` to the widget DOM
- `mouseenter`: calls `bridge.resolveScopeRange()`, dispatches `setScopeHighlight` effect
- `mouseleave`: dispatches clear effect
- Both PillWidget and MarkerWidget receive `WasmBridge` via constructor

**Sentence splitting dependency**:
- `annotation-core` depends on `sentenza` (local path `../../../sentenza`)
- Sentenza wraps `sentencex` (rule-based, 244+ languages) with language-specific preprocessing
- Only used for `Adjacency` scope; other scope types are purely structural (word/paragraph/page boundaries)

### ESC to Exit Annotation Edit Mode (`escape-annotation.ts`)

When the cursor is inside an annotation's editable range, the raw `<!--- --->` source is shown instead of the rendered widget. Pressing ESC moves the cursor out of the annotation, causing it to re-render as a widget.

**CM6 keymap** (`createEscapeAnnotationExtension`):
- Registers `keymap.of([{ key: "Escape", run: handler }])` at default priority
- Handler checks selection is collapsed; returns `false` otherwise (lets ESC collapse selection normally)
- Calls `findAnnotationAtCursor()` which parses annotations and uses `isInEditableRange()` to test cursor membership
- If cursor is not inside any annotation, returns `false` (no interference with other ESC handlers)
- Dispatches cursor to `ann.char_end + 2`; if that exceeds doc length, falls back to `ann.char_start - 2`

**Obsidian command** (`escape-annotation` / "Exit annotation edit mode"):
- Registered via `plugin.addCommand()` with `editorCallback` for command palette discoverability and custom keybinding
- No default hotkey — the CM6 keymap already handles ESC directly
- Uses the same `findAnnotationAtCursor()` helper but through Obsidian's `Editor` API (`getCursor`, `posToOffset`, `offsetToPos`)

**Buffer-zone pitfall**: `isInEditableRange()` expands each annotation's range by `buffer = 1` on both sides, so the editable zone spans `[char_start - 1, char_end + 1]` inclusive. The cursor must be placed at `char_end + 2` (not `char_end + 1`) to land outside this zone and trigger widget re-rendering. Placing it at `char_end + 1` leaves the cursor inside the expanded range — the annotation stays in raw-source mode even though the cursor appears to have moved past the `--->` close. This off-by-one is easy to miss because the buffer expansion is an implementation detail of `isInEditableRange()` in `live-mode.ts`, not visible at the call site.

**Vim mode compatibility**: Obsidian's Vim mode registers its ESC handler before plugin extensions. On ESC in insert mode, Vim's handler fires first (insert → normal) and consumes the event. Our handler only fires on a subsequent ESC press when the cursor is in normal mode inside an annotation range.

## Design Decisions

1. **WASM for parsing**: Keeps the parser fast and portable. Parsing is stateless and pure -- no DOM, no Obsidian API dependency. The same Rust core could be reused in other editors.

2. **UTF-16 offsets**: CM6 (and JavaScript strings) use UTF-16 code units. The scanner tracks UTF-16 offsets incrementally to avoid O(n) rescanning.

3. **Bare annotations**: Any `<!--- --->` that doesn't match structured DSL syntax is treated as a bare annotation (gray pill). This ensures all annotation comments are visible in edit mode.

4. **Standard comments as the opt-out**: Only triple-dash `<!--- --->` comments are annotations; standard `<!-- -->` comments are left untouched. This inverts the old `raw:`-prefix scheme -- comments that should remain invisible (metadata, build markers, plain prose) simply stay standard comments, with no special prefix needed.

5. **Cursor-proximity expansion**: When the cursor is within 1 char of an annotation, the decoration is hidden and the raw HTML comment is shown, enabling direct editing.

6. **Link passthrough**: Wikilinks (`[[...]]`) and external links (`[text](url)`) rendered inside annotation widgets navigate normally instead of entering edit mode. This is implemented by checking `isLinkClick(e)` before dispatching cursor placement.

7. **Scope generalization**: The underscore-suffix notation (`\p__` = 2 paragraphs) was added alongside letter-repetition (`\pp`) for consistency with the word scope (`__` = 2 words). Both notations are equivalent and interchangeable.

8. **On-demand scope resolution**: Scope ranges are computed per hover event rather than pre-computed during parsing. This avoids the cost of resolving all scopes on every keystroke (the decoration `compute` runs on every doc/selection change) and avoids passing the language parameter through the parser. The WASM call on hover is fast enough (~sub-ms for a single annotation).

9. **Sentence splitting via sentenza**: The `Adjacency` (default) scope highlights the preceding sentence, requiring sentence boundary detection. Rather than a naive regex split on `.!?`, the plugin delegates to `sentenza`, a dedicated multilingual sentence splitter. This handles abbreviations, dates (e.g., "Jan. 15"), and non-Latin punctuation correctly.
