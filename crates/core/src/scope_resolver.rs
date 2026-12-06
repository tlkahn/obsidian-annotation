use crate::scanner::utf16_len;
use crate::types::Scope;

/// How a symmetric scope extends from the annotation position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResolutionMode {
    /// Scope extends only backward from the annotation (spec default).
    #[default]
    Backward,
    /// Scope extends both backward and forward by the same count.
    /// Used in specific UI contexts.
    Bidirectional,
}

impl ResolutionMode {
    /// Parse a mode string from the FFI boundary. Unknown values are an
    /// error (None) rather than a silent backward fallback.
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "backward" => Some(Self::Backward),
            "bidirectional" => Some(Self::Bidirectional),
            _ => None,
        }
    }
}

/// Resolve the text range that an annotation's scope refers to.
///
/// Given the full document content, the annotation's UTF-16 start and end
/// offsets, its scope, and the resolution mode, returns
/// `Some((scope_start, scope_end))` in UTF-16 offsets, or `None` if the
/// scope cannot be resolved. `char_end` is only consulted by scopes that
/// walk forward past the annotation's own text (asymmetric scopes and
/// bidirectional mode).
pub fn resolve_scope_range(
    content: &str,
    char_start: usize,
    char_end: usize,
    scope: &Scope,
    lang: &str,
    mode: ResolutionMode,
) -> Option<(usize, usize)> {
    // Bidirectional mode extends symmetric scopes forward by the same count
    if mode == ResolutionMode::Bidirectional {
        let asym = match scope {
            Scope::Words(n) => Some(Scope::AsymWords(*n, *n)),
            Scope::Sentence(n) => Some(Scope::AsymSentence(*n, *n)),
            Scope::Paragraph(n) => Some(Scope::AsymParagraph(*n, *n)),
            Scope::Page(n) => Some(Scope::AsymPage(*n, *n)),
            _ => None,
        };
        if let Some(asym) = asym {
            return resolve_scope_range(
                content,
                char_start,
                char_end,
                &asym,
                lang,
                ResolutionMode::Backward,
            );
        }
    }
    match scope {
        Scope::Words(n) => resolve_words(content, char_start, *n as usize),
        Scope::Sentence(n) => resolve_sentence(content, char_start, *n as usize, lang),
        Scope::Paragraph(n) => resolve_paragraph(content, char_start, *n as usize),
        Scope::Page(n) => resolve_page(content, char_start, *n as usize),
        Scope::Anchor(text) => resolve_anchor(content, char_start, text),
        Scope::Section => resolve_section(content, char_start),
        Scope::Document => resolve_document(content),
        Scope::AsymWords(n, m) => resolve_asym(
            content, char_start, char_end, *n as usize, *m as usize,
            words_before, words_after,
        ),
        Scope::AsymSentence(n, m) => resolve_asym(
            content, char_start, char_end, *n as usize, *m as usize,
            |c, b, k| sentences_before(c, b, k, lang),
            |c, b, k| sentences_after(c, b, k, lang),
        ),
        Scope::AsymParagraph(n, m) => resolve_asym(
            content, char_start, char_end, *n as usize, *m as usize,
            paragraphs_before, paragraphs_after,
        ),
        Scope::AsymPage(n, m) => resolve_asym(
            content, char_start, char_end, *n as usize, *m as usize,
            pages_before, pages_after,
        ),
    }
}

/// Convert a UTF-16 offset to a byte offset in the string.
fn utf16_to_byte(s: &str, utf16_offset: usize) -> usize {
    let mut utf16_acc = 0;
    for (byte_idx, ch) in s.char_indices() {
        if utf16_acc >= utf16_offset {
            return byte_idx;
        }
        utf16_acc += ch.len_utf16();
    }
    s.len()
}

/// Byte range of the N words preceding `byte_start`, clamped to the
/// document start when fewer are available.
fn words_before(content: &str, byte_start: usize, n: usize) -> Option<(usize, usize)> {
    let text_before = &content[..byte_start];

    // Trim trailing whitespace to find the end of actual text
    let trimmed = text_before.trim_end();
    if trimmed.is_empty() {
        return None;
    }
    let scope_end_byte = trimmed.len();

    // Walk backwards counting words (whitespace-delimited)
    let mut words_found = 0;
    let mut scope_start_byte = 0;
    let mut in_word = false;

    for (i, ch) in trimmed.char_indices().rev() {
        if ch.is_whitespace() {
            if in_word {
                words_found += 1;
                if words_found >= n {
                    scope_start_byte = i + ch.len_utf8();
                    break;
                }
                in_word = false;
            }
        } else {
            in_word = true;
        }
    }

    // If we ran out of text before finding enough words, start from beginning
    if words_found < n && in_word {
        words_found += 1;
    }
    if words_found < n {
        scope_start_byte = 0;
    }

    Some((scope_start_byte, scope_end_byte))
}

/// Byte offset after skipping leading whitespace from `byte_end`.
fn skip_leading_ws(content: &str, byte_end: usize) -> usize {
    let after = &content[byte_end..];
    byte_end + (after.len() - after.trim_start().len())
}

/// Byte range of the M words following `byte_end`, clamped to the document
/// end when fewer are available.
fn words_after(content: &str, byte_end: usize, m: usize) -> Option<(usize, usize)> {
    let scope_start_byte = skip_leading_ws(content, byte_end);
    let text = &content[scope_start_byte..];
    if text.trim_end().is_empty() {
        return None;
    }

    let mut words_found = 0;
    let mut scope_end_byte = scope_start_byte + text.trim_end().len();
    let mut in_word = false;

    for (i, ch) in text.char_indices() {
        if ch.is_whitespace() {
            if in_word {
                words_found += 1;
                if words_found >= m {
                    scope_end_byte = scope_start_byte + i;
                    break;
                }
                in_word = false;
            }
        } else {
            in_word = true;
        }
    }

    Some((scope_start_byte, scope_end_byte))
}

/// Combine optional backward and forward byte ranges into a UTF-16 range.
fn combine_ranges(
    content: &str,
    back: Option<(usize, usize)>,
    fwd: Option<(usize, usize)>,
) -> Option<(usize, usize)> {
    let (start, end) = match (back, fwd) {
        (Some((s, _)), Some((_, e))) => (s, e),
        (Some((s, e)), None) => (s, e),
        (None, Some((s, e))) => (s, e),
        (None, None) => return None,
    };
    Some((utf16_len(&content[..start]), utf16_len(&content[..end])))
}

/// Resolve `Words(n)` scope: find the N preceding words before `char_start`.
fn resolve_words(content: &str, char_start: usize, n: usize) -> Option<(usize, usize)> {
    if n == 0 {
        return None;
    }
    let byte_start = utf16_to_byte(content, char_start);
    combine_ranges(content, words_before(content, byte_start, n), None)
}

/// Shared asymmetric combinator: N units backward from the annotation start,
/// M units forward from its end, via the given per-unit byte-range walkers.
fn resolve_asym(
    content: &str,
    char_start: usize,
    char_end: usize,
    n: usize,
    m: usize,
    before: impl Fn(&str, usize, usize) -> Option<(usize, usize)>,
    after: impl Fn(&str, usize, usize) -> Option<(usize, usize)>,
) -> Option<(usize, usize)> {
    if n == 0 && m == 0 {
        return None;
    }
    let byte_start = utf16_to_byte(content, char_start);
    let byte_end = utf16_to_byte(content, char_end);
    let back = if n > 0 { before(content, byte_start, n) } else { None };
    let fwd = if m > 0 { after(content, byte_end, m) } else { None };
    combine_ranges(content, back, fwd)
}

/// Blank every `<!---` … `--->` annotation comment in `text`, replacing each span
/// with spaces byte-for-byte. Length-preserving: each span starts and ends on the
/// pure-ASCII delimiters, so every cut lands on a char boundary and all byte
/// offsets in the result match the original text. Standard `<!-- -->` comments
/// are left untouched.
///
/// The spans come from `scanner::comment_byte_ranges`, so blanking covers exactly
/// what the renderer treats as annotations: fenced-code openers and unterminated
/// `<!---` are left intact, and closer overlap is handled identically to the
/// scanner.
///
/// Rationale: sentenza's preprocessing normalizes dash runs to em dashes (and
/// collapses comma/space runs), so an annotation comment inside a paragraph comes
/// back mangled (`<!— … —>`) and can never be located in the original text —
/// blanking it out before splitting sidesteps the mismatch entirely.
fn blank_comments(text: &str) -> String {
    let ranges = crate::scanner::comment_byte_ranges(text);
    let mut out = text.to_string();
    for (start, end) in ranges {
        // Both offsets sit on ASCII delimiters, so they lie on char
        // boundaries; the replacement is the same number of bytes.
        out.replace_range(start..end, &" ".repeat(end - start));
    }
    out
}

/// Byte length of the leading `-`/`—` run in `s`.
fn dash_run_len(s: &str) -> usize {
    s.chars()
        .take_while(|&c| c == '-' || c == '—')
        .map(|c| c.len_utf8())
        .sum()
}

