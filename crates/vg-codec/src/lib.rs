pub mod blobs;
pub mod cdc;
pub mod spill;
pub mod zstd_pool;

use thiserror::Error;

pub use blobs::{
    BlobScanConfig, DEFAULT_MIN_BLOB_BYTES, SkeletonPlan, partition_and_build_skeletons,
    reassemble_body, scan_blobs, strip_blobs,
};
pub use cdc::{
    CdcConfig, CdcDecodeOutcome, CdcEncodedPlan, CdcOp, decode_cdc_packet, encode_cdc_packet,
};
pub use spill::{BodyStore, BodyWriter, InflightBudget};
pub use zstd_pool::{CompressOutcome, ZstdPool, compute_window_log};

#[derive(Debug, Error)]
pub enum CodecError {
    #[error("payload exceeds configured limit of {limit} bytes")]
    PayloadTooLarge { limit: usize },

    #[error("compression queue wait timed out after {timeout_ms} ms")]
    QueueTimeout { timeout_ms: u64 },

    #[error("zstd error: {0}")]
    Zstd(String),

    #[error("compression bomb guard triggered: {0}")]
    DecompressionBomb(String),

    #[error("blob reassembly error: {0}")]
    BlobReassembly(String),

    #[error("I/O spill error: {0}")]
    Io(#[from] std::io::Error),
}
