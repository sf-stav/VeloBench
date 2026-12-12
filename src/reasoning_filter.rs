//! Per-step reasoning measurement filter for Tests.
//!
//! Each test step may opt into one of two mutually-exclusive measurement modes:
//!   - `ExcludeReasoning` ("Do NOT measure reasoning"): wait until the closing
//!     thinking/reasoning tag arrives (or the separate `reasoning_content`
//!     channel finishes and answer content begins), and start measuring from
//!     there.
//!   - `OnlyReasoning` ("Only measure reasoning"): measure the reasoning output
//!     and stop measuring as soon as the closing thinking/reasoning tag arrives
//!     (or answer content begins).
//!
//! Both SSE shapes used by OpenAI-compatible serving engines are handled
//! seamlessly:
//!   1. Separate reasoning channels (`delta.reasoning_content` /
//!      `delta.reasoning` / `delta.thinking` / `delta.thought`) followed by
//!      `delta.content`.
//!   2. Inline thinking/reasoning tags streamed inside `delta.content`
//!      (including tags split arbitrarily across SSE delta boundaries, and
//!      templates that pre-fill the opening tag in the prompt so only the
//!      closing tag appears in the completion).

/// Measurement filter for a single inference turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ReasoningMeasure {
    /// Default: measure both reasoning and content tokens.
    #[default]
    All,
    /// "Do NOT measure reasoning": wait until reasoning finishes, then measure.
    ExcludeReasoning,
    /// "Only measure reasoning": measure reasoning only, stop at closing tag.
    OnlyReasoning,
}

impl ReasoningMeasure {
    pub fn from_wire(s: &str) -> Self {
        match s.trim() {
            "exclude" => Self::ExcludeReasoning,
            "only" => Self::OnlyReasoning,
            _ => Self::All,
        }
    }

    pub fn to_wire(self) -> &'static str {
        match self {
            Self::All => "",
            Self::ExcludeReasoning => "exclude",
            Self::OnlyReasoning => "only",
        }
    }

    pub fn from_flags(do_not_measure: bool, only_measure: bool) -> Self {
        if do_not_measure {
            Self::ExcludeReasoning
        } else if only_measure {
            Self::OnlyReasoning
        } else {
            Self::All
        }
    }

    pub fn is_filtered(self) -> bool {
        self != Self::All
    }
}

