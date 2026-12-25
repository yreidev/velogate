use std::sync::Arc;

use http::Uri;
use vg_proto::{OriginConfig, OriginRoute};

#[derive(Debug, Clone)]
pub struct ResolvedUpstream {
    pub base_url: Uri,
    pub rewrite_host: Option<String>,
}

#[derive(Debug, Clone)]
struct CompiledRoute {
    match_host_lower: String,
    upstream: Uri,
    rewrite_host: Option<String>,
}

/// Multi-Host router mapping incoming `Host` headers to local AI gateways with optional `Host` rewrite.
#[derive(Debug, Clone)]
pub struct OriginRouter {
    default_upstream: Uri,
    routes: Vec<CompiledRoute>,
}

impl OriginRouter {
    pub fn from_config(cfg: &OriginConfig) -> anyhow::Result<Self> {
        let default_upstream: Uri = cfg.origin.default_upstream.parse()?;
        let mut routes = Vec::with_capacity(cfg.origin.routes.len());
        for r in &cfg.origin.routes {
            routes.push(compile_route(r)?);
        }
        Ok(Self {
            default_upstream,
            routes,
        })
    }

    pub fn resolve(&self, incoming_host: Option<&str>) -> ResolvedUpstream {
        if let Some(host) = incoming_host {
            let trimmed = host.trim().to_ascii_lowercase();
            let host_no_port = strip_port(&trimmed);
            for route in &self.routes {
                if route.match_host_lower == trimmed || route.match_host_lower == host_no_port {
                    return ResolvedUpstream {
                        base_url: route.upstream.clone(),
                        rewrite_host: route.rewrite_host.clone(),
                    };
                }
            }
        }
        ResolvedUpstream {
            base_url: self.default_upstream.clone(),
            rewrite_host: None,
        }
    }

    pub fn build_target_uri(base: &Uri, req_uri: &Uri) -> anyhow::Result<Uri> {
        let scheme = base.scheme_str().unwrap_or("http");
        let authority = base
            .authority()
            .ok_or_else(|| anyhow::anyhow!("upstream URL missing authority: {base}"))?;
        let path_and_query = req_uri
            .path_and_query()
            .map(|pq| pq.as_str())
            .unwrap_or("/");
        let full = format!("{scheme}://{authority}{path_and_query}");
        Ok(full.parse()?)
    }
}

fn compile_route(r: &OriginRoute) -> anyhow::Result<CompiledRoute> {
    Ok(CompiledRoute {
        match_host_lower: r.match_host.trim().to_ascii_lowercase(),
        upstream: r.upstream.parse()?,
        rewrite_host: r.rewrite_host.clone(),
    })
}

fn strip_port(host: &str) -> &str {
    if host.starts_with('[') {
        // IPv6 literal [::1]:port
        if let Some(end) = host.find(']') {
            return &host[..=end];
        }
        return host;
    }
    host.split(':').next().unwrap_or(host)
}

pub fn into_arc(router: OriginRouter) -> Arc<OriginRouter> {
    Arc::new(router)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vg_proto::config::{OriginNodeConfig, OriginServerConfig};

    #[test]
    fn resolves_matching_host_and_rewrite() {
        let cfg = OriginConfig {
            node: OriginNodeConfig {
                name: "o1".into(),
                data_dir: "/tmp".into(),
            },
            origin: OriginServerConfig {
                listen_addr: "127.0.0.1:0".into(),
                default_upstream: "http://127.0.0.1:3000".into(),
                shared_secret: "sec".into(),
                tls_cert_path: None,
                tls_key_path: None,
                base_cache_mb: 16,
                blob_cache_mb: 16,
                chunk_cache_mb: 16,
                quic_listen_addr: None,
                max_decompressed_mb: 64,
                decompress_concurrency: 2,
                auth_max_skew_secs: 120,
                request_timeout_secs: 60,
                routes: vec![OriginRoute {
                    match_host: "beta-fast.example.com".into(),
                    upstream: "http://127.0.0.1:18080".into(),
                    rewrite_host: Some("beta.example.com".into()),
                }],
            },
            panel: Default::default(),
        };
        let router = OriginRouter::from_config(&cfg).unwrap();
        let r1 = router.resolve(Some("beta-fast.example.com:443"));
        assert_eq!(r1.base_url.to_string(), "http://127.0.0.1:18080/");
        assert_eq!(r1.rewrite_host.as_deref(), Some("beta.example.com"));

        let r2 = router.resolve(Some("other.example.com"));
        assert_eq!(r2.base_url.to_string(), "http://127.0.0.1:3000/");
        assert_eq!(r2.rewrite_host, None);
    }
}
