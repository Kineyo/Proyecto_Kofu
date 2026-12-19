//! Sequential multi-section document generation pipeline (Word `.docx` and PowerPoint `.pptx`)
//! grounded in offline hybrid RAG and editorial style guides.

use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::llm_client::{GenerateOptions, LlmClient, LlmError};
use crate::rag_engine::{load_base_rag, retrieve_fused_context, FusedRagContext, RagIndex};
use crate::style_guides::{detect_style_guide, StyleGuide};
use crate::text::{extract_json, strip_think_tags};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocPipelineResult {
    pub payload_value: Value,
    pub title: String,
    pub subtitle: String,
    pub word_count: usize,
    pub section_count: usize,
    pub rag_sources: Vec<String>,
    pub style_id: String,
}

#[derive(Debug, Clone)]
struct SectionPlan {
    title: String,
    objective: String,
    key_points: Vec<String>,
    include_table: bool,
    rag_query: String,
}

#[derive(Debug, Clone)]
struct WordOutline {
    title: String,
    subtitle: String,
    thesis: String,
    sections: Vec<SectionPlan>,
}

#[derive(Debug, Clone)]
struct SlidePlan {
    title: String,
    objective: String,
    rag_query: String,
}

#[derive(Debug, Clone)]
struct DeckOutline {
    title: String,
    subtitle: String,
    slides: Vec<SlidePlan>,
}

fn check_cancelled(cancel: Option<&AtomicBool>) -> Result<(), LlmError> {
    if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
        Err(LlmError::Cancelled)
    } else {
        Ok(())
    }
}

fn push_unique_sources(dst: &mut Vec<String>, fused: &FusedRagContext) {
    for src in fused.user_sources.iter().chain(fused.wiki_sources.iter()) {
        let s = src.trim();
        if !s.is_empty() && !dst.iter().any(|existing| existing == s) {
            dst.push(s.to_string());
        }
    }
}

fn count_words(text: &str) -> usize {
    text.split_whitespace().count()
}

fn summarize_words(text: &str, max_words: usize) -> String {
    let mut words = Vec::with_capacity(max_words);
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') || t.starts_with('|') || t.starts_with("```") {
            continue;
        }
        let cleaned = t.trim_start_matches(|c: char| matches!(c, '-' | '*' | '•' | '>' | ' '));
        for w in cleaned.split_whitespace() {
            words.push(w);
            if words.len() >= max_words {
                return format!("{}...", words.join(" "));
            }
        }
    }
    words.join(" ")
}

fn fold_for_match(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if ('\u{0300}'..='\u{036F}').contains(&ch) {
            continue;
        }
        let c = match ch {
            'á' | 'à' | 'ä' | 'â' | 'Á' | 'À' | 'Ä' | 'Â' => 'a',
            'é' | 'è' | 'ë' | 'ê' | 'É' | 'È' | 'Ë' | 'Ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' | 'Í' | 'Ì' | 'Ï' | 'Î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'Ó' | 'Ò' | 'Ö' | 'Ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' | 'Ú' | 'Ù' | 'Ü' | 'Û' => 'u',
            'ñ' | 'Ñ' => 'n',
            _ => ch.to_ascii_lowercase(),
        };
        out.push(c);
    }
    out
}

const DEFAULT_PREAMBLE_PREFIXES: &[&str] = &[
    "claro, aqui tienes",
    "claro que si",
    "por supuesto, aqui tienes",
    "por supuesto",
    "a continuacion se presenta",
    "a continuacion te presento",
    "aqui tienes la seccion",
    "aqui esta la seccion",
    "con gusto",
    "como modelo de ia",
    "como asistente de ia",
    "como inteligencia artificial",
    "segun la apa 7ma edicion",
    "segun la septima edicion de apa",
    "segun los estandares de la apa",
    "de acuerdo con los estandares de la apa",
    "de acuerdo con las normas apa",
    "segun las normas apa",
    "siguiendo las normas apa",
    "siguiendo las pautas de estilo",
];

fn strip_forbidden_phrases_from_line(line: &str, forbidden_phrases: &[String]) -> String {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let mut patterns: Vec<String> = DEFAULT_PREAMBLE_PREFIXES
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    for phrase in forbidden_phrases {
        let folded = fold_for_match(phrase).trim().to_string();
        if !folded.is_empty() && !patterns.contains(&folded) {
            patterns.push(folded);
        }
    }

    let folded_line = fold_for_match(trimmed);
    for pat in &patterns {
        if folded_line.starts_with(pat.as_str()) {
            // If the whole line is a short preamble ending with ':' or '.', drop the entire line.
            if trimmed.len() <= pat.len() + 45 && (trimmed.ends_with(':') || trimmed.ends_with('.')) {
                return String::new();
            }
            // Otherwise remove the introductory clause up to the first ',' or ':' or '.'.
            if let Some(sep_idx) = trimmed.find([',', ':', '.']) {
                if sep_idx + 1 < trimmed.len() {
                    let rest = trimmed[sep_idx + 1..].trim_start();
                    if rest.is_empty() {
                        return String::new();
                    }
                    let mut chars = rest.chars();
                    let first = chars.next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
                    return format!("{first}{}", chars.as_str());
                }
            }
            return String::new();
        }
    }

    // Also strip inline occurrences if a sentence embeds a forbidden phrase (e.g. "Según la APA 7ma edición, ...").
    let mut sentences: Vec<String> = Vec::new();
    for part in trimmed.split_inclusive(['.', '!', '?']) {
        let fp = fold_for_match(part);
        if patterns.iter().any(|pat| fp.contains(pat.as_str())) {
            // Keep trailing text after a comma if the forbidden phrase only opened the sentence.
            let stripped_part = part.trim();
            let fp_trimmed = fold_for_match(stripped_part);
            if patterns.iter().any(|pat| fp_trimmed.starts_with(pat.as_str())) {
                if let Some(comma_idx) = stripped_part.find(',') {
                    let after = stripped_part[comma_idx + 1..].trim();
                    if !after.is_empty() {
                        let mut chars = after.chars();
                        let first = chars.next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
                        sentences.push(format!("{first}{}", chars.as_str()));
                    }
                }
            }
        } else {
            sentences.push(part.trim().to_string());
        }
    }

    if sentences.is_empty() {
        String::new()
    } else {
        sentences.join(" ")
    }
}

