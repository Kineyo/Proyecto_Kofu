//! Hybrid offline RAG engine: KBIN binary index + ES/EN BM25 + optional embedding RRF fusion.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::binary_store::{
    decode_kbin, encode_kbin, BinaryStoreError, KBIN_KIND_RAG_INDEX, KBIN_MAX_UNCOMPRESSED_BYTES,
};
use crate::llm_client::LlmClient;

/// Compressed KBIN v1 binary of the base Wikipedia ES + Alpaca ES knowledge index.
pub const BASE_RAG_KBIN: &[u8] = include_bytes!("../data/kofu_rag_wiki_alpaca.kbin");
/// Compressed KBIN v1 binary of the `shebxyd/muda-rag-synthetic-es` knowledge index.
pub const MUDA_RAG_KBIN: &[u8] = include_bytes!("../data/muda_rag_synthetic_es.kbin");

const STOPWORDS_ES_EN: &[&str] = &[
    "de", "la", "que", "el", "en", "y", "a", "los", "del", "se", "las", "por", "un", "para",
    "con", "no", "una", "su", "al", "lo", "como", "mas", "pero", "sus", "le", "ya", "o", "este",
    "si", "porque", "esta", "entre", "cuando", "muy", "sin", "sobre", "tambien", "me", "hasta",
    "hay", "donde", "quien", "desde", "todo", "nos", "durante", "todos", "uno", "les", "ni",
    "contra", "otros", "ese", "eso", "ante", "ellos", "esto", "mi", "antes", "algunos", "unos",
    "yo", "otro", "otras", "otra", "tanto", "esa", "estos", "mucho", "quienes", "nada", "muchos",
    "cual", "poco", "ella", "estar", "estas", "algunas", "algo", "nosotros", "the", "and", "for",
    "that", "with", "this", "from", "are", "was", "were", "have", "has", "had", "not", "but",
    "you", "your", "can", "will", "into", "its", "they", "their", "them",
];

static STOPWORD_SET: OnceLock<HashSet<&'static str>> = OnceLock::new();
static BASE_RAG_INDEX: OnceLock<RagIndex> = OnceLock::new();
static MUDA_RAG_INDEX: OnceLock<RagIndex> = OnceLock::new();

