pub mod coalescer;
pub mod dict;
pub mod policy;
pub mod stream;

use thiserror::Error;

pub use coalescer::{
    SseCoalesceConfig, SseCoalescerBody, has_hard_flush_marker, is_pure_sse_keepalive,
};
pub use dict::resolve_resp_dict;
pub use policy::{EdgeReturnAction, ReturnDecision, ReturnPolicyEngine};
pub use stream::{
    BoxedBody, CountingBody, StreamTransform, StreamingBrotliEncoder, StreamingGzipEncoder,
    StreamingZstdDecoder, StreamingZstdEncoder, TrailerCounterBody, TransformBody, boxed_full,
    boxed_incoming, decode_client_body_bounded,
};

#[derive(Debug, Error)]
pub enum SseError {
    #[error("http body error: {0}")]
    Hyper(#[from] hyper::Error),

    #[error("stream codec I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("policy compilation error: {0}")]
    Policy(String),
}