/// Try to match `needle` against `haystack` starting exactly at byte offset
/// `start`, tolerating sentenza's round-trippable preprocessing
/// normalizations (see `ws_flexible_find`). Returns the byte offset one past
/// the match end on success.
fn flexible_match_at(haystack: &str, needle: &str, start: usize) -> Option<usize> {
    let mut hpos = start;
    let mut npos = 0;
    while npos < needle.len() {
        let nch = needle[npos..].chars().next().unwrap();
        if nch.is_whitespace() {
            // A whitespace run in the needle matches any non-empty
            // whitespace run in the haystack (sentenza collapses \s{2,}
            // to a single space).
            npos += needle[npos..]
                .chars()
                .take_while(|c| c.is_whitespace())
                .map(|c| c.len_utf8())
                .sum::<usize>();
            let ws: usize = haystack[hpos..]
                .chars()
                .take_while(|c| c.is_whitespace())
                .map(|c| c.len_utf8())
                .sum();
            if ws == 0 {
                return None;
            }
            hpos += ws;
        } else if nch == '—' {
            // sentenza collapses a dash run ([-—]{2,}) to one em dash. An
            // em dash in the needle therefore matches either a literal em
            // dash (plus any dash-run tail) or a run of 2+ dashes starting
            // with `-`. A lone `-` is left alone by sentenza, so it never
            // matches an em dash.
            npos += '—'.len_utf8();
            match haystack[hpos..].chars().next() {
                Some('—') => {
                    hpos += '—'.len_utf8();
                    hpos += dash_run_len(&haystack[hpos..]);
                }
                Some('-') => {
                    let tail = dash_run_len(&haystack[hpos + 1..]);
                    if tail == 0 {
                        return None;
                    }
                    hpos += 1 + tail;
                }
                _ => return None,
            }
        } else if nch == ',' {
            // sentenza collapses a comma run to a single comma.
            npos += 1;
            if !haystack[hpos..].starts_with(',') {
                return None;
            }
            hpos += haystack[hpos..].bytes().take_while(|&b| b == b',').count();
        } else {
            if !haystack[hpos..].starts_with(nch) {
                return None;
            }
            npos += nch.len_utf8();
            hpos += nch.len_utf8();
        }
    }
    Some(hpos)
}

/// Find `needle` in `haystack[start_from..]`, tolerating the normalizations
/// sentenza's preprocessing applies before sentence splitting: whitespace
/// runs collapse to one space, comma runs collapse to one comma, and dash
/// runs (`--`, `---`, mixed `-`/`—`) collapse to one em dash. The returned
/// sentence text therefore won't exactly match the original paragraph text;
/// this matcher reverses each of those collapses. Normalizations that are
/// not round-trippable (German quote rewriting, CJK symbol stripping) are
/// not handled — such sentences simply fail to match.
/// Returns `(match_start, match_end)` as byte indices into `haystack`.
fn ws_flexible_find(haystack: &str, needle: &str, start_from: usize) -> Option<(usize, usize)> {
    let needle = needle.trim();
    if needle.is_empty() {
        return None;
    }

    // O(n*m) candidate scan; inputs are paragraph-sized.
    let mut start = start_from;
    loop {
        if let Some(end) = flexible_match_at(haystack, needle, start) {
            return Some((start, end));
        }
        match haystack[start..].chars().next() {
            Some(c) => start += c.len_utf8(),
            None => return None,
        }
    }
}

/// Split an already-blanked paragraph into sentences and locate each one
/// sequentially: each search starts at the previous located sentence's end,
/// so duplicated sentence text cannot re-match an earlier occurrence.
///
/// Tri-state result: `None` means some sentence failed to locate (a
/// normalization `ws_flexible_find` cannot reverse, e.g. German quote
/// rewriting) — resolution must fail rather than guess at a range;
/// `Some(vec![])` means sentenza produced no sentences (whitespace-only
/// slice); `Some(positions)` means every sentence was located. Byte ranges
/// are relative to `paragraph`.
fn located_sentences(paragraph: &str, lang: &str) -> Option<Vec<(usize, usize)>> {
    let sentences = sentenza::split_sentences(paragraph, lang);
    let mut positions = Vec::with_capacity(sentences.len());
    let mut cursor = 0;
    for sentence in &sentences {
        let (start, end) = ws_flexible_find(paragraph, sentence, cursor)?;
        positions.push((start, end));
        cursor = end;
    }
    Some(positions)
}

/// Byte range of the last N sentences before `byte_start` using sentenza.
/// Extracts the current paragraph (up to `byte_start`) and splits into
/// sentences. A paragraph that is empty after comment blanking (it held
/// only annotation comments) is skipped and the walk continues into the
/// preceding paragraph; sentence counting stays within the single paragraph
/// that first yields sentences. A prose paragraph whose sentences cannot be
/// located fails resolution outright — no highlight beats a wrong one.
fn sentences_before(content: &str, byte_start: usize, n: usize, lang: &str) -> Option<(usize, usize)> {
    // Blank the whole document up front: newlines inside block-annotation
    // bodies become spaces, so the `rfind("\n\n")` paragraph split below can
    // never land inside a comment. Blanking is byte-length-preserving, so
    // every offset computed against `blanked` is valid in `content`.
    let blanked = blank_comments(content);
    let text_before = &blanked[..byte_start];
    // `trimmed` stays anchored at content offset 0 as it shrinks, so all
    // returned offsets remain absolute.
    let mut trimmed = text_before.trim_end();

    loop {
        if trimmed.is_empty() {
            return None;
        }

        // Find the current paragraph: look for the last double-newline before the annotation
        let para_byte_start = trimmed.rfind("\n\n").map(|i| i + 2).unwrap_or(0);
        let paragraph = &trimmed[para_byte_start..];

        // A sentence that fails to locate is a normalization we cannot
        // reverse: fail resolution (no highlight) rather than skip the
        // sentence and highlight the wrong range.
        let positions = located_sentences(paragraph, lang)?;

        if positions.is_empty() {
            // Walk past only paragraphs that are truly empty after comment
            // blanking; a prose paragraph that produced no sentences must
            // not pull the highlight into an earlier paragraph.
            if !paragraph.trim().is_empty() || para_byte_start == 0 {
                return None;
            }
            trimmed = trimmed[..para_byte_start - 2].trim_end();
            continue;
        }

        // Take the last n locatable sentences (or all if fewer available).
        // Sequential location handles both sentenza's whitespace normalization
        // and duplicated sentence text.
        let take = n.min(positions.len());
        let first_start = positions[positions.len() - take].0;
        let last_end = positions[positions.len() - 1].1;

        let scope_start_byte = para_byte_start + first_start;
        let scope_end_byte = (para_byte_start + last_end).min(trimmed.len());

        return Some((scope_start_byte, scope_end_byte));
    }
}

/// Byte range of the first M sentences following `byte_end` (starting with
/// the remainder of the current sentence), limited to the current paragraph
/// and clamped to what is available. An annotation at the end of its
/// paragraph contributes nothing forward — the `\n\n` cut applies before
/// any whitespace is skipped, so resolution never jumps into the next
/// paragraph.
fn sentences_after(content: &str, byte_end: usize, m: usize, lang: &str) -> Option<(usize, usize)> {
    // Blank the whole document up front (see `sentences_before`): the
    // `find("\n\n")` paragraph cut below must not land inside a comment.
    let blanked = blank_comments(content);
    let after = &blanked[byte_end..];

    // Limit to the current paragraph FIRST, then trim within it
    let para_len = after.find("\n\n").unwrap_or(after.len());
    let para_slice = &after[..para_len];
    let start = byte_end + (para_slice.len() - para_slice.trim_start().len());
    let paragraph = para_slice.trim();
    if paragraph.is_empty() {
        return None;
    }

    let positions = located_sentences(paragraph, lang)?;
    if positions.is_empty() {
        return None;
    }
    let take = m.min(positions.len());
    let first_start = positions[0].0;
    let last_end = positions[take - 1].1;

    Some((start + first_start, start + last_end))
}

/// Resolve `Sentence(n)` scope: find the last N sentences before `char_start`.
fn resolve_sentence(content: &str, char_start: usize, n: usize, lang: &str) -> Option<(usize, usize)> {
    if n == 0 {
        return None;
    }
    let byte_start = utf16_to_byte(content, char_start);
    combine_ranges(content, sentences_before(content, byte_start, n, lang), None)
}