fn stopword_set() -> &'static HashSet<&'static str> {
    STOPWORD_SET.get_or_init(|| STOPWORDS_ES_EN.iter().copied().collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum RagSourceKind {
    WikipediaEs = 1,
    AlpacaEs = 2,
    UserAttachment = 3,
    MudaRagEs = 4,
}

impl RagSourceKind {
    fn from_u8(val: u8) -> Result<Self, BinaryStoreError> {
        match val {
            1 => Ok(Self::WikipediaEs),
            2 => Ok(Self::AlpacaEs),
            3 => Ok(Self::UserAttachment),
            4 => Ok(Self::MudaRagEs),
            other => Err(BinaryStoreError::CorruptLayout(format!(
                "invalid RagSourceKind byte: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RagDoc {
    pub id: u32,
    pub source_kind: RagSourceKind,
    pub doc_len: u32,
    pub title: String,
    pub domain: String,
    pub citation: String,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RagPosting {
    pub doc_id: u32,
    pub tf: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RagTermEntry {
    pub df: u32,
    pub postings: Vec<RagPosting>,
}

#[derive(Debug, Clone)]
pub struct RagIndex {
    pub docs: Vec<RagDoc>,
    pub avgdl: f32,
    pub terms: BTreeMap<String, RagTermEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RagHit {
    pub doc_id: u32,
    pub source_kind: RagSourceKind,
    pub title: String,
    pub citation: String,
    pub text: String,
    pub score: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FusedRagContext {
    pub context_block: String,
    pub user_sources: Vec<String>,
    pub wiki_sources: Vec<String>,
    pub alpaca_patterns_count: usize,
    #[serde(default)]
    pub muda_rag_sources: Vec<String>,
}

#[inline]
fn fold_latin_char(ch: char) -> Option<char> {
    if ('\u{0300}'..='\u{036F}').contains(&ch) {
        return None;
    }
    let mapped = match ch {
        'a'..='z' | '0'..='9' => ch,
        'A'..='Z' => ch.to_ascii_lowercase(),
        'á' | 'à' | 'ä' | 'â' | 'ã' | 'å' | 'Á' | 'À' | 'Ä' | 'Â' | 'Ã' | 'Å' => 'a',
        'é' | 'è' | 'ë' | 'ê' | 'É' | 'È' | 'Ë' | 'Ê' => 'e',
        'í' | 'ì' | 'ï' | 'î' | 'Í' | 'Ì' | 'Ï' | 'Î' => 'i',
        'ó' | 'ò' | 'ö' | 'ô' | 'õ' | 'Ó' | 'Ò' | 'Ö' | 'Ô' | 'Õ' => 'o',
        'ú' | 'ù' | 'ü' | 'û' | 'Ú' | 'Ù' | 'Ü' | 'Û' => 'u',
        'ñ' | 'Ñ' => 'n',
        'ç' | 'Ç' => 'c',
        'ý' | 'ÿ' | 'Ý' | 'Ÿ' => 'y',
        _ => ' ',
    };
    Some(mapped)
}

/// Normalizes and tokenizes Spanish/English text with accent folding, `len >= 3`, and stopword removal.
/// Matches the exact KBIN v1 index tokenizer specification.
pub fn tokenize_es_en(text: &str) -> Vec<String> {
    let stopwords = stopword_set();
    let mut tokens = Vec::new();
    let mut current = String::new();

    for ch in text.chars() {
        let Some(mapped) = fold_latin_char(ch) else {
            continue;
        };
        if mapped.is_ascii_alphanumeric() {
            current.push(mapped);
        } else if !current.is_empty() {
            if current.len() >= 3 && !stopwords.contains(current.as_str()) {
                tokens.push(std::mem::take(&mut current));
            } else {
                current.clear();
            }
        }
    }

    if current.len() >= 3 && !stopwords.contains(current.as_str()) {
        tokens.push(current);
    }

    tokens
}

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8], BinaryStoreError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| BinaryStoreError::CorruptLayout("cursor overflow".into()))?;
        if end > self.buf.len() {
            return Err(BinaryStoreError::CorruptLayout(format!(
                "unexpected EOF at offset {} (need {n} bytes)",
                self.pos
            )));
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, BinaryStoreError> {
        Ok(self.read_bytes(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16, BinaryStoreError> {
        let b = self.read_bytes(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, BinaryStoreError> {
        let b = self.read_bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_f32(&mut self) -> Result<f32, BinaryStoreError> {
        let b = self.read_bytes(4)?;
        Ok(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_str_u16(&mut self) -> Result<String, BinaryStoreError> {
        let len = self.read_u16()? as usize;
        let bytes = self.read_bytes(len)?;
        std::str::from_utf8(bytes)
            .map(ToString::to_string)
            .map_err(|e| BinaryStoreError::CorruptLayout(format!("invalid UTF-8 string: {e}")))
    }

    fn read_str_u32(&mut self) -> Result<String, BinaryStoreError> {
        let len = self.read_u32()? as usize;
        if len > KBIN_MAX_UNCOMPRESSED_BYTES {
            return Err(BinaryStoreError::PayloadTooLarge(len));
        }
        let bytes = self.read_bytes(len)?;
        std::str::from_utf8(bytes)
            .map(ToString::to_string)
            .map_err(|e| BinaryStoreError::CorruptLayout(format!("invalid UTF-8 text: {e}")))
    }
}

fn write_str_u16(out: &mut Vec<u8>, s: &str) -> Result<(), BinaryStoreError> {
    let bytes = s.as_bytes();
    let len = u16::try_from(bytes.len()).map_err(|_| {
        BinaryStoreError::CorruptLayout(format!("string exceeds u16 length ({} bytes)", bytes.len()))
    })?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

fn write_str_u32(out: &mut Vec<u8>, s: &str) -> Result<(), BinaryStoreError> {
    let bytes = s.as_bytes();
    let len = u32::try_from(bytes.len()).map_err(|_| {
        BinaryStoreError::CorruptLayout(format!("text exceeds u32 length ({} bytes)", bytes.len()))
    })?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

/// Encodes a [`RagIndex`] into a `Kind = 1` KBIN v1 binary container.
pub fn encode_rag_index_kbin(index: &RagIndex) -> Result<Vec<u8>, BinaryStoreError> {
    let mut payload = Vec::with_capacity(index.docs.len() * 512 + index.terms.len() * 32 + 16);
    let doc_count = u32::try_from(index.docs.len())
        .map_err(|_| BinaryStoreError::CorruptLayout("too many documents".into()))?;
    payload.extend_from_slice(&doc_count.to_le_bytes());
    payload.extend_from_slice(&index.avgdl.to_le_bytes());

    for doc in &index.docs {
        payload.push(doc.source_kind as u8);
        payload.extend_from_slice(&doc.doc_len.to_le_bytes());
        write_str_u16(&mut payload, &doc.title)?;
        write_str_u16(&mut payload, &doc.domain)?;
        write_str_u16(&mut payload, &doc.citation)?;
        write_str_u32(&mut payload, &doc.text)?;
    }

    let term_count = u32::try_from(index.terms.len())
        .map_err(|_| BinaryStoreError::CorruptLayout("too many terms".into()))?;
    payload.extend_from_slice(&term_count.to_le_bytes());

    for (term, entry) in &index.terms {
        write_str_u16(&mut payload, term)?;
        payload.extend_from_slice(&entry.df.to_le_bytes());
        let postings_len = u32::try_from(entry.postings.len())
            .map_err(|_| BinaryStoreError::CorruptLayout("too many postings".into()))?;
        payload.extend_from_slice(&postings_len.to_le_bytes());
        for p in &entry.postings {
            payload.extend_from_slice(&p.doc_id.to_le_bytes());
            payload.extend_from_slice(&p.tf.to_le_bytes());
        }
    }

    encode_kbin(KBIN_KIND_RAG_INDEX, &payload)
}

/// Decodes a `Kind = 1` KBIN v1 binary container into a [`RagIndex`].
pub fn decode_rag_index_kbin(bytes: &[u8]) -> Result<RagIndex, BinaryStoreError> {
    let (_, payload) = decode_kbin(bytes, Some(KBIN_KIND_RAG_INDEX))?;
    let mut cur = Cursor::new(&payload);

    let doc_count = cur.read_u32()? as usize;
    if doc_count > 500_000 {
        return Err(BinaryStoreError::CorruptLayout(format!(
            "unreasonable doc_count: {doc_count}"
        )));
    }
    let avgdl = cur.read_f32()?;
    let mut docs = Vec::with_capacity(doc_count);

    for id in 0..doc_count {
        let source_kind = RagSourceKind::from_u8(cur.read_u8()?)?;
        let doc_len = cur.read_u32()?;
        let title = cur.read_str_u16()?;
        let domain = cur.read_str_u16()?;
        let citation = cur.read_str_u16()?;
        let text = cur.read_str_u32()?;
        docs.push(RagDoc {
            id: id as u32,
            source_kind,
            doc_len,
            title,
            domain,
            citation,
            text,
        });
    }

    let term_count = cur.read_u32()? as usize;
    if term_count > 5_000_000 {
        return Err(BinaryStoreError::CorruptLayout(format!(
            "unreasonable term_count: {term_count}"
        )));
    }
    let mut terms = BTreeMap::new();
    for _ in 0..term_count {
        let term = cur.read_str_u16()?;
        let df = cur.read_u32()?;
        let postings_len = cur.read_u32()? as usize;
        if postings_len > doc_count {
            return Err(BinaryStoreError::CorruptLayout(format!(
                "postings_len {postings_len} exceeds doc_count {doc_count}"
            )));
        }
        let mut postings = Vec::with_capacity(postings_len);
        for _ in 0..postings_len {
            let doc_id = cur.read_u32()?;
            let tf = cur.read_u16()?;
            if (doc_id as usize) >= doc_count {
                return Err(BinaryStoreError::CorruptLayout(format!(
                    "posting doc_id {doc_id} out of range (doc_count={doc_count})"
                )));
            }
            postings.push(RagPosting { doc_id, tf });
        }
        terms.insert(term, RagTermEntry { df, postings });
    }

    Ok(RagIndex { docs, avgdl, terms })
}

/// Loads and caches the embedded `shebxyd/muda-rag-synthetic-es` knowledge base from `muda_rag_synthetic_es.kbin`.
pub fn load_muda_rag() -> &'static RagIndex {
    MUDA_RAG_INDEX.get_or_init(|| {
        decode_rag_index_kbin(MUDA_RAG_KBIN)
            .expect("embedded muda_rag_synthetic_es.kbin must be valid Kind=1 KBIN")
    })
}

/// Loads and caches the embedded base RAG knowledge base (Wikipedia ES + Alpaca ES + Muda-RAG Synthetic ES).
pub fn load_base_rag() -> &'static RagIndex {
    BASE_RAG_INDEX.get_or_init(|| {
        let wiki_alpaca = decode_rag_index_kbin(BASE_RAG_KBIN)
            .expect("embedded kofu_rag_wiki_alpaca.kbin must be valid Kind=1 KBIN");
        let muda_rag = load_muda_rag();
        let mut combined_docs = Vec::with_capacity(wiki_alpaca.docs.len() + muda_rag.docs.len());
        let mut combined_terms = wiki_alpaca.terms.clone();
        let offset = wiki_alpaca.docs.len() as u32;

        combined_docs.extend(wiki_alpaca.docs.iter().cloned());
        for doc in &muda_rag.docs {
            let mut shifted = doc.clone();
            shifted.id += offset;
            combined_docs.push(shifted);
        }

        for (term, entry) in &muda_rag.terms {
            let target = combined_terms
                .entry(term.clone())
                .or_insert_with(|| RagTermEntry {
                    df: 0,
                    postings: Vec::new(),
                });
            for p in &entry.postings {
                target.postings.push(RagPosting {
                    doc_id: p.doc_id + offset,
                    tf: p.tf,
                });
            }
            target.df = target.postings.len() as u32;
        }

        let total_len: u64 = combined_docs.iter().map(|d| d.doc_len as u64).sum();
        let avgdl = if combined_docs.is_empty() {
            0.0
        } else {
            total_len as f32 / combined_docs.len() as f32
        };

        RagIndex {
            docs: combined_docs,
            avgdl,
            terms: combined_terms,
        }
    })
}

fn chunk_words(text: &str, chunk_words: usize, overlap_words: usize) -> Vec<String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    if words.len() <= chunk_words {
        return vec![words.join(" ")];
    }
    let step = chunk_words.saturating_sub(overlap_words).max(1);
    let mut chunks = Vec::new();
    let mut start = 0usize;
    while start < words.len() {
        let end = (start + chunk_words).min(words.len());
        chunks.push(words[start..end].join(" "));
        if end == words.len() {
            break;
        }
        start += step;
    }
    chunks
}

fn parse_attachment_sections(source_content: &str) -> Vec<(String, String)> {
    let mut sections: Vec<(String, String)> = Vec::new();
    let mut current_name: Option<String> = None;
    let mut current_lines: Vec<&str> = Vec::new();

    for line in source_content.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("[Archivo:") {
            if let Some(end_bracket) = rest.find(']') {
                let prev_body = current_lines.join("\n").trim().to_string();
                if !prev_body.is_empty() {
                    sections.push((
                        current_name.unwrap_or_else(|| "Documento adjunto".to_string()),
                        prev_body,
                    ));
                }
                current_lines.clear();
                let parsed_name = rest[..end_bracket].trim();
                current_name = Some(if parsed_name.is_empty() {
                    "Documento adjunto".to_string()
                } else {
                    parsed_name.to_string()
                });
                let trailing = rest[end_bracket + 1..].trim();
                if !trailing.is_empty() {
                    current_lines.push(trailing);
                }
                continue;
            }
        }
        current_lines.push(line);
    }

    let tail = current_lines.join("\n").trim().to_string();
    if !tail.is_empty() {
        sections.push((
            current_name.unwrap_or_else(|| "Material adjunto".to_string()),
            tail,
        ));
    }
    sections
}

impl RagIndex {
    /// Builds a BM25 [`RagIndex`] from raw `(source_kind, title, domain, citation, text)` records.
    pub fn build_from_records(records: Vec<(RagSourceKind, String, String, String, String)>) -> Self {
        let mut docs = Vec::with_capacity(records.len());
        let mut terms: BTreeMap<String, RagTermEntry> = BTreeMap::new();
        let mut total_len: u64 = 0;

        for (idx, (source_kind, title, domain, citation, text)) in records.into_iter().enumerate() {
            let doc_id = idx as u32;
            let combined = format!("{title} {text}");
            let toks = tokenize_es_en(&combined);
            let doc_len = toks.len() as u32;
            total_len += doc_len as u64;

            let mut tf_map: HashMap<String, u16> = HashMap::new();
            for tok in toks {
                let count = tf_map.entry(tok).or_insert(0);
                *count = count.saturating_add(1);
            }

            for (term, tf) in tf_map {
                let entry = terms.entry(term).or_insert_with(|| RagTermEntry {
                    df: 0,
                    postings: Vec::new(),
                });
                entry.df += 1;
                entry.postings.push(RagPosting { doc_id, tf });
            }

            docs.push(RagDoc {
                id: doc_id,
                source_kind,
                doc_len,
                title,
                domain,
                citation,
                text,
            });
        }

        let avgdl = if docs.is_empty() {
            0.0
        } else {
            total_len as f32 / docs.len() as f32
        };

        Self { docs, avgdl, terms }
    }

    /// Parses `[Archivo: ...]` blocks or plain text into ~420-word overlapping chunks (75-word overlap)
    /// and builds an in-memory BM25 index ONLY from current user attachments.
    pub fn from_user_source_content(source_content: &str) -> Option<Self> {
        let trimmed = source_content.trim();
        if trimmed.is_empty() {
            return None;
        }

        let sections = parse_attachment_sections(trimmed);
        let mut records = Vec::new();
        for (name, body) in sections {
            let chunks = chunk_words(&body, 420, 75);
            let total_chunks = chunks.len();
            for (i, chunk) in chunks.into_iter().enumerate() {
                let title = if total_chunks > 1 {
                    format!("{name} (parte {}/{})", i + 1, total_chunks)
                } else {
                    name.clone()
                };
                let citation = format!("Archivo adjunto: {name}");
                records.push((
                    RagSourceKind::UserAttachment,
                    title,
                    "user_attachment".to_string(),
                    citation,
                    chunk,
                ));
            }
        }

        if records.is_empty() {
            return None;
        }
        Some(Self::build_from_records(records))
    }

    /// Retrieves top BM25 matches for `query`.
    pub fn retrieve_bm25(&self, query: &str, top_k: usize) -> Vec<RagHit> {
        if self.docs.is_empty() || top_k == 0 {
            return Vec::new();
        }
        let q_tokens = tokenize_es_en(query);
        if q_tokens.is_empty() {
            return Vec::new();
        }

        let n = self.docs.len() as f32;
        let avgdl = if self.avgdl > 0.0 { self.avgdl } else { 1.0 };
        let k1 = 1.5_f32;
        let b = 0.75_f32;

        let mut scores: HashMap<u32, f32> = HashMap::new();
        let mut unique_q: HashSet<&str> = HashSet::new();
        for tok in &q_tokens {
            if !unique_q.insert(tok.as_str()) {
                continue;
            }
            let Some(entry) = self.terms.get(tok.as_str()) else {
                continue;
            };
            let df = entry.df as f32;
            // Lucene BM25+ non-negative IDF so small 1-2 chunk user indices still score cleanly.
            let idf = (1.0 + (n - df + 0.5) / (df + 0.5)).ln();
            for posting in &entry.postings {
                let doc_len = self
                    .docs
                    .get(posting.doc_id as usize)
                    .map(|d| d.doc_len as f32)
                    .unwrap_or(avgdl);
                let tf = posting.tf as f32;
                let denom = tf + k1 * (1.0 - b + b * (doc_len / avgdl));
                let term_score = idf * ((tf * (k1 + 1.0)) / denom.max(1e-6));
                *scores.entry(posting.doc_id).or_insert(0.0) += term_score;
            }
        }

        let mut ranked: Vec<(u32, f32)> = scores.into_iter().filter(|(_, s)| *s > 0.0).collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        ranked.truncate(top_k);

        ranked
            .into_iter()
            .filter_map(|(doc_id, score)| {
                let doc = self.docs.get(doc_id as usize)?;
                Some(RagHit {
                    doc_id: doc.id,
                    source_kind: doc.source_kind,
                    title: doc.title.clone(),
                    citation: doc.citation.clone(),
                    text: doc.text.clone(),
                    score,
                })
            })
            .collect()
    }

    /// Hybrid retrieval: BM25 candidate selection + optional RRF cosine re-ranking via `LlmClient::embed`.
    pub fn retrieve_hybrid(
        &self,
        query: &str,
        top_k: usize,
        max_chars: usize,
        llm: Option<&LlmClient>,
    ) -> Vec<RagHit> {
        if self.docs.is_empty() || top_k == 0 {
            return Vec::new();
        }
        let pool_size = (top_k.saturating_mul(3)).max(12);
        let mut candidates = self.retrieve_bm25(query, pool_size);
        if candidates.is_empty() {
            return Vec::new();
        }

        if let Some(client) = llm {
            if candidates.len() > 1 {
                let mut texts_owned: Vec<String> = Vec::with_capacity(candidates.len() + 1);
                texts_owned.push(truncate_chars(query, 800));
                for hit in &candidates {
                    texts_owned.push(truncate_chars(&format!("{} {}", hit.title, hit.text), 1200));
                }
                let refs: Vec<&str> = texts_owned.iter().map(String::as_str).collect();
                if let Some(vecs) = client.embed(&refs) {
                    if vecs.len() == candidates.len() + 1 {
                        let q_vec = &vecs[0];
                        let mut cos_scored: Vec<(usize, f32)> = candidates
                            .iter()
                            .enumerate()
                            .map(|(i, _)| (i, cosine_similarity(q_vec, &vecs[i + 1])))
                            .collect();
                        cos_scored.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

                        let mut cos_ranks = vec![0usize; candidates.len()];
                        for (rank, (orig_idx, _)) in cos_scored.iter().enumerate() {
                            cos_ranks[*orig_idx] = rank + 1;
                        }

                        const RRF_K: f32 = 60.0;
                        for (bm25_idx, hit) in candidates.iter_mut().enumerate() {
                            let bm25_rank = (bm25_idx + 1) as f32;
                            let cos_rank = cos_ranks[bm25_idx] as f32;
                            hit.score = 1.0 / (RRF_K + bm25_rank) + 1.0 / (RRF_K + cos_rank);
                        }
                        candidates.sort_by(|a, b| {
                            b.score
                                .total_cmp(&a.score)
                                .then_with(|| a.doc_id.cmp(&b.doc_id))
                        });
                    }
                }
            }
        }

        apply_char_budget(candidates, top_k, max_chars)
    }
}

fn apply_char_budget(mut hits: Vec<RagHit>, top_k: usize, max_chars: usize) -> Vec<RagHit> {
    hits.truncate(top_k);
    if max_chars == 0 {
        return hits;
    }
    let mut selected = Vec::with_capacity(hits.len());
    let mut used = 0usize;
    for mut hit in hits {
        let len = hit.text.chars().count();
        if used + len <= max_chars {
            used += len;
            selected.push(hit);
        } else {
            let remaining = max_chars.saturating_sub(used);
            if selected.is_empty() && remaining >= 80 {
                hit.text = truncate_chars(&hit.text, remaining);
                selected.push(hit);
            } else if remaining >= 180 {
                hit.text = truncate_chars(&hit.text, remaining);
                selected.push(hit);
            }
            break;
        }
    }
    selected
}

fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0_f32;
    let mut norm_a = 0.0_f32;
    let mut norm_b = 0.0_f32;
    for (&x, &y) in a.iter().zip(b.iter()) {
        dot += x * y;
        norm_a += x * x;
        norm_b += y * y;
    }
    let denom = norm_a.sqrt() * norm_b.sqrt();
    if denom <= 1e-9 || !denom.is_finite() {
        0.0
    } else {
        dot / denom
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out = String::new();
    for (idx, ch) in text.chars().enumerate() {
        if idx >= max_chars.saturating_sub(3) {
            break;
        }
        out.push(ch);
    }
    if let Some(last_space) = out.rfind(' ') {
        if last_space > out.len() / 2 {
            out.truncate(last_space);
        }
    }
    out.push_str("...");
    out
}

fn push_unique(vec: &mut Vec<String>, item: &str) {
    let trimmed = item.trim();
    if !trimmed.is_empty() && !vec.iter().any(|existing| existing == trimmed) {
        vec.push(trimmed.to_string());
    }
}

/// Fuses user attachment context (prioritized up to 70% of `max_chars` when present)
/// with Wikipedia ES factual evidence and Alpaca ES analytical patterns from `base_rag`.
pub fn retrieve_fused_context(
    user_rag: Option<&RagIndex>,
    base_rag: &RagIndex,
    query: &str,
    max_chars: usize,
    llm: Option<&LlmClient>,
) -> FusedRagContext {
    let mut result = FusedRagContext::default();
    if max_chars == 0 {
        return result;
    }

    let mut sections: Vec<String> = Vec::new();
    let mut used_chars = 0usize;

    if let Some(u_rag) = user_rag {
        if !u_rag.docs.is_empty() {
            let user_budget = ((max_chars * 70) / 100).max(300.min(max_chars));
            let mut user_hits = u_rag.retrieve_hybrid(query, 4, user_budget, llm);
            if user_hits.is_empty() {
                if let Some(first_doc) = u_rag.docs.first() {
                    user_hits.push(RagHit {
                        doc_id: first_doc.id,
                        source_kind: first_doc.source_kind,
                        title: first_doc.title.clone(),
                        citation: first_doc.citation.clone(),
                        text: truncate_chars(&first_doc.text, user_budget),
                        score: 0.1,
                    });
                }
            }
            for hit in user_hits {
                let block = format!("[Fuente adjunta: {}]\n{}", hit.citation, hit.text);
                let block_len = block.chars().count();
                if used_chars + block_len + 2 <= max_chars || sections.is_empty() {
                    let fitted = if used_chars + block_len > max_chars {
                        truncate_chars(&block, max_chars.saturating_sub(used_chars))
                    } else {
                        block
                    };
                    used_chars += fitted.chars().count() + 2;
                    sections.push(fitted);
                    push_unique(&mut result.user_sources, &hit.citation);
                }
            }
        }
    }

    let remaining_budget = max_chars.saturating_sub(used_chars);
    if remaining_budget >= 120 && !base_rag.docs.is_empty() {
        let base_hits = base_rag.retrieve_hybrid(query, 6, remaining_budget, llm);
        for hit in base_hits {
            let block = match hit.source_kind {
                RagSourceKind::WikipediaEs => {
                    format!("[Referencia factual: {}]\n{}", hit.citation, hit.text)
                }
                RagSourceKind::AlpacaEs => {
                    format!("[Patrón de análisis y redacción]\n{}", hit.text)
                }
                RagSourceKind::UserAttachment => {
                    format!("[Fuente adjunta: {}]\n{}", hit.citation, hit.text)
                }
                RagSourceKind::MudaRagEs => {
                    format!("[Dataset RAG Muda-ES: {}]\n{}", hit.citation, hit.text)
                }
            };
            let avail = max_chars.saturating_sub(used_chars);
            if avail < 100 {
                break;
            }
            let block_len = block.chars().count();
            let fitted = if block_len > avail {
                truncate_chars(&block, avail)
            } else {
                block
            };
            used_chars += fitted.chars().count() + 2;
            sections.push(fitted);

            match hit.source_kind {
                RagSourceKind::WikipediaEs => push_unique(&mut result.wiki_sources, &hit.citation),
                RagSourceKind::AlpacaEs => result.alpaca_patterns_count += 1,
                RagSourceKind::UserAttachment => push_unique(&mut result.user_sources, &hit.citation),
                RagSourceKind::MudaRagEs => push_unique(&mut result.muda_rag_sources, &hit.citation),
            }
        }
    }

    result.context_block = sections.join("\n\n");
    result
}
