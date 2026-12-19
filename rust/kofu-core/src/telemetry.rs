//! Runtime telemetry shared by the TUI and the HTTP bridge: process/system RAM and token usage.

use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MemorySnapshot {
    pub process_rss_mb: f64,
    pub system_used_mb: f64,
    pub system_total_mb: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub llama_server_rss_mb: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TokenUsageStats {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub turns: u64,
    pub last_tps: f32,
}

static USAGE: OnceLock<Mutex<TokenUsageStats>> = OnceLock::new();

fn usage_cell() -> &'static Mutex<TokenUsageStats> {
    USAGE.get_or_init(|| Mutex::new(TokenUsageStats::default()))
}

/// Deterministic token estimate (~4 chars per token) used when the backend does not report usage.
pub fn estimate_tokens(text: &str) -> u64 {
    let chars = text.chars().count() as u64;
    if chars == 0 {
        0
    } else {
        chars.div_ceil(4).max(1)
    }
}

/// Records one completed LLM turn into the global usage counters.
pub fn record_turn(prompt_tokens: u64, completion_tokens: u64, elapsed_ms: u64) {
    let mut g = usage_cell().lock().unwrap_or_else(|e| e.into_inner());
    g.prompt_tokens += prompt_tokens;
    g.completion_tokens += completion_tokens;
    g.total_tokens = g.prompt_tokens + g.completion_tokens;
    g.turns += 1;
    if elapsed_ms > 0 && completion_tokens > 0 {
        g.last_tps = completion_tokens as f32 / (elapsed_ms as f32 / 1000.0);
    }
}

/// Returns a copy of the global token usage counters.
pub fn token_usage() -> TokenUsageStats {
    usage_cell().lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Resets the global token usage counters (used in tests and `/clear`).
pub fn reset_token_usage() {
    *usage_cell().lock().unwrap_or_else(|e| e.into_inner()) = TokenUsageStats::default();
}

#[cfg(target_os = "linux")]
fn kb_field(content: &str, key: &str) -> Option<f64> {
    content.lines().find_map(|l| {
        let rest = l.strip_prefix(key)?;
        let num = rest.trim().trim_end_matches("kB").trim();
        num.parse::<f64>().ok()
    })
}

/// Samples process, system and `llama-server` memory (MB). Non-Linux platforms report zeros.
pub fn memory_snapshot() -> MemorySnapshot {
    #[cfg(target_os = "linux")]
    {
        let mut snap = MemorySnapshot::default();
        if let Ok(s) = std::fs::read_to_string("/proc/self/status") {
            snap.process_rss_mb = kb_field(&s, "VmRSS:").unwrap_or(0.0) / 1024.0;
        }
        if let Ok(s) = std::fs::read_to_string("/proc/meminfo") {
            let total = kb_field(&s, "MemTotal:").unwrap_or(0.0) / 1024.0;
            let avail = kb_field(&s, "MemAvailable:").unwrap_or(0.0) / 1024.0;
            snap.system_total_mb = total;
            snap.system_used_mb = (total - avail).max(0.0);
        }
        let mut llama = 0.0_f64;
        let mut found = false;
        if let Ok(dir) = std::fs::read_dir("/proc") {
            for entry in dir.flatten() {
                let name = entry.file_name();
                let Some(pid) = name.to_str().filter(|s| s.bytes().all(|b| b.is_ascii_digit())) else {
                    continue;
                };
                let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
                if comm.trim() == "llama-server" {
                    if let Ok(st) = std::fs::read_to_string(format!("/proc/{pid}/status")) {
                        llama += kb_field(&st, "VmRSS:").unwrap_or(0.0) / 1024.0;
                        found = true;
                    }
                }
            }
        }
        if found {
            snap.llama_server_rss_mb = Some(llama);
        }
        snap
    }
    #[cfg(not(target_os = "linux"))]
    {
        MemorySnapshot::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_estimate_and_record_tokens() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("abcde"), 2);
        reset_token_usage();
        record_turn(10, 20, 1000);
        let u = token_usage();
        assert_eq!(u.total_tokens, 30);
        assert_eq!(u.turns, 1);
        assert!((u.last_tps - 20.0).abs() < 0.01);
    }

    #[test]
    fn test_memory_snapshot_reports_process_rss() {
        let m = memory_snapshot();
        #[cfg(target_os = "linux")]
        {
            assert!(m.process_rss_mb > 0.0);
            assert!(m.system_total_mb >= m.system_used_mb);
        }
        let _ = m;
    }
}
