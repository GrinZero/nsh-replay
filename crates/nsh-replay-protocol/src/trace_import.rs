use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;

use crate::privacy::{PrivacyLevel, PrivacyPolicy};
use crate::schema::{
    BaseEventV3, CoverageReport, EventPayloadV3, EventSource, EventV3, EvidenceLevel,
    Fnv1a64Writer, GapCode, Insets, IntegrityReport, IntegrityStatus, OpV3, PROTOCOL_MAJOR,
    PROTOCOL_MINOR, PROTOCOL_VERSION, SegmentChecksum, SurfaceDescriptor, SurfaceKind, TimeKind,
    TimeRange, TraceFileV3, ViewKindTag, ViewportState, default_mark_dictionary,
    default_role_dictionary, default_test_id_dictionary, format_checksum,
};

#[derive(Debug, Clone)]
pub struct TraceImportOptions {
    pub target: String,
    pub nsh_rev: String,
    pub session_id: String,
    pub surface_id: u32,
    pub viewport: ViewportState,
    pub max_input_bytes: usize,
    pub max_line_bytes: usize,
    pub max_batches: usize,
    pub max_nodes: usize,
    pub privacy_policy: PrivacyPolicy,
}

impl Default for TraceImportOptions {
    fn default() -> Self {
        Self {
            target: "headless".to_string(),
            nsh_rev: "unknown".to_string(),
            session_id: "sess_trace_import_v3".to_string(),
            surface_id: 1,
            viewport: ViewportState {
                w: 390.0,
                h: 844.0,
                insets: Insets::default(),
                scale_factor: 1.0,
            },
            max_input_bytes: 16 * 1024 * 1024,
            max_line_bytes: 64 * 1024,
            max_batches: 10_000,
            max_nodes: 20_000,
            privacy_policy: PrivacyPolicy::default(),
        }
    }
}

#[derive(Debug, Error)]
pub enum TraceImportError {
    #[error("trace input exceeds maximum byte limit ({actual} > {limit})")]
    InputTooLarge { actual: usize, limit: usize },
    #[error("trace input contains no valid `── <step>: <N> items` batches")]
    NoValidBatches,
    #[error("trace batch limit exceeded ({limit})")]
    BatchLimitExceeded { limit: usize },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceImportReport {
    pub batches_parsed: usize,
    pub items_parsed: usize,
    pub items_skipped: u64,
    pub gaps_emitted: u32,
    pub redacted_text_items: usize,
    pub redacted_input_items: usize,
}

const ALLOWED_STEP_VERBS: &[&str] = &[
    "mount",
    "initial",
    "press",
    "tap",
    "long_press",
    "longPress",
    "type",
    "compose",
    "scroll",
    "swipe",
    "wait",
    "focus",
    "blur",
    "resize",
    "back",
    "close",
    "open",
    "drag",
    "hover",
    "wheel",
];

/// Strips ANSI escape sequences (`ESC [ ... m` etc.) and trailing `\r`.
fn clean_line(raw: &str) -> String {
    let trimmed = raw.trim_end_matches('\r');
    let mut out = String::with_capacity(trimmed.len());
    let mut chars = trimmed.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                let _ = chars.next();
                for nc in chars.by_ref() {
                    if ('@'..='~').contains(&nc) {
                        break;
                    }
                }
            }
            continue;
        }
        if c.is_control() && c != '\t' {
            continue;
        }
        out.push(c);
    }
    out
}

/// Parses a `── <step>: <N> items` header by splitting from the rightmost `: <N> items` suffix.
///
/// Privacy rule: ONLY extracts the allowlisted step verb (e.g. `press`, `type`, `mount`);
/// discards ALL arguments, selectors, typed text, paths, and messages BEFORE enqueue!
fn parse_batch_header(line: &str) -> Option<(String, usize)> {
    let rest = line.strip_prefix("── ")?;
    let without_suffix = rest.strip_suffix(" items")?;
    let colon_idx = without_suffix.rfind(": ")?;
    let step_raw = &without_suffix[..colon_idx];
    let count_str = &without_suffix[colon_idx + 2..];
    if count_str.is_empty() || !count_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let expected_count: usize = count_str.parse().ok()?;

    // Extract verb token only: stop at first '(', whitespace, ':', or '/'
    let verb_raw = step_raw
        .trim()
        .split(|c: char| c == '(' || c.is_whitespace() || c == ':' || c == '/')
        .next()
        .unwrap_or("")
        .trim();

    let verb = if ALLOWED_STEP_VERBS
        .iter()
        .any(|&v| v.eq_ignore_ascii_case(verb_raw))
    {
        verb_raw.to_ascii_lowercase()
    } else {
        "step".to_string()
    };

    Some((verb, expected_count))
}