/// Byte range of the current paragraph + n-1 preceding paragraphs before
/// `byte_start`. Paragraphs are delimited by double newlines (`\n\n`).
fn paragraphs_before(content: &str, byte_start: usize, n: usize) -> Option<(usize, usize)> {
    let text_before = &content[..byte_start];
    let trimmed = text_before.trim_end();
    if trimmed.is_empty() {
        return None;
    }

    let scope_end_byte = trimmed.len();

    // Collect paragraph boundary positions (byte offsets right after each "\n\n")
    let mut para_boundaries: Vec<usize> = vec![0]; // start of document is always a boundary
    let mut i = 0;
    let bytes = trimmed.as_bytes();
    while i + 1 < bytes.len() {
        if bytes[i] == b'\n' && bytes[i + 1] == b'\n' {
            // Skip consecutive newlines
            let mut end = i + 2;
            while end < bytes.len() && bytes[end] == b'\n' {
                end += 1;
            }
            para_boundaries.push(end);
            i = end;
        } else {
            i += 1;
        }
    }

    // The annotation is in the last paragraph. Walk back n paragraph boundaries.
    let boundary_idx = if para_boundaries.len() >= n {
        para_boundaries.len() - n
    } else {
        0
    };
    let scope_start_byte = para_boundaries[boundary_idx];

    Some((scope_start_byte, scope_end_byte))
}

/// Byte range of the M paragraphs following `byte_end` (starting with the
/// remainder of the current paragraph), clamped to the document end.
fn paragraphs_after(content: &str, byte_end: usize, m: usize) -> Option<(usize, usize)> {
    let start = skip_leading_ws(content, byte_end);
    let text = &content[start..];
    if text.trim_end().is_empty() {
        return None;
    }

    let mut boundaries_found = 0;
    let mut end = start + text.trim_end().len();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'\n' && bytes[i + 1] == b'\n' {
            boundaries_found += 1;
            if boundaries_found >= m {
                end = start + text[..i].trim_end().len();
                break;
            }
            let mut e = i + 2;
            while e < bytes.len() && bytes[e] == b'\n' {
                e += 1;
            }
            i = e;
        } else {
            i += 1;
        }
    }

    Some((start, end))
}

/// Resolve `Paragraph(n)` scope: find the current paragraph + n-1 preceding paragraphs.
/// Paragraphs are delimited by double newlines (`\n\n`).
fn resolve_paragraph(content: &str, char_start: usize, n: usize) -> Option<(usize, usize)> {
    if n == 0 {
        return None;
    }
    let byte_start = utf16_to_byte(content, char_start);
    combine_ranges(content, paragraphs_before(content, byte_start, n), None)
}

/// Byte range of the current page + n-1 preceding pages before `byte_start`.
/// Pages are delimited by form feed (`\x0C`) characters.
///
/// Intentional fall-through: `\x0C` is Unicode whitespace, so an annotation
/// sitting alone at the very top of a page has its empty current page
/// trimmed away and resolves to the preceding page — the same behavior the
/// spec's `2\p1` example relies on for paragraphs (an annotation in an
/// otherwise-empty unit falls through to the adjacent unit).
fn pages_before(content: &str, byte_start: usize, n: usize) -> Option<(usize, usize)> {
    let text_before = &content[..byte_start];
    let trimmed = text_before.trim_end();
    if trimmed.is_empty() {
        return None;
    }

    let scope_end_byte = trimmed.len();

    // Collect form-feed boundary positions
    let mut page_boundaries: Vec<usize> = vec![0];
    for (i, b) in trimmed.bytes().enumerate() {
        if b == b'\x0C' {
            page_boundaries.push(i + 1); // byte after the form feed
        }
    }

    let boundary_idx = if page_boundaries.len() >= n {
        page_boundaries.len() - n
    } else {
        0
    };
    let scope_start_byte = page_boundaries[boundary_idx];

    Some((scope_start_byte, scope_end_byte))
}

/// Byte range of the M pages following `byte_end` (starting with the
/// remainder of the current page), clamped to the document end.
fn pages_after(content: &str, byte_end: usize, m: usize) -> Option<(usize, usize)> {
    let start = skip_leading_ws(content, byte_end);
    let text = &content[start..];
    if text.trim_end().is_empty() {
        return None;
    }

    let mut boundaries_found = 0;
    let mut end = start + text.trim_end().len();
    for (i, b) in text.bytes().enumerate() {
        if b == b'\x0C' {
            boundaries_found += 1;
            if boundaries_found >= m {
                end = start + text[..i].trim_end().len();
                break;
            }
        }
    }

    Some((start, end))
}

/// Resolve `Page(n)` scope: find pages delimited by form feed (`\x0C`) characters.
fn resolve_page(content: &str, char_start: usize, n: usize) -> Option<(usize, usize)> {
    if n == 0 {
        return None;
    }
    let byte_start = utf16_to_byte(content, char_start);
    combine_ranges(content, pages_before(content, byte_start, n), None)
}

/// Resolve `Document` scope: the entire file.
fn resolve_document(content: &str) -> Option<(usize, usize)> {
    if content.is_empty() {
        return None;
    }
    Some((0, utf16_len(content)))
}

/// The ATX heading level of a markdown line (1-6), or None. Per CommonMark,
/// at most 3 leading spaces are allowed; 4+ spaces or a tab make the line
/// indented code, not a heading.
fn heading_level(line: &str) -> Option<u8> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let trimmed = &line[indent..];
    if trimmed.starts_with('\t') {
        return None;
    }
    let hashes = trimmed.chars().take_while(|&c| c == '#').count();
    if (1..=6).contains(&hashes) {
        let rest = &trimmed[hashes..];
        if rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t') {
            return Some(hashes as u8);
        }
    }
    None
}

/// Resolve `Section` scope: from the nearest heading at-or-before the
/// annotation to just before the next heading of equal or higher level
/// (trimmed of trailing whitespace), or EOF. With no preceding heading the
/// section clamps to the document start and any heading terminates it.
/// Headings inside fenced code blocks are ignored.
fn resolve_section(content: &str, char_start: usize) -> Option<(usize, usize)> {
    let byte_start = utf16_to_byte(content, char_start);
    let fenced = crate::scanner::find_fenced_ranges(content);

    // Collect heading lines as (line_start_byte, level)
    let mut headings: Vec<(usize, u8)> = Vec::new();
    let mut offset = 0usize;
    for line in content.split('\n') {
        if !crate::scanner::is_in_fenced_range(offset, &fenced) {
            if let Some(level) = heading_level(line) {
                headings.push((offset, level));
            }
        }
        offset += line.len() + 1;
    }

    // Nearest heading at-or-before the annotation; without one, the section
    // is the document preamble (level 7 = terminated by any heading).
    let (sec_start, level) = headings
        .iter()
        .rev()
        .find(|(pos, _)| *pos <= byte_start)
        .copied()
        .unwrap_or((0, 7));

    let sec_end = headings
        .iter()
        .find(|(pos, lvl)| *pos > sec_start && *lvl <= level)
        .map(|&(pos, _)| pos)
        .unwrap_or(content.len());

    let end_trimmed = content[..sec_end].trim_end().len();
    if end_trimmed <= sec_start {
        return None;
    }
    Some((
        utf16_len(&content[..sec_start]),
        utf16_len(&content[..end_trimmed]),
    ))
}

/// Resolve `Anchor("text")` scope: find the anchor text before the annotation.
///
/// The search skips annotation comments (#16): an annotation that quotes the
/// anchor in its own header or body is not what the reader pointed at, so the
/// document is searched in gaps between comments, latest gap first. Comment
/// spans come from `scanner::comment_byte_ranges()` so this agrees with
/// `blank_comments()` on what counts as an annotation.
fn resolve_anchor(content: &str, char_start: usize, anchor: &str) -> Option<(usize, usize)> {
    if anchor.is_empty() {
        return None;
    }
    let byte_start = utf16_to_byte(content, char_start);
    let comments = crate::scanner::comment_byte_ranges(content);

    let mut seg_end = byte_start;
    for &(c_start, c_end) in comments.iter().rev().filter(|(s, _)| *s < byte_start) {
        let seg_start = c_end.min(seg_end);
        if let Some(rel) = content[seg_start..seg_end].rfind(anchor) {
            return Some(to_utf16_range(content, seg_start + rel, anchor.len()));
        }
        seg_end = c_start;
    }
    let pos = content[..seg_end].rfind(anchor)?;
    Some(to_utf16_range(content, pos, anchor.len()))
}

