//! Text & JSON sanitization utilities with exact parity to `native/kofu_native.cpp`.

const DEFAULT_FILENAME: &str = "documento_kofu";

#[inline]
fn is_ascii_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

fn trim_ascii_ws(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut start = 0;
    while start < bytes.len() && is_ascii_ws(bytes[start]) {
        start += 1;
    }
    let mut end = bytes.len();
    while end > start && is_ascii_ws(bytes[end - 1]) {
        end -= 1;
    }
    &s[start..end]
}

#[inline]
fn starts_with_ignore_ascii_case(haystack: &[u8], pos: usize, needle: &[u8]) -> bool {
    if pos + needle.len() > haystack.len() {
        return false;
    }
    haystack[pos..pos + needle.len()].eq_ignore_ascii_case(needle)
}

/// Strips `<think>...</think>` blocks (case-insensitive, supporting nested tags and unclosed trailing `<think>`)
/// and trims leading/trailing ASCII whitespace.
pub fn strip_think_tags(input: &str) -> String {
    const OPEN_TAG: &[u8] = b"<think>";
    const CLOSE_TAG: &[u8] = b"</think>";

    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut depth: usize = 0;

    while i < bytes.len() {
        if bytes[i] == b'<' && starts_with_ignore_ascii_case(bytes, i, OPEN_TAG) {
            depth += 1;
            i += OPEN_TAG.len();
            continue;
        }
        if depth > 0 && bytes[i] == b'<' && starts_with_ignore_ascii_case(bytes, i, CLOSE_TAG) {
            depth -= 1;
            i += CLOSE_TAG.len();
            continue;
        }
        if depth == 0 {
            out.push(bytes[i]);
        }
        i += 1;
    }

    let s = String::from_utf8_lossy(&out);
    trim_ascii_ws(&s).to_string()
}

fn find_balanced_json_at(s: &str, start_from: usize, end_limit: usize) -> Option<(usize, usize)> {
    let bytes = &s.as_bytes()[..end_limit.min(s.len())];
    let mut stack: Vec<u8> = Vec::new();

    for i in start_from..bytes.len() {
        if bytes[i] != b'{' && bytes[i] != b'[' {
            continue;
        }
        stack.clear();
        let mut in_string = false;
        let mut escaped = false;
        let mut valid = true;

        for (j, &c) in bytes.iter().enumerate().skip(i) {
            if in_string {
                if escaped {
                    escaped = false;
                } else if c == b'\\' {
                    escaped = true;
                } else if c == b'"' {
                    in_string = false;
                }
                continue;
            }
            match c {
                b'"' => in_string = true,
                b'{' | b'[' => stack.push(c),
                b'}' | b']' => {
                    let Some(top) = stack.pop() else {
                        valid = false;
                        break;
                    };
                    if (c == b'}' && top != b'{') || (c == b']' && top != b'[') {
                        valid = false;
                        break;
                    }
                    if stack.is_empty() {
                        return Some((i, j));
                    }
                }
                _ => {}
            }
        }
        if !valid {
            continue;
        }
    }
    None
}

fn find_valid_balanced_json(s: &str, start_from: usize, end_limit: usize) -> Option<String> {
    let limit = end_limit.min(s.len());
    let mut cursor = start_from;
    while cursor < limit {
        let Some((start, end)) = find_balanced_json_at(s, cursor, limit) else {
            break;
        };
        let candidate = &s[start..=end];
        if serde_json::from_str::<serde_json::Value>(candidate).is_ok() {
            return Some(candidate.to_string());
        }
        cursor = start + 1;
    }
    None
}

