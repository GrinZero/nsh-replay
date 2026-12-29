pub mod mirror;
pub mod privacy;
pub mod schema;
pub mod validate;

pub use mirror::MirrorReducer;
pub use privacy::{
    PrivacyLevel, PrivacyPolicy, PrivacyPolicySummary, PrivacyRule, RedactedText,
    redact_tap_coords,
};
pub use schema::{
    BaseEvent, CoverageReport, EventPayload, EventV2, GapCode, IntegrityReport, IntegrityStatus,
    MarkCode, MarkDictEntry, MarkNamespace, MirrorNode, MirrorState, NodeStyle, Op,
    PROTOCOL_MAJOR, PROTOCOL_MINOR, PROTOCOL_VERSION, SegmentChecksum, TextStyleMeta, TimeRange,
    TraceFileV2, ViewKindTag, ViewportState, compute_fnv1a64, default_mark_dictionary,
};
pub use validate::{ImportLimits, ValidationError, ValidationReport, validate_trace_bytes, validate_trace_file};
