pub mod policy;
pub mod stream;

use thiserror::Error;

pub use policy::{EdgeReturnAction, ReturnDecision, ReturnPolicyEngine};
pub use stream::{
    BoxedBody, StreamTransform, StreamingGzipEncoder, StreamingZstdDecoder, StreamingZstdEncoder,
    TransformBody, boxed_full, boxed_incoming,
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
