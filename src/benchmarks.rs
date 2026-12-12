//! Benchmark records: one per finished generation run, capturing the raw
//! per-token timing stream, server usage stats, and helper classification.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Benchmark {
    pub id: String,
    /// ISO-8601 creation time.
    pub created_at: String,
    /// What produced this run: "chat", "big_context", "test", ...
    pub kind: String,
    /// Human label (e.g. a test name or "manual chat").
    pub label: String,
    /// Test-runner section this turn belongs to (test runs only).
    #[serde(default)]
    pub section: Option<String>,
    /// Context-fill payload size in tokens (test-runner fill turns only).
    #[serde(default)]
    pub fill_tokens: Option<u64>,
    /// How tokens were counted for this run (e.g. "local tokenizer.json
    /// (128815)", "server /tokenize (…)", or absent = estimated).
    #[serde(default)]
    pub token_source: Option<String>,
    /// Optional user label of the configured model entry (disambiguates
    /// duplicates of the same endpoint model).
    #[serde(default)]
    pub model_label: Option<String>,
    /// "Treat LLM sessions as regimes" flag of the issuing test.
    #[serde(default, rename = "regimesFromSections")]
    pub regimes_from_sections: bool,
    pub provider: String,
    pub model: String,
    /// Legacy stats-mode tag; retained for backward compatibility (now always
    /// "aggregate"). Optional so older/newer clients both round-trip.
    #[serde(default)]
    pub mode: String,
    /// Aggregation session id; runs sharing a session accumulate in the UI.
    #[serde(default)]
    pub session: String,
    /// Whether reasoning was enabled for this run (None on very old records).
    #[serde(default)]
    pub reasoning_enabled: Option<bool>,
    /// Effective reasoning_effort actually used (None on old records, or when
    /// reasoning was off).
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    /// Per-step reasoning measurement filter applied to this turn:
    /// None = all (default), Some("exclude") = "Do NOT measure reasoning",
    /// Some("only") = "Only measure reasoning".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_measure: Option<String>,
    /// Lifecycle of this turn: "complete" | "cancelled" (user Stop) | absent
    /// on very old records (treated as complete).
    #[serde(default)]
    pub status: Option<String>,
    /// The wire-level run id this record was produced by (cancellation and
    /// cross-referencing).
    #[serde(default)]
    pub request_id: Option<String>,
    /// Result-assertion verdict for this turn, when the issuing step carried
    /// one (review M1: transport completion ≠ answer correctness).
    #[serde(default)]
    pub assertion: Option<Assertion>,
    /// Effective generation budget (max_tokens override) for this request,
    /// when one was set. Absent = provider/model default.
    #[serde(default)]
    pub gen_budget: Option<u64>,

    pub prompt: String,
    #[serde(default)]
    pub reasoning: String,
    pub output: String,

    /// Helper-LLM dominant classification (prose/chat/json/math/reasoning/code/...).
    #[serde(default)]
    pub category: Option<String>,
    /// Helper-LLM segmentation of the output into labelled regimes.
    #[serde(default)]
    pub segments: Vec<Segment>,

    pub stats: GenStats,
    #[serde(default)]
    pub usage: Option<Usage>,
    /// Extra run metadata (per-test assertions, task ids, etc.).
    #[serde(default)]
    pub meta: serde_json::Value,
}

/// Result-assertion verdict (review M1): what the step expected and whether
/// the visible output satisfied it. Absent = no assertion was configured.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Assertion {
    /// Expected substring of the visible output.
    #[serde(default)]
    pub expect: String,
    /// Expected regex for the visible output.
    #[serde(default)]
    pub expect_regex: String,
    pub pass: bool,
    /// Why it failed / what it matched (empty on pass with substring only).
    #[serde(default)]
    pub detail: String,
}

/// A contiguous labelled region of the generated output.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Segment {
    pub category: String,
    /// [start_char, end_char) byte/char offsets into the concatenated output.
    pub start_char: usize,
    pub end_char: usize,
    /// Index range into `stats.token_events` covered by this segment.
    pub start_event: usize,
    pub end_event: usize,
    pub token_count: f64,
    /// decode tok/s within this segment (computed post-classification).
    #[serde(default)]
    pub avg_tok_s: Option<f64>,
}

/// Aggregated, accurate timing statistics for a single generation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenStats {
    /// Time (ms) from request start to first token.
    #[serde(default)]
    pub ttft_ms: Option<f64>,
    /// Total request wall-clock time (ms).
    pub total_ms: f64,
    /// Decode time (ms) — after first token, before completion.
    pub decode_ms: f64,

    #[serde(default)]
    pub prompt_tokens: Option<u64>,
    #[serde(default)]
    pub completion_tokens: Option<u64>,
    #[serde(default)]
    pub content_tokens: Option<u64>,
    #[serde(default)]
    pub reasoning_tokens: Option<u64>,

    /// FINAL, authoritative value = usage.completion_tokens / decode_ms
    /// (falls back to estimated tokens when the server omits usage).
    #[serde(default)]
    pub final_tok_s: Option<f64>,
    /// Provider finish reason for this turn ("stop" | "length" | …) when
    /// reported. "length" = the output hit the generation budget (truncated).
    #[serde(default)]
    pub finish_reason: Option<String>,
    /// Absolute epoch-ms timestamp of the request start — the true t=0 of
    /// this turn's timeline (token event times are relative to it).
    #[serde(default)]
    pub started_at_ms: Option<f64>,
    /// Live (estimated) average over the run.
    #[serde(default)]
    pub live_avg_tok_s: Option<f64>,
    #[serde(default)]
    pub live_min_tok_s: Option<f64>,
    #[serde(default)]
    pub live_max_tok_s: Option<f64>,
    #[serde(default)]
    pub live_median_tok_s: Option<f64>,
    /// Per-token-group timings over the whole generation.
    #[serde(default)]
    pub token_events: Vec<TokenEvent>,
}

/// One timing sample, recorded for every SSE delta (a "token group" — a delta
/// may carry several tokens). `est_tokens` is an estimate; `kind` is
/// content/reasoning; `regime` is filled in after helper classification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenEvent {
    /// ms since request start when this group arrived.
    pub t_ms: f64,
    /// chars in this group.
    pub chars: usize,
    /// estimated token count for this group.
    pub est_tokens: f64,
    /// "content" or "reasoning".
    pub kind: String,
    /// The raw text of this group.
    #[serde(default)]
    pub text: String,
    /// Regime label assigned by the helper segmenter (post-classification).
    #[serde(default)]
    pub regime: Option<String>,
}

/// Server usage block (as reported by the provider's `usage` field).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub prompt_tokens: u64,
    #[serde(default)]
    pub completion_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
    /// Some providers break completion/content/reasoning separately.
    #[serde(default)]
    pub completion_tokens_details: Option<serde_json::Value>,
    #[serde(default)]
    pub prompt_tokens_details: Option<serde_json::Value>,
    /// Speculative-decoding counters when the provider reports them
    /// (OpenAI-style accepted/rejected prediction tokens). None = not reported.
    #[serde(default)]
    pub accepted_prediction_tokens: Option<u64>,
    #[serde(default)]
    pub rejected_prediction_tokens: Option<u64>,
}