/// Extracts an unsigned integer field (`key: 123`) outside quoted strings.
fn extract_u32_field(body: &str, key: &str) -> Option<u32> {
    let val = extract_unquoted_token(body, key)?;
    val.parse::<u32>().ok()
}

/// Extracts an f32 field (`key: 12.5`) outside quoted strings.
fn extract_f32_field(body: &str, key: &str) -> Option<f32> {
    let val = extract_unquoted_token(body, key)?;
    let parsed = val.parse::<f32>().ok()?;
    parsed.is_finite().then_some(parsed)
}

/// Extracts a bool field (`key: true|false`) outside quoted strings.
fn extract_bool_field(body: &str, key: &str) -> Option<bool> {
    let val = extract_unquoted_token(body, key)?;
    match val {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// Extracts `Some(123)` or `None` for `before:` field outside quotes.
fn extract_option_u32_field(body: &str, key: &str) -> Option<Option<u32>> {
    let val = extract_unquoted_token(body, key)?;
    if val == "None" {
        return Some(None);
    }
    let inner = val.strip_prefix("Some(")?.strip_suffix(')')?;
    inner.trim().parse::<u32>().ok().map(Some)
}

/// Extracts a Rust quoted string value for `key: "..."` safely handling escapes, ONLY used
/// for compile-time allowlisted static identifiers (like `test_id`) — NEVER emitted verbatim!
fn extract_quoted_field(body: &str, key: &str) -> Option<String> {
    let idx = find_field_value_start(body, key)?;
    let rest = body[idx..].trim_start();
    // Handle both `"foo"` and `Some("foo")`
    let rest = rest.strip_prefix("Some(").unwrap_or(rest).trim_start();
    let mut chars = rest.chars();
    if chars.next()? != '"' {
        return None;
    }
    let mut out = String::new();
    let mut escaped = false;
    for ch in chars {
        if escaped {
            match ch {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                other => out.push(other),
            }
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return Some(out);
        } else {
            out.push(ch);
        }
    }
    None
}

/// Finds the start index of the value after `key:` while skipping string literals and nested braces.
fn find_field_value_start(body: &str, key: &str) -> Option<usize> {
    let bytes = body.as_bytes();
    let key_bytes = key.as_bytes();
    let mut i = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    let mut brace_depth = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }

        match b {
            b'"' => {
                in_string = true;
                i += 1;
                continue;
            }
            b'{' | b'[' => {
                brace_depth += 1;
                i += 1;
                continue;
            }
            b'}' | b']' => {
                brace_depth = brace_depth.saturating_sub(1);
                i += 1;
                continue;
            }
            _ => {}
        }

        if brace_depth <= 1 && i + key_bytes.len() < bytes.len() && &bytes[i..i + key_bytes.len()] == key_bytes {
            let prev_ok = i == 0
                || matches!(bytes[i - 1], b' ' | b'{' | b',' | b'(' | b'\t');
            let mut j = i + key_bytes.len();
            while j < bytes.len() && bytes[j] == b' ' {
                j += 1;
            }
            if prev_ok && j < bytes.len() && bytes[j] == b':' {
                return Some(j + 1);
            }
        }
        i += 1;
    }
    None
}

fn extract_unquoted_token<'a>(body: &'a str, key: &str) -> Option<&'a str> {
    let start = find_field_value_start(body, key)?;
    let rest = body[start..].trim_start();
    if rest.starts_with('"') {
        return None;
    }
    let mut paren_depth = 0usize;
    let mut end = 0usize;
    for (idx, ch) in rest.char_indices() {
        match ch {
            '(' => paren_depth += 1,
            ')' => {
                if paren_depth == 0 {
                    break;
                }
                paren_depth -= 1;
            }
            ',' | '}' if paren_depth == 0 => break,
            _ => {}
        }
        end = idx + ch.len_utf8();
    }
    let tok = rest[..end].trim();
    if tok.is_empty() { None } else { Some(tok) }
}