fn clean_section_markdown(
    raw: &str,
    section_title: &str,
    forbidden_phrases: &[String],
) -> String {
    let no_think = strip_think_tags(raw);
    let expected_folded = fold_for_match(section_title)
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_string();

    let mut lines_out: Vec<String> = Vec::new();
    let mut skipped_leading_heading = false;
    let mut in_code_fence = false;

    for raw_line in no_think.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") {
            in_code_fence = !in_code_fence;
            lines_out.push(raw_line.to_string());
            continue;
        }
        if in_code_fence {
            lines_out.push(raw_line.to_string());
            continue;
        }

        if !skipped_leading_heading && lines_out.is_empty() {
            if trimmed.is_empty() {
                continue;
            }
            let heading_candidate = trimmed
                .trim_start_matches('#')
                .trim()
                .trim_matches('*')
                .trim();
            let candidate_folded = fold_for_match(heading_candidate)
                .trim_matches(|c: char| !c.is_alphanumeric())
                .to_string();
            if !expected_folded.is_empty() && candidate_folded == expected_folded {
                skipped_leading_heading = true;
                continue;
            }
            skipped_leading_heading = true;
        }

        // Do not alter table rows or headings structurally unless they are meta-talk.
        if trimmed.starts_with('|') {
            lines_out.push(trimmed.to_string());
            continue;
        }

        let cleaned = strip_forbidden_phrases_from_line(raw_line, forbidden_phrases);
        if cleaned.trim().is_empty() && !trimmed.is_empty() {
            continue;
        }
        lines_out.push(if cleaned.is_empty() {
            String::new()
        } else {
            cleaned
        });
    }

    lines_out.join("\n").trim().to_string()
}

fn is_md_table_sep_line(line: &str) -> bool {
    let trimmed = line.trim();
    if !trimmed.contains('|') {
        return false;
    }
    let body = trimmed.trim_matches('|').trim();
    if body.is_empty() {
        return false;
    }
    body.split('|').all(|cell| {
        let c = cell.trim().trim_matches(':');
        c.len() >= 2 && c.chars().all(|ch| ch == '-')
    })
}

fn parse_md_table_row(line: &str) -> Vec<String> {
    let mut s = line.trim();
    if let Some(rest) = s.strip_prefix('|') {
        s = rest;
    }
    if s.ends_with('|') && !s.ends_with("\\|") {
        s = &s[..s.len() - 1];
    }
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut escaped = false;
    for ch in s.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '|' {
            cells.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    cells.push(cur.trim().to_string());
    cells
}

fn strip_bullet_prefix(line: &str) -> Option<&str> {
    let t = line.trim_start();
    for prefix in ["- ", "* ", "+ ", "• "] {
        if let Some(rest) = t.strip_prefix(prefix) {
            return Some(rest.trim());
        }
    }
    None
}

fn strip_numbered_prefix(line: &str) -> Option<&str> {
    let t = line.trim_start();
    let digit_len = t.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digit_len == 0 || digit_len >= t.len() {
        return None;
    }
    let after_digits = &t[digit_len..];
    if let Some(rest) = after_digits
        .strip_prefix(". ")
        .or_else(|| after_digits.strip_prefix(") "))
    {
        return Some(rest.trim());
    }
    None
}

/// Parses cleaned Markdown into `office_agent.py`-compatible Word JSON blocks.
pub fn parse_markdown_to_docx_blocks(markdown: &str) -> Vec<Value> {
    let lines: Vec<&str> = markdown.lines().collect();
    let mut blocks = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let raw = lines[i];
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // 1. Code fence
        if trimmed.starts_with("```") {
            let mut code_lines = Vec::new();
            i += 1;
            while i < lines.len() && !lines[i].trim().starts_with("```") {
                code_lines.push(lines[i]);
                i += 1;
            }
            if i < lines.len() {
                i += 1;
            }
            let code_text = code_lines.join("\n").trim_end().to_string();
            if !code_text.is_empty() {
                blocks.push(json!({ "type": "code", "text": code_text }));
            }
            continue;
        }

        // 2. Markdown heading
        let hash_count = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=4).contains(&hash_count) && trimmed.as_bytes().get(hash_count) == Some(&b' ') {
            let heading_text = trimmed[hash_count + 1..].trim();
            if !heading_text.is_empty() {
                // Section title itself is already emitted as level 1; map subheadings to 2..4.
                let level = (hash_count + 1).clamp(2, 4);
                blocks.push(json!({
                    "type": "heading",
                    "level": level,
                    "text": heading_text,
                }));
            }
            i += 1;
            continue;
        }

        // 3. Markdown table
        if trimmed.contains('|')
            && i + 1 < lines.len()
            && is_md_table_sep_line(lines[i + 1])
        {
            let mut rows = vec![parse_md_table_row(trimmed)];
            i += 2;
            while i < lines.len() {
                let row_line = lines[i].trim();
                if row_line.is_empty() || !row_line.contains('|') {
                    break;
                }
                if !is_md_table_sep_line(row_line) {
                    rows.push(parse_md_table_row(row_line));
                }
                i += 1;
            }
            if rows.len() >= 2 {
                blocks.push(json!({ "type": "table", "data": rows }));
            }
            continue;
        }

        // 4. Blockquote
        if trimmed.starts_with('>') {
            let mut quote_lines = Vec::new();
            while i < lines.len() && lines[i].trim().starts_with('>') {
                let q = lines[i].trim().trim_start_matches('>').trim();
                if !q.is_empty() {
                    quote_lines.push(q);
                }
                i += 1;
            }
            if !quote_lines.is_empty() {
                blocks.push(json!({ "type": "quote", "text": quote_lines.join(" ") }));
            }
            continue;
        }

        // 5. Unordered bullet list
        if strip_bullet_prefix(trimmed).is_some() {
            let mut items = Vec::new();
            while i < lines.len() {
                let t = lines[i].trim();
                if let Some(item) = strip_bullet_prefix(t) {
                    if !item.is_empty() {
                        items.push(item.to_string());
                    }
                    i += 1;
                } else {
                    break;
                }
            }
            if !items.is_empty() {
                blocks.push(json!({ "type": "bullets", "items": items }));
            }
            continue;
        }

        // 6. Ordered numbered list
        if strip_numbered_prefix(trimmed).is_some() {
            let mut items = Vec::new();
            while i < lines.len() {
                let t = lines[i].trim();
                if let Some(item) = strip_numbered_prefix(t) {
                    if !item.is_empty() {
                        items.push(item.to_string());
                    }
                    i += 1;
                } else {
                    break;
                }
            }
            if !items.is_empty() {
                blocks.push(json!({ "type": "numbered_list", "items": items }));
            }
            continue;
        }

        // 7. Paragraph (coalesce consecutive plain lines)
        let mut para_lines = Vec::new();
        while i < lines.len() {
            let t = lines[i].trim();
            if t.is_empty()
                || t.starts_with("```")
                || t.starts_with('>')
                || strip_bullet_prefix(t).is_some()
                || strip_numbered_prefix(t).is_some()
                || ((1..=4).contains(&t.bytes().take_while(|&b| b == b'#').count())
                    && t.as_bytes().get(t.bytes().take_while(|&b| b == b'#').count()) == Some(&b' '))
                || (t.contains('|') && i + 1 < lines.len() && is_md_table_sep_line(lines[i + 1]))
            {
                break;
            }
            para_lines.push(t);
            i += 1;
        }
        if !para_lines.is_empty() {
            blocks.push(json!({ "type": "paragraph", "text": para_lines.join(" ") }));
        }
    }

    blocks
}

