use thiserror::Error;

use crate::legacy_v2::{LEGACY_V2_MAJOR, TraceFileV2, upgrade_v2_to_v3};
use crate::schema::{PROTOCOL_MAJOR, PROTOCOL_MINOR, TraceFileV3};
use crate::validate::{
    ImportLimits, ValidationError, ValidationReport, validate_trace_bytes, validate_trace_file,
};

pub const NSHR_MAGIC: [u8; 4] = *b"NSHR";
pub const NSHR_HEADER_LEN: usize = 24;
pub const DEFAULT_ZSTD_LEVEL: i32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ContainerEncoding {
    Json = 1,
    MessagePack = 2,
}

impl ContainerEncoding {
    pub fn from_u8(v: u8) -> Result<Self, ContainerError> {
        match v {
            1 => Ok(Self::Json),
            2 => Ok(Self::MessagePack),
            other => Err(ContainerError::UnsupportedEncoding(other)),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::MessagePack => "msgpack",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ContainerCompression {
    None = 0,
    Zstd = 1,
}

impl ContainerCompression {
    pub fn from_u8(v: u8) -> Result<Self, ContainerError> {
        match v {
            0 => Ok(Self::None),
            1 => Ok(Self::Zstd),
            other => Err(ContainerError::UnsupportedCompression(other)),
        }
    }
}

/// Fixed 24-byte little-endian binary header for `.nshrec.zst`:
/// - `[0..4]`  : Magic `NSHR`
/// - `[4..6]`  : Protocol major (`u16` LE, `3` for v3.0; `2` accepted read-only for legacy upgrade)
/// - `[6..8]`  : Protocol minor (`u16` LE)
/// - `[8]`     : Encoding (`1` = JSON UTF-8, `2` = MessagePack)
/// - `[9]`     : Compression (`0` = none, `1` = Zstd)
/// - `[10..12]`: Reserved flags (`u16` LE, `0`)
/// - `[12..16]`: Uncompressed payload byte length (`u32` LE)
/// - `[16..20]`: Compressed payload byte length (`u32` LE)
/// - `[20..24]`: IEEE CRC32 of the uncompressed payload (`u32` LE)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NshrHeader {
    pub major: u16,
    pub minor: u16,
    pub encoding: ContainerEncoding,
    pub compression: ContainerCompression,
    pub flags: u16,
    pub uncompressed_len: u32,
    pub compressed_len: u32,
    pub crc32: u32,
}

#[derive(Debug, Error)]
pub enum ContainerError {
    #[error("container too short ({actual} < {expected_min} bytes)")]
    TooShort { actual: usize, expected_min: usize },
    #[error("invalid container magic: expected 'NSHR', found {0:?}")]
    InvalidMagic([u8; 4]),
    #[error("unsupported container protocol major version {found} (expected {expected})")]
    UnsupportedMajorVersion { found: u16, expected: u16 },
    #[error("unsupported container payload encoding tag {0}")]
    UnsupportedEncoding(u8),
    #[error("unsupported container compression tag {0}")]
    UnsupportedCompression(u8),
    #[error("uncompressed payload exceeds import limit ({actual} > {limit} bytes)")]
    PayloadTooLarge { actual: usize, limit: usize },
    #[error("container truncated: expected {expected} payload bytes, found {actual}")]
    TruncatedPayload { expected: usize, actual: usize },
    #[error("container has trailing bytes: expected {expected} total bytes, found {actual}")]
    TrailingBytes { expected: usize, actual: usize },
    #[error("zstd compression/decompression failed: {0}")]
    Zstd(String),
    #[error("uncompressed byte length mismatch: header={expected}, actual={actual}")]
    UncompressedLengthMismatch { expected: usize, actual: usize },
    #[error("CRC32 integrity check failed: header=0x{expected:08x}, actual=0x{actual:08x}")]
    Crc32Mismatch { expected: u32, actual: u32 },
    #[error("payload serialization/deserialization failed: {0}")]
    Codec(String),
    #[error(transparent)]
    Validation(#[from] ValidationError),
}

pub fn is_nshr_container(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && bytes[0..4] == NSHR_MAGIC
}

pub fn parse_nshr_header(bytes: &[u8]) -> Result<NshrHeader, ContainerError> {
    if bytes.len() < NSHR_HEADER_LEN {
        return Err(ContainerError::TooShort {
            actual: bytes.len(),
            expected_min: NSHR_HEADER_LEN,
        });
    }
    let magic: [u8; 4] = bytes[0..4].try_into().unwrap();
    if magic != NSHR_MAGIC {
        return Err(ContainerError::InvalidMagic(magic));
    }
    let major = u16::from_le_bytes(bytes[4..6].try_into().unwrap());
    let minor = u16::from_le_bytes(bytes[6..8].try_into().unwrap());
    let encoding = ContainerEncoding::from_u8(bytes[8])?;
    let compression = ContainerCompression::from_u8(bytes[9])?;
    let flags = u16::from_le_bytes(bytes[10..12].try_into().unwrap());
    let uncompressed_len = u32::from_le_bytes(bytes[12..16].try_into().unwrap());
    let compressed_len = u32::from_le_bytes(bytes[16..20].try_into().unwrap());
    let crc32 = u32::from_le_bytes(bytes[20..24].try_into().unwrap());

    Ok(NshrHeader {
        major,
        minor,
        encoding,
        compression,
        flags,
        uncompressed_len,
        compressed_len,
        crc32,
    })
}

/// Encodes a `TraceFileV3` into the compact `.nshrec.zst` binary container (JSON + Zstd + CRC32).
pub fn encode_nshrec_zst(trace: &TraceFileV3, level: i32) -> Result<Vec<u8>, ContainerError> {
    encode_nshrec_zst_with_encoding(trace, ContainerEncoding::Json, level)
}

/// Streams serialization directly through CRC32 + Zstd without materializing a full uncompressed
/// intermediate buffer, minimizing export transient peak memory.
pub fn encode_nshrec_zst_with_encoding(
    trace: &TraceFileV3,
    encoding: ContainerEncoding,
    level: i32,
) -> Result<Vec<u8>, ContainerError> {
    struct CrcTeeWriter<W: std::io::Write> {
        inner: W,
        hasher: crc32fast::Hasher,
        bytes_written: usize,
    }

    impl<W: std::io::Write> std::io::Write for CrcTeeWriter<W> {
        #[inline]
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let n = self.inner.write(buf)?;
            self.hasher.update(&buf[..n]);
            self.bytes_written += n;
            Ok(n)
        }

        #[inline]
        fn flush(&mut self) -> std::io::Result<()> {
            self.inner.flush()
        }
    }

    let mut out = Vec::with_capacity(NSHR_HEADER_LEN + 16 * 1024);
    out.resize(NSHR_HEADER_LEN, 0);

    let encoder =
        zstd::stream::Encoder::new(out, level).map_err(|e| ContainerError::Zstd(e.to_string()))?;
    let tee = CrcTeeWriter {
        inner: encoder,
        hasher: crc32fast::Hasher::new(),
        bytes_written: 0,
    };
    let mut buffered = std::io::BufWriter::with_capacity(64 * 1024, tee);

    match encoding {
        ContainerEncoding::Json => {
            serde_json::to_writer(&mut buffered, trace)
                .map_err(|e| ContainerError::Codec(e.to_string()))?;
        }
        ContainerEncoding::MessagePack => {
            rmp_serde::encode::write_named(&mut buffered, trace)
                .map_err(|e| ContainerError::Codec(e.to_string()))?;
        }
    }

    let tee = buffered
        .into_inner()
        .map_err(|e| ContainerError::Zstd(e.to_string()))?;
    let raw_len = tee.bytes_written;
    let crc32 = tee.hasher.finalize();
    let mut out = tee
        .inner
        .finish()
        .map_err(|e| ContainerError::Zstd(e.to_string()))?;

    let compressed_size = out.len() - NSHR_HEADER_LEN;
    let uncompressed_len = u32::try_from(raw_len).map_err(|_| ContainerError::PayloadTooLarge {
        actual: raw_len,
        limit: u32::MAX as usize,
    })?;
    let compressed_len =
        u32::try_from(compressed_size).map_err(|_| ContainerError::PayloadTooLarge {
            actual: compressed_size,
            limit: u32::MAX as usize,
        })?;

    out[0..4].copy_from_slice(&NSHR_MAGIC);
    out[4..6].copy_from_slice(&(PROTOCOL_MAJOR as u16).to_le_bytes());
    out[6..8].copy_from_slice(&(PROTOCOL_MINOR as u16).to_le_bytes());
    out[8] = encoding as u8;
    out[9] = ContainerCompression::Zstd as u8;
    out[10..12].copy_from_slice(&0u16.to_le_bytes());
    out[12..16].copy_from_slice(&uncompressed_len.to_le_bytes());
    out[16..20].copy_from_slice(&compressed_len.to_le_bytes());
    out[20..24].copy_from_slice(&crc32.to_le_bytes());
    Ok(out)
}

/// Decodes and validates a `.nshrec.zst` container (v3 native, or read-only safe upgrade from v2).
pub fn decode_nshrec_zst(
    bytes: &[u8],
    limits: ImportLimits,
) -> Result<(TraceFileV3, NshrHeader, ValidationReport), ContainerError> {
    if bytes.len() > limits.max_file_bytes {
        return Err(ContainerError::PayloadTooLarge {
            actual: bytes.len(),
            limit: limits.max_file_bytes,
        });
    }

    let header = parse_nshr_header(bytes)?;
    if header.major != PROTOCOL_MAJOR as u16 && header.major != LEGACY_V2_MAJOR as u16 {
        return Err(ContainerError::UnsupportedMajorVersion {
            found: header.major,
            expected: PROTOCOL_MAJOR as u16,
        });
    }

    let uncompressed_len = header.uncompressed_len as usize;
    if uncompressed_len > limits.max_file_bytes {
        return Err(ContainerError::PayloadTooLarge {
            actual: uncompressed_len,
            limit: limits.max_file_bytes,
        });
    }

    let expected_compressed = header.compressed_len as usize;
    let payload_slice = &bytes[NSHR_HEADER_LEN..];
    if payload_slice.len() < expected_compressed {
        return Err(ContainerError::TruncatedPayload {
            expected: expected_compressed,
            actual: payload_slice.len(),
        });
    }
    if payload_slice.len() > expected_compressed {
        return Err(ContainerError::TrailingBytes {
            expected: NSHR_HEADER_LEN + expected_compressed,
            actual: bytes.len(),
        });
    }

    let raw_payload = match header.compression {
        ContainerCompression::None => payload_slice.to_vec(),
        ContainerCompression::Zstd => zstd::bulk::decompress(payload_slice, uncompressed_len)
            .map_err(|e| ContainerError::Zstd(e.to_string()))?,
    };

    if raw_payload.len() != uncompressed_len {
        return Err(ContainerError::UncompressedLengthMismatch {
            expected: uncompressed_len,
            actual: raw_payload.len(),
        });
    }

    let actual_crc = crc32fast::hash(&raw_payload);
    if actual_crc != header.crc32 {
        return Err(ContainerError::Crc32Mismatch {
            expected: header.crc32,
            actual: actual_crc,
        });
    }

    if header.major == LEGACY_V2_MAJOR as u16 {
        let v2: TraceFileV2 = match header.encoding {
            ContainerEncoding::Json => serde_json::from_slice(&raw_payload)
                .map_err(|e| ContainerError::Codec(e.to_string()))?,
            ContainerEncoding::MessagePack => rmp_serde::from_slice(&raw_payload)
                .map_err(|e| ContainerError::Codec(e.to_string()))?,
        };
        let trace = upgrade_v2_to_v3(&v2, limits)?;
        let mut report = validate_trace_file(&trace, limits)?;
        report.upgraded_from_v2 = true;
        return Ok((trace, header, report));
    }

    let trace: TraceFileV3 = match header.encoding {
        ContainerEncoding::Json => serde_json::from_slice(&raw_payload)
            .map_err(|e| ContainerError::Codec(e.to_string()))?,
        ContainerEncoding::MessagePack => {
            rmp_serde::from_slice(&raw_payload).map_err(|e| ContainerError::Codec(e.to_string()))?
        }
    };

    let report = validate_trace_file(&trace, limits)?;
    Ok((trace, header, report))
}

/// Auto-detects `.nshrec.zst` (`NSHR` magic) or plain `.nshrec.json` (v3 or legacy v2) and validates.
pub fn decode_any_trace_bytes(
    bytes: &[u8],
    limits: ImportLimits,
) -> Result<(TraceFileV3, Option<NshrHeader>, ValidationReport), ContainerError> {
    if is_nshr_container(bytes) {
        let (trace, header, report) = decode_nshrec_zst(bytes, limits)?;
        Ok((trace, Some(header), report))
    } else {
        let (trace, report) = validate_trace_bytes(bytes, limits)?;
        Ok((trace, None, report))
    }
}