/// Output produced by [`ReasoningGate::push`] for one incoming upstream delta.
#[derive(Debug, Default)]
pub struct GateOutput {
    /// Deltas to record into `StatsEngine` right now: `(kind, text, arrival_ts)`.
    pub measured: Vec<(&'static str, String, f64)>,
    /// Content text to forward to the UI `DeltaFrame`.
    pub ui_content: String,
    /// Reasoning text to forward to the UI `DeltaFrame`.
    pub ui_reasoning: String,
}

/// Finalization instructions returned by [`ReasoningGate::finish`].
#[derive(Debug)]
pub struct FinishAction {
    /// Any final deltas to feed into `StatsEngine` before finalizing.
    pub extra_measured: Vec<(&'static str, String, f64)>,
    /// True when `OnlyReasoning` tentatively measured bare `content` assuming a
    /// prompt-prefilled `<think>`, but the turn completed normally with zero
    /// evidence of reasoning (no reasoning channel, no open tag, no close tag).
    pub discard_measured: bool,
    /// Effective end timestamp for `StatsEngine::finish_exact`. In
    /// `OnlyReasoning` when stopped at a closing tag, this is the latched
    /// reasoning-end timestamp rather than the full stream's `end_ts`.
    pub effective_end_ts: f64,
    /// True if any generated tokens were excluded from measurement.
    pub skipped_any: bool,
    /// All text that was excluded from measurement (used for exact usage
    /// ratio proportioning at finalization).
    pub unmeasured_text: String,
    /// Clean full visible answer text for the saved benchmark record / history.
    pub full_content: String,
    /// Clean full reasoning text for the saved benchmark record.
    pub full_reasoning: String,
}

/// Context-dependent closing tag family activated by specific opening tags
/// whose closing token would otherwise be ambiguous in normal output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ContextFamily {
    None,
    /// OpenAI GPT-OSS Harmony: `<|channel|>analysis<|message|>...<|end|><|start|>assistant<|channel|>final<|message|>`
    HarmonyAnalysis,
    /// Gemma 3 / Gemini prototype: `<unused94>thought...<unused95>`
    Unused94Thought,
    /// Explicit `<analysis>...</analysis>` block at start of output.
    AnalysisXml,
    /// IBM Granite 3.2: `<|start_of_role|>thought<|end_of_role|>...<|start_of_role|>assistant<|end_of_role|>`
    GraniteRoleThought,
    /// Pipe-thought `<|thought|>...<|/thought|>` or `<|end|>`
    PipeThought,
}

/// Unambiguous closing thinking/reasoning tags (all ASCII letters lowercase;
/// matched via ASCII-case-insensitive comparison so UTF-8 byte offsets stay
/// exact). Covers all major open and proprietary reasoning model families.
const CLOSE_TAGS: &[&str] = &[
    // Standard XML / HTML-style closing tags
    "</think>",
    "</thinking>",
    "</thought>",
    "</thoughts>",
    "</reason>",
    "</reasoning>",
    "</reflection>",
    "</reflect>",
    "</scratchpad>",
    "</inner_monologue>",
    "</inner_thought>",
    "</inner_thoughts>",
    "</internal_thought>",
    "</internal_thoughts>",
    "</internal_thinking>",
    "</deliberation>",
    "</deliberate>",
    "</cot>",
    "</chain_of_thought>",
    "</mind>",
    "</antthinking>",
    "</thought_process>",
    "</thinking_process>",
    // Model-family namespaced XML closing tags
    "</seed:think>",       // ByteDance Seed-Thinking
    "</mm:think>",         // MiniMax M3 / M3.1
    "</think:opensource>", // Tencent Hunyuan / HY4
    "</longcat_think>",    // Meituan LongCat
    "</r1_think>",
    "</deep_think>",
    "</hidden_think>",
    // Pipe-delimited special closing tokens (<|...|>)
    "<|/think|>",
    "</|think|>",
    "<|/thinking|>",
    "</|thinking|>",
    "<|/thought|>",
    "</|thought|>",
    "<|/reasoning|>",
    "</|reasoning|>",
    "<|end_of_thought|>",
    "<|end_of_thinking|>",
    "<|end_of_think|>",
    "<|end_of_reasoning|>",
    "<|end_thought|>",
    "<|end_thinking|>", // Cohere Command A Reasoning (<|END_THINKING|>)
    "<|end_think|>",
    "<|end_reasoning|>",
    "<|thought_end|>", // OpenBMB MiniCPM5
    "<|think_end|>",
    "<|thinking_end|>",
    "<|reasoning_end|>",
    "<|endofthought|>",
    "<|endofthinking|>",
    "<|endofthink|>",
    "<|endofreasoning|>",
    "<|end-of-thought|>",
    "<|end-of-thinking|>",
    "<|end-of-think|>",
    "<|end-of-reasoning|>",
    "<|begin_of_solution|>", // OpenThoughts solution boundary
    // Fullwidth-pipe / SentencePiece special tokens (DeepSeek-style)
    "<｜/think｜>",
    "<｜/thought｜>",
    "<｜/thinking｜>",
    "<｜end▁of▁thought｜>",
    "<｜end▁of▁thinking｜>",
    "<｜end▁of▁think｜>",
    "<｜end▁of▁reasoning｜>",
    "<｜end_of_thought｜>",
    "<｜end_of_thinking｜>",
    "<｜thought_end｜>",
    "<｜think_end｜>",
    "<｜answer｜>", // DeepSeek-V4.1-Flash
    // Channel / content-transition tokens
    "<channel|>",                    // Google Gemma 4 (<|channel>thought...<channel|>)
    "<|channel|>final<|message|>",   // OpenAI GPT-OSS Harmony
    "<|content_text|>",              // Inkling-2 (<|content_thinking|>...<|content_text|>)
    // Square-bracket closing tags (Mistral Magistral, etc.)
    "[/think]",
    "[/thinking]",
    "[/thought]",
    "[/thoughts]",
    "[/reason]",
    "[/reasoning]",
    "[/reflection]",
    "[/scratchpad]",
    "[end_thought]",
    "[end_think]",
    "[end_thinking]",
    "[end_reasoning]",
    "[end_of_thought]",
    "[end_of_thinking]",
    "[end_of_reasoning]",
    // Unicode triangle closing tags (Moonshot Kimi K2 Thinking)
    "◁/think▷",
    "◁/thinking▷",
    "◁/thought▷",
    "◁/reasoning▷",
];

/// Opening thinking/reasoning tags paired with any context-dependent closing
/// family they activate. Ordered longest-first when sharing a prefix.
const OPEN_TAGS: &[(&str, ContextFamily)] = &[
    ("<|channel|>analysis<|message|>", ContextFamily::HarmonyAnalysis),
    ("<|channel|>analysis", ContextFamily::HarmonyAnalysis),
    ("<|start_of_role|>thought<|end_of_role|>", ContextFamily::GraniteRoleThought),
    ("<|channel>thought\n", ContextFamily::None), // Gemma 4
    ("<|channel>thought", ContextFamily::None),   // Gemma 4 (without trailing newline)
    ("<unused94>thought", ContextFamily::Unused94Thought),
    ("<|content_thinking|>", ContextFamily::None), // Inkling-2
    ("<think:opensource>", ContextFamily::None),   // Tencent HY4
    ("<mm:think>", ContextFamily::None),           // MiniMax M3/M3.1
    ("<seed:think>", ContextFamily::None),         // ByteDance Seed
    ("<longcat_think>", ContextFamily::None),      // Meituan LongCat
    ("<r1_think>", ContextFamily::None),
    ("<deep_think>", ContextFamily::None),
    ("<hidden_think>", ContextFamily::None),
    ("<thinking_process>", ContextFamily::None),
    ("<thought_process>", ContextFamily::None),
    ("<inner_monologue>", ContextFamily::None),
    ("<inner_thoughts>", ContextFamily::None),
    ("<inner_thought>", ContextFamily::None),
    ("<internal_thoughts>", ContextFamily::None),
    ("<internal_thought>", ContextFamily::None),
    ("<internal_thinking>", ContextFamily::None),
    ("<chain_of_thought>", ContextFamily::None),
    ("<antthinking>", ContextFamily::None),
    ("<deliberation>", ContextFamily::None),
    ("<deliberate>", ContextFamily::None),
    ("<reflection>", ContextFamily::None),
    ("<scratchpad>", ContextFamily::None),
    ("<reasoning>", ContextFamily::None),
    ("<thinking>", ContextFamily::None),
    ("<thoughts>", ContextFamily::None),
    ("<thought>", ContextFamily::None),
    ("<reflect>", ContextFamily::None),
    ("<reason>", ContextFamily::None),
    ("<think>", ContextFamily::None),
    ("<mind>", ContextFamily::None),
    ("<cot>", ContextFamily::None),
    ("<analysis>", ContextFamily::AnalysisXml),
    ("<|begin_of_thinking|>", ContextFamily::None),
    ("<|begin_of_thought|>", ContextFamily::None),
    ("<|begin_of_reasoning|>", ContextFamily::None),
    ("<|begin_of_think|>", ContextFamily::None),
    ("<|start_of_thinking|>", ContextFamily::None),
    ("<|start_of_thought|>", ContextFamily::None),
    ("<|start_of_reasoning|>", ContextFamily::None),
    ("<|start_of_think|>", ContextFamily::None),
    ("<|start_thinking|>", ContextFamily::None),
    ("<|start_thought|>", ContextFamily::None),
    ("<|start_reasoning|>", ContextFamily::None),
    ("<|start_think|>", ContextFamily::None),
    ("<|thought_begin|>", ContextFamily::None),
    ("<|thinking_begin|>", ContextFamily::None),
    ("<|think_begin|>", ContextFamily::None),
    ("<|reasoning_begin|>", ContextFamily::None),
    ("<|thought_start|>", ContextFamily::None),
    ("<|thinking_start|>", ContextFamily::None),
    ("<|think_start|>", ContextFamily::None),
    ("<|reasoning_start|>", ContextFamily::None),
    ("<|thinking|>", ContextFamily::None),
    ("<|thought|>", ContextFamily::PipeThought),
    ("<|reasoning|>", ContextFamily::None),
    ("<|think|>", ContextFamily::None),
    ("<｜begin▁of▁thinking｜>", ContextFamily::None),
    ("<｜begin▁of▁thought｜>", ContextFamily::None),
    ("<｜begin_of_thinking｜>", ContextFamily::None),
    ("<｜begin_of_thought｜>", ContextFamily::None),
    ("<｜thought｜>", ContextFamily::None),
    ("<｜think｜>", ContextFamily::None),
    ("[begin_of_thought]", ContextFamily::None),
    ("[start_thinking]", ContextFamily::None),
    ("[start_thought]", ContextFamily::None),
    ("[start_think]", ContextFamily::None),
    ("[reflection]", ContextFamily::None),
    ("[scratchpad]", ContextFamily::None),
    ("[reasoning]", ContextFamily::None),
    ("[thinking]", ContextFamily::None),
    ("[thoughts]", ContextFamily::None),
    ("[thought]", ContextFamily::None),
    ("[reason]", ContextFamily::None),
    ("[think]", ContextFamily::None),
    ("◁thinking▷", ContextFamily::None),
    ("◁thought▷", ContextFamily::None),
    ("◁reasoning▷", ContextFamily::None),
    ("◁think▷", ContextFamily::None),
];

/// Max byte length across all closing and opening tags (for rolling tail window).
const MAX_TAG_BYTES: usize = 48;

/// Fast byte check: every tag starts with `<`, `[`, or `◁` (UTF-8 first byte 0xE2).
#[inline]
fn is_tag_start_byte(b: u8) -> bool {
    b == b'<' || b == b'[' || b == 0xE2
}

#[inline]
fn has_any_tag_start(s: &str) -> bool {
    s.as_bytes().iter().any(|&b| is_tag_start_byte(b))
}

/// Extra context-dependent closing tags active for `family` and `mode`.
fn context_close_tags(family: ContextFamily, mode: ReasoningMeasure) -> &'static [&'static str] {
    match (family, mode) {
        // In OnlyReasoning, stop as soon as the Harmony analysis block ends (`<|end|>`).
        // In ExcludeReasoning, wait for `<|channel|>final<|message|>` (already in CLOSE_TAGS)
        // so we don't measure `<|start|>assistant<|channel|>final<|message|>`.
        (ContextFamily::HarmonyAnalysis, ReasoningMeasure::OnlyReasoning) => &["<|end|>"],
        (ContextFamily::Unused94Thought, _) => &["<unused95>"],
        (ContextFamily::AnalysisXml, _) => &["</analysis>"],
        (ContextFamily::GraniteRoleThought, _) => {
            &["<|start_of_role|>assistant<|end_of_role|>", "<|end_of_text|>"]
        }
        (ContextFamily::PipeThought, _) => &["<|end|>"],
        _ => &[],
    }
}

/// Extra closing tags for `OnlyReasoning` when a Harmony `<|channel|>analysis`
/// opening tag was pre-filled in the prompt: stop right at `<|end|><|start|>assistant`
/// or `<|channel|>final` even without seeing the opening tag.
const HARMONY_ONLY_FALLBACK_CLOSE: &[&str] = &[
    "<|end|><|start|>assistant<|channel|>final<|message|>",
    "<|end|><|start|>assistant<|channel|>final",
];

