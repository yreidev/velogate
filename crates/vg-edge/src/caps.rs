use std::sync::Arc;
use std::time::Duration;

use arc_swap::ArcSwap;
use bytes::Bytes;
use http::{Method, Request, StatusCode, Uri};
use http_body_util::BodyExt;
use tracing::{debug, info, warn};
use ulid::Ulid;
use vg_proto::auth::now_unix_secs;
use vg_proto::capabilities::CAPABILITIES_PATH;
use vg_proto::headers::{X_VG_AUTH, X_VG_NODE_ID, X_VG_REQ_ID};
use vg_proto::{Capabilities, NegotiatedCaps, sign_auth};
use vg_sse::boxed_full;

use crate::http_client::OriginHttpClient;

/// Lock-free capability tracker probing `GET /__vg/capabilities` on the configured Origin.
///
/// Automatically degrades to transparent passthrough when talking to a non-VeloGate upstream
/// or a rolled-back server returning `415`.
pub struct CapabilityTracker {
    caps: ArcSwap<NegotiatedCaps>,
    origin_base_url: Uri,
    node_id: String,
    shared_secret: String,
    client: OriginHttpClient,
}

impl CapabilityTracker {
    pub fn new(
        origin_base_url: Uri,
        node_id: String,
        shared_secret: String,
        client: OriginHttpClient,
    ) -> Arc<Self> {
        Arc::new(Self {
            caps: ArcSwap::from_pointee(NegotiatedCaps::passthrough_only()),
            origin_base_url,
            node_id,
            shared_secret,
            client,
        })
    }

    pub fn current(&self) -> Arc<NegotiatedCaps> {
        self.caps.load_full()
    }

    pub fn set_caps(&self, negotiated: NegotiatedCaps) {
        self.caps.store(Arc::new(negotiated));
    }

    pub fn mark_incompatible(&self) {
        warn!(origin = %self.origin_base_url, "Marking Origin incompatible; switching to passthrough");
        self.caps
            .store(Arc::new(NegotiatedCaps::passthrough_only()));
    }

    /// Execute one capability probe against `GET /__vg/capabilities`.
    pub async fn probe_once(&self) -> bool {
        let scheme = self.origin_base_url.scheme_str().unwrap_or("http");
        let Some(authority) = self.origin_base_url.authority() else {
            return false;
        };
        let Ok(uri): Result<Uri, _> = format!("{scheme}://{authority}{CAPABILITIES_PATH}").parse()
        else {
            return false;
        };

        let req_id = Ulid::generate().to_string();
        let auth = sign_auth(&self.shared_secret, &self.node_id, &req_id, now_unix_secs());

        let Ok(req) = Request::builder()
            .method(Method::GET)
            .uri(uri)
            .header(X_VG_NODE_ID, &self.node_id)
            .header(X_VG_REQ_ID, &req_id)
            .header(X_VG_AUTH, &auth)
            .body(boxed_full(Bytes::new()))
        else {
            return false;
        };

        let resp = match tokio::time::timeout(Duration::from_secs(3), self.client.request(req))
            .await
        {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                debug!(origin = %self.origin_base_url, error = %e, "Capability probe request failed");
                return false;
            }
            Err(_) => {
                debug!(origin = %self.origin_base_url, "Capability probe timed out");
                return false;
            }
        };

        if resp.status() != StatusCode::OK {
            let status = resp.status();
            debug!(origin = %self.origin_base_url, %status, "Target does not expose VeloGate capabilities; using passthrough");
            self.caps
                .store(Arc::new(NegotiatedCaps::passthrough_only()));
            return false;
        }

        let Ok(collected) = resp.into_body().collect().await else {
            return false;
        };
        let bytes = collected.to_bytes();
        match serde_json::from_slice::<Capabilities>(&bytes) {
            Ok(remote_caps) => {
                let negotiated = NegotiatedCaps::from_origin(&remote_caps);
                let ok = negotiated.protocol_compatible;
                info!(
                    origin = %self.origin_base_url,
                    compatible = ok,
                    blob_dedup = negotiated.blob_dedup,
                    new_blobs_align = negotiated.new_blobs_align,
                    ack_base = negotiated.ack_base,
                    "Negotiated Origin capabilities"
                );
                self.caps.store(Arc::new(negotiated));
                ok
            }
            Err(e) => {
                warn!(origin = %self.origin_base_url, error = %e, "Invalid capabilities JSON; using passthrough");
                self.caps
                    .store(Arc::new(NegotiatedCaps::passthrough_only()));
                false
            }
        }
    }

    pub fn spawn_background_refresh(self: &Arc<Self>, interval_secs: u64) {
        let tracker = Arc::clone(self);
        let interval = Duration::from_secs(interval_secs.max(5));
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let _ = tracker.probe_once().await;
            }
        });
    }
}
