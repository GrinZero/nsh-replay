pub mod container;
pub mod legacy_v2;
pub mod mirror;
pub mod privacy;
pub mod schema;
pub mod trace_import;
pub mod validate;

#[cfg(test)]
mod tests;

pub use container::{
    ContainerCompression, ContainerEncoding, ContainerError, DEFAULT_ZSTD_LEVEL, NSHR_HEADER_LEN,
    NSHR_MAGIC, NshrHeader, decode_any_trace_bytes, decode_nshrec_zst, encode_nshrec_zst,
    encode_nshrec_zst_with_encoding, is_nshr_container, parse_nshr_header,
};
pub use legacy_v2::{TraceFileV2, upgrade_v2_to_v3};
pub use mirror::MultiSurfaceMirrorReducer;
pub use privacy::{
    BatchPrivacyNode, InputStateBucket, PrivacyLevel, PrivacyPolicy, PrivacyPolicySummary,
    PrivacyRule, RedactedInput, RedactedText, SpatialPrivacyIndex, redact_pointer_coords,
    redact_tap_coords,
};
pub use schema::{
    ActivationAction, BaseEventV3, CoverageReport, EventPayloadV3, EventSource, EventV3,
    EvidenceLevel, Fnv1a64Writer, GapCode, InputMirrorState, Insets, IntegrityReport,
    IntegrityStatus, MarkCode, MarkDictEntry, MarkNamespace, MirrorNodeV3, ModalMirrorState,
    NativeProbeNodeSnapshot, NativeSnapshotState, NodeKey, NodeRefId, NodeStyle, OpV3,
    PROTOCOL_MAJOR, PROTOCOL_MINOR, PROTOCOL_VERSION, PlaceholderInfo, PointerEventsMode,
    PointerPhase, RedactedTextPayload, SegmentChecksum, StaticDictEntry, SurfaceAction,
    SurfaceDescriptor, SurfaceKind, SurfaceMirrorState, TargetResolution, TextStyleMeta, TimeKind,
    TimeRange, TouchDiagnosticState, TouchPhase, TraceFileV3, ViewKindTag, ViewportState,
    compute_fnv1a64, default_mark_dictionary, default_role_dictionary, default_test_id_dictionary,
    format_checksum,
};
pub use trace_import::{
    TraceImportError, TraceImportOptions, TraceImportReport, import_nsh_test_trace,
};
pub use validate::{
    ImportLimits, ValidationError, ValidationReport, validate_trace_bytes, validate_trace_file,
};