/// Convert a byte range to UTF-16 offsets.
fn to_utf16_range(content: &str, byte_start: usize, byte_len: usize) -> (usize, usize) {
    (
        utf16_len(&content[..byte_start]),
        utf16_len(&content[..byte_start + byte_len]),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UTF-16 offset of the first occurrence of `needle`, i.e. the offset shape
    /// `resolve_scope_range` expects. `str::find` returns bytes, which only
    /// agrees on ASCII content.
    fn utf16_pos_of(content: &str, needle: &str) -> usize {
        utf16_len(&content[..content.find(needle).unwrap()])
    }

    /// UTF-16 offset of the last occurrence of `needle`, i.e. the offset shape
    /// `resolve_scope_range` expects. `str::rfind` returns bytes, which only
    /// agrees on ASCII content.
    fn utf16_pos_of_last(content: &str, needle: &str) -> usize {
        utf16_len(&content[..content.rfind(needle).unwrap()])
    }

    #[test]
    fn utf16_pos_of_last_matches_resolver_offsets() {
        let content = "写我金庭馆，解驾玄都房。\n\n<!--- app\n\\p\n---\n「写我金庭馆」\n--->\n\n<!--- cf\n^\"写我金庭馆\"\n--->";
        assert_eq!(utf16_pos_of_last(content, "<!---"), 45);
        assert_ne!(content.rfind("<!---").unwrap(), 45); // byte != UTF-16 here
    }

    // ── Words scope ──

    #[test]
    fn words_1_single_preceding_word() {
        let content = "hello <!-- n: _ | note -->";
        let char_start = 6;
        let result = resolve_scope_range(content, char_start, char_start, &Scope::Words(1), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((0, 5))); // "hello"
    }

    #[test]
    fn words_2_two_preceding_words() {
        // "the quick brown fox <!-- ... -->"
        //                ^^^^^^^^^ "brown fox" = offsets 10..19
        let content = "the quick brown fox <!-- n: __ | note -->";
        let char_start = 20; // position of '<'
        let result = resolve_scope_range(content, char_start, char_start, &Scope::Words(2), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((10, 19))); // "brown fox"
    }

    #[test]
    fn words_3_three_preceding_words() {
        let content = "the quick brown fox <!-- n: ___ | note -->";
        let char_start = 20;
        let result = resolve_scope_range(content, char_start, char_start, &Scope::Words(3), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((4, 19))); // "quick brown fox"
    }

    #[test]
    fn words_more_than_available() {
        // Only 2 words but requesting 5 — should highlight all available
        let content = "brown fox <!-- n: | note -->";
        let char_start = 10;
        let result = resolve_scope_range(content, char_start, char_start, &Scope::Words(5), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((0, 9))); // "brown fox"
    }

    #[test]
    fn words_with_cjk() {
        // CJK: 你好 世界 — 2 words, each 2 UTF-16 units
        let content = "你好 世界 <!-- n: __ | note -->";
        let char_start = 5; // 你(1) 好(1) space(1) 世(1) 界(1) = 5 UTF-16 units, then space before <!--
        let result = resolve_scope_range(content, char_start, char_start, &Scope::Words(1), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((3, 5))); // "世界"
    }

    #[test]
    fn words_no_preceding_text() {
        let content = "<!-- n: _ | note -->";
        let char_start = 0;
        let result = resolve_scope_range(content, char_start, char_start, &Scope::Words(1), "en", ResolutionMode::Backward);
        assert_eq!(result, None);
    }

    #[test]
    fn words_only_whitespace_before() {
        let content = "   <!-- n: _ | note -->";
        let char_start = 3;
        let result = resolve_scope_range(content, char_start, char_start, &Scope::Words(1), "en", ResolutionMode::Backward);
        assert_eq!(result, None);
    }

    // ── Sentence scope ──

    #[test]
    fn sentence_single_sentence() {
        let content = "The cat sat on the mat.<!-- n: | note -->";
        let char_start = 23;
        let result = resolve_scope_range(content, char_start, char_start, &Scope::Sentence(1), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((0, 23))); // "The cat sat on the mat."
    }

    #[test]
    fn sentence_last_of_multiple_sentences() {
        let content = "The dog ran. The cat sat.<!-- n: | note -->";
        let char_start = 25;
        let result = resolve_scope_range(content, char_start, char_start, &Scope::Sentence(1), "en", ResolutionMode::Backward);
        // Should highlight "The cat sat." (last sentence)
        assert_eq!(result, Some((13, 25)));
    }

    #[test]
    fn sentence_two_of_multiple() {
        let content = "First one. The dog ran. The cat sat.<!-- n: \\ss | note -->";
        let char_start = 36;
        let result = resolve_scope_range(content, char_start, char_start, &Scope::Sentence(2), "en", ResolutionMode::Backward);
        // Should highlight "The dog ran. The cat sat."
        assert_eq!(result, Some((11, 36)));
    }

    #[test]
    fn sentence_more_than_available() {
        let content = "The dog ran. The cat sat.<!-- n: \\sss | note -->";
        let char_start = 25;
        let result = resolve_scope_range(content, char_start, char_start, &Scope::Sentence(3), "en", ResolutionMode::Backward);
        // Only 2 sentences available — should highlight both
        assert_eq!(result, Some((0, 25)));
    }

    #[test]
    fn sentence_mid_sentence() {
        // Annotation is in the middle of a sentence
        let content = "The dog ran. The cat sat<!-- n: | note --> on the mat.";
        let char_start = 25;
        let result = resolve_scope_range(content, char_start, char_start, &Scope::Sentence(1), "en", ResolutionMode::Backward);
        // Should highlight "The cat sat" (partial sentence before annotation)
        assert_eq!(result, Some((13, 25)));
    }

    #[test]
    fn sentence_no_preceding_text() {
        let content = "<!-- n: | note -->";
        let char_start = 0;
        let result = resolve_scope_range(content, char_start, char_start, &Scope::Sentence(1), "en", ResolutionMode::Backward);
        assert_eq!(result, None);
    }

    // ── Paragraph scope ──

    #[test]
    fn paragraph_1_current_paragraph() {
        let content = "First paragraph.\n\nSecond paragraph text.<!-- n: \\p | note -->";
        // "First paragraph.\n\nSecond paragraph text." = 18 + 22 = 40 chars
        let char_start = 40;
        let result = resolve_scope_range(content, char_start, char_start, &Scope::Paragraph(1), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((18, 40))); // "Second paragraph text."
    }

    #[test]
    fn paragraph_2_current_and_preceding() {
        let content = "First para.\n\nSecond para.\n\nThird para.<!-- n: \\pp | note -->";
        let char_start = 38;
        let result = resolve_scope_range(content, char_start, char_start, &Scope::Paragraph(2), "en", ResolutionMode::Backward);
        // Should include "Second para.\n\nThird para."
        assert_eq!(result, Some((13, 38)));
    }

    #[test]
    fn paragraph_more_than_available() {
        let content = "Only paragraph.<!-- n: \\ppp | note -->";
        let char_start = 15;
        let result = resolve_scope_range(content, char_start, char_start, &Scope::Paragraph(3), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((0, 15))); // "Only paragraph."
    }

    #[test]
    fn paragraph_no_preceding_text() {
        let content = "<!-- n: \\p | note -->";
        let char_start = 0;
        let result = resolve_scope_range(content, char_start, char_start, &Scope::Paragraph(1), "en", ResolutionMode::Backward);
        assert_eq!(result, None);
    }

    // ── Page scope ──

    #[test]
    fn page_1_current_page() {
        // \x0C is form feed (page break)
        let content = "Page one.\x0CPage two text.<!-- n: \\f | note -->";
        let char_start = 25;
        let result = resolve_scope_range(content, char_start, char_start, &Scope::Page(1), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((10, 25))); // "Page two text."
    }

    #[test]
    fn page_2_current_and_preceding() {
        let content = "Page one.\x0CPage two.\x0CPage three.<!-- n: | note -->";
        let char_start = 31;
        let result = resolve_scope_range(content, char_start, char_start, &Scope::Page(2), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((10, 31))); // "Page two.\x0CPage three."
    }

    #[test]
    fn page_no_form_feed() {
        // No form feed — treat entire text as one page
        let content = "All one page.<!-- n: \\f | note -->";
        let char_start = 14;
        let result = resolve_scope_range(content, char_start, char_start, &Scope::Page(1), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((0, 14)));
    }

    // ── Page/paragraph boundary fall-through (intentional, locked) ──

    #[test]
    fn page_annotation_at_top_of_page_falls_through_to_previous() {
        // \x0C is whitespace: an annotation alone at the top of page 2 has an
        // empty current page, so \f falls through to page 1 — mirroring the
        // paragraph behavior the spec's 2\p1 example relies on.
        let content = "One.\x0C<!--- n: \\f | x --->";
        let ann = utf16_pos_of(content, "<!---");
        let result = resolve_scope_range(content, ann, utf16_len(content), &Scope::Page(1), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((0, 4))); // "One."
    }

    #[test]
    fn page_forward_just_before_form_feed_falls_through_to_next() {
        let content = "One.<!--- n: 0\\f1 | x --->\x0CTwo.\x0CThree.";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- n: 0\\f1 | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::AsymPage(0, 1), "en", ResolutionMode::Backward);
        let start = content.find("Two.").unwrap();
        assert_eq!(result, Some((start, start + 4))); // next page, not beyond
    }

    #[test]
    fn paragraph_annotation_own_paragraph_falls_through_to_previous() {
        let content = "Para A.\n\n<!--- n: \\p | x --->";
        let ann = utf16_pos_of(content, "<!---");
        let result = resolve_scope_range(content, ann, utf16_len(content), &Scope::Paragraph(1), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((0, 7))); // "Para A."
    }

    // ── Anchor scope ──

    #[test]
    fn anchor_found() {
        let content = "The term anuttara appears in this text.<!-- n: ^\"anuttara\" | note -->";
        let char_start = 39;
        let result = resolve_scope_range(
            content, char_start, char_start,
            &Scope::Anchor("anuttara".to_string()), "en", ResolutionMode::Backward,
        );
        assert_eq!(result, Some((9, 17))); // "anuttara" at offset 9..17
    }

    #[test]
    fn anchor_skips_match_inside_earlier_annotation_body() {
        let content = "alpha beta gamma.\n\n<!--- n | quoting beta here --->\n\n<!--- cf ^\"beta\" | x --->";
        let char_start = utf16_pos_of_last(content, "<!---");
        let result = resolve_scope_range(
            content, char_start, char_start,
            &Scope::Anchor("beta".to_string()), "en", ResolutionMode::Backward,
        );
        assert_eq!(result, Some((6, 10))); // "beta" in the prose, not the earlier body
    }

    #[test]
    fn anchor_skips_same_anchor_in_earlier_annotation_header() {
        let content = "alpha beta gamma.\n\n<!--- app ^\"beta\" | quoting x --->\n\n<!--- cf ^\"beta\" --->";
        let char_start = utf16_pos_of_last(content, "<!---");
        let result = resolve_scope_range(
            content, char_start, char_start,
            &Scope::Anchor("beta".to_string()), "en", ResolutionMode::Backward,
        );
        assert_eq!(result, Some((6, 10))); // prose "beta", not the earlier header
    }

    #[test]
    fn anchor_only_inside_annotations_returns_none() {
        let content = "alpha gamma.\n\n<!--- n | beta here --->\n\n<!--- cf ^\"beta\" --->";
        let char_start = utf16_pos_of_last(content, "<!---");
        let result = resolve_scope_range(
            content, char_start, char_start,
            &Scope::Anchor("beta".to_string()), "en", ResolutionMode::Backward,
        );
        assert_eq!(result, None); // no highlight beats a wrong one
    }

    #[test]
    fn anchor_issue_16_cjk_block_repro() {
        let content = "写我金庭馆，解驾玄都房。\n\n<!--- app\n\\p\n---\n「写我金庭馆」\n--->\n\n<!--- cf\n^\"写我金庭馆\"\n--->";
        let char_start = utf16_pos_of_last(content, "<!---");
        let result = resolve_scope_range(
            content, char_start, char_start,
            &Scope::Anchor("写我金庭馆".to_string()), "en", ResolutionMode::Backward,
        );
        assert_eq!(result, Some((0, 5))); // the verse line, not the app body
    }

    #[test]
    fn anchor_backward_search_stops_at_hovered_annotation_cjk() {
        let content = "写我金庭馆，解驾玄都房。\n\n<!--- cf ^\"玄都\" --->\n\n玄都再现。";
        let char_start = utf16_pos_of_last(content, "<!---");
        let result = resolve_scope_range(
            content, char_start, char_start,
            &Scope::Anchor("玄都".to_string()), "en", ResolutionMode::Backward,
        );
        assert_eq!(result, Some((8, 10))); // the first-line occurrence, before the hovered comment
    }

    #[test]
    fn anchor_with_leading_whitespace_does_not_straddle_comment() {
        let content = "x<!--- n | 注 --->  bar.\n\n<!--- cf ^\"   bar\" --->";
        let char_start = utf16_pos_of_last(content, "<!---");
        let result = resolve_scope_range(
            content, char_start, char_start,
            &Scope::Anchor("   bar".to_string()), "en", ResolutionMode::Backward,
        );
        assert_eq!(result, None); // the comment opener is not blanked into spaces
    }

    #[test]
    fn anchor_matches_inside_fenced_code_and_standard_comments() {
        // A `<!---` inside a fence is not an annotation, so the text stays searchable.
        let fenced = "```\n<!--- x ---> beta in fence\n```\n\n<!--- cf ^\"beta\" --->";
        let char_start = utf16_pos_of_last(fenced, "<!---");
        let expected = fenced.find("beta").unwrap();
        assert_eq!(
            resolve_scope_range(fenced, char_start, char_start, &Scope::Anchor("beta".to_string()), "en", ResolutionMode::Backward),
            Some((expected, expected + 4)),
        );

        // Standard `<!-- -->` comments are not annotations either.
        let standard = "<!-- beta in a standard comment -->\n\n<!--- cf ^\"beta\" --->";
        let char_start = utf16_pos_of_last(standard, "<!---");
        let expected = standard.find("beta").unwrap();
        assert_eq!(
            resolve_scope_range(standard, char_start, char_start, &Scope::Anchor("beta".to_string()), "en", ResolutionMode::Backward),
            Some((expected, expected + 4)),
        );
    }

    #[test]
    fn anchor_not_found() {
        let content = "No match here.<!-- n: ^\"missing\" | note -->";
        let char_start = 15;
        let result = resolve_scope_range(
            content, char_start, char_start,
            &Scope::Anchor("missing".to_string()), "en", ResolutionMode::Backward,
        );
        assert_eq!(result, None);
    }

    // ── Document scope ──

    #[test]
    fn document_whole_file() {
        let content = "First paragraph.\n\nSecond paragraph.<!--- n: \\d | note --->\n\nThird.";
        let ann = utf16_pos_of(content, "<!---");
        let result = resolve_scope_range(content, ann, ann + 22, &Scope::Document, "en", ResolutionMode::Backward);
        assert_eq!(result, Some((0, content.len())));
    }

    #[test]
    fn document_utf16_cjk() {
        // 你好世界 = 4 UTF-16 units; total = 4 + 22 comment chars
        let content = "你好世界<!--- llm \\d | 总结 --->";
        let result = resolve_scope_range(content, 4, 25, &Scope::Document, "en", ResolutionMode::Backward);
        let expected_len = content.chars().map(|c| c.len_utf16()).sum::<usize>();
        assert_eq!(result, Some((0, expected_len)));
    }

    // ── Section scope ──

    #[test]
    fn section_basic() {
        let content = "## Methods\n\nSome methodology text here.\n\n<!--- n: \\h | note --->\n\n## Results\n\nMore.";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- n: \\h | note --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::Section, "en", ResolutionMode::Backward);
        // From the start of "## Methods" up to (trimmed) just before "## Results"
        assert_eq!(result, Some((0, ann_end)));
    }

    #[test]
    fn section_nearest_subheading() {
        let content = "## Methods\n\n### Detail\n\nDetail text.<!--- n: \\h | x --->\n\n## Results";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- n: \\h | x --->".len();
        let start = content.find("### Detail").unwrap();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::Section, "en", ResolutionMode::Backward);
        assert_eq!(result, Some((start, ann_end)));
    }

    #[test]
    fn section_spans_lower_level_headings() {
        let content = "# Top\n\nIntro.<!--- n: \\h | x --->\n\n## Sub\n\nSub text.\n\n# Next";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- n: \\h | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::Section, "en", ResolutionMode::Backward);
        // Section of "# Top" runs through "## Sub" (lower level) up to "# Next"
        let expected_end = content.find("\n\n# Next").unwrap();
        assert_eq!(result, Some((0, expected_end)));
    }

    #[test]
    fn section_no_preceding_heading_clamps_to_doc_start() {
        let content = "Preamble text.<!--- n: \\h | x --->\n\n# First\n\nBody.";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- n: \\h | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::Section, "en", ResolutionMode::Backward);
        assert_eq!(result, Some((0, ann_end)));
    }

    #[test]
    fn section_extends_to_eof() {
        let content = "## Last\n\nFinal text.<!--- n: \\h | x --->\n";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- n: \\h | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::Section, "en", ResolutionMode::Backward);
        assert_eq!(result, Some((0, ann_end)));
    }

    #[test]
    fn section_ignores_heading_in_code_fence() {
        let content = "## Real\n\ntext<!--- n: \\h | x --->\n\n```\n# fenced\n```\n\n## Next";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- n: \\h | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::Section, "en", ResolutionMode::Backward);
        // Section ends just before "## Next" (trimmed), running through the fence
        let expected_end = content.rfind("\n\n## Next").unwrap();
        assert_eq!(result, Some((0, expected_end)));
    }

    #[test]
    fn section_ignores_indented_code_hash_line() {
        // 4-space-indented lines are code, not ATX headings (CommonMark)
        let content = "## Real\n\ntext<!--- n: \\h | x --->\n\n    # indented code comment\n\nmore text\n\n## Next";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- n: \\h | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::Section, "en", ResolutionMode::Backward);
        let expected_end = content.rfind("\n\n## Next").unwrap();
        assert_eq!(result, Some((0, expected_end)));
    }

    #[test]
    fn heading_up_to_three_spaces_indent_ok() {
        assert_eq!(heading_level("   ## ok"), Some(2));
        assert_eq!(heading_level("    ## code"), None);
        assert_eq!(heading_level("\t# tab code"), None);
        assert_eq!(heading_level("# plain"), Some(1));
    }

    #[test]
    fn section_utf16_cjk() {
        let content = "## 标题\n\n你好世界<!--- n: \\h | 注 --->\n\n## 下节";
        let ann_utf16: usize = content[..content.find("<!---").unwrap()]
            .chars().map(|c| c.len_utf16()).sum();
        let comment_utf16: usize = "<!--- n: \\h | 注 --->".chars().map(|c| c.len_utf16()).sum();
        let result = resolve_scope_range(content, ann_utf16, ann_utf16 + comment_utf16, &Scope::Section, "en", ResolutionMode::Backward);
        assert_eq!(result, Some((0, ann_utf16 + comment_utf16)));
    }

    // ── Forward sentence stays in the current paragraph ──

    #[test]
    fn forward_sentence_at_paragraph_end_contributes_nothing() {
        let content = "A one. <!--- n: 0\\s1 | x --->\n\nNext para sentence.";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- n: 0\\s1 | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::AsymSentence(0, 1), "en", ResolutionMode::Backward);
        assert_eq!(result, None);
    }

    #[test]
    fn asym_sentence_at_paragraph_end_backward_only() {
        let content = "A one. <!--- n: 1\\s1 | x --->\n\nNext para sentence.";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- n: 1\\s1 | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::AsymSentence(1, 1), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((0, 6))); // "A one." — forward side empty
    }

    // ── Duplicated sentence text (sequential location) ──

    #[test]
    fn duplicate_sentences_backward() {
        let content = "Stop now. Stop now.<!--- n: \\ss | x --->";
        let ann = utf16_pos_of(content, "<!---");
        let result = resolve_scope_range(content, ann, utf16_len(content), &Scope::Sentence(2), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((0, 19))); // both occurrences, not a re-match of the first
    }

    #[test]
    fn duplicate_sentences_forward() {
        let content = "Intro. <!--- n: 0\\s2 | x ---> Stop now. Stop now.";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- n: 0\\s2 | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::AsymSentence(0, 2), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((30, 49)));
    }

    #[test]
    fn duplicate_sentence_backward_single() {
        // \s over a paragraph whose last sentence duplicates an earlier one
        let content = "Stop now. Middle bit. Stop now.<!--- n: \\s | x --->";
        let ann = utf16_pos_of(content, "<!---");
        let result = resolve_scope_range(content, ann, utf16_len(content), &Scope::Sentence(1), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((22, 31))); // the second "Stop now.", not the first
    }

    // ── ResolutionMode parsing ──

    #[test]
    fn resolution_mode_from_str_strict() {
        assert_eq!(ResolutionMode::from_str("backward"), Some(ResolutionMode::Backward));
        assert_eq!(ResolutionMode::from_str("bidirectional"), Some(ResolutionMode::Bidirectional));
        assert_eq!(ResolutionMode::from_str("Bidirectional"), None);
        assert_eq!(ResolutionMode::from_str("bidi"), None);
        assert_eq!(ResolutionMode::from_str(""), None);
    }

    // ── Bidirectional mode ──

    #[test]
    fn bidirectional_words() {
        let content = "alpha beta <!--- x ---> gamma delta";
        let result = resolve_scope_range(content, 11, 23, &Scope::Words(1), "en", ResolutionMode::Bidirectional);
        assert_eq!(result, Some((6, 29))); // "beta" + "gamma"
    }

    #[test]
    fn bidirectional_equals_symmetric_asym() {
        let content = "one two three <!--- x ---> four five six";
        let bidi = resolve_scope_range(content, 14, 26, &Scope::Words(2), "en", ResolutionMode::Bidirectional);
        let asym = resolve_scope_range(content, 14, 26, &Scope::AsymWords(2, 2), "en", ResolutionMode::Backward);
        assert_eq!(bidi, asym);
        assert!(bidi.is_some());
    }

    #[test]
    fn bidirectional_paragraph() {
        let content = "Para A.\n\nPara B.\n\n<!--- x --->\n\nPara C.\n\nPara D.";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- x --->".len();
        let bidi = resolve_scope_range(content, ann, ann_end, &Scope::Paragraph(1), "en", ResolutionMode::Bidirectional);
        let b_start = content.find("Para B.").unwrap();
        let c_end = content.find("Para C.").unwrap() + "Para C.".len();
        assert_eq!(bidi, Some((b_start, c_end)));
    }

    #[test]
    fn bidirectional_sentence() {
        let content = "First one. Second two. <!--- x ---> Third three. Fourth four.";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- x --->".len();
        let bidi = resolve_scope_range(content, ann, ann_end, &Scope::Sentence(1), "en", ResolutionMode::Bidirectional);
        let asym = resolve_scope_range(content, ann, ann_end, &Scope::AsymSentence(1, 1), "en", ResolutionMode::Backward);
        assert_eq!(bidi, asym);
        let back_start = content.find("Second two.").unwrap();
        let fwd_end = content.find("Third three.").unwrap() + "Third three.".len();
        assert_eq!(bidi, Some((back_start, fwd_end)));
    }

    #[test]
    fn bidirectional_page() {
        let content = "One.\x0CTwo.<!--- x ---> more.\x0CThree.\x0CFour.";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- x --->".len();
        let bidi = resolve_scope_range(content, ann, ann_end, &Scope::Page(1), "en", ResolutionMode::Bidirectional);
        // backward: "Two." on the current page; forward: " more." to the next form feed
        let back_start = content.find("Two.").unwrap();
        let fwd_end = content.find(" more.").unwrap() + " more.".len();
        assert_eq!(bidi, Some((back_start, fwd_end)));
    }

    #[test]
    fn asym_page_forward_clamps_to_eof() {
        let content = "One.\x0CTwo.<!--- n: 0\\f9 | x ---> rest of page.";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- n: 0\\f9 | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::AsymPage(0, 9), "en", ResolutionMode::Backward);
        let start = content.find("rest of page.").unwrap();
        assert_eq!(result, Some((start, content.len())));
    }

    #[test]
    fn asym_words_backward_clamps_to_doc_start() {
        // 2 words available, 9 requested — clamp to document start
        let content = "alpha beta <!--- n: 9_1 | x ---> gamma";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- n: 9_1 | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::AsymWords(9, 1), "en", ResolutionMode::Backward);
        let fwd_end = content.find("gamma").unwrap() + "gamma".len();
        assert_eq!(result, Some((0, fwd_end)));
    }

    #[test]
    fn bidirectional_does_not_affect_anchor() {
        let content = "The term anuttara appears.<!--- x --->";
        let backward = resolve_scope_range(content, 26, 38, &Scope::Anchor("anuttara".to_string()), "en", ResolutionMode::Backward);
        let bidi = resolve_scope_range(content, 26, 38, &Scope::Anchor("anuttara".to_string()), "en", ResolutionMode::Bidirectional);
        assert_eq!(backward, bidi);
        assert!(backward.is_some());
    }

    #[test]
    fn backward_mode_words_unchanged() {
        let content = "alpha beta <!--- x ---> gamma delta";
        let result = resolve_scope_range(content, 11, 23, &Scope::Words(1), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((6, 10))); // "beta" only
    }

    // ── Asymmetric words ──

    #[test]
    fn asym_words_before_and_after() {
        let content = "alpha beta <!--- n: 2_1 | x ---> gamma delta";
        let ann = 11;
        let ann_end = 32;
        let result = resolve_scope_range(content, ann, ann_end, &Scope::AsymWords(2, 1), "en", ResolutionMode::Backward);
        // "alpha beta" backward + "gamma" forward
        assert_eq!(result, Some((0, 38)));
    }

    #[test]
    fn asym_words_forward_only() {
        let content = "alpha beta <!--- n: 0_1 | x ---> gamma delta";
        let result = resolve_scope_range(content, 11, 32, &Scope::AsymWords(0, 1), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((33, 38))); // "gamma"
    }

    #[test]
    fn asym_words_backward_only() {
        let content = "alpha beta <!--- n: 2_0 | x ---> gamma delta";
        let result = resolve_scope_range(content, 11, 32, &Scope::AsymWords(2, 0), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((0, 10))); // "alpha beta"
    }

    #[test]
    fn asym_words_zero_zero() {
        let content = "alpha <!--- x ---> beta";
        let result = resolve_scope_range(content, 6, 18, &Scope::AsymWords(0, 0), "en", ResolutionMode::Backward);
        assert_eq!(result, None);
    }

    #[test]
    fn asym_words_forward_clamps_to_eof() {
        let content = "alpha beta <!--- n: 0_5 | x ---> gamma delta";
        let result = resolve_scope_range(content, 11, 32, &Scope::AsymWords(0, 5), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((33, 44))); // "gamma delta" — all that's available
    }

    #[test]
    fn asym_words_no_text_after() {
        let content = "alpha beta <!--- n: 1_1 | x --->";
        let result = resolve_scope_range(content, 11, 32, &Scope::AsymWords(1, 1), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((6, 10))); // backward "beta" only; forward side empty
    }

    // ── Asymmetric paragraphs ──

    #[test]
    fn asym_paragraph_spec_example() {
        // Spec: `2\p1` targets A and B above, plus one paragraph below
        let content = "Paragraph A.\n\nParagraph B.\n\n<!--- n: 2\\p1 | x --->\n\nParagraph C.\n\nParagraph D.";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- n: 2\\p1 | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::AsymParagraph(2, 1), "en", ResolutionMode::Backward);
        let c_end = content.find("Paragraph C.").unwrap() + "Paragraph C.".len();
        assert_eq!(result, Some((0, c_end)));
    }

    #[test]
    fn asym_paragraph_forward_only() {
        let content = "Paragraph A.\n\n<!--- n: 0\\p2 | x --->\n\nParagraph C.\n\nParagraph D.\n\nParagraph E.";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- n: 0\\p2 | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::AsymParagraph(0, 2), "en", ResolutionMode::Backward);
        let c_start = content.find("Paragraph C.").unwrap();
        let d_end = content.find("Paragraph D.").unwrap() + "Paragraph D.".len();
        assert_eq!(result, Some((c_start, d_end)));
    }

    #[test]
    fn asym_paragraph_backward_only() {
        let content = "Paragraph A.\n\nParagraph B.\n\n<!--- n: 2\\p0 | x --->\n\nParagraph C.";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- n: 2\\p0 | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::AsymParagraph(2, 0), "en", ResolutionMode::Backward);
        let b_end = content.find("Paragraph B.").unwrap() + "Paragraph B.".len();
        assert_eq!(result, Some((0, b_end)));
    }

    #[test]
    fn asym_paragraph_forward_clamps_to_eof() {
        let content = "A.\n\n<!--- n: 0\\p9 | x --->\n\nOnly one after.";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- n: 0\\p9 | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::AsymParagraph(0, 9), "en", ResolutionMode::Backward);
        let start = content.find("Only one after.").unwrap();
        assert_eq!(result, Some((start, content.len())));
    }

    #[test]
    fn asym_paragraph_mid_paragraph_forward_rest() {
        // Annotation mid-paragraph: forward 1 = rest of the current paragraph
        let content = "Before text <!--- n: 0\\p1 | x ---> rest of paragraph.\n\nNext para.";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- n: 0\\p1 | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::AsymParagraph(0, 1), "en", ResolutionMode::Backward);
        let start = content.find("rest of").unwrap();
        let end = content.find("rest of paragraph.").unwrap() + "rest of paragraph.".len();
        assert_eq!(result, Some((start, end)));
    }

    // ── Asymmetric pages ──

    #[test]
    fn asym_page_before_and_after() {
        let content = "One.\x0CTwo.<!--- n: 1\\f1 | x ---> more.\x0CThree.\x0CFour.";
        let ann = 9;
        let ann_end = ann + "<!--- n: 1\\f1 | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::AsymPage(1, 1), "en", ResolutionMode::Backward);
        // backward: "Two." (5..9); forward: " more." to the next form feed
        let fwd_end = content.find(" more.").unwrap() + " more.".len();
        assert_eq!(result, Some((5, fwd_end)));
    }

    #[test]
    fn asym_page_forward_two() {
        let content = "One.\x0CTwo.<!--- n: 0\\f2 | x ---> more.\x0CThree.\x0CFour.";
        let ann = 9;
        let ann_end = ann + "<!--- n: 0\\f2 | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::AsymPage(0, 2), "en", ResolutionMode::Backward);
        let start = content.find("more.").unwrap();
        let end = content.find("Three.").unwrap() + "Three.".len();
        assert_eq!(result, Some((start, end)));
    }

    #[test]
    fn asym_page_spec_backward_only() {
        // Spec: `2\f0` — 2 pages before, 0 after
        let content = "One.\x0CTwo.<!--- n: 2\\f0 | x --->\x0CThree.";
        let ann = 9;
        let ann_end = ann + "<!--- n: 2\\f0 | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::AsymPage(2, 0), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((0, 9))); // "One.\x0CTwo."
    }

    // ── Asymmetric sentences ──

    #[test]
    fn asym_sentence_before_and_after() {
        let content = "First one. Second two. <!--- n: 1\\s1 | x ---> Third three. Fourth four.";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- n: 1\\s1 | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::AsymSentence(1, 1), "en", ResolutionMode::Backward);
        let back_start = content.find("Second two.").unwrap();
        let fwd_end = content.find("Third three.").unwrap() + "Third three.".len();
        assert_eq!(result, Some((back_start, fwd_end)));
    }

    #[test]
    fn asym_sentence_spec_forward_only() {
        // Spec: `0\s2` — 0 sentences before, 2 after (forward only)
        let content = "First one. Second two. <!--- n: 0\\s2 | x ---> Third three. Fourth four.";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- n: 0\\s2 | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::AsymSentence(0, 2), "en", ResolutionMode::Backward);
        let start = content.find("Third three.").unwrap();
        assert_eq!(result, Some((start, content.len())));
    }

    #[test]
    fn asym_sentence_forward_clamps_to_paragraph() {
        let content = "A one. <!--- n: 0\\s5 | x ---> B two. C three.\n\nNew paragraph sentence.";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- n: 0\\s5 | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::AsymSentence(0, 5), "en", ResolutionMode::Backward);
        let start = content.find("B two.").unwrap();
        let end = content.find("C three.").unwrap() + "C three.".len();
        assert_eq!(result, Some((start, end)));
    }

    #[test]
    fn asym_sentence_forward_double_spaces() {
        // The sentenza whitespace pitfall applies to forward resolution too
        let content = "Intro. <!--- n: 0\\s1 | x ---> Forward  has  double  spaces. Tail.";
        let ann = utf16_pos_of(content, "<!---");
        let ann_end = ann + "<!--- n: 0\\s1 | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::AsymSentence(0, 1), "en", ResolutionMode::Backward);
        let start = content.find("Forward").unwrap();
        let end = content.find("spaces.").unwrap() + "spaces.".len();
        assert_eq!(result, Some((start, end)));
    }

    // ── Sentence scope with whitespace normalization ──

    #[test]
    fn sentence_with_double_spaces() {
        // Double spaces (common in LaTeX paste) caused find() to fail because sentenza
        // collapses \s{2,} to a single space during preprocessing.
        let content = "Maximum depth  $d = 5$  and composition.<!-- n: | note -->";
        let ann_start = utf16_pos_of(content, "<!--");
        let result = resolve_scope_range(content, ann_start, utf16_len(content), &Scope::Sentence(1), "en", ResolutionMode::Backward);
        assert!(result.is_some(), "scope should resolve despite double spaces");
        let (start, end) = result.unwrap();
        assert_eq!(start, 0);
        assert_eq!(end, ann_start);
    }

    #[test]
    fn sentence_double_spaces_multi_sentence() {
        let content = "First sentence. Second  has  double  spaces.<!-- n: | note -->";
        let ann_start = utf16_pos_of(content, "<!--");
        let result = resolve_scope_range(content, ann_start, utf16_len(content), &Scope::Sentence(1), "en", ResolutionMode::Backward);
        assert!(result.is_some());
        let (start, end) = result.unwrap();
        // Should highlight only the second sentence (with its original double spaces)
        assert_eq!(start, 16); // after "First sentence. "
        assert_eq!(end, ann_start);
    }

    // ── HTML comment blanking in sentence scope (issue #14) ──

    #[test]
    fn sentence_backward_comment_in_same_paragraph() {
        // Exact repro from issue #14: an earlier annotation in the same
        // paragraph gets mangled by sentenza preprocessing (`<!---` → `<!—`),
        // so the sentence containing it could not be located and the whole
        // paragraph failed to resolve.
        let content = "Some text here. Final sentence. <!--- n | first note --->\n\n<!--- n | second note --->\n\nNext paragraph.";
        let ann = utf16_pos_of_last(content, "<!--- n | second note --->");
        let ann_end = ann + "<!--- n | second note --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::Sentence(1), "en", ResolutionMode::Backward);
        let start = content.find("Final sentence.").unwrap();
        assert_eq!(result, Some((start, start + "Final sentence.".len())));
    }

    #[test]
    fn sentence_backward_comment_inside_sentence() {
        // A comment interrupting the target sentence is blanked away; the
        // resolved range still covers the interrupted sentence end to end.
        let content = "First one. Beta <!--- n | x ---> sentence continues here.<!--- target --->";
        let ann = utf16_pos_of(content, "<!--- target --->");
        let result = resolve_scope_range(content, ann, utf16_len(content), &Scope::Sentence(1), "en", ResolutionMode::Backward);
        let start = content.find("Beta").unwrap();
        let end = content.find("here.").unwrap() + "here.".len();
        assert_eq!(result, Some((start, end)));
    }

    #[test]
    fn sentence_backward_dash_sentence_now_locatable() {
        // Prose with a dash run: sentenza normalizes "--" to an em dash, but
        // the dash-aware matcher locates the sentence anyway, so Sentence(2)
        // covers both sentences instead of degrading to one.
        let content = "Wait -- what. Good sentence.<!--- n | x --->";
        let ann = utf16_pos_of(content, "<!---");
        let result = resolve_scope_range(content, ann, utf16_len(content), &Scope::Sentence(2), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((0, ann)));
    }

    #[test]
    fn sentence_backward_standard_comment_degrades_gracefully() {
        // Standard <!-- --> comments are NOT blanked (they are the opt-out),
        // but the dash-aware matcher locates their sentence anyway (needle
        // "<!—" matches haystack "<!--"), so resolution still succeeds.
        let content = "Early <!-- plain comment --> words. Clean final sentence.<!--- n | x --->";
        let ann = utf16_pos_of(content, "<!---");
        let result = resolve_scope_range(content, ann, utf16_len(content), &Scope::Sentence(1), "en", ResolutionMode::Backward);
        let start = content.find("Clean final sentence.").unwrap();
        assert_eq!(result, Some((start, start + "Clean final sentence.".len())));
    }

    #[test]
    fn sentence_backward_dash_sentence_last() {
        // The dash-run sentence is itself the resolution target: it must be
        // highlighted, not silently skipped in favor of the sentence before it.
        let content = "Good sentence. Wait -- what.<!--- n | x --->";
        let ann = utf16_pos_of(content, "<!---");
        let result = resolve_scope_range(content, ann, utf16_len(content), &Scope::Sentence(1), "en", ResolutionMode::Backward);
        let start = content.find("Wait").unwrap();
        assert_eq!(result, Some((start, ann)));
    }

    #[test]
    fn sentence_backward_duplicate_after_dash() {
        // If the dash sentence were skipped, the cursor would not advance and
        // the duplicated "Go home." would re-match its first occurrence.
        let content = "Stop -- Go home. Go home.<!--- n | x --->";
        let ann = utf16_pos_of(content, "<!---");
        let result = resolve_scope_range(content, ann, utf16_len(content), &Scope::Sentence(1), "en", ResolutionMode::Backward);
        let start = content.rfind("Go home.").unwrap();
        assert_eq!(result, Some((start, ann)));
    }

    #[test]
    fn sentence_backward_unlocatable_prose_does_not_walk_past() {
        // German quote rewriting (»…« → "…") is not round-trippable, so the
        // near paragraph's sentence cannot be located. Resolution must fail
        // (no highlight) instead of walking past the near prose paragraph
        // and highlighting the far one.
        let content = "Far away prose.\n\n»Nahe« Zitat hier.<!--- n | x --->";
        let ann = utf16_pos_of(content, "<!---");
        let result = resolve_scope_range(content, ann, utf16_len(content), &Scope::Sentence(1), "de", ResolutionMode::Backward);
        assert_eq!(result, None);
    }

    #[test]
    fn sentence_backward_walks_past_standalone_annotation_paragraph() {
        // The paragraph directly before the annotation is itself just an
        // annotation comment (blanks to whitespace); backward resolution must
        // walk past it to the nearest paragraph with locatable prose.
        let content = "Real prose sentence.\n\n<!--- n | first --->\n\n<!--- n | second --->";
        let ann = utf16_pos_of_last(content, "<!--- n | second --->");
        let result = resolve_scope_range(content, ann, utf16_len(content), &Scope::Sentence(1), "en", ResolutionMode::Backward);
        assert_eq!(result, Some((0, "Real prose sentence.".len())));
    }

    #[test]
    fn sentence_backward_block_annotation_body_blank_line() {
        // A block annotation whose body contains a blank line: the whole
        // document is blanked before the paragraph split, so the `\n\n`
        // inside the comment body no longer masquerades as a paragraph
        // boundary.
        let content = "First sentence. <!--- note\n\nmore body --->  Second sentence.<!--- s | x --->";
        let ann = utf16_pos_of(content, "<!--- s | x --->");
        let result = resolve_scope_range(content, ann, utf16_len(content), &Scope::Sentence(1), "en", ResolutionMode::Backward);
        let start = content.find("Second sentence.").unwrap();
        assert_eq!(result, Some((start, start + "Second sentence.".len())));
    }

    #[test]
    fn sentence_forward_comment_in_forward_paragraph() {
        // Another annotation right after this one, in the same paragraph:
        // the mangled comment fuses into the forward sentence, which then
        // cannot be located. Blanking must apply forward too.
        let content = "Intro. <!--- n: 0\\s1 | x ---> <!--- other ---> Forward sentence here.";
        let ann = utf16_pos_of(content, "<!--- n: 0\\s1 | x --->");
        let ann_end = ann + "<!--- n: 0\\s1 | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::AsymSentence(0, 1), "en", ResolutionMode::Backward);
        let start = content.find("Forward sentence here.").unwrap();
        assert_eq!(result, Some((start, start + "Forward sentence here.".len())));
    }

    #[test]
    fn bidirectional_sentence_with_comment() {
        // Bidirectional Sentence(1) is rewritten to AsymSentence(1,1) via
        // resolve_asym; a comment on the backward side must not break it.
        let content = "One here. <!--- n | earlier ---> Two here. <!--- n: \\s | x ---> Three here.";
        let ann = utf16_pos_of(content, "<!--- n: \\s | x --->");
        let ann_end = ann + "<!--- n: \\s | x --->".len();
        let result = resolve_scope_range(content, ann, ann_end, &Scope::Sentence(1), "en", ResolutionMode::Bidirectional);
        let start = content.find("Two here.").unwrap();
        let end = content.find("Three here.").unwrap() + "Three here.".len();
        assert_eq!(result, Some((start, end)));
    }

    // ── ws_flexible_find unit tests ──

    #[test]
    fn ws_flex_exact_match() {
        assert_eq!(ws_flexible_find("hello world", "hello world", 0), Some((0, 11)));
    }

    #[test]
    fn ws_flex_double_space_in_haystack() {
        assert_eq!(ws_flexible_find("hello  world", "hello world", 0), Some((0, 12)));
    }

    #[test]
    fn ws_flex_multiple_double_spaces() {
        assert_eq!(ws_flexible_find("a  b  c", "a b c", 0), Some((0, 7)));
    }

    #[test]
    fn ws_flex_start_offset() {
        assert_eq!(ws_flexible_find("xx hello  world", "hello world", 3), Some((3, 15)));
    }

    #[test]
    fn ws_flex_no_match() {
        assert_eq!(ws_flexible_find("hello world", "goodbye", 0), None);
    }

    #[test]
    fn ws_flex_em_dash_matches_double_hyphen() {
        // sentenza normalizes "--" to an em dash
        assert_eq!(ws_flexible_find("Wait -- what.", "Wait — what.", 0), Some((0, 13)));
    }

    #[test]
    fn ws_flex_em_dash_matches_triple_hyphen() {
        assert_eq!(ws_flexible_find("Wait --- what.", "Wait — what.", 0), Some((0, 14)));
    }

    #[test]
    fn ws_flex_single_em_dash_exact() {
        // A literal em dash in the original matches itself
        assert_eq!(ws_flexible_find("Wait — what.", "Wait — what.", 0), Some((0, "Wait — what.".len())));
    }

    #[test]
    fn ws_flex_single_hyphen_not_em() {
        // sentenza leaves a lone "-" alone, so an em dash in the needle must
        // never match a single hyphen in the haystack
        assert_eq!(ws_flexible_find("well-known", "well—known", 0), None);
        assert_eq!(ws_flexible_find("well-known", "well-known", 0), Some((0, 10)));
    }

    #[test]
    fn ws_flex_comma_run() {
        // sentenza collapses comma runs to a single comma
        assert_eq!(ws_flexible_find("a,,, b", "a, b", 0), Some((0, 6)));
    }

    // ── blank_comments ──

    #[test]
    fn blank_comments_triple_dash() {
        let input = "p <!--- note ---> q";
        let out = blank_comments(input);
        assert!(!out.contains("<!---"), "annotation comment must be blanked");
        assert_eq!(out.len(), input.len(), "blanking must preserve byte length");
        assert_eq!(&out[0..1], "p");
        assert_eq!(&out[18..19], "q");
    }

    #[test]
    fn blank_comments_standard_comment_untouched() {
        let input = "a <!-- x --> b";
        assert_eq!(blank_comments(input), input);
    }

    #[test]
    fn blank_comments_unclosed() {
        // An unterminated opener is not an annotation (the scanner drops it),
        // so it is left intact rather than blanked to end-of-string.
        let input = "keep <!--- oops";
        assert_eq!(blank_comments(input), input);
    }

    #[test]
    fn blank_comments_multiple() {
        let input = "One. <!--- a ---> Two. <!--- b ---> Three.";
        let out = blank_comments(input);
        assert_eq!(out.len(), input.len());
        assert!(!out.contains("<!---"));
        assert_eq!(&out[0..4], "One.");
        let two = input.find("Two.").unwrap();
        assert_eq!(&out[two..two + 4], "Two.");
        let three = input.find("Three.").unwrap();
        assert_eq!(&out[three..three + 6], "Three.");
    }

    #[test]
    fn blank_comments_multibyte_inside() {
        let input = "café <!--- naïve ---> x";
        let out = blank_comments(input);
        assert_eq!(out.len(), input.len(), "byte length preserved with multibyte content");
        assert!(!out.contains("<!---"));
        assert!(out.starts_with("café "));
        assert!(out.ends_with(" x"));
    }

    #[test]
    fn blank_comments_no_comment() {
        let input = "plain text, nothing to blank.";
        assert_eq!(blank_comments(input), input);
    }
}
