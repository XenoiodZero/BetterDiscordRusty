use std::collections::BTreeMap;
use std::io::Read;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum NetError {
    #[error("Network access to `{url}` denied by plugin permission sandbox")]
    PermissionDenied { url: String },
    #[error("Unsupported or invalid URL `{0}`")]
    InvalidUrl(String),
    #[error("HTTP request failed: {0}")]
    Transport(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetFetchRequest {
    pub url: String,
    #[serde(default = "default_method")]
    pub method: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: Option<Vec<u8>>,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
}

fn default_method() -> String {
    "GET".to_string()
}

fn default_timeout_ms() -> u64 {
    15_000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetFetchResponse {
    pub status: u16,
    pub status_text: String,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

impl NetFetchResponse {
    pub fn text_lossy(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// Checks whether a URL host matches an allowlist of plugin permissions (`net:*` or `net:api.github.com`).
pub fn is_url_permitted(url: &str, allowed_domains: &[String]) -> Result<bool, NetError> {
    let (_, rest) = url
        .split_once("://")
        .ok_or_else(|| NetError::InvalidUrl(url.to_string()))?;
    let host_port = rest.split('/').next().unwrap_or("");
    let host = host_port
        .split('@')
        .next_back()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();

    if host.is_empty() {
        return Err(NetError::InvalidUrl(url.to_string()));
    }

    for entry in allowed_domains {
        let domain = entry
            .strip_prefix("net:")
            .unwrap_or(entry)
            .to_ascii_lowercase();
        if domain == "*" || domain == host || host.ends_with(&format!(".{domain}")) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Executes a CORS-free native HTTP request (`BdApi.Net.fetch`) using OS native TLS.
#[cfg(not(target_arch = "wasm32"))]
pub fn execute_net_fetch(
    req: &NetFetchRequest,
    allowed_domains: Option<&[String]>,
) -> Result<NetFetchResponse, NetError> {
    if !req.url.starts_with("https://") && !req.url.starts_with("http://") {
        return Err(NetError::InvalidUrl(req.url.clone()));
    }

    if let Some(domains) = allowed_domains {
        if !is_url_permitted(&req.url, domains)? {
            return Err(NetError::PermissionDenied {
                url: req.url.clone(),
            });
        }
    }

    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_millis(req.timeout_ms.clamp(250, 120_000)))
        .user_agent("RustyDiscord/0.1")
        .build();

    let mut request = agent.request(&req.method.to_ascii_uppercase(), &req.url);
    for (k, v) in &req.headers {
        request = request.set(k, v);
    }

    let result = match req.body {
        Some(ref bytes) => request.send_bytes(bytes),
        None => request.call(),
    };

    let response = match result {
        Ok(resp) => resp,
        Err(ureq::Error::Status(_code, resp)) => resp,
        Err(ureq::Error::Transport(t)) => return Err(NetError::Transport(t.to_string())),
    };

    let status = response.status();
    let status_text = response.status_text().to_string();
    let mut headers = BTreeMap::new();
    for name in response.headers_names() {
        if let Some(val) = response.header(&name) {
            headers.insert(name, val.to_string());
        }
    }

    let mut body = Vec::new();
    response
        .into_reader()
        .take(16 * 1024 * 1024)
        .read_to_end(&mut body)
        .map_err(|e| NetError::Transport(e.to_string()))?;

    Ok(NetFetchResponse {
        status,
        status_text,
        headers,
        body,
    })
}