fn map_trace_kind(kind_token: &str) -> ViewKindTag {
    match kind_token {
        "Root" => ViewKindTag::Root,
        "View" => ViewKindTag::View,
        "Text" => ViewKindTag::Text,
        "Image" => ViewKindTag::Image,
        "Scroll" | "ScrollView" => ViewKindTag::Scroll,
        "Input" | "TextInput" => ViewKindTag::Input,
        "Stack" => ViewKindTag::Stack,
        "Screen" => ViewKindTag::Screen,
        "Modal" | "Dialog" => ViewKindTag::Modal,
        "Canvas" => ViewKindTag::Canvas,
        "WebView" => ViewKindTag::WebView,
        "Video" => ViewKindTag::Video,
        "Button" => ViewKindTag::Button,
        "Overlay" => ViewKindTag::Overlay,
        _ => ViewKindTag::Unknown,
    }
}

/// Strictly parses and redacts `nsh test --trace` text output into a `.nshr` v3.0 file.
///
/// Privacy guarantee:
/// - Redaction runs BEFORE any event enters the output array.
/// - Step arguments (`type(id:field, "SECRET")`, selectors, paths) are discarded at header parse.
/// - `Text` items discard raw string AND character length.
/// - `Input` / `InputValue` items discard plaintext, edit `count`, selection, and length,
///   emitting `{ redacted: true, secure, ime_composing: false, char_len: None }`.
/// - Sensitive / `type` steps collapse repeated per-keystroke batches so password length
///   cannot be inferred from batch cadence or item counts.
pub fn import_nsh_test_trace(
    input: &str,
    opts: TraceImportOptions,
) -> Result<(TraceFileV3, TraceImportReport), TraceImportError> {
    if input.len() > opts.max_input_bytes {
        return Err(TraceImportError::InputTooLarge {
            actual: input.len(),
            limit: opts.max_input_bytes,
        });
    }

    let mut events: Vec<EventV3> = Vec::new();
    let mut seq = 0u64;
    let mut batch_ordinal = 0u64;
    let mut batches_parsed = 0usize;
    let mut items_parsed = 0usize;
    let mut items_skipped = 0u64;
    let mut gaps_emitted = 0u32;
    let mut redacted_text_items = 0usize;
    let mut redacted_input_items = 0usize;

    let mut known_nodes: BTreeSet<u32> = BTreeSet::new();
    known_nodes.insert(0);
    let mut secure_nodes: BTreeSet<u32> = BTreeSet::new();
    let mut emitted_secure_input_marker: BTreeSet<u32> = BTreeSet::new();

    struct PendingBatch {
        verb: String,
        expected_items: usize,
        raw_lines: Vec<String>,
    }

    let mut current: Option<PendingBatch> = None;

    let flush_batch = |pending: PendingBatch,
                       events: &mut Vec<EventV3>,
                       seq: &mut u64,
                       batch_ordinal: &mut u64,
                       batches_parsed: &mut usize,
                       items_parsed: &mut usize,
                       items_skipped: &mut u64,
                       gaps_emitted: &mut u32,
                       redacted_text_items: &mut usize,
                       redacted_input_items: &mut usize,
                       known_nodes: &mut BTreeSet<u32>,
                       secure_nodes: &mut BTreeSet<u32>,
                       emitted_secure_input_marker: &mut BTreeSet<u32>| {
        *batches_parsed += 1;
        let actual_count = pending.raw_lines.len();
        let count_mismatch = actual_count != pending.expected_items;

        let mut ops: Vec<OpV3> = Vec::new();
        let mut skipped_in_batch = 0u32;

        for line in &pending.raw_lines {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            *items_parsed += 1;

            if let Some(body) = trimmed.strip_prefix("Create") {
                if let Some(id) = extract_u32_field(body, "id") {
                    if known_nodes.len() < opts.max_nodes {
                        let kind_tok = extract_unquoted_token(body, "kind").unwrap_or("Unknown");
                        let view_kind = map_trace_kind(kind_tok);
                        let is_new = known_nodes.insert(id);
                        if is_new {
                            ops.push(OpV3::Create {
                                id,
                                kind: view_kind,
                                privacy: if view_kind == ViewKindTag::Input {
                                    PrivacyLevel::MaskText
                                } else {
                                    opts.privacy_policy.default_level
                                },
                                generation: 1,
                                test_id_code: None,
                            });
                        }
                    } else {
                        skipped_in_batch += 1;
                    }
                } else {
                    skipped_in_batch += 1;
                }
            } else if let Some(body) = trimmed.strip_prefix("Insert") {
                if let (Some(parent), Some(child)) = (
                    extract_u32_field(body, "parent"),
                    extract_u32_field(body, "child"),
                ) {
                    if parent != child {
                        let before = extract_option_u32_field(body, "before").flatten();
                        ops.push(OpV3::Insert {
                            parent,
                            child,
                            before,
                        });
                    } else {
                        skipped_in_batch += 1;
                    }
                } else {
                    skipped_in_batch += 1;
                }
            } else if let Some(body) = trimmed.strip_prefix("Remove") {
                if let Some(id) = extract_u32_field(body, "id") {
                    ops.push(OpV3::Remove { id });
                } else {
                    skipped_in_batch += 1;
                }
            } else if let Some(body) = trimmed.strip_prefix("Delete") {
                if let Some(id) = extract_u32_field(body, "id") {
                    known_nodes.remove(&id);
                    secure_nodes.remove(&id);
                    emitted_secure_input_marker.remove(&id);
                    ops.push(OpV3::Delete { id });
                } else {
                    skipped_in_batch += 1;
                }
            } else if let Some(body) = trimmed.strip_prefix("Frame") {
                // Match `Frame { id: ..., x: ..., y: ..., w: ..., h: ... }` (not FrameFrom/FrameContent)
                if body.trim_start().starts_with('{') {
                    if let (Some(id), Some(x), Some(y), Some(w), Some(h)) = (
                        extract_u32_field(body, "id"),
                        extract_f32_field(body, "x"),
                        extract_f32_field(body, "y"),
                        extract_f32_field(body, "w"),
                        extract_f32_field(body, "h"),
                    ) {
                        ops.push(OpV3::Frame { id, x, y, w, h });
                    } else {
                        skipped_in_batch += 1;
                    }
                } else {
                    skipped_in_batch += 1;
                }
            } else if let Some(body) = trimmed.strip_prefix("Text") {
                // ALWAYS strip raw string and char_len from trace Text items!
                if let Some(id) = extract_u32_field(body, "id") {
                    *redacted_text_items += 1;
                    ops.push(OpV3::Text {
                        id,
                        display: "[REDACTED TRACE TEXT]".to_string(),
                        masked: true,
                        char_len: None,
                        style: None,
                    });
                } else {
                    skipped_in_batch += 1;
                }
            } else if let Some(body) = trimmed.strip_prefix("InputValue") {
                // ALWAYS strip text, count, selection, length!
                // Suppress repeated per-keystroke events on secure nodes so password length
                // cannot be inferred from event count!
                if let Some(id) = extract_u32_field(body, "id") {
                    *redacted_input_items += 1;
                    let is_secure = secure_nodes.contains(&id)
                        || extract_bool_field(body, "secure").unwrap_or(false)
                        || extract_bool_field(body, "masked").unwrap_or(false);
                    if is_secure {
                        secure_nodes.insert(id);
                    }
                    if !is_secure || emitted_secure_input_marker.insert(id) {
                        ops.push(OpV3::Input {
                            id,
                            redacted: true,
                            secure: is_secure,
                            ime_composing: false,
                            char_len: None,
                        });
                    }
                } else {
                    skipped_in_batch += 1;
                }
            } else if let Some(body) = trimmed.strip_prefix("Input") {
                if let Some(id) = extract_u32_field(body, "id") {
                    *redacted_input_items += 1;
                    let is_secure = extract_bool_field(body, "secure").unwrap_or(false)
                        || extract_bool_field(body, "masked").unwrap_or(false)
                        || secure_nodes.contains(&id);
                    if is_secure {
                        secure_nodes.insert(id);
                    }
                    if !is_secure || emitted_secure_input_marker.insert(id) {
                        ops.push(OpV3::Input {
                            id,
                            redacted: true,
                            secure: is_secure,
                            ime_composing: false,
                            char_len: None,
                        });
                    }
                } else {
                    skipped_in_batch += 1;
                }
            } else if let Some(body) = trimmed.strip_prefix("ScrollContent") {
                if let (Some(id), Some(w), Some(h)) = (
                    extract_u32_field(body, "id"),
                    extract_f32_field(body, "w").or_else(|| extract_f32_field(body, "width")),
                    extract_f32_field(body, "h").or_else(|| extract_f32_field(body, "height")),
                ) {
                    ops.push(OpV3::ScrollContent { id, w, h });
                } else {
                    skipped_in_batch += 1;
                }
            } else if let Some(body) = trimmed.strip_prefix("ViewProps") {
                // Only inspect static allowlisted test_id; never store dynamic labels/values/URLs!
                if let Some(id) = extract_u32_field(body, "id")
                    && let Some(raw_tid) = extract_quoted_field(body, "test_id") {
                        if PrivacyLevel::from_marker(&raw_tid) == Some(PrivacyLevel::MaskSubtree) {
                            secure_nodes.insert(id);
                        }
                        if let Some(allowed) = opts.privacy_policy.allowlist_test_id(Some(&raw_tid))
                            && !known_nodes.contains(&id) {
                                known_nodes.insert(id);
                                ops.push(OpV3::Create {
                                    id,
                                    kind: ViewKindTag::View,
                                    privacy: opts.privacy_policy.resolve_marker(Some(&allowed)),
                                    generation: 1,
                                    test_id_code: Some(allowed),
                                });
                            }
                    }
                skipped_in_batch += 1;
            } else if let Some(body) = trimmed.strip_prefix("ModalConfig") {
                if let Some(id) = extract_u32_field(body, "id") {
                    let presented = extract_bool_field(body, "presented").unwrap_or(true);
                    ops.push(OpV3::Modal {
                        id,
                        presented,
                        animation: "trace".to_string(),
                        presentation: "modal".to_string(),
                    });
                } else {
                    skipped_in_batch += 1;
                }
            } else {
                // Unknown or non-structural items (Command, Events, ViewStyle raw debug, etc.)
                // are safely counted as skipped without copying raw strings.
                skipped_in_batch += 1;
            }
        }

        *items_skipped += skipped_in_batch as u64;

        if count_mismatch {
            *gaps_emitted += 1;
            *seq += 1;
            events.push(EventV3 {
                base: BaseEventV3 {
                    seq: *seq,
                    surface_id: opts.surface_id,
                    epoch: 1,
                    window_instance: 1,
                    space_id: 1,
                    source: EventSource::TraceModelL3,
                    evidence: EvidenceLevel::TraceModel,
                    time_kind: TimeKind::Ordinal,
                    t_us: None,
                    ordinal: Some(*batch_ordinal + 1),
                },
                payload: EventPayloadV3::Gap {
                    reason: GapCode::TraceParseIsolation,
                    lost: pending.expected_items.abs_diff(actual_count).max(1) as u32,
                },
            });
            return;
        }

        // Collapse empty batches (e.g. suppressed repeated secure keystrokes) so password
        // typing length cannot be inferred from empty batch count!
        if ops.is_empty() && pending.verb == "type" {
            return;
        }

        *batch_ordinal += 1;
        *seq += 1;
        events.push(EventV3 {
            base: BaseEventV3 {
                seq: *seq,
                surface_id: opts.surface_id,
                epoch: 1,
                window_instance: 1,
                space_id: 1,
                source: EventSource::TraceModelL3,
                evidence: EvidenceLevel::TraceModel,
                time_kind: TimeKind::Ordinal,
                t_us: None,
                ordinal: Some(*batch_ordinal),
            },
            payload: EventPayloadV3::TraceBatch {
                step_verb: pending.verb,
                batch_ordinal: *batch_ordinal,
                ops,
                skipped: skipped_in_batch,
            },
        });
    };

    for raw_line in input.lines() {
        if raw_line.len() > opts.max_line_bytes {
            // Skip oversized line safely without echoing raw content.
            items_skipped += 1;
            continue;
        }
        let line = clean_line(raw_line);

        if let Some((verb, expected_items)) = parse_batch_header(&line) {
            if let Some(prev) = current.take() {
                flush_batch(
                    prev,
                    &mut events,
                    &mut seq,
                    &mut batch_ordinal,
                    &mut batches_parsed,
                    &mut items_parsed,
                    &mut items_skipped,
                    &mut gaps_emitted,
                    &mut redacted_text_items,
                    &mut redacted_input_items,
                    &mut known_nodes,
                    &mut secure_nodes,
                    &mut emitted_secure_input_marker,
                );
            }
            if batches_parsed >= opts.max_batches {
                return Err(TraceImportError::BatchLimitExceeded {
                    limit: opts.max_batches,
                });
            }
            current = Some(PendingBatch {
                verb,
                expected_items,
                raw_lines: Vec::with_capacity(expected_items.min(256)),
            });
            continue;
        }

        // Real `nsh test --trace` items are indented by exactly 3 spaces.
        if line.starts_with("   ") && !line.trim().is_empty()
            && let Some(batch) = current.as_mut() {
                batch.raw_lines.push(line);
            }
    }

    if let Some(last) = current.take() {
        flush_batch(
            last,
            &mut events,
            &mut seq,
            &mut batch_ordinal,
            &mut batches_parsed,
            &mut items_parsed,
            &mut items_skipped,
            &mut gaps_emitted,
            &mut redacted_text_items,
            &mut redacted_input_items,
            &mut known_nodes,
            &mut secure_nodes,
            &mut emitted_secure_input_marker,
        );
    }

    if batches_parsed == 0 {
        return Err(TraceImportError::NoValidBatches);
    }

    // Compute FNV-1a64 integrity checksums over the redacted v3 events.
    let mut full_buf = std::io::BufWriter::with_capacity(16 * 1024, Fnv1a64Writer::new());
    let _ = serde_json::to_writer(&mut full_buf, &events);
    let full_hasher = full_buf.into_inner().unwrap_or_default();
    let events_checksum = format_checksum(full_hasher.finish());

    let mut segment_checksums = Vec::with_capacity(events.len().div_ceil(64));
    let mut seg_buf = std::io::BufWriter::with_capacity(16 * 1024, Fnv1a64Writer::new());
    for chunk in events.chunks(64) {
        if chunk.is_empty() {
            continue;
        }
        seg_buf.get_mut().reset();
        let _ = serde_json::to_writer(&mut seg_buf, chunk);
        let _ = std::io::Write::flush(&mut seg_buf);
        let seg_hasher = seg_buf.get_ref();
        segment_checksums.push(SegmentChecksum {
            start_seq: chunk.first().unwrap().base.seq,
            end_seq: chunk.last().unwrap().base.seq,
            event_count: chunk.len(),
            byte_len: seg_hasher.bytes_written(),
            fnv1a64: format_checksum(seg_hasher.finish()),
        });
    }

    let mut surfaces = BTreeMap::new();
    surfaces.insert(
        opts.surface_id,
        SurfaceDescriptor {
            surface_id: opts.surface_id,
            window_instance: 1,
            space_id: 1,
            root: 0,
            kind: SurfaceKind::TraceVirtual,
            label_code: format!("trace_{}", opts.target),
            viewport: opts.viewport,
        },
    );

    let status = if gaps_emitted > 0 {
        IntegrityStatus::PartialGap
    } else {
        IntegrityStatus::Complete
    };

    let trace = TraceFileV3 {
        version: PROTOCOL_VERSION.to_string(),
        major: PROTOCOL_MAJOR,
        minor: PROTOCOL_MINOR,
        session_id: opts.session_id,
        app_version: format!("nsh-test-trace (rev {})", opts.nsh_rev),
        platform: format!("Dev Trace ({})", opts.target),
        title: format!("Dev Trace Import ({}) · Redacted Model", opts.target),
        legacy_v2_converted: false,
        surfaces,
        time_range: TimeRange::default(),
        privacy_policy: opts.privacy_policy.summary(),
        mark_dictionary: default_mark_dictionary(),
        role_dictionary: default_role_dictionary(),
        test_id_dictionary: default_test_id_dictionary(),
        coverage: CoverageReport {
            sources_present: vec![EventSource::TraceModelL3],
            supported_events: vec!["trace_batch".to_string(), "gap".to_string()],
            placeholder_kinds: BTreeMap::new(),
            skipped_items: items_skipped,
            notes: vec![
                "Imported from `nsh test --trace` stdout with first-layer redaction.".to_string(),
                "Evidence level is `trace_model`: logical model batches, not production on-screen display proof.".to_string(),
                "Raw step arguments, Text strings/lengths, and InputValue plaintext/edit counts were stripped prior to queueing.".to_string(),
            ],
        },
        integrity: IntegrityReport {
            status,
            gap_count: gaps_emitted,
            lost_ops: 0,
            evicted_keyframes: 0,
            event_count: events.len(),
            events_checksum,
            segment_checksums,
            stop_reason: None,
        },
        events,
    };

    Ok((
        trace,
        TraceImportReport {
            batches_parsed,
            items_parsed,
            items_skipped,
            gaps_emitted,
            redacted_text_items,
            redacted_input_items,
        },
    ))
}
