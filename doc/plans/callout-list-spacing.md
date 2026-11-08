# Callout list spacing

Fix the oversized gap between a paragraph and a following list inside a block-annotation callout. Screenshot: `~/Desktop/Screenshot 2026-11-08 at 12.56.12.png` (2x, 144 dpi). Note: `jaynes-bicameral-mind-evidence-since-2007.md`, the Note callout anchored on 「内省可以从功能上进行检验」.

## Problem

In that callout the paragraph ends and the numbered list starts with about 128 device pixels of empty callout background (64 CSS pixels). List-item line pitch in the same screenshot is about 20 CSS pixels, so the hole is roughly three blank lines. Paragraphs inside the same callout are already tightened to a 4px bottom margin. The list gap should match that rhythm.

The same newline injection also inserts a blank line before the first item and between items. The screenshot is cropped inside item 1, so item 2 and item 3 are not visible, but they share the cause.

## Architecture overview

The gap is not a parser bug and not a scope-resolution bug. Block annotations are replaced in the editor by `CalloutWidget`. The widget is an inline CM6 replace decoration, so its DOM sits inside `.cm-line` and inherits live-preview wrapping styles. `MarkdownRenderer.render` then appends hast-derived HTML into `.annotation-callout-content`. Two hast joiners insert `"\n"` text nodes. Under inherited `white-space: break-spaces` those text nodes become line boxes. User-agent `ol`/`ul` margins add the rest. Plugin CSS resets `p` margins only.

```plantuml
@startuml cascade
skinparam shadowing false
skinparam componentStyle rectangle

component "CM6 content\n.cm-content.cm-lineWrapping" as CM6
component "CalloutWidget root\n.annotation-callout" as CALLOUT
component "Body host\n.annotation-callout-content" as BODY
component "Rendered blocks\np, ol, ul, li" as BLOCKS
component "Plugin CSS\nstyles.css" as CSS

CM6 --> CALLOUT : inherits WRAP
CALLOUT --> BODY
BODY --> BLOCKS
CSS --> CALLOUT : CSS-WS
CSS --> BLOCKS : CSS-P today, CSS-LIST missing

note right of CM6
  WRAP
  white-space: break-spaces
  overflow-wrap: anywhere
  word-break: break-word
  line-height: 1.5
end note

note bottom of CSS
  CSS-P
  .annotation-callout-content p
  margin: 0 0 4px
  CSS-LIST does not exist
end note
@enduml
```

`WRAP` is Obsidian/CM6 live-preview wrapping, set on `.cm-content` when line wrapping is on (`.cm-lineWrapping` in `@codemirror/view`). It is inherited, not applied to the widget directly. Obsidian already stops that inheritance for its own widgets: `.cm-callout`, `.cm-html-embed`, `.cm-embed-block`, `.internal-embed` all set `white-space: normal`, `overflow-wrap: normal`, and `word-break: normal`. `.annotation-callout` is not in that set.

`CSS-WS` is the new rule on `CALLOUT`. `CSS-LIST` is the new list-margin rule on `BODY`. `CSS-P` already exists and is the spacing target.

```plantuml
@startuml render-path
skinparam shadowing false

start
:Annotation.body (SRC);
:MarkdownRenderer.render (MDR);
:mdast-util-to-hast;
:root joiner JOIN-ROOT;
note right
  module 7824 called without the spread flag
  inserts a text node "\\n" between root children
  no leading or trailing newline
end note
:list handler LIST;
note right
  ordered ? ol : ul
  module 7824 called with spread=true
  leading "\\n", "\\n" between items, trailing "\\n"
end note
:DOM under BODY;
note right
  p
  text "\\n"   JOIN-ROOT
  ol
    text "\\n" LIST leading
    li ...
    text "\\n" LIST between items
end note
:layout under inherited WRAP;
stop
@enduml
```

Stable ids: `CM6`, `WRAP`, `CALLOUT`, `BODY`, `BLOCKS`, `CSS`, `CSS-P`, `CSS-WS`, `CSS-LIST`, `SRC`, `MDR`, `JOIN-ROOT`, `LIST`.

### Why the measured hole is about 64 CSS pixels

For this body the laid-out stack, top to bottom, is:

1. `CSS-P` bottom margin on the paragraph: 4px.
2. `JOIN-ROOT` newline, preserved by `WRAP`: one line box. Callout content is `font-size: 0.9em`, inherited `line-height: 1.5`, so about 21.6px at the vault's 16px root.
3. User-agent `ol` `margin-top: 1em`: about 14.4px. It does not collapse through the line box from step 2.
4. `LIST` leading newline inside `ol`: another line box, about 21.6px.

Sum is about 62px, matching the measured 64 CSS pixels (128 device pixels at 2x). A paragraph-to-paragraph break only pays for step 2, which is why a list looks much worse than another paragraph. Item-to-item gaps pay for the between-item newline from `LIST`.

`MDR` does not add `markdown-rendered`, so Obsidian's `.markdown-rendered ol { margin-block: var(--p-spacing) }` (1rem) does not apply here. The list margin in play is the user-agent 1em, not `--p-spacing`.

## Fix

CSS only. No parser, widget, or decoration change.

### CSS-WS on CALLOUT

In `styles.css`, on `.annotation-callout`, set the same three properties Obsidian sets on `.cm-callout` and `.cm-embed-block`:

- `white-space: normal` so `JOIN-ROOT` and `LIST` newline text nodes collapse
- `overflow-wrap: normal`
- `word-break: normal` so `WRAP`'s `overflow-wrap: anywhere` / `word-break: break-word` do not leak into the callout either

Do this on `.annotation-callout`, not only on `.annotation-callout-content`. The inheritance boundary is the widget root, which is the element inside `.cm-line`. The header is flex text and does not depend on preserved whitespace.

### CSS-LIST on BODY

`CSS-WS` alone leaves the user-agent list margin (about 14px). That is still several times `CSS-P`. Reset list block margins to the paragraph rhythm, and do not touch padding. User-agent `padding-inline-start: 40px` is what keeps the marker off the text. Obsidian's reading-view rule zeros that padding and indents `li` with `margin-inline-start: 3ch`; this widget is not in that mode, so copying that rule would glue the marker to the text.

```css
.annotation-callout {
    white-space: normal;
    overflow-wrap: normal;
    word-break: normal;
}

.annotation-callout-content ul,
.annotation-callout-content ol {
    margin: 0 0 4px;
}

.annotation-callout-content :is(ul, ol):last-child {
    margin-bottom: 0;
}
```

Apply the same margin reset on `.annotation-panel-entry-body`, using `0 0 2px` to match the panel's existing `p` rule. The panel is not inside `.cm-line`, so it does not inherit `WRAP` and does not need `CSS-WS`. It does have the same `p`-only margin reset, so a list there is still looser than a paragraph.

`:last-child` matches the existing `p:last-child` rule. A list that is not the last block keeps 4px below it, same as a paragraph.

## Out of scope

- Do not add the `markdown-rendered` class. That would pull reading-view list margins and padding and then need another override.
- Do not switch the replace decoration to `block: true`. That also escapes `.cm-line`, but it changes cursor and line-range behavior. `CSS-WS` is the smaller fix.
- Do not restyle headings, blockquotes, tables, or code blocks. `CSS-WS` already removes their injected newline line boxes. Their remaining user-agent margins are a separate complaint.
- Do not special-case nested lists. A nested `ol`/`ul` at 4px is fine. Add a zero-margin nested rule only if a nested list looks loose.
- Do not change pill CSS. `.annotation-pill-body` is already `white-space: nowrap`.

Known ceiling: `.annotation-callout` is `overflow: hidden`. After `overflow-wrap: normal`, a long unbreakable URL can clip instead of breaking mid-token. Same tradeoff Obsidian takes on `.cm-embed-block`. Revisit only if a real URL clips.

## Verification

No CSS test harness in this repo. Check in the vault after a plugin reload:

1. The Note callout in `jaynes-bicameral-mind-evidence-since-2007.md`: gap before `1.` is a normal paragraph break (about 4px), not a blank line.
2. Items 1, 2, and 3 have no blank line between them. Markers stay indented.
3. A compact bullet list and a nested list in some other callout still show markers and do not grow a hole.
4. A long CJK paragraph in a callout still wraps. The header, fold icon, and link clicks are unchanged.
5. Side panel entry for the same note: list sits at the panel's 2px paragraph rhythm.

Skipped: a rendered-HTML unit test. Add one only if this regresses, and only as a DOM check that `white-space` on `.annotation-callout` computes to `normal`.