/// Find the earliest closing tag match `(start_byte, end_byte)` in an
/// ASCII-lowercased string. Breaks ties on equal `start` by longest match.
fn find_earliest_close(lower: &str, family: ContextFamily, mode: ReasoningMeasure) -> Option<(usize, usize)> {
    if !has_any_tag_start(lower) {
        return None;
    }
    let mut best: Option<(usize, usize)> = None;
    let mut consider = |tag: &str| {
        if let Some(pos) = lower.find(tag) {
            let cand = (pos, pos + tag.len());
            best = match best {
                None => Some(cand),
                Some(b) if cand.0 < b.0 || (cand.0 == b.0 && cand.1 > b.1) => Some(cand),
                Some(b) => Some(b),
            };
        }
    };
    for &tag in CLOSE_TAGS {
        consider(tag);
    }
    for &tag in context_close_tags(family, mode) {
        consider(tag);
    }
    if mode == ReasoningMeasure::OnlyReasoning {
        for &tag in HARMONY_ONLY_FALLBACK_CLOSE {
            consider(tag);
        }
    }
    best
}

/// Length in bytes of the longest suffix of `lower` that is a *proper* prefix
/// of any active closing tag (so we can hold split tags across chunk boundaries).
fn longest_close_prefix_suffix(lower: &str, family: ContextFamily, mode: ReasoningMeasure) -> usize {
    if lower.is_empty() {
        return 0;
    }
    let mut scan_from = lower.len().saturating_sub(MAX_TAG_BYTES);
    while scan_from < lower.len() && !lower.is_char_boundary(scan_from) {
        scan_from += 1;
    }
    let tail = &lower[scan_from..];
    if !has_any_tag_start(tail) {
        return 0;
    }
    let extra = context_close_tags(family, mode);
    let harmony_extra: &[&str] = if mode == ReasoningMeasure::OnlyReasoning {
        HARMONY_ONLY_FALLBACK_CLOSE
    } else {
        &[]
    };
    for (rel_idx, _) in tail.char_indices() {
        let b = tail.as_bytes()[rel_idx];
        if !is_tag_start_byte(b) {
            continue;
        }
        let suffix = &tail[rel_idx..];
        let is_prefix = CLOSE_TAGS
            .iter()
            .chain(extra.iter())
            .chain(harmony_extra.iter())
            .any(|t| t.len() > suffix.len() && t.starts_with(suffix));
        if is_prefix {
            // Iterating from leftmost char_index yields the longest matching suffix first.
            return suffix.len();
        }
    }
    0
}

/// Check if an ASCII-lowercased string (already trimmed of leading ASCII
/// whitespace) starts with an opening tag. Returns `(tag_byte_len, family)`.
fn match_open_prefix(trimmed_lower: &str) -> Option<(usize, ContextFamily)> {
    let first = *trimmed_lower.as_bytes().first()?;
    if !is_tag_start_byte(first) {
        return None;
    }
    let mut best: Option<(usize, ContextFamily)> = None;
    for &(tag, fam) in OPEN_TAGS {
        if trimmed_lower.starts_with(tag) {
            if best.map(|(l, _)| tag.len() > l).unwrap_or(true) {
                best = Some((tag.len(), fam));
            }
        }
    }
    best
}

/// True if `trimmed_lower` is a non-empty proper prefix of any opening tag.
fn is_open_tag_prefix(trimmed_lower: &str) -> bool {
    let Some(&first) = trimmed_lower.as_bytes().first() else {
        return false;
    };
    if !is_tag_start_byte(first) || trimmed_lower.len() >= MAX_TAG_BYTES {
        return false;
    }
    OPEN_TAGS
        .iter()
        .any(|&(tag, _)| tag.len() > trimmed_lower.len() && tag.starts_with(trimmed_lower))
}

/// Keep the trailing `<= MAX_TAG_BYTES` bytes of `s` starting at a valid UTF-8
/// character boundary.
fn tail_window(s: &str) -> String {
    if s.len() <= MAX_TAG_BYTES {
        return s.to_string();
    }
    let mut start = s.len() - MAX_TAG_BYTES;
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    s[start..].to_string()
}

/// Split a sequence of timestamped string slices at byte offset `cut` in their
/// concatenation, preserving exact timestamps on both sides.
fn split_slices(slices: Vec<(f64, String)>, cut: usize) -> (Vec<(f64, String)>, Vec<(f64, String)>) {
    let mut left = Vec::new();
    let mut right = Vec::new();
    let mut pos = 0usize;
    for (ts, s) in slices {
        let end = pos + s.len();
        if end <= cut {
            if !s.is_empty() {
                left.push((ts, s));
            }
        } else if pos >= cut {
            if !s.is_empty() {
                right.push((ts, s));
            }
        } else {
            let local = cut - pos;
            if local > 0 {
                left.push((ts, s[..local].to_string()));
            }
            if local < s.len() {
                right.push((ts, s[local..].to_string()));
            }
        }
        pos = end;
    }
    (left, right)
}

