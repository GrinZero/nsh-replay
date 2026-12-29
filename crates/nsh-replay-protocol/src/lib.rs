pub mod container;
pub mod mirror;
pub mod privacy;
pub mod schema;
pub mod validate;

pub use container::{
    ContainerCompression, ContainerEncoding, ContainerError, DEFAULT_ZSTD_LEVEL, NSHR_HEADER_LEN,
    NSHR_MAGIC, NshrHeader, decode_any_trace_bytes, decode_nshrec_zst, encode_nshrec_zst,
    encode_nshrec_zst_with_encoding, is_nshr_container, parse_nshr_header,
};
pub use mirror::MirrorReducer;
pub use privacy::{
    PrivacyLevel, PrivacyPolicy, PrivacyPolicySummary, PrivacyRule, RedactedText,
    redact_pointer_coords, redact_tap_coords,
};
pub use schema::{
    BaseEvent, CoverageReport, EventPayload, EventV2, Fnv1a64Writer, GapCode, IntegrityReport,
    IntegrityStatus, MarkCode, MarkDictEntry, MarkNamespace, MirrorNode, MirrorState, NodeStyle,
    Op, PROTOCOL_MAJOR, PROTOCOL_MINOR, PROTOCOL_VERSION, PointerPhase, SegmentChecksum,
    TextStyleMeta, TimeRange, TraceFileV2, ViewKindTag, ViewportState, compute_fnv1a64,
    default_mark_dictionary,
};
pub use validate::{
    ImportLimits, ValidationError, ValidationReport, validate_trace_bytes, validate_trace_file,
};
