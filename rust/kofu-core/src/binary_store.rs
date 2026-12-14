//! KBIN v1 compressed binary container with CRC32 integrity verification.
//!
//! Layout (14-byte little-endian header + zlib level-9 payload):
//! - Bytes `0..4`: `b"KBIN"`
//! - Byte `4`: version (`1u8`)
//! - Byte `5`: kind (`1` = RAG index, `2` = JSON, `3` = UTF-8 text)
//! - Bytes `6..10`: `uncompressed_len` (`u32` LE)
//! - Bytes `10..14`: `crc32` (`u32` LE) of uncompressed payload
//! - Bytes `14..`: zlib-compressed payload

use std::io::{Read, Write};

use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use serde::de::DeserializeOwned;
use serde::Serialize;
use thiserror::Error;

pub const KBIN_MAGIC: &[u8; 4] = b"KBIN";
pub const KBIN_VERSION: u8 = 1;
pub const KBIN_HEADER_LEN: usize = 14;
pub const KBIN_MAX_UNCOMPRESSED_BYTES: usize = 64 * 1024 * 1024;

pub const KBIN_KIND_RAG_INDEX: u8 = 1;
pub const KBIN_KIND_JSON: u8 = 2;
pub const KBIN_KIND_TEXT: u8 = 3;

#[derive(Debug, Error)]
pub enum BinaryStoreError {
    #[error("KBIN data too short ({0} bytes, need at least {KBIN_HEADER_LEN})")]
    TruncatedHeader(usize),
    #[error("invalid KBIN magic header")]
    InvalidMagic,
    #[error("unsupported KBIN version: {0}")]
    UnsupportedVersion(u8),
    #[error("invalid KBIN kind: {0}")]
    InvalidKind(u8),
    #[error("unexpected KBIN kind: expected {expected}, got {actual}")]
    UnexpectedKind { expected: u8, actual: u8 },
    #[error("KBIN uncompressed length {0} exceeds maximum {KBIN_MAX_UNCOMPRESSED_BYTES} bytes")]
    PayloadTooLarge(usize),
    #[error("KBIN uncompressed length mismatch: header={expected}, actual={actual}")]
    LengthMismatch { expected: usize, actual: usize },
    #[error("KBIN CRC32 mismatch: expected={expected:#010x}, actual={actual:#010x}")]
    CrcMismatch { expected: u32, actual: u32 },
    #[error("KBIN zlib compression/decompression error: {0}")]
    Zlib(#[from] std::io::Error),
    #[error("KBIN JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("KBIN binary layout error: {0}")]
    CorruptLayout(String),
}

#[inline]
fn is_valid_kind(kind: u8) -> bool {
    matches!(kind, KBIN_KIND_RAG_INDEX | KBIN_KIND_JSON | KBIN_KIND_TEXT)
}

/// Encodes `payload` into a KBIN v1 container with CRC32 and zlib level-9 compression.
pub fn encode_kbin(kind: u8, payload: &[u8]) -> Result<Vec<u8>, BinaryStoreError> {
    if !is_valid_kind(kind) {
        return Err(BinaryStoreError::InvalidKind(kind));
    }
    if payload.len() > KBIN_MAX_UNCOMPRESSED_BYTES {
        return Err(BinaryStoreError::PayloadTooLarge(payload.len()));
    }
    let uncompressed_len = u32::try_from(payload.len())
        .map_err(|_| BinaryStoreError::PayloadTooLarge(payload.len()))?;
    let crc = crc32fast::hash(payload);

    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(payload)?;
    let compressed = encoder.finish()?;

    let mut out = Vec::with_capacity(KBIN_HEADER_LEN + compressed.len());
    out.extend_from_slice(KBIN_MAGIC);
    out.push(KBIN_VERSION);
    out.push(kind);
    out.extend_from_slice(&uncompressed_len.to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&compressed);
    Ok(out)
}

/// Decodes a KBIN v1 container, validating magic, version, kind, max size, and CRC32.
pub fn decode_kbin(
    bytes: &[u8],
    expected_kind: Option<u8>,
) -> Result<(u8, Vec<u8>), BinaryStoreError> {
    if bytes.len() < KBIN_HEADER_LEN {
        return Err(BinaryStoreError::TruncatedHeader(bytes.len()));
    }
    if &bytes[0..4] != KBIN_MAGIC {
        return Err(BinaryStoreError::InvalidMagic);
    }
    let version = bytes[4];
    if version != KBIN_VERSION {
        return Err(BinaryStoreError::UnsupportedVersion(version));
    }
    let kind = bytes[5];
    if !is_valid_kind(kind) {
        return Err(BinaryStoreError::InvalidKind(kind));
    }
    if let Some(exp) = expected_kind {
        if kind != exp {
            return Err(BinaryStoreError::UnexpectedKind {
                expected: exp,
                actual: kind,
            });
        }
    }

    let expected_len = u32::from_le_bytes([bytes[6], bytes[7], bytes[8], bytes[9]]) as usize;
    if expected_len > KBIN_MAX_UNCOMPRESSED_BYTES {
        return Err(BinaryStoreError::PayloadTooLarge(expected_len));
    }
    let expected_crc = u32::from_le_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]);

    let decoder = ZlibDecoder::new(&bytes[KBIN_HEADER_LEN..]);
    let mut limited = decoder.take((expected_len as u64).saturating_add(1));
    let mut payload = Vec::with_capacity(expected_len.min(1024 * 1024));
    limited.read_to_end(&mut payload)?;

    if payload.len() != expected_len {
        return Err(BinaryStoreError::LengthMismatch {
            expected: expected_len,
            actual: payload.len(),
        });
    }

    let actual_crc = crc32fast::hash(&payload);
    if actual_crc != expected_crc {
        return Err(BinaryStoreError::CrcMismatch {
            expected: expected_crc,
            actual: actual_crc,
        });
    }

    Ok((kind, payload))
}

/// Serializes `value` as minified JSON and wraps it in a `KBIN_KIND_JSON` container.
pub fn encode_json_kbin<T: Serialize>(value: &T) -> Result<Vec<u8>, BinaryStoreError> {
    let json_bytes = serde_json::to_vec(value)?;
    encode_kbin(KBIN_KIND_JSON, &json_bytes)
}

/// Decodes a `KBIN_KIND_JSON` container and deserializes the JSON payload into `T`.
pub fn decode_json_kbin<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, BinaryStoreError> {
    let (_, payload) = decode_kbin(bytes, Some(KBIN_KIND_JSON))?;
    Ok(serde_json::from_slice(&payload)?)
}

/// Encodes a UTF-8 string into a `KBIN_KIND_TEXT` container.
pub fn encode_text_kbin(text: &str) -> Result<Vec<u8>, BinaryStoreError> {
    encode_kbin(KBIN_KIND_TEXT, text.as_bytes())
}

/// Decodes a `KBIN_KIND_TEXT` container into a UTF-8 string.
pub fn decode_text_kbin(bytes: &[u8]) -> Result<String, BinaryStoreError> {
    let (_, payload) = decode_kbin(bytes, Some(KBIN_KIND_TEXT))?;
    String::from_utf8(payload)
        .map_err(|e| BinaryStoreError::CorruptLayout(format!("invalid UTF-8 text: {e}")))
}