fn concat_slices(slices: &[(f64, String)]) -> String {
    let cap: usize = slices.iter().map(|(_, s)| s.len()).sum();
    let mut out = String::with_capacity(cap);
    for (_, s) in slices {
        out.push_str(s);
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExcludeState {
    /// No reasoning channel, open tag, or close tag seen yet. Buffering content
    /// deltas in case a prompt-prefilled closing tag arrives later.
    AmbiguousPending,
    /// Separate `delta.reasoning*` channel is active; waiting for first content.
    WaitingChannelEnd,
    /// Inline opening tag was seen in `delta.content`; waiting for closing tag.
    WaitingInlineClose,
    /// Closing tag (or reasoning->content channel switch) passed: measuring!
    Measuring,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OnlyState {
    /// Beginning of stream: checking for separate reasoning channel or opening tag.
    Start,
    /// Measuring separate `delta.reasoning*` channel; stops on first `delta.content`
    /// or stray closing tag.
    ReasoningChannel,
    /// Measuring inline reasoning in `delta.content`; stops as soon as closing tag arrives.
    InlineReasoning,
    /// `reasoning_enabled == false` and no open tag / reasoning channel was seen:
    /// buffer in case a server ignored `thinking: false` and still emits a closing tag.
    BarePendingWhenDisabled,
    /// Closing tag (or content transition) reached: measurement permanently stopped.
    Stopped,
}

/// Stateful per-turn streaming gate that enforces [`ReasoningMeasure`] across
/// all streaming paths (`ws.rs`, `concurrent.rs`, `run_api.rs`).
pub struct ReasoningGate {
    mode: ReasoningMeasure,
    reasoning_enabled: bool,
    exclude_state: ExcludeState,
    only_state: OnlyState,
    context_family: ContextFamily,

    /// Earliest non-empty upstream token arrival timestamp (for true prefill TTFT).
    raw_first_token_at: Option<f64>,
    /// First and last timestamps fed to `StatsEngine` as measured deltas.
    first_measured_ts: Option<f64>,
    last_measured_ts: Option<f64>,
    /// Latched end timestamp when `OnlyReasoning` stops at a closing tag.
    measure_end_ts: Option<f64>,

    saw_reasoning_field: bool,
    saw_open_tag: bool,
    saw_close_tag: bool,

    /// Buffered stamped deltas (used in `AmbiguousPending` / `BarePendingWhenDisabled`).
    pending: Vec<(f64, String)>,
    /// Rolling suffix window for cross-chunk closing tag detection (`ExcludeReasoning`).
    scan_tail: String,
    /// Held slices at the start of stream while checking a split opening tag (`OnlyReasoning`).
    open_hold: Vec<(f64, String)>,
    /// Held slices whose suffix is a partial closing tag prefix (`OnlyReasoning`).
    close_hold: Vec<(f64, String)>,

    /// All text excluded from measurement (for usage ratio proportioning).
    unmeasured_text: String,
    /// Clean full visible answer text.
    full_content: String,
    /// Clean full reasoning text.
    full_reasoning: String,
}

impl ReasoningGate {
    pub fn new(mode: ReasoningMeasure, reasoning_enabled: bool) -> Self {
        Self {
            mode,
            reasoning_enabled,
            exclude_state: ExcludeState::AmbiguousPending,
            only_state: OnlyState::Start,
            context_family: ContextFamily::None,
            raw_first_token_at: None,
            first_measured_ts: None,
            last_measured_ts: None,
            measure_end_ts: None,
            saw_reasoning_field: false,
            saw_open_tag: false,
            saw_close_tag: false,
            pending: Vec::new(),
            scan_tail: String::new(),
            open_hold: Vec::new(),
            close_hold: Vec::new(),
            unmeasured_text: String::new(),
            full_content: String::new(),
            full_reasoning: String::new(),
        }
    }

    pub fn raw_first_token_at(&self) -> Option<f64> {
        self.raw_first_token_at
    }

    fn record_measured(&mut self, out: &mut GateOutput, kind: &'static str, text: String, ts: f64) {
        if text.is_empty() {
            return;
        }
        if self.first_measured_ts.is_none() {
            self.first_measured_ts = Some(ts);
        }
        self.last_measured_ts = Some(ts);
        out.measured.push((kind, text, ts));
    }

    /// Feed one upstream SSE delta `(ts, content, reasoning)`.
    /// Processes `reasoning` before `content` so batched transition frames
    /// containing both fields are handled in chronological order.
    pub fn push(&mut self, ts: f64, content: &str, reasoning: &str) -> GateOutput {
        let mut out = GateOutput::default();
        if content.is_empty() && reasoning.is_empty() {
            return out;
        }
        if self.raw_first_token_at.is_none() {
            self.raw_first_token_at = Some(ts);
        }

        match self.mode {
            ReasoningMeasure::All => {
                if !reasoning.is_empty() {
                    self.full_reasoning.push_str(reasoning);
                    out.ui_reasoning.push_str(reasoning);
                    self.record_measured(&mut out, "reasoning", reasoning.to_string(), ts);
                }
                if !content.is_empty() {
                    self.full_content.push_str(content);
                    out.ui_content.push_str(content);
                    self.record_measured(&mut out, "content", content.to_string(), ts);
                }
            }
            ReasoningMeasure::ExcludeReasoning => {
                if !reasoning.is_empty() {
                    self.push_exclude_reasoning_field(ts, reasoning, &mut out);
                }
                if !content.is_empty() {
                    self.push_exclude_content(ts, content, &mut out);
                }
            }
            ReasoningMeasure::OnlyReasoning => {
                if !reasoning.is_empty() {
                    self.push_only_reasoning_field(ts, reasoning, &mut out);
                }
                if !content.is_empty() {
                    self.push_only_content(ts, content, &mut out);
                }
            }
        }
        out
    }

    // ---------- ExcludeReasoning ("Do NOT measure reasoning") ----------

    fn push_exclude_reasoning_field(&mut self, _ts: f64, reasoning: &str, out: &mut GateOutput) {
        self.saw_reasoning_field = true;
        if self.exclude_state == ExcludeState::AmbiguousPending {
            // Any earlier whitespace-only content was pre-reasoning noise.
            if !self.pending.is_empty() {
                let prev = concat_slices(&self.pending);
                self.unmeasured_text.push_str(&prev);
                self.full_reasoning.push_str(&prev);
                self.pending.clear();
                self.scan_tail.clear();
            }
            self.exclude_state = ExcludeState::WaitingChannelEnd;
        }
        self.unmeasured_text.push_str(reasoning);
        self.full_reasoning.push_str(reasoning);
        out.ui_reasoning.push_str(reasoning);
    }

    fn push_exclude_content(&mut self, ts: f64, content: &str, out: &mut GateOutput) {
        match self.exclude_state {
            ExcludeState::Measuring => {
                self.full_content.push_str(content);
                out.ui_content.push_str(content);
                self.record_measured(out, "content", content.to_string(), ts);
            }
            ExcludeState::WaitingChannelEnd => {
                // Separate reasoning channel just transitioned to content!
                // Guard against a stray closing tag at the very start of content.
                let lower = content.to_ascii_lowercase();
                let trimmed = lower.trim_start();
                let lead_ws = lower.len() - trimmed.len();
                let remainder = if let Some((start, end)) =
                    find_earliest_close(trimmed, self.context_family, self.mode)
                {
                    if start == 0 {
                        self.saw_close_tag = true;
                        let cut = lead_ws + end;
                        self.unmeasured_text.push_str(&content[..cut]);
                        &content[cut..]
                    } else {
                        content
                    }
                } else {
                    content
                };
                self.exclude_state = ExcludeState::Measuring;
                if !remainder.is_empty() {
                    self.full_content.push_str(remainder);
                    out.ui_content.push_str(remainder);
                    self.record_measured(out, "content", remainder.to_string(), ts);
                }
            }
            ExcludeState::AmbiguousPending => {
                // First, check if the very start of the stream matches an opening tag
                // (so we immediately know we're in inline reasoning, S4/S5).
                if !self.saw_open_tag {
                    let prev_len: usize = self.pending.iter().map(|(_, s)| s.len()).sum();
                    if prev_len <= MAX_TAG_BYTES + 16 {
                        let mut head = concat_slices(&self.pending);
                        head.push_str(content);
                        let head_lower = head.to_ascii_lowercase();
                        let trimmed = head_lower.trim_start();
                        let lead_ws = head_lower.len() - trimmed.len();
                        if !is_open_tag_prefix(trimmed) {
                            if let Some((tag_len, fam)) = match_open_prefix(trimmed) {
                                self.saw_open_tag = true;
                                self.context_family = fam;
                                let cut = lead_ws + tag_len;
                                self.unmeasured_text.push_str(&head[..cut]);
                                self.pending.clear();
                                self.scan_tail.clear();
                                self.exclude_state = ExcludeState::WaitingInlineClose;
                                let rem = &head[cut..];
                                if !rem.is_empty() {
                                    self.push_exclude_inline_close(ts, rem, out);
                                }
                                return;
                            }
                        }
                    }
                }

                // Check for a closing tag across `scan_tail + content` (S6: prompt pre-filled `<think>`).
                let tail_len = self.scan_tail.len();
                let mut combined = String::with_capacity(tail_len + content.len());
                combined.push_str(&self.scan_tail);
                combined.push_str(content);
                let combined_lower = combined.to_ascii_lowercase();
                if let Some((start, end)) =
                    find_earliest_close(&combined_lower, self.context_family, self.mode)
                {
                    self.saw_close_tag = true;
                    // Everything in `pending` plus `content[..end - tail_len]` was reasoning + close tag.
                    let chunk_end = end.saturating_sub(tail_len).min(content.len());
                    let prev_all = concat_slices(&self.pending);
                    self.pending.clear();
                    self.scan_tail.clear();

                    // Unmeasured text includes the closing tag too (for exact usage ratio).
                    self.unmeasured_text.push_str(&prev_all);
                    self.unmeasured_text.push_str(&content[..chunk_end]);

                    // Clean reasoning text excludes the closing tag itself.
                    self.full_reasoning.push_str(&prev_all);
                    if start >= tail_len {
                        let chunk_start = (start - tail_len).min(content.len());
                        self.full_reasoning.push_str(&content[..chunk_start]);
                    } else {
                        let overlap = tail_len - start;
                        let trim_to = self.full_reasoning.len().saturating_sub(overlap);
                        if self.full_reasoning.is_char_boundary(trim_to) {
                            self.full_reasoning.truncate(trim_to);
                        }
                    }

                    self.exclude_state = ExcludeState::Measuring;
                    let rem = &content[chunk_end..];
                    if !rem.is_empty() {
                        self.full_content.push_str(rem);
                        out.ui_content.push_str(rem);
                        self.record_measured(out, "content", rem.to_string(), ts);
                    }
                } else {
                    self.pending.push((ts, content.to_string()));
                    self.scan_tail = tail_window(&combined);
                    // Keep Chat UI responsive while waiting.
                    out.ui_content.push_str(content);
                }
            }
            ExcludeState::WaitingInlineClose => {
                self.push_exclude_inline_close(ts, content, out);
            }
        }
    }

    fn push_exclude_inline_close(&mut self, ts: f64, content: &str, out: &mut GateOutput) {
        let tail_len = self.scan_tail.len();
        let mut combined = String::with_capacity(tail_len + content.len());
        combined.push_str(&self.scan_tail);
        combined.push_str(content);
        let combined_lower = combined.to_ascii_lowercase();
        if let Some((start, end)) =
            find_earliest_close(&combined_lower, self.context_family, self.mode)
        {
            self.saw_close_tag = true;
            let chunk_end = end.saturating_sub(tail_len).min(content.len());
            self.unmeasured_text.push_str(&content[..chunk_end]);
            if start >= tail_len {
                let chunk_start = (start - tail_len).min(content.len());
                let pre = &content[..chunk_start];
                self.full_reasoning.push_str(pre);
                out.ui_reasoning.push_str(pre);
            } else {
                let overlap = tail_len - start;
                let trim_to = self.full_reasoning.len().saturating_sub(overlap);
                if self.full_reasoning.is_char_boundary(trim_to) {
                    self.full_reasoning.truncate(trim_to);
                }
            }
            self.scan_tail.clear();
            self.exclude_state = ExcludeState::Measuring;
            let rem = &content[chunk_end..];
            if !rem.is_empty() {
                self.full_content.push_str(rem);
                out.ui_content.push_str(rem);
                self.record_measured(out, "content", rem.to_string(), ts);
            }
        } else {
            self.unmeasured_text.push_str(content);
            self.full_reasoning.push_str(content);
            out.ui_reasoning.push_str(content);
            self.scan_tail = tail_window(&combined);
        }
    }

    // ---------- OnlyReasoning ("Only measure reasoning") ----------

    fn latch_only_stop(&mut self, trigger_ts: f64) {
        if self.measure_end_ts.is_none() {
            let end = match (self.first_measured_ts, self.last_measured_ts) {
                (Some(first), Some(last)) if last > first => last,
                (Some(_), Some(_)) => trigger_ts,
                _ => trigger_ts,
            };
            self.measure_end_ts = Some(end);
        }
        self.only_state = OnlyState::Stopped;
    }

    fn push_only_reasoning_field(&mut self, ts: f64, reasoning: &str, out: &mut GateOutput) {
        self.saw_reasoning_field = true;
        match self.only_state {
            OnlyState::Stopped => {
                // Already stopped measuring.
                self.unmeasured_text.push_str(reasoning);
                self.full_reasoning.push_str(reasoning);
                out.ui_reasoning.push_str(reasoning);
            }
            OnlyState::Start | OnlyState::BarePendingWhenDisabled => {
                // Discard any leading whitespace that may have arrived in content.
                if !self.open_hold.is_empty() {
                    let prev = concat_slices(&self.open_hold);
                    self.unmeasured_text.push_str(&prev);
                    self.open_hold.clear();
                }
                if !self.pending.is_empty() {
                    let prev = concat_slices(&self.pending);
                    self.unmeasured_text.push_str(&prev);
                    self.pending.clear();
                    self.scan_tail.clear();
                }
                self.only_state = OnlyState::ReasoningChannel;
                self.feed_only_reasoning_slices(vec![(ts, reasoning.to_string())], ts, out);
            }
            OnlyState::ReasoningChannel | OnlyState::InlineReasoning => {
                self.feed_only_reasoning_slices(vec![(ts, reasoning.to_string())], ts, out);
            }
        }
    }

    fn push_only_content(&mut self, ts: f64, content: &str, out: &mut GateOutput) {
        match self.only_state {
            OnlyState::Stopped => {
                self.unmeasured_text.push_str(content);
                self.full_content.push_str(content);
                out.ui_content.push_str(content);
            }
            OnlyState::ReasoningChannel => {
                // Separate reasoning channel just transitioned to answer content -> STOP MEASURING!
                // Flush any held partial-tag prefix that belonged to reasoning first.
                let held = std::mem::take(&mut self.close_hold);
                for (hts, hs) in held {
                    self.full_reasoning.push_str(&hs);
                    out.ui_reasoning.push_str(&hs);
                    self.record_measured(out, "reasoning", hs, hts);
                }
                self.latch_only_stop(ts);
                self.unmeasured_text.push_str(content);
                self.full_content.push_str(content);
                out.ui_content.push_str(content);
            }
            OnlyState::InlineReasoning => {
                self.feed_only_reasoning_slices(vec![(ts, content.to_string())], ts, out);
            }
            OnlyState::BarePendingWhenDisabled => {
                // Model had reasoning disabled, so we only measure if a closing tag
                // actually arrives (server ignored `thinking: false`).
                let tail_len = self.scan_tail.len();
                let mut combined = String::with_capacity(tail_len + content.len());
                combined.push_str(&self.scan_tail);
                combined.push_str(content);
                let combined_lower = combined.to_ascii_lowercase();
                if let Some((start, end)) =
                    find_earliest_close(&combined_lower, self.context_family, self.mode)
                {
                    self.saw_close_tag = true;
                    let mut all = std::mem::take(&mut self.pending);
                    let total_before_chunk: usize = all.iter().map(|(_, s)| s.len()).sum();
                    all.push((ts, content.to_string()));
                    let abs_start = total_before_chunk + start - tail_len;
                    let abs_end = total_before_chunk + end - tail_len;
                    let (pre_slices, rest) = split_slices(all, abs_start);
                    let (tag_slices, after_slices) = split_slices(rest, abs_end - abs_start);
                    for (pts, ps) in pre_slices {
                        self.full_reasoning.push_str(&ps);
                        out.ui_reasoning.push_str(&ps);
                        self.record_measured(out, "reasoning", ps, pts);
                    }
                    let tag_str = concat_slices(&tag_slices);
                    let after_str = concat_slices(&after_slices);
                    self.unmeasured_text.push_str(&tag_str);
                    self.unmeasured_text.push_str(&after_str);
                    self.full_content.push_str(&after_str);
                    out.ui_content.push_str(&after_str);
                    self.scan_tail.clear();
                    self.latch_only_stop(ts);
                } else {
                    self.pending.push((ts, content.to_string()));
                    self.scan_tail = tail_window(&combined);
                    out.ui_content.push_str(content);
                }
            }
            OnlyState::Start => {
                self.open_hold.push((ts, content.to_string()));
                let combined = concat_slices(&self.open_hold);
                let combined_lower = combined.to_ascii_lowercase();
                let trimmed = combined_lower.trim_start();
                let lead_ws = combined_lower.len() - trimmed.len();
                if trimmed.is_empty() {
                    // Only leading whitespace so far; keep waiting briefly.
                    if combined.len() <= MAX_TAG_BYTES {
                        return;
                    }
                }
                if is_open_tag_prefix(trimmed) {
                    // Partial (or extensible) opening tag split across chunks — wait for next chunk.
                    return;
                }
                if let Some((tag_len, fam)) = match_open_prefix(trimmed) {
                    self.saw_open_tag = true;
                    self.context_family = fam;
                    let cut = lead_ws + tag_len;
                    let slices = std::mem::take(&mut self.open_hold);
                    let (open_slices, rem_slices) = split_slices(slices, cut);
                    self.unmeasured_text.push_str(&concat_slices(&open_slices));
                    self.only_state = OnlyState::InlineReasoning;
                    if !rem_slices.is_empty() {
                        self.feed_only_reasoning_slices(rem_slices, ts, out);
                    }
                    return;
                }
                // Does not start with an opening tag.
                let slices = std::mem::take(&mut self.open_hold);
                if self.reasoning_enabled {
                    // Assume prompt pre-filled `<think>` (S6/S8); measure live and stop at
                    // closing tag. If stream completes cleanly with zero reasoning evidence
                    // (S7), `finish()` sets `discard_measured = true`.
                    self.only_state = OnlyState::InlineReasoning;
                    self.feed_only_reasoning_slices(slices, ts, out);
                } else {
                    // Reasoning was disabled on this step; check if a closing tag appears
                    // anyway (server ignored `thinking: false`), without measuring yet.
                    self.only_state = OnlyState::BarePendingWhenDisabled;
                    for (sts, ss) in slices {
                        self.push_only_content(sts, &ss, out);
                    }
                }
            }
        }
    }

    /// Feed slices while measuring reasoning (`ReasoningChannel` or `InlineReasoning`),
    /// holding any trailing partial closing-tag prefix in `close_hold` so closing
    /// tags split across chunks are never measured.
    fn feed_only_reasoning_slices(
        &mut self,
        incoming: Vec<(f64, String)>,
        trigger_ts: f64,
        out: &mut GateOutput,
    ) {
        let mut all = std::mem::take(&mut self.close_hold);
        all.extend(incoming);
        let combined = concat_slices(&all);
        let combined_lower = combined.to_ascii_lowercase();

        if let Some((start, end)) =
            find_earliest_close(&combined_lower, self.context_family, self.mode)
        {
            self.saw_close_tag = true;
            let (pre_slices, rest) = split_slices(all, start);
            let (tag_slices, after_slices) = split_slices(rest, end - start);
            for (pts, ps) in pre_slices {
                self.full_reasoning.push_str(&ps);
                out.ui_reasoning.push_str(&ps);
                self.record_measured(out, "reasoning", ps, pts);
            }
            let tag_str = concat_slices(&tag_slices);
            let after_str = concat_slices(&after_slices);
            self.unmeasured_text.push_str(&tag_str);
            self.unmeasured_text.push_str(&after_str);
            // If Harmony stopped at `<|end|>`, any `<|start|>assistant<|channel|>final<|message|>`
            // arrives in subsequent content chunks; keep clean post-tag text in full_content.
            if !after_str.is_empty() {
                self.full_content.push_str(&after_str);
                out.ui_content.push_str(&after_str);
            }
            self.latch_only_stop(trigger_ts);
            return;
        }

        let hold_len = longest_close_prefix_suffix(&combined_lower, self.context_family, self.mode);
        if hold_len > 0 {
            let cut = combined.len() - hold_len;
            let (ready, keep) = split_slices(all, cut);
            for (rts, rs) in ready {
                self.full_reasoning.push_str(&rs);
                out.ui_reasoning.push_str(&rs);
                self.record_measured(out, "reasoning", rs, rts);
            }
            self.close_hold = keep;
        } else {
            for (rts, rs) in all {
                self.full_reasoning.push_str(&rs);
                out.ui_reasoning.push_str(&rs);
                self.record_measured(out, "reasoning", rs, rts);
            }
        }
    }

    /// Finalize the gate when the upstream stream ends.
    pub fn finish(&mut self, end_ts: f64, finish_reason: Option<&str>) -> FinishAction {
        match self.mode {
            ReasoningMeasure::All => FinishAction {
                extra_measured: Vec::new(),
                discard_measured: false,
                effective_end_ts: end_ts,
                skipped_any: false,
                unmeasured_text: String::new(),
                full_content: std::mem::take(&mut self.full_content),
                full_reasoning: std::mem::take(&mut self.full_reasoning),
            },
            ReasoningMeasure::ExcludeReasoning => {
                let mut extra_measured = Vec::new();
                if self.exclude_state == ExcludeState::AmbiguousPending && !self.pending.is_empty() {
                    // Never saw reasoning channel, opening tag, or closing tag.
                    // If reasoning was disabled OR the model stopped cleanly (e.g.
                    // server stripped empty `<think></think>` or non-reasoning model),
                    // replay the buffered content deltas with exact original timestamps.
                    // If reasoning was enabled AND the turn hit `length` (S8: truncated
                    // inside a prompt-prefilled `<think>`), measure 0 tokens.
                    let is_truncated = finish_reason == Some("length");
                    if !self.reasoning_enabled || !is_truncated {
                        let pending = std::mem::take(&mut self.pending);
                        for (pts, ps) in pending {
                            self.full_content.push_str(&ps);
                            extra_measured.push(("content", ps, pts));
                        }
                    } else {
                        let prev = concat_slices(&self.pending);
                        self.pending.clear();
                        self.unmeasured_text.push_str(&prev);
                        self.full_reasoning.push_str(&prev);
                    }
                }
                let unmeasured_text = std::mem::take(&mut self.unmeasured_text);
                FinishAction {
                    extra_measured,
                    discard_measured: false,
                    effective_end_ts: end_ts,
                    skipped_any: !unmeasured_text.is_empty(),
                    unmeasured_text,
                    full_content: std::mem::take(&mut self.full_content),
                    full_reasoning: std::mem::take(&mut self.full_reasoning),
                }
            }
            ReasoningMeasure::OnlyReasoning => {
                let mut extra_measured = Vec::new();
                let mut discard_measured = false;

                match self.only_state {
                    OnlyState::Stopped => {
                        // Already stopped at closing tag / content transition.
                    }
                    OnlyState::Start => {
                        // Stream ended while holding a tiny prefix (e.g. `"<"` or `" "`):
                        // no reasoning happened.
                        let held = std::mem::take(&mut self.open_hold);
                        let text = concat_slices(&held);
                        if !text.is_empty() {
                            self.unmeasured_text.push_str(&text);
                            self.full_content.push_str(&text);
                        }
                    }
                    OnlyState::BarePendingWhenDisabled => {
                        // Reasoning was off and no closing tag ever appeared -> 0 reasoning.
                        let pending = std::mem::take(&mut self.pending);
                        let text = concat_slices(&pending);
                        if !text.is_empty() {
                            self.unmeasured_text.push_str(&text);
                            self.full_content.push_str(&text);
                        }
                    }
                    OnlyState::ReasoningChannel => {
                        // Flush any held partial-tag suffix (was not a closing tag).
                        let held = std::mem::take(&mut self.close_hold);
                        for (hts, hs) in held {
                            self.full_reasoning.push_str(&hs);
                            self.last_measured_ts = Some(hts);
                            extra_measured.push(("reasoning", hs, hts));
                        }
                    }
                    OnlyState::InlineReasoning => {
                        let held = std::mem::take(&mut self.close_hold);
                        let is_truncated = finish_reason == Some("length");
                        if !self.saw_reasoning_field
                            && !self.saw_open_tag
                            && !self.saw_close_tag
                            && !is_truncated
                        {
                            // S7: stream finished cleanly with NO reasoning channel, NO open
                            // tag, and NO close tag (e.g. model skipped thinking or has no
                            // reasoning). Discard the tentatively measured bare content.
                            discard_measured = true;
                            let mut all_text = std::mem::take(&mut self.full_reasoning);
                            all_text.push_str(&concat_slices(&held));
                            self.unmeasured_text.push_str(&all_text);
                            self.full_content.push_str(&all_text);
                        } else {
                            // S5 or S8: genuine reasoning that never closed before end/length.
                            for (hts, hs) in held {
                                self.full_reasoning.push_str(&hs);
                                self.last_measured_ts = Some(hts);
                                extra_measured.push(("reasoning", hs, hts));
                            }
                        }
                    }
                }

                let effective_end_ts = self.measure_end_ts.unwrap_or(end_ts);
                let unmeasured_text = std::mem::take(&mut self.unmeasured_text);
                FinishAction {
                    extra_measured,
                    discard_measured,
                    effective_end_ts,
                    skipped_any: !unmeasured_text.is_empty() || discard_measured,
                    unmeasured_text,
                    full_content: std::mem::take(&mut self.full_content),
                    full_reasoning: std::mem::take(&mut self.full_reasoning),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper: feed chunks of `(ts, content, reasoning)` through a gate and
    /// return `(measured_concat, measured_events, finish_action)`.
    fn run_gate(
        mode: ReasoningMeasure,
        reasoning_enabled: bool,
        chunks: &[(f64, &str, &str)],
        end_ts: f64,
        finish_reason: Option<&str>,
    ) -> (String, Vec<(&'static str, String, f64)>, FinishAction) {
        let mut gate = ReasoningGate::new(mode, reasoning_enabled);
        let mut all_measured = Vec::new();
        for &(ts, c, r) in chunks {
            let out = gate.push(ts, c, r);
            all_measured.extend(out.measured);
        }
        let fin = gate.finish(end_ts, finish_reason);
        if fin.discard_measured {
            all_measured.clear();
        } else {
            all_measured.extend(fin.extra_measured.clone());
        }
        let text: String = all_measured.iter().map(|(_, s, _)| s.as_str()).collect();
        (text, all_measured, fin)
    }

    #[test]
    fn separate_channel_exclude_reasoning_measures_only_content() {
        let chunks = [
            (100.0, "", "Step 1: "),
            (120.0, "", "2+2=4."),
            (200.0, "The ", ""),
            (220.0, "answer is 4.", ""),
        ];
        let (txt, evs, fin) = run_gate(ReasoningMeasure::ExcludeReasoning, true, &chunks, 230.0, Some("stop"));
        assert_eq!(txt, "The answer is 4.");
        assert!(evs.iter().all(|(k, _, _)| *k == "content"));
        assert_eq!(evs[0].2, 200.0);
        assert_eq!(fin.full_content, "The answer is 4.");
        assert_eq!(fin.full_reasoning, "Step 1: 2+2=4.");
        assert_eq!(fin.unmeasured_text, "Step 1: 2+2=4.");
        assert!(fin.skipped_any);
    }

    #[test]
    fn separate_channel_only_reasoning_stops_at_content() {
        let chunks = [
            (100.0, "", "Step 1: "),
            (150.0, "", "2+2=4."),
            (300.0, "The ", ""),
            (400.0, "answer is 4.", ""),
        ];
        let (txt, evs, fin) = run_gate(ReasoningMeasure::OnlyReasoning, true, &chunks, 450.0, Some("stop"));
        assert_eq!(txt, "Step 1: 2+2=4.");
        assert!(evs.iter().all(|(k, _, _)| *k == "reasoning"));
        // Effective end_ts MUST be latched at reasoning end (150.0), NOT stream end (450.0)!
        assert_eq!(fin.effective_end_ts, 150.0);
        assert_eq!(fin.full_reasoning, "Step 1: 2+2=4.");
        assert_eq!(fin.full_content, "The answer is 4.");
        assert_eq!(fin.unmeasured_text, "The answer is 4.");
        assert!(fin.skipped_any);
    }

    #[test]
    fn batched_delta_with_both_reasoning_and_content() {
        let chunks = [
            (100.0, "", "thinking"),
            (150.0, "Answer!", " done."),
            (200.0, " More.", ""),
        ];
        let (exc_txt, exc_evs, _) = run_gate(ReasoningMeasure::ExcludeReasoning, true, &chunks, 210.0, Some("stop"));
        assert_eq!(exc_txt, "Answer! More.");
        assert_eq!(exc_evs[0].2, 150.0);

        let (only_txt, _, only_fin) = run_gate(ReasoningMeasure::OnlyReasoning, true, &chunks, 210.0, Some("stop"));
        assert_eq!(only_txt, "thinking done.");
        assert_eq!(only_fin.effective_end_ts, 150.0);
        assert_eq!(only_fin.full_content, "Answer! More.");
    }

    #[test]
    fn all_known_closing_tags_work_in_both_modes_and_when_split_char_by_char() {
        let cases: &[(&str, &str)] = &[
            ("<think>", "</think>"),
            ("<THINK>", "</THINK>"),
            ("<thinking>", "</thinking>"),
            ("<thought>", "</thought>"),
            ("<thoughts>", "</thoughts>"),
            ("<reason>", "</reason>"),
            ("<reasoning>", "</reasoning>"),
            ("<reflection>", "</reflection>"),
            ("<scratchpad>", "</scratchpad>"),
            ("<inner_monologue>", "</inner_monologue>"),
            ("<deliberation>", "</deliberation>"),
            ("<cot>", "</cot>"),
            ("<antThinking>", "</antThinking>"),
            ("<seed:think>", "</seed:think>"),
            ("<mm:think>", "</mm:think>"),
            ("<think:opensource>", "</think:opensource>"),
            ("<longcat_think>", "</longcat_think>"),
            ("<|think|>", "<|/think|>"),
            ("<|begin_of_thought|>", "<|end_of_thought|>"),
            ("<|start_of_thinking|>", "<|end_of_thinking|>"),
            ("<|START_THINKING|>", "<|END_THINKING|>"),
            ("<|thought_begin|>", "<|thought_end|>"),
            ("<|channel>thought\n", "<channel|>"),
            ("<|content_thinking|>", "<|content_text|>"),
            ("[THINK]", "[/THINK]"),
            ("[thought]", "[/thought]"),
            ("◁think▷", "◁/think▷"),
            ("<｜begin▁of▁thought｜>", "<｜end▁of▁thought｜>"),
            ("<think>", "<｜answer｜>"),
            ("<unused94>thought", "<unused95>"),
            ("<analysis>", "</analysis>"),
            ("<|start_of_role|>thought<|end_of_role|>", "<|start_of_role|>assistant<|end_of_role|>"),
        ];

        for &(open, close) in cases {
            let full = format!("{open}deep reasoning here{close}final answer!");
            // Stream ONE Unicode scalar value (char) at a time to torture-test chunk splitting!
            let char_chunks: Vec<(f64, String)> = full
                .chars()
                .enumerate()
                .map(|(i, ch)| (100.0 + i as f64 * 10.0, ch.to_string()))
                .collect();
            let refs: Vec<(f64, &str, &str)> = char_chunks
                .iter()
                .map(|(t, s)| (*t, s.as_str(), ""))
                .collect();
            let end_ts = 100.0 + char_chunks.len() as f64 * 10.0;

            let (exc_txt, exc_evs, exc_fin) =
                run_gate(ReasoningMeasure::ExcludeReasoning, true, &refs, end_ts, Some("stop"));
            assert_eq!(exc_txt, "final answer!", "ExcludeReasoning char-by-char failed for {open}..{close}");
            assert!(exc_evs.iter().all(|(k, _, _)| *k == "content"));
            assert_eq!(exc_fin.full_content, "final answer!", "full_content failed for {open}..{close}");
            assert_eq!(exc_fin.full_reasoning, "deep reasoning here", "full_reasoning failed for {open}..{close}");

            let (only_txt, only_evs, only_fin) =
                run_gate(ReasoningMeasure::OnlyReasoning, true, &refs, end_ts, Some("stop"));
            assert_eq!(only_txt, "deep reasoning here", "OnlyReasoning char-by-char failed for {open}..{close}");
            assert!(only_evs.iter().all(|(k, _, _)| *k == "reasoning"));
            assert!(
                only_fin.effective_end_ts < end_ts,
                "OnlyReasoning must latch end_ts before answer ends for {open}..{close}: {} vs {}",
                only_fin.effective_end_ts, end_ts
            );
            assert_eq!(only_fin.full_content, "final answer!", "OnlyReasoning full_content failed for {open}..{close}");

            // Also test single-chunk (everything in one SSE delta).
            let single = [(100.0, full.as_str(), "")];
            let (exc1, _, _) = run_gate(ReasoningMeasure::ExcludeReasoning, true, &single, 200.0, Some("stop"));
            assert_eq!(exc1, "final answer!", "ExcludeReasoning single-chunk failed for {open}..{close}");
            let (only1, _, _) = run_gate(ReasoningMeasure::OnlyReasoning, true, &single, 200.0, Some("stop"));
            assert_eq!(only1, "deep reasoning here", "OnlyReasoning single-chunk failed for {open}..{close}");
        }
    }

    #[test]
    fn harmony_channel_format_works_in_both_modes() {
        let full = "<|channel|>analysis<|message|>plan step 1<|end|><|start|>assistant<|channel|>final<|message|>Hello user!";
        let char_chunks: Vec<(f64, String)> = full
            .chars()
            .enumerate()
            .map(|(i, ch)| (100.0 + i as f64 * 5.0, ch.to_string()))
            .collect();
        let refs: Vec<(f64, &str, &str)> = char_chunks.iter().map(|(t, s)| (*t, s.as_str(), "")).collect();
        let end_ts = 100.0 + char_chunks.len() as f64 * 5.0;

        let (exc_txt, _, _) = run_gate(ReasoningMeasure::ExcludeReasoning, true, &refs, end_ts, Some("stop"));
        assert_eq!(exc_txt, "Hello user!");

        let (only_txt, _, only_fin) = run_gate(ReasoningMeasure::OnlyReasoning, true, &refs, end_ts, Some("stop"));
        assert_eq!(only_txt, "plan step 1");
        assert!(only_fin.effective_end_ts < end_ts);
    }

    #[test]
    fn prefilled_opening_tag_only_closing_tag_in_stream() {
        // Chat template ended with `<think>\n`, so completion starts straight with reasoning.
        let chunks = [
            (100.0, "Let me think ", ""),
            (120.0, "carefully</", ""),
            (140.0, "think>\n42", ""),
            (160.0, " is the answer.", ""),
        ];
        let (exc_txt, exc_evs, exc_fin) =
            run_gate(ReasoningMeasure::ExcludeReasoning, true, &chunks, 170.0, Some("stop"));
        assert_eq!(exc_txt, "\n42 is the answer.");
        assert_eq!(exc_evs[0].2, 140.0);
        assert_eq!(exc_fin.full_reasoning, "Let me think carefully");
        assert_eq!(exc_fin.full_content, "\n42 is the answer.");

        let (only_txt, only_evs, only_fin) =
            run_gate(ReasoningMeasure::OnlyReasoning, true, &chunks, 170.0, Some("stop"));
        assert_eq!(only_txt, "Let me think carefully");
        assert_eq!(only_evs.len(), 2);
        assert_eq!(only_evs[0].2, 100.0);
        assert_eq!(only_evs[1].2, 120.0);
        assert_eq!(only_fin.effective_end_ts, 120.0);
        assert_eq!(only_fin.full_content, "\n42 is the answer.");
    }

    #[test]
    fn non_reasoning_stream_fallback_is_accurate_in_both_modes() {
        // Server stripped empty <think></think> or model does not reason: pure content, clean stop.
        let chunks = [(100.0, "Hello ", ""), (130.0, "world!", "")];
        let (exc_txt, exc_evs, exc_fin) =
            run_gate(ReasoningMeasure::ExcludeReasoning, true, &chunks, 140.0, Some("stop"));
        assert_eq!(exc_txt, "Hello world!");
        assert_eq!(exc_evs[0].2, 100.0);
        assert_eq!(exc_evs[1].2, 130.0);
        assert!(!exc_fin.skipped_any);

        let (only_txt, _, only_fin) =
            run_gate(ReasoningMeasure::OnlyReasoning, true, &chunks, 140.0, Some("stop"));
        assert_eq!(only_txt, "");
        assert!(only_fin.discard_measured);
        assert_eq!(only_fin.full_content, "Hello world!");
    }

    #[test]
    fn truncated_inside_thinking_measures_zero_for_exclude_and_all_for_only() {
        let chunks = [
            (100.0, "<think>infinite ", ""),
            (150.0, "looping thought", ""),
        ];
        let (exc_txt, _, exc_fin) =
            run_gate(ReasoningMeasure::ExcludeReasoning, true, &chunks, 200.0, Some("length"));
        assert_eq!(exc_txt, "");
        assert!(exc_fin.skipped_any);

        let (only_txt, _, only_fin) =
            run_gate(ReasoningMeasure::OnlyReasoning, true, &chunks, 200.0, Some("length"));
        assert_eq!(only_txt, "infinite looping thought");
        assert!(!only_fin.discard_measured);
    }

    #[test]
    fn html_like_tags_inside_reasoning_do_not_false_trigger_stop() {
        let chunks = [
            (100.0, "<think>Check <div>", ""),
            (120.0, "foo</", ""),
            (140.0, "div> and [0] and </", ""),
            (160.0, "think>Done.", ""),
        ];
        let (only_txt, _, only_fin) =
            run_gate(ReasoningMeasure::OnlyReasoning, true, &chunks, 180.0, Some("stop"));
        assert_eq!(only_txt, "Check <div>foo</div> and [0] and ");
        assert_eq!(only_fin.full_content, "Done.");
    }

    #[test]
    fn unicode_and_case_folding_never_panic() {
        // Contains Turkish dotted capital İ (which expands in full Unicode lowercase,
        // so ASCII-only lowercasing is mandatory for safe byte indexing) + emojis + CJK.
        let chunks = [
            (100.0, "<THINK>İstanbul 🚀 思考中 </", ""),
            (120.0, "ThInK>Cevap: İstanbul 🎉", ""),
        ];
        let (exc_txt, _, _) =
            run_gate(ReasoningMeasure::ExcludeReasoning, true, &chunks, 150.0, Some("stop"));
        assert_eq!(exc_txt, "Cevap: İstanbul 🎉");

        let (only_txt, _, _) =
            run_gate(ReasoningMeasure::OnlyReasoning, true, &chunks, 150.0, Some("stop"));
        assert_eq!(only_txt, "İstanbul 🚀 思考中 ");
    }

    #[test]
    fn harmony_prefilled_opening_tag_works_in_both_modes() {
        let chunks = [
            (100.0, "thinking step 1", ""),
            (130.0, "<|end|><|start|>assistant<|channel|>final<|message|>Final answer.", ""),
        ];
        let (exc_txt, _, _) =
            run_gate(ReasoningMeasure::ExcludeReasoning, true, &chunks, 200.0, Some("stop"));
        assert_eq!(exc_txt, "Final answer.");

        let (only_txt, _, only_fin) =
            run_gate(ReasoningMeasure::OnlyReasoning, true, &chunks, 200.0, Some("stop"));
        assert_eq!(only_txt, "thinking step 1");
        assert!(only_fin.effective_end_ts <= 130.0);
    }

    #[test]
    fn reasoning_disabled_edge_cases() {
        // Pure content hitting max_tokens with reasoning disabled: ExcludeReasoning must replay all content,
        // OnlyReasoning must measure 0.
        let chunks = [(100.0, "code line 1\n", ""), (150.0, "code line 2\n", "")];
        let (exc_txt, _, _) =
            run_gate(ReasoningMeasure::ExcludeReasoning, false, &chunks, 160.0, Some("length"));
        assert_eq!(exc_txt, "code line 1\ncode line 2\n");

        let (only_txt, _, _) =
            run_gate(ReasoningMeasure::OnlyReasoning, false, &chunks, 160.0, Some("length"));
        assert_eq!(only_txt, "");

        // Server ignored thinking:false and emitted bare reasoning + </think>: both modes still split cleanly!
        let ignored = [(100.0, "secret think</think>", ""), (150.0, "Visible", "")];
        let (exc2, _, _) =
            run_gate(ReasoningMeasure::ExcludeReasoning, false, &ignored, 160.0, Some("stop"));
        assert_eq!(exc2, "Visible");
        let (only2, _, _) =
            run_gate(ReasoningMeasure::OnlyReasoning, false, &ignored, 160.0, Some("stop"));
        assert_eq!(only2, "secret think");
    }

    #[test]
    fn separate_channel_with_stray_closing_tag_is_cleaned() {
        let chunks = [
            (100.0, "", "plan A"),
            (120.0, "", " plan B</think>"),
            (180.0, "</think>\nFinal.", ""),
        ];
        let (exc_txt, _, _) =
            run_gate(ReasoningMeasure::ExcludeReasoning, true, &chunks, 200.0, Some("stop"));
        assert_eq!(exc_txt, "\nFinal.");

        let (only_txt, _, only_fin) =
            run_gate(ReasoningMeasure::OnlyReasoning, true, &chunks, 200.0, Some("stop"));
        assert_eq!(only_txt, "plan A plan B");
        assert_eq!(only_fin.effective_end_ts, 120.0);
    }
}