fn word_architect_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["title", "subtitle", "thesis", "sections"],
        "properties": {
            "title": { "type": "string" },
            "subtitle": { "type": "string" },
            "thesis": { "type": "string" },
            "sections": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["title", "objective", "key_points", "include_table", "rag_query"],
                    "properties": {
                        "title": { "type": "string" },
                        "objective": { "type": "string" },
                        "key_points": {
                            "type": "array",
                            "items": { "type": "string" }
                        },
                        "include_table": { "type": "boolean" },
                        "rag_query": { "type": "string" }
                    }
                }
            }
        }
    })
}

fn deck_architect_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["title", "subtitle", "slides"],
        "properties": {
            "title": { "type": "string" },
            "subtitle": { "type": "string" },
            "slides": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["title", "objective", "rag_query"],
                    "properties": {
                        "title": { "type": "string" },
                        "objective": { "type": "string" },
                        "rag_query": { "type": "string" }
                    }
                }
            }
        }
    })
}

fn slide_content_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["bullets", "notes"],
        "properties": {
            "bullets": {
                "type": "array",
                "items": { "type": "string" }
            },
            "notes": { "type": "string" }
        }
    })
}

fn fallback_word_outline(topic: &str, style: &StyleGuide, partial: Option<&Value>) -> WordOutline {
    let title = partial
        .and_then(|v| v.get("title"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(topic)
        .to_string();
    let subtitle = partial
        .and_then(|v| v.get("subtitle"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&style.label)
        .to_string();
    let thesis = partial
        .and_then(|v| v.get("thesis"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("Análisis integral y estructurado sobre {topic}."));

    let mut sections: Vec<SectionPlan> = style
        .required_sections
        .iter()
        .take(6)
        .map(|spec| SectionPlan {
            title: spec.title.clone(),
            objective: format!("{} Aplicado a: {}.", spec.objective, topic),
            key_points: vec![
                format!("Contexto central de {topic}"),
                "Evidencia, criterios técnicos y análisis comparativo".to_string(),
            ],
            include_table: spec.include_table,
            rag_query: format!("{topic} {}", spec.title),
        })
        .collect();

    while sections.len() < 5 {
        let idx = sections.len() + 1;
        sections.push(SectionPlan {
            title: format!("Desarrollo Analítico {idx}"),
            objective: format!("Profundizar en dimensiones clave de {topic}."),
            key_points: vec![format!("Aspecto relevante {idx} de {topic}")],
            include_table: idx == 3,
            rag_query: topic.to_string(),
        });
    }

    WordOutline {
        title,
        subtitle,
        thesis,
        sections,
    }
}

fn parse_word_outline(val: &Value, topic: &str, style: &StyleGuide) -> WordOutline {
    let title = val
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(topic)
        .to_string();
    let subtitle = val
        .get("subtitle")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&style.label)
        .to_string();
    let thesis = val
        .get("thesis")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("Análisis integral sobre {topic}."));

    let mut sections = Vec::new();
    if let Some(arr) = val.get("sections").and_then(Value::as_array) {
        for item in arr {
            let Some(sec_title) = item
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let objective = item
                .get("objective")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Desarrollar esta sección con rigor analítico.")
                .to_string();
            let key_points = item
                .get("key_points")
                .and_then(Value::as_array)
                .map(|kp| {
                    kp.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let include_table = item
                .get("include_table")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let rag_query = item
                .get("rag_query")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(sec_title)
                .to_string();

            sections.push(SectionPlan {
                title: sec_title.to_string(),
                objective,
                key_points,
                include_table,
                rag_query,
            });
        }
    }

    if sections.len() < 4 {
        return fallback_word_outline(topic, style, Some(val));
    }
    sections.truncate(6);
    WordOutline {
        title,
        subtitle,
        thesis,
        sections,
    }
}

fn fallback_deck_outline(topic: &str, style: &StyleGuide, partial: Option<&Value>) -> DeckOutline {
    let title = partial
        .and_then(|v| v.get("title"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(topic)
        .to_string();
    let subtitle = partial
        .and_then(|v| v.get("subtitle"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&style.label)
        .to_string();

    let mut slides: Vec<SlidePlan> = style
        .required_sections
        .iter()
        .skip(1)
        .take(7)
        .map(|spec| SlidePlan {
            title: spec.title.clone(),
            objective: format!("{} ({topic})", spec.objective),
            rag_query: format!("{topic} {}", spec.title),
        })
        .collect();

    while slides.len() < 6 {
        let idx = slides.len() + 1;
        slides.push(SlidePlan {
            title: format!("Eje Clave {idx}: {topic}"),
            objective: format!("Sintetizar hallazgos e impacto estratégico de {topic}."),
            rag_query: topic.to_string(),
        });
    }
    slides.truncate(8);

    DeckOutline {
        title,
        subtitle,
        slides,
    }
}

fn parse_deck_outline(val: &Value, topic: &str, style: &StyleGuide) -> DeckOutline {
    let title = val
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(topic)
        .to_string();
    let subtitle = val
        .get("subtitle")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&style.label)
        .to_string();

    let mut slides = Vec::new();
    if let Some(arr) = val.get("slides").and_then(Value::as_array) {
        for item in arr {
            let Some(s_title) = item
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let objective = item
                .get("objective")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Presentar ideas clave de forma visual y ejecutiva.")
                .to_string();
            let rag_query = item
                .get("rag_query")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(s_title)
                .to_string();
            slides.push(SlidePlan {
                title: s_title.to_string(),
                objective,
                rag_query,
            });
        }
    }

    if slides.len() < 4 {
        return fallback_deck_outline(topic, style, Some(val));
    }
    slides.truncate(8);
    DeckOutline {
        title,
        subtitle,
        slides,
    }
}

fn wrap_line_at_max_chars(line: &str, max_chars: usize) -> String {
    let cleaned = line
        .trim()
        .trim_start_matches(|c: char| matches!(c, '-' | '*' | '+' | '•' | ' '))
        .trim();
    if cleaned.chars().count() <= max_chars {
        return cleaned.to_string();
    }
    let mut out = String::new();
    let mut cur_len = 0usize;
    for word in cleaned.split_whitespace() {
        let wlen = word.chars().count();
        if cur_len == 0 {
            if wlen > max_chars {
                out.push_str(&word.chars().take(max_chars).collect::<String>());
                break;
            }
            out.push_str(word);
            cur_len = wlen;
        } else if cur_len + 1 + wlen <= max_chars {
            out.push(' ');
            out.push_str(word);
            cur_len += 1 + wlen;
        } else {
            break;
        }
    }
    out
}

fn count_words_in_blocks(blocks: &[Value]) -> usize {
    let mut total = 0usize;
    for b in blocks {
        if let Some(t) = b.get("text").and_then(Value::as_str) {
            total += count_words(t);
        }
        if let Some(items) = b.get("items").and_then(Value::as_array) {
            for it in items {
                if let Some(s) = it.as_str() {
                    total += count_words(s);
                }
            }
        }
        if let Some(rows) = b.get("data").and_then(Value::as_array) {
            for r in rows {
                if let Some(cells) = r.as_array() {
                    for c in cells {
                        if let Some(s) = c.as_str() {
                            total += count_words(s);
                        }
                    }
                }
            }
        }
    }
    total
}

fn generate_json_streaming<F: FnMut(u8, &str)>(
    llm: &LlmClient,
    prompt: &str,
    opts: &GenerateOptions,
    cancel: Option<&AtomicBool>,
    base_pct: u8,
    label: &str,
    on_progress: &mut F,
) -> Result<Value, LlmError> {
    let mut json_opts = opts.clone();
    json_opts.json_mode = true;

    let mut chunk_count = 0usize;
    let mut last_emit = std::time::Instant::now();
    let mut raw = llm.generate_stream(prompt, &json_opts, cancel, |_| {
        chunk_count += 1;
        if last_emit.elapsed().as_millis() >= 250 {
            let bump = ((chunk_count / 25).min(6)) as u8;
            on_progress(
                base_pct.saturating_add(bump),
                &format!("{label} ({chunk_count} fragmentos)…"),
            );
            last_emit = std::time::Instant::now();
        }
    })?;

    let mut extracted = extract_json(&raw);
    let mut last_err = match serde_json::from_str::<Value>(&extracted) {
        Ok(val) => return Ok(val),
        Err(e) => e,
    };

    check_cancelled(cancel)?;
    on_progress(
        base_pct.saturating_add(6),
        &format!("Reparando JSON ({label})…"),
    );
    let mut repair_opts = json_opts;
    repair_opts.temperature = 0.1;
    let snippet: String = raw.chars().take(2400).collect();
    let repair_prompt = format!(
        "El siguiente texto no es JSON válido (error: {last_err}). \
         Devuelve ÚNICAMENTE un objeto JSON válido sin markdown ni explicaciones.\n\n\
         Salida previa:\n{snippet}"
    );
    raw = llm.generate_stream(&repair_prompt, &repair_opts, cancel, |_| {})?;
    extracted = extract_json(&raw);
    match serde_json::from_str::<Value>(&extracted) {
        Ok(val) => Ok(val),
        Err(e) => {
            last_err = e;
            Err(LlmError::UnexpectedResponse {
                provider: "llm",
                message: format!("invalid JSON output: {last_err}"),
            })
        }
    }
}

fn prefetch_rag_contexts(
    user_rag: Option<&RagIndex>,
    base_rag: &RagIndex,
    queries: &[String],
    max_chars: usize,
) -> Vec<FusedRagContext> {
    if queries.len() <= 1 {
        return queries
            .iter()
            .map(|q| retrieve_fused_context(user_rag, base_rag, q, max_chars, None))
            .collect();
    }
    std::thread::scope(|s| {
        let handles: Vec<_> = queries
            .iter()
            .map(|q| s.spawn(move || retrieve_fused_context(user_rag, base_rag, q, max_chars, None)))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_default())
            .collect()
    })
}

/// Sequential multi-section Word document pipeline:
/// Stage 1 (JSON Architect) -> Stage 2 (Sequential Section Writer + RAG + expansion retry)
/// -> Stage 3 (Post-processor & Markdown->Blocks).
pub fn generate_word_document<F: FnMut(u8, &str)>(
    llm: &LlmClient,
    topic: &str,
    template_name: Option<&str>,
    source_content: &str,
    base_opts: &GenerateOptions,
    cancel: Option<&AtomicBool>,
    mut on_progress: F,
) -> Result<DocPipelineResult, LlmError> {
    check_cancelled(cancel)?;
    on_progress(12, "Analizando tema, guía de estilo y fuentes RAG...");

    let style = detect_style_guide(template_name, topic, "docx");
    let base_rag = load_base_rag();
    let user_rag = RagIndex::from_user_source_content(source_content);

    let mut all_rag_sources: Vec<String> = Vec::new();
    let initial_rag = retrieve_fused_context(user_rag.as_ref(), base_rag, topic, 1200, None);
    push_unique_sources(&mut all_rag_sources, &initial_rag);

    let active_model = llm
        .resolve_model(base_opts.model.as_deref())
        .unwrap_or_default();
    if is_muda_rag_model(&active_model) {
        on_progress(22, "Ejecutando cerebro Muda-RAG (tool-calling + JSON APA7)...");
        if let Some(muda_res) = try_generate_word_muda_rag(
            llm,
            topic,
            style,
            user_rag.as_ref(),
            base_rag,
            &initial_rag,
            base_opts,
            cancel,
            &mut all_rag_sources,
            &mut on_progress,
        )? {
            return Ok(muda_res);
        }
        on_progress(20, "Muda-RAG sin JSON completo; cambiando a Arquitecto JSON...");
    }

    // Stage 1: Architect (streaming JSON schema with live progress & single repair retry)
    check_cancelled(cancel)?;
    on_progress(20, "Diseñando arquitectura editorial y esquema de secciones...");

    let mut arch_opts = base_opts.clone();
    arch_opts.num_predict = 450;
    arch_opts.temperature = 0.3;
    arch_opts.disable_thinking = true;
    arch_opts.json_mode = true;
    arch_opts.json_schema = Some(word_architect_schema());
    arch_opts.system_prompt = Some(format!(
        "Eres el arquitecto editorial de Kofu para documentos '{label}' ({id}). \
         Tono requerido: {tone}. Diseña entre 5 y 6 secciones coherentes y no redundantes. \
         Responde únicamente con JSON válido.",
        label = style.label,
        id = style.id,
        tone = style.tone,
    ));

    let suggested_sections = style
        .required_sections
        .iter()
        .map(|s| format!("- {} ({})", s.title, s.objective))
        .collect::<Vec<_>>()
        .join("\n");

    let arch_prompt = format!(
        "Tema o solicitud del usuario:\n{topic}\n\n\
         Secciones orientativas de la guía '{label}':\n{suggested_sections}\n\n\
         {rag}\
         Genera un objeto JSON con: title, subtitle, thesis (1-2 oraciones), y sections (5 a 6 elementos concisos con title, objective, key_points de 2-3 puntos breves, include_table, rag_query).",
        label = style.label,
        rag = if initial_rag.context_block.is_empty() {
            String::new()
        } else {
            format!("Contexto RAG inicial:\n{}\n\n", initial_rag.context_block)
        }
    );

    let outline = match generate_json_streaming(
        llm,
        &arch_prompt,
        &arch_opts,
        cancel,
        20,
        "Diseñando esquema JSON",
        &mut on_progress,
    ) {
        Ok(val) => parse_word_outline(&val, topic, style),
        Err(LlmError::UnexpectedResponse { .. }) => fallback_word_outline(topic, style, None),
        Err(err) => return Err(err),
    };

    // Stage 2: Sequential Section Writer (Markdown libre, stable system prompt for KV cache)
    let rules_text = style
        .rules
        .iter()
        .map(|r| format!("- {r}"))
        .collect::<Vec<_>>()
        .join("\n");
    let forbidden_text = style.forbidden_phrases.join(" | ");

    let stable_system_prompt = format!(
        "Eres un redactor experto en español para documentos de tipo '{label}'.\n\
         Título del documento: {title}\n\
         Tesis central: {thesis}\n\
         Tono: {tone}\n\
         Reglas editoriales:\n{rules_text}\n\
         Guía de tablas: {table_guidance}\n\
         Instrucciones estrictas:\n\
         1. Redacta ÚNICAMENTE el contenido de la sección solicitada en Markdown limpio (subtítulos ###, párrafos desarrollados, listas - o 1., tablas Markdown cuando se indique).\n\
         2. NO repitas el título principal de la sección ni incluyas saludos o preámbulos conversacionales.\n\
         3. PROHIBIDO usar frases de meta-comentario sobre el formato o la IA como: {forbidden_text}.\n\
         4. NO inventes autores, libros, fechas, porcentajes ni citas bibliográficas que no aparezcan explícitamente en el contexto RAG proporcionado.",
        label = style.label,
        title = outline.title,
        thesis = outline.thesis,
        tone = style.tone,
        table_guidance = style.table_guidance,
    );

    let total_sections = outline.sections.len();
    let outline_overview = outline
        .sections
        .iter()
        .enumerate()
        .map(|(idx, s)| format!("{}. {}", idx + 1, s.title))
        .collect::<Vec<_>>()
        .join("\n");

    let sec_queries: Vec<String> = outline
        .sections
        .iter()
        .map(|sec| {
            if sec.rag_query.trim().is_empty() {
                format!("{topic} {}", sec.title)
            } else {
                format!("{} {}", sec.rag_query, sec.title)
            }
        })
        .collect();
    let prefetched_rags = prefetch_rag_contexts(user_rag.as_ref(), base_rag, &sec_queries, 2400);

    let mut rolling_summaries: Vec<String> = Vec::with_capacity(total_sections);
    let mut rendered_sections: Vec<(String, String)> = Vec::with_capacity(total_sections);

    for (idx, sec) in outline.sections.iter().enumerate() {
        check_cancelled(cancel)?;
        let pct = 30 + (((idx * 58) / total_sections.max(1)) as u8);
        on_progress(
            pct,
            &format!(
                "Redactando sección {}/{}: {}...",
                idx + 1,
                total_sections,
                sec.title
            ),
        );

        let sec_rag = &prefetched_rags[idx];
        push_unique_sources(&mut all_rag_sources, sec_rag);

        let prior_context = if rolling_summaries.is_empty() {
            "Ninguna (esta es la primera sección).".to_string()
        } else {
            rolling_summaries.join("\n")
        };
        let key_points_str = if sec.key_points.is_empty() {
            "- Desarrollar con profundidad analítica y evidencia del contexto.".to_string()
        } else {
            sec.key_points
                .iter()
                .map(|kp| format!("- {kp}"))
                .collect::<Vec<_>>()
                .join("\n")
        };

        let sec_prompt = format!(
            "Esquema completo del documento:\n{outline_overview}\n\n\
             Resumen de secciones ya redactadas (mantén coherencia sin repetir ideas):\n{prior_context}\n\n\
             SECCIÓN ACTUAL ({idx_1}/{total_sections}): {sec_title}\n\
             Objetivo: {objective}\n\
             Puntos clave a cubrir:\n{key_points_str}\n\
             Incluir tabla Markdown comparativa o de datos: {include_table}\n\n\
             {rag}\
             Redacta ahora esta sección con profundidad y rigor (mínimo 160 palabras, sin repetir el encabezado principal).",
            idx_1 = idx + 1,
            sec_title = sec.title,
            objective = sec.objective,
            include_table = if sec.include_table { "Sí, incluye una tabla Markdown bien estructurada" } else { "Opcional" },
            rag = if sec_rag.context_block.is_empty() {
                String::new()
            } else {
                format!("Contexto RAG relevante para esta sección:\n{}\n\n", sec_rag.context_block)
            }
        );

        let mut sec_opts = base_opts.clone();
        sec_opts.system_prompt = Some(stable_system_prompt.clone());
        sec_opts.json_schema = None;
        sec_opts.json_mode = false;
        sec_opts.num_predict = 750;
        sec_opts.disable_thinking = true;
        if sec_opts.temperature < 0.25 {
            sec_opts.temperature = 0.45;
        }

        let raw_md = llm.generate(&sec_prompt, &sec_opts)?;
        let mut cleaned_md = clean_section_markdown(&raw_md, &sec.title, &style.forbidden_phrases);

        // Expansion retry if section is too short (< 85 words).
        if count_words(&cleaned_md) < 85 {
            check_cancelled(cancel)?;
            let expand_prompt = format!(
                "El borrador anterior de la sección '{sec_title}' es demasiado breve ({words} palabras).\n\
                 Borrador actual:\n{cleaned_md}\n\n\
                 Amplía y desarrolla esta sección con mayor profundidad técnica/analítica, ejemplos concretos del contexto RAG y subsecciones claras (mínimo 180 palabras). \
                 {table_hint}No incluyas meta-frases ni repitas el título de la sección.",
                sec_title = sec.title,
                words = count_words(&cleaned_md),
                table_hint = if sec.include_table {
                    "Incluye una tabla Markdown comparativa. "
                } else {
                    ""
                }
            );
            if let Ok(expanded_raw) = llm.generate(&expand_prompt, &sec_opts) {
                let expanded_clean =
                    clean_section_markdown(&expanded_raw, &sec.title, &style.forbidden_phrases);
                if count_words(&expanded_clean) > count_words(&cleaned_md) {
                    cleaned_md = expanded_clean;
                }
            }
        }

        let summary = summarize_words(&cleaned_md, 35);
        rolling_summaries.push(format!("- {}: {}", sec.title, summary));
        rendered_sections.push((sec.title.clone(), cleaned_md));
    }

    // Stage 3: Post-processor & Markdown -> Blocks
    check_cancelled(cancel)?;
    on_progress(92, "Ensamblando estructura final y verificando formato...");

    let mut blocks: Vec<Value> = Vec::new();
    blocks.push(json!({
        "type": "document_title",
        "text": outline.title,
    }));
    if !outline.subtitle.trim().is_empty() {
        blocks.push(json!({
            "type": "document_subtitle",
            "text": outline.subtitle,
        }));
    }

    for (sec_title, sec_md) in &rendered_sections {
        blocks.push(json!({
            "type": "heading",
            "level": 1,
            "text": sec_title,
        }));
        let parsed_blocks = parse_markdown_to_docx_blocks(sec_md);
        if parsed_blocks.is_empty() && !sec_md.trim().is_empty() {
            blocks.push(json!({
                "type": "paragraph",
                "text": sec_md.trim(),
            }));
        } else {
            blocks.extend(parsed_blocks);
        }
    }

    // Append References ONLY if verified RAG sources exist (never fabricate).
    if !all_rag_sources.is_empty() {
        blocks.push(json!({
            "type": "heading",
            "level": 1,
            "text": "Referencias / Fuentes Consultadas",
        }));
        blocks.push(json!({
            "type": "bullets",
            "items": all_rag_sources,
        }));
    }

    let word_count = count_words_in_blocks(&blocks);
    let section_count = rendered_sections.len();

    Ok(DocPipelineResult {
        payload_value: json!({
            "content": blocks,
            "title": outline.title,
            "subtitle": outline.subtitle,
            "style_id": style.id,
            "rag_sources": all_rag_sources,
        }),
        title: outline.title,
        subtitle: outline.subtitle,
        word_count,
        section_count,
        rag_sources: all_rag_sources,
        style_id: style.id.clone(),
    })
}

const MUDA_RAG_SYSTEM_PROMPT: &str = "MOTOR_DOCUMENTAL_MUDO_RAG_V1\n\
REGLAS ESTRICTAS:\n\
1. SILENCIO ABSOLUTO: No saludes, no te presentes, no expliques ni agregues texto conversacional antes o despues de tu salida. Prohibido usar bloques markdown (```).\n\
2. SOLO RAG: Nunca inventes datos, cifras ni referencias. Antes de generar cualquier documento, consulta la base de datos usando exactamente:\n\
<tool_call>\n\
{\"name\": \"<herramienta>\", \"arguments\": {...}}\n\
</tool_call>\n\
Herramientas validas: rag_vector_search, rag_sql_query, rag_hybrid_search, rag_get_citation_metadata.\n\
3. EVIDENCIA INSUFICIENTE: Si los resultados RAG son vacios o insuficientes tras investigar, responde unicamente:\n\
{\"status\": \"insufficient_evidence\", \"missing_topics\": [...], \"suggested_queries\": [...], \"json_tags\": [...]}\n\
4. SALIDA JSON-FIRST: Una vez obtenidos los datos en <tool_response>, responde unicamente con un objeto JSON valido que inicie con { y termine con }.\n\
5. FORMATOS NATIVOS Y APA 7:\n\
- Word (.docx): doc_type=\"docx\", json_tags, apa7_format (margenes 2.54 cm, interlineado 2.0, fuente APA7, sangria 1.27 cm), cover_page, abstract, sections (heading niveles 1-5, paragraph con citas APA7, blockquote, bullet_list, table APA7, figure), references_apa7 alfabeticas.";

/// Returns `true` when `model_name` identifies the Muda-RAG specialized model.
pub fn is_muda_rag_model(model_name: &str) -> bool {
    model_name.to_ascii_lowercase().contains("muda")
}

/// Extracts `<tool_call>{"name": ..., "arguments": ...}</tool_call>` from model output.
pub fn extract_tool_call(raw: &str) -> Option<(String, Value)> {
    let start_tag = "<tool_call>";
    let end_tag = "</tool_call>";
    let start = raw.find(start_tag)? + start_tag.len();
    let rest = &raw[start..];
    let end = rest.find(end_tag).unwrap_or(rest.len());
    let inner = extract_json(rest[..end].trim());
    let val: Value = serde_json::from_str(&inner).ok()?;
    let name = val.get("name").and_then(Value::as_str)?.trim().to_string();
    let args = val.get("arguments").cloned().unwrap_or_else(|| json!({}));
    if name.is_empty() {
        None
    } else {
        Some((name, args))
    }
}

fn push_muda_element(blocks: &mut Vec<Value>, el: &Value) {
    let el_type = el
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    match el_type.as_str() {
        "heading" => {
            if let Some(text) = el.get("text").and_then(Value::as_str).map(str::trim) {
                if !text.is_empty() {
                    let level = el.get("level").and_then(Value::as_u64).unwrap_or(1).clamp(1, 5);
                    blocks.push(json!({ "type": "heading", "level": level, "text": text }));
                }
            }
        }
        "paragraph" | "blockquote" => {
            if let Some(text) = el.get("text").and_then(Value::as_str).map(str::trim) {
                if !text.is_empty() {
                    blocks.push(json!({ "type": "paragraph", "text": text }));
                }
            }
        }
        "bullet_list" | "bullets" | "list" => {
            let items: Vec<String> = el
                .get("items")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            if !items.is_empty() {
                blocks.push(json!({ "type": "bullets", "items": items }));
            }
        }
        "table" => {
            let headers: Vec<String> = el
                .get("headers")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let rows: Vec<Vec<String>> = el
                .get("rows")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_array)
                        .map(|r| {
                            r.iter()
                                .map(|c| match c {
                                    Value::String(s) => s.clone(),
                                    other => other.to_string(),
                                })
                                .collect()
                        })
                        .collect()
                })
                .unwrap_or_default();
            if !headers.is_empty() || !rows.is_empty() {
                blocks.push(json!({ "type": "table", "headers": headers, "rows": rows }));
            }
        }
        _ => {
            if let Some(text) = el.get("text").and_then(Value::as_str).map(str::trim) {
                if !text.is_empty() {
                    blocks.push(json!({ "type": "paragraph", "text": text }));
                }
            }
        }
    }
}

/// Maps a `docx_apa7` JSON payload emitted by `MOTOR_DOCUMENTAL_MUDO_RAG_V1` into Kofu `.docx` blocks.
pub fn map_muda_docx_json_to_blocks(
    val: &Value,
    fallback_topic: &str,
    rag_sources: &[String],
) -> Option<(String, String, Vec<Value>)> {
    if val.get("status").and_then(Value::as_str) == Some("insufficient_evidence") {
        return None;
    }

    let cover = val.get("cover_page");
    let title = cover
        .and_then(|c| c.get("title"))
        .or_else(|| val.get("title"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_topic)
        .to_string();
    let subtitle = cover
        .and_then(|c| c.get("subtitle"))
        .or_else(|| val.get("subtitle"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();

    let mut blocks: Vec<Value> = vec![json!({ "type": "document_title", "text": title })];
    if !subtitle.is_empty() {
        blocks.push(json!({ "type": "document_subtitle", "text": subtitle }));
    }

    let abs_text = val
        .get("abstract")
        .and_then(|a| a.as_str().or_else(|| a.get("text").and_then(Value::as_str)))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(abs) = abs_text {
        blocks.push(json!({ "type": "heading", "level": 1, "text": "Resumen" }));
        blocks.push(json!({ "type": "paragraph", "text": abs }));
    }

    if let Some(sections) = val.get("sections").and_then(Value::as_array) {
        for sec in sections {
            if sec.get("type").is_some() {
                push_muda_element(&mut blocks, sec);
            } else {
                if let Some(heading) = sec
                    .get("title")
                    .or_else(|| sec.get("heading"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let lvl = sec.get("level").and_then(Value::as_u64).unwrap_or(1).clamp(1, 5);
                    blocks.push(json!({ "type": "heading", "level": lvl, "text": heading }));
                }
                if let Some(text) = sec.get("text").and_then(Value::as_str).map(str::trim) {
                    if !text.is_empty() {
                        blocks.push(json!({ "type": "paragraph", "text": text }));
                    }
                }
                if let Some(elems) = sec
                    .get("elements")
                    .or_else(|| sec.get("blocks"))
                    .or_else(|| sec.get("content"))
                    .and_then(Value::as_array)
                {
                    for el in elems {
                        push_muda_element(&mut blocks, el);
                    }
                }
            }
        }
    }

    let refs: Vec<String> = val
        .get("references_apa7")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .filter(|v: &Vec<String>| !v.is_empty())
        .unwrap_or_else(|| rag_sources.to_vec());

    if !refs.is_empty() {
        blocks.push(json!({ "type": "heading", "level": 1, "text": "Referencias" }));
        blocks.push(json!({ "type": "bullets", "items": refs }));
    }

    let content_count = blocks
        .iter()
        .filter(|b| {
            let t = b.get("type").and_then(Value::as_str).unwrap_or("");
            t != "document_title" && t != "document_subtitle"
        })
        .count();

    if content_count < 2 {
        None
    } else {
        Some((title, subtitle, blocks))
    }
}

#[allow(clippy::too_many_arguments)]
fn try_generate_word_muda_rag<F: FnMut(u8, &str)>(
    llm: &LlmClient,
    topic: &str,
    style: &StyleGuide,
    user_rag: Option<&RagIndex>,
    base_rag: &RagIndex,
    initial_rag: &FusedRagContext,
    base_opts: &GenerateOptions,
    cancel: Option<&AtomicBool>,
    all_rag_sources: &mut Vec<String>,
    on_progress: &mut F,
) -> Result<Option<DocPipelineResult>, LlmError> {
    let mut opts = base_opts.clone();
    opts.temperature = 0.1;
    opts.top_p = Some(0.9);
    opts.num_predict = opts.num_predict.max(1800);
    opts.disable_thinking = true;
    opts.system_prompt = Some(MUDA_RAG_SYSTEM_PROMPT.to_string());

    let mut prompt = format!(
        "Genera un documento Word (.docx) en formato APA 7 sobre el tema:\n{topic}\n\n\
         Estilo objetivo: {} ({}).\n\
         Consulta primero las fuentes RAG mediante <tool_call> y luego responde únicamente con el JSON `docx_apa7` completo.",
        style.label, style.id
    );

    for turn in 0..3 {
        check_cancelled(cancel)?;
        let mut chunks = 0usize;
        let mut last_emit = std::time::Instant::now();
        let base_turn_pct = 22 + ((turn as u8) * 18);
        let raw = llm.generate_stream(&prompt, &opts, cancel, |_| {
            chunks += 1;
            if last_emit.elapsed().as_millis() >= 250 {
                let bump = ((chunks / 40).min(12)) as u8;
                on_progress(
                    base_turn_pct.saturating_add(bump),
                    &format!("Muda-RAG generando ({chunks} fragmentos)…"),
                );
                last_emit = std::time::Instant::now();
            }
        })?;
        let cleaned = strip_think_tags(&raw);

        if let Some((tool_name, args)) = extract_tool_call(&cleaned) {
            let pct = 35 + ((turn as u8) * 18);
            on_progress(pct, &format!("Consultando RAG local ({tool_name})..."));

            let query = args
                .get("query")
                .or_else(|| args.get("semantic_query"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| topic.to_string());

            let fused = retrieve_fused_context(user_rag, base_rag, &query, 2000, None);
            push_unique_sources(all_rag_sources, &fused);

            let evidence = if !fused.context_block.is_empty() {
                fused.context_block
            } else if !initial_rag.context_block.is_empty() {
                initial_rag.context_block.clone()
            } else {
                "Sin resultados en la base RAG local; desarrolla el documento con rigor académico general evitando inventar cifras o DOIs.".to_string()
            };

            let tool_resp = json!({
                "tool": tool_name,
                "sources": all_rag_sources,
                "context": evidence,
            });
            prompt.push_str(&format!(
                "\n\n<tool_call>\n{}\n</tool_call>\n<tool_response>\n{}\n</tool_response>\n\
                 Ahora genera únicamente el objeto JSON `docx_apa7` completo.",
                serde_json::to_string(&json!({ "name": tool_name, "arguments": args }))
                    .unwrap_or_default(),
                serde_json::to_string(&tool_resp).unwrap_or_default()
            ));
            continue;
        }

        let candidate = extract_json(&cleaned);
        if let Ok(val) = serde_json::from_str::<Value>(&candidate) {
            if let Some((title, subtitle, blocks)) =
                map_muda_docx_json_to_blocks(&val, topic, all_rag_sources)
            {
                on_progress(92, "Mapeando documento APA7 a bloques Word...");
                let word_count = count_words_in_blocks(&blocks);
                let section_count = blocks
                    .iter()
                    .filter(|b| {
                        b.get("type").and_then(Value::as_str) == Some("heading")
                            && b.get("level").and_then(Value::as_u64) == Some(1)
                    })
                    .count();
                return Ok(Some(DocPipelineResult {
                    payload_value: json!({
                        "content": blocks,
                        "title": title,
                        "subtitle": subtitle,
                        "style_id": style.id,
                        "rag_sources": all_rag_sources,
                    }),
                    title,
                    subtitle,
                    word_count,
                    section_count,
                    rag_sources: all_rag_sources.clone(),
                    style_id: style.id.clone(),
                }));
            }
        }
        break;
    }

    Ok(None)
}

/// Sequential PowerPoint deck pipeline:
/// Stage 1 (Deck Architect JSON: cover + 6..8 slides) ->
/// Stage 2 (Sequential slide writer: 4..6 bullets <= 65 chars + 90..150 word speaker notes).
pub fn generate_pptx_deck<F: FnMut(u8, &str)>(
    llm: &LlmClient,
    topic: &str,
    template_name: Option<&str>,
    source_content: &str,
    base_opts: &GenerateOptions,
    cancel: Option<&AtomicBool>,
    mut on_progress: F,
) -> Result<DocPipelineResult, LlmError> {
    check_cancelled(cancel)?;
    on_progress(12, "Analizando tema, plantilla y fuentes RAG...");

    let style = detect_style_guide(template_name, topic, "pptx");
    let base_rag = load_base_rag();
    let user_rag = RagIndex::from_user_source_content(source_content);

    let mut all_rag_sources: Vec<String> = Vec::new();
    let initial_rag = retrieve_fused_context(user_rag.as_ref(), base_rag, topic, 1100, None);
    push_unique_sources(&mut all_rag_sources, &initial_rag);

    check_cancelled(cancel)?;
    on_progress(22, "Planificando arquitectura de diapositivas...");

    let mut arch_opts = base_opts.clone();
    arch_opts.num_predict = 450;
    arch_opts.temperature = 0.3;
    arch_opts.disable_thinking = true;
    arch_opts.json_mode = true;
    arch_opts.json_schema = Some(deck_architect_schema());
    arch_opts.system_prompt = Some(format!(
        "Eres un diseñador de presentaciones ejecutivas para '{label}'. \
         Planifica una portada (title + subtitle) y entre 6 y 8 diapositivas de contenido (slides). \
         Responde únicamente con JSON válido.",
        label = style.label
    ));

    let arch_prompt = format!(
        "Tema de la presentación:\n{topic}\n\n\
         {rag}\
         Genera JSON con title, subtitle y slides (6 a 8 diapositivas, cada una con title, objective y rag_query).",
        rag = if initial_rag.context_block.is_empty() {
            String::new()
        } else {
            format!("Contexto RAG inicial:\n{}\n\n", initial_rag.context_block)
        }
    );

    let outline = match generate_json_streaming(
        llm,
        &arch_prompt,
        &arch_opts,
        cancel,
        22,
        "Planificando diapositivas",
        &mut on_progress,
    ) {
        Ok(val) => parse_deck_outline(&val, topic, style),
        Err(LlmError::UnexpectedResponse { .. }) => fallback_deck_outline(topic, style, None),
        Err(err) => return Err(err),
    };

    let rules_text = style
        .rules
        .iter()
        .map(|r| format!("- {r}"))
        .collect::<Vec<_>>()
        .join("\n");
    let forbidden_text = style.forbidden_phrases.join(" | ");

    let stable_system_prompt = format!(
        "Eres un especialista en diseño de presentaciones '{label}'.\n\
         Título del deck: {title}\n\
         Tono: {tone}\n\
         Reglas:\n{rules_text}\n\
         Requisitos estrictos por diapositiva:\n\
         - 'bullets': exactamente 4 a 6 viñetas breves y de alto impacto (máximo 65 caracteres por viñeta).\n\
         - 'notes': notas del orador detalladas (entre 90 y 150 palabras) fundamentadas en el contexto RAG.\n\
         - PROHIBIDO usar frases como: {forbidden_text}.\n\
         - NO inventes autores, cifras ni fuentes fuera del contexto proporcionado.\n\
         Responde únicamente con JSON válido.",
        label = style.label,
        title = outline.title,
        tone = style.tone,
    );

    let total_slides = outline.slides.len();
    let deck_overview = outline
        .slides
        .iter()
        .enumerate()
        .map(|(i, s)| format!("{}. {}", i + 1, s.title))
        .collect::<Vec<_>>()
        .join("\n");

    let mut slides_out: Vec<Value> = Vec::with_capacity(total_slides + 1);
    slides_out.push(json!({
        "layout": 0,
        "type": "title",
        "title": outline.title,
        "subtitle": outline.subtitle,
        "notes": format!("Portada de la presentación sobre {}. {}", outline.title, outline.subtitle),
    }));

    let mut rolling_slide_summaries: Vec<String> = Vec::with_capacity(total_slides);
    let mut total_words = count_words(&outline.title) + count_words(&outline.subtitle);

    let slide_queries: Vec<String> = outline
        .slides
        .iter()
        .map(|sp| {
            if sp.rag_query.trim().is_empty() {
                format!("{topic} {}", sp.title)
            } else {
                format!("{} {}", sp.rag_query, sp.title)
            }
        })
        .collect();
    let prefetched_slide_rags =
        prefetch_rag_contexts(user_rag.as_ref(), base_rag, &slide_queries, 1600);

    for (idx, sp) in outline.slides.iter().enumerate() {
        check_cancelled(cancel)?;
        let pct = 30 + (((idx * 58) / total_slides.max(1)) as u8);
        on_progress(
            pct,
            &format!(
                "Redactando diapositiva {}/{}: {}...",
                idx + 1,
                total_slides,
                sp.title
            ),
        );

        let slide_rag = &prefetched_slide_rags[idx];
        push_unique_sources(&mut all_rag_sources, slide_rag);

        let prior = if rolling_slide_summaries.is_empty() {
            "Ninguna (primera diapositiva de contenido).".to_string()
        } else {
            rolling_slide_summaries.join("\n")
        };

        let slide_prompt = format!(
            "Estructura de la presentación:\n{deck_overview}\n\n\
             Diapositivas previas:\n{prior}\n\n\
             DIAPOSITIVA ACTUAL ({idx_1}/{total_slides}): {s_title}\n\
             Objetivo: {objective}\n\n\
             {rag}\
             Devuelve JSON con 'bullets' (4 a 6 líneas <= 65 caracteres cada una) y 'notes' (90 a 150 palabras).",
            idx_1 = idx + 1,
            s_title = sp.title,
            objective = sp.objective,
            rag = if slide_rag.context_block.is_empty() {
                String::new()
            } else {
                format!("Contexto RAG:\n{}\n\n", slide_rag.context_block)
            }
        );

        let mut slide_opts = base_opts.clone();
        slide_opts.system_prompt = Some(stable_system_prompt.clone());
        slide_opts.num_predict = 650;
        slide_opts.temperature = 0.4;
        slide_opts.disable_thinking = true;
        slide_opts.json_mode = true;
        slide_opts.json_schema = Some(slide_content_schema());

        let parsed = llm.generate_json(&slide_prompt, &slide_opts)?;
        let mut clean_bullets: Vec<String> = parsed
            .get("bullets")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|b| strip_forbidden_phrases_from_line(&strip_think_tags(b), &style.forbidden_phrases))
                    .map(|b| wrap_line_at_max_chars(&b, 65))
                    .filter(|b| !b.is_empty())
                    .take(6)
                    .collect()
            })
            .unwrap_or_default();

        if clean_bullets.is_empty() {
            clean_bullets.push(wrap_line_at_max_chars(&sp.objective, 65));
        }

        let raw_notes = parsed
            .get("notes")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let clean_notes = clean_section_markdown(raw_notes, &sp.title, &style.forbidden_phrases);

        total_words += count_words(&sp.title)
            + clean_bullets.iter().map(|b| count_words(b)).sum::<usize>()
            + count_words(&clean_notes);

        let body_text = clean_bullets
            .iter()
            .map(|b| format!("- {b}"))
            .collect::<Vec<_>>()
            .join("\n");

        rolling_slide_summaries.push(format!("- {}: {}", sp.title, clean_bullets.join("; ")));

        slides_out.push(json!({
            "layout": 1,
            "title": sp.title,
            "bullets": clean_bullets,
            "text": body_text,
            "notes": clean_notes,
        }));
    }

    check_cancelled(cancel)?;
    on_progress(92, "Finalizando estructura de presentación...");

    let section_count = slides_out.len();
    Ok(DocPipelineResult {
        payload_value: json!({
            "slides": slides_out,
            "title": outline.title,
            "subtitle": outline.subtitle,
            "style_id": style.id,
            "rag_sources": all_rag_sources,
        }),
        title: outline.title,
        subtitle: outline.subtitle,
        word_count: total_words,
        section_count,
        rag_sources: all_rag_sources,
        style_id: style.id.clone(),
    })
}