/// Strips `<think>` blocks, prioritizes ```` ```json ... ``` ```` fences, and extracts
/// the first balanced valid JSON object `{...}` or array `[...]`, falling back to trimmed text.
pub fn extract_json(input: &str) -> String {
    let stripped = strip_think_tags(input);
    if stripped.is_empty() {
        return String::new();
    }

    let bytes = stripped.as_bytes();
    let starts_with_json = bytes[0] == b'{' || bytes[0] == b'[';
    if starts_with_json {
        if let Some(valid) = find_valid_balanced_json(&stripped, 0, stripped.len()) {
            return valid;
        }
    }

    // Pass 1: prioritize ```json ... ``` fences.
    let mut search_pos = 0;
    while let Some(rel_fence) = stripped[search_pos..].find("```") {
        let fence_pos = search_pos + rel_fence;
        let mut pos = fence_pos + 3;
        let is_json_fence = starts_with_ignore_ascii_case(bytes, pos, b"json")
            && (pos + 4 == bytes.len() || !bytes[pos + 4].is_ascii_alphanumeric());
        if is_json_fence {
            pos += 4;
            while pos < bytes.len() && is_ascii_ws(bytes[pos]) {
                pos += 1;
            }
            let close_limit = stripped[pos..]
                .find("```")
                .map(|rel| pos + rel)
                .unwrap_or(stripped.len());
            if let Some(extracted) = find_valid_balanced_json(&stripped, pos, close_limit) {
                return extracted;
            }
            let raw_fenced = trim_ascii_ws(&stripped[pos..close_limit]);
            if !raw_fenced.is_empty()
                && serde_json::from_str::<serde_json::Value>(raw_fenced).is_ok()
            {
                return raw_fenced.to_string();
            }
        }
        search_pos = fence_pos + 3;
    }

    // Pass 2: generic ``` ... ``` fences.
    search_pos = 0;
    while let Some(rel_fence) = stripped[search_pos..].find("```") {
        let fence_pos = search_pos + rel_fence;
        let mut pos = fence_pos + 3;
        while pos < bytes.len() && bytes[pos] != b'\n' && bytes[pos] != b'\r' && !is_ascii_ws(bytes[pos]) {
            pos += 1;
        }
        while pos < bytes.len() && is_ascii_ws(bytes[pos]) {
            pos += 1;
        }
        let close_limit = stripped[pos..]
            .find("```")
            .map(|rel| pos + rel)
            .unwrap_or(stripped.len());
        if let Some(extracted) = find_valid_balanced_json(&stripped, pos, close_limit) {
            return extracted;
        }
        search_pos = close_limit.min(stripped.len()).saturating_add(3).min(stripped.len());
        if search_pos <= fence_pos + 3 {
            search_pos = fence_pos + 3;
        }
    }

    // Pass 3: any valid balanced JSON in stripped text.
    if let Some(balanced) = find_valid_balanced_json(&stripped, 0, stripped.len()) {
        return balanced;
    }

    stripped
}

/// Removes C0/C1 control characters (preserving `\n` and `\r`), collapses consecutive spaces/tabs
/// into a single space, and trims leading/trailing ASCII whitespace.
pub fn clean_text(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut last_was_space = false;
    let mut i = 0;

    while i < bytes.len() {
        let c = bytes[i];
        // UTF-8 C1 control bytes U+0080..U+009F => 0xC2 0x80..0x9F
        if c == 0xC2 && i + 1 < bytes.len() && (0x80..=0x9F).contains(&bytes[i + 1]) {
            i += 2;
            continue;
        }
        // Control chars: 0x00-0x08, 0x0B, 0x0C, 0x0E-0x1F, 0x7F
        if c <= 0x08 || c == 0x0B || c == 0x0C || (0x0E..=0x1F).contains(&c) || c == 0x7F {
            i += 1;
            continue;
        }
        if c == b' ' || c == b'\t' {
            if !last_was_space {
                out.push(b' ');
                last_was_space = true;
            }
            i += 1;
            continue;
        }
        last_was_space = false;
        out.push(c);
        i += 1;
    }

    let s = String::from_utf8_lossy(&out);
    trim_ascii_ws(&s).to_string()
}

fn is_windows_reserved_stem(stem: &str) -> bool {
    if stem.is_empty() || stem.len() > 4 {
        return false;
    }
    let up = stem.to_ascii_uppercase();
    if matches!(up.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    let b = up.as_bytes();
    b.len() == 4
        && (b.starts_with(b"COM") || b.starts_with(b"LPT"))
        && (b'1'..=b'9').contains(&b[3])
}

/// Sanitizes a filename: strips directory components, replaces unsafe characters with `_`,
/// trims spaces/dots, prefixes Windows reserved names with `_`, and truncates to 255 UTF-8 bytes.
pub fn sanitize_filename(input: &str) -> String {
    if input.is_empty() {
        return DEFAULT_FILENAME.to_string();
    }

    let base = match input.rfind(['/', '\\']) {
        Some(pos) => &input[pos + 1..],
        None => input,
    };

    let mut clean = Vec::with_capacity(base.len());
    for &c in base.as_bytes() {
        if c < 0x20
            || matches!(
                c,
                b'<' | b'>' | b':' | b'"' | b'/' | b'\\' | b'|' | b'?' | b'*'
            )
        {
            clean.push(b'_');
        } else {
            clean.push(c);
        }
    }

    let clean_str = String::from_utf8_lossy(&clean);
    let trimmed_str = clean_str.trim_matches(|c| c == ' ' || c == '.');
    if trimmed_str.is_empty() {
        return DEFAULT_FILENAME.to_string();
    }

    let mut trimmed = trimmed_str.to_string();
    let stem = match trimmed.find('.') {
        Some(dot_pos) => &trimmed[..dot_pos],
        None => trimmed.as_str(),
    };
    let stem_trimmed = stem.trim_end_matches(' ');
    if is_windows_reserved_stem(stem_trimmed) {
        trimmed.insert(0, '_');
    }

    if trimmed.len() > 255 {
        let bytes = trimmed.as_bytes();
        let mut cut = 255;
        while cut > 0 && (bytes[cut] & 0xC0) == 0x80 {
            cut -= 1;
        }
        trimmed.truncate(cut);
        if trimmed.is_empty() {
            return DEFAULT_FILENAME.to_string();
        }
    }

    trimmed
}
