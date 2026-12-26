//! Loopback-only (`127.0.0.1`) HTTP client for the local `nn-infer` NNBIN v2 sidecar.

use crate::types::{CuaError, CuaErrorCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::time::Duration;

pub const DEFAULT_SIDECAR_PORT: u16 = 17890;
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
const TRAIN_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireCandidate {
    pub cand_id: String,
    pub features: Vec<f64>,
    pub legal: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NnDecideRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub goal_vec: Vec<f64>,
    pub threshold: f64,
    pub allow_uncalibrated_eval: bool,
    pub candidates: Vec<WireCandidate>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NnDecideCandidateScore {
    pub cand_id: String,
    pub legal: bool,
    pub logit: f64,
    pub prob: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NnDecideResponse {
    pub decision: String,
    pub reason: String,
    pub chosen_cand_id: Option<String>,
    pub chosen_idx: Option<usize>,
    pub calibrated: bool,
    pub temperature: f64,
    pub confidence: f64,
    pub candidates: Vec<NnDecideCandidateScore>,
    pub model_digest: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NnSampleRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub source_family: String,
    pub split_bucket: String,
    pub is_anchor: bool,
    pub goal_vec: Vec<f64>,
    pub candidates: Vec<WireCandidate>,
    pub gold_idx: usize,
    pub evidence_anchor: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NnSampleResponse {
    pub ok: bool,
    pub decision_id: i64,
    pub competitive: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NnTrainRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub promote: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub epochs: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_loss: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lr: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lambda_anchor: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replay_ratio: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_dev_groups: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NnHealthResponse {
    pub status: String,
    #[serde(rename = "formatVersion")]
    pub format_version: u32,
    pub models: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NnLoopbackClient {
    addr: SocketAddrV4,
}

impl NnLoopbackClient {
    pub fn from_port(port: u16) -> Result<Self, CuaError> {
        if port == 0 {
            return Err(CuaError::invalid("sidecar port must be in 1..=65535"));
        }
        Ok(Self {
            addr: SocketAddrV4::new(Ipv4Addr::LOCALHOST, port),
        })
    }

    pub fn from_url(raw: &str) -> Result<Self, CuaError> {
        let trimmed = raw.trim().trim_end_matches('/');
        let rest = trimmed.strip_prefix("http://").ok_or_else(|| {
            CuaError::invalid(format!(
                "NN sidecar URL `{raw}` rejected; must use http://127.0.0.1:<port>"
            ))
        })?;
        if rest.contains('/') || rest.contains('?') || rest.contains('#') || rest.contains('@') {
            return Err(CuaError::invalid(format!(
                "NN sidecar URL `{raw}` must be origin-only http://127.0.0.1:<port>"
            )));
        }
        let (host, port_str) = rest.split_once(':').ok_or_else(|| {
            CuaError::invalid(format!("NN sidecar URL `{raw}` missing explicit port"))
        })?;
        let ip: Ipv4Addr = host.parse().map_err(|_| {
            CuaError::invalid(format!(
                "NN sidecar host `{host}` rejected; only loopback 127.0.0.1 is allowed"
            ))
        })?;
        if ip != Ipv4Addr::LOCALHOST {
            return Err(CuaError::invalid(format!(
                "NN sidecar host `{host}` rejected; only loopback 127.0.0.1 is allowed"
            )));
        }
        let port: u16 = port_str
            .parse()
            .map_err(|_| CuaError::invalid(format!("Invalid sidecar port `{port_str}`")))?;
        Self::from_port(port)
    }

    pub fn addr(&self) -> SocketAddrV4 {
        self.addr
    }

    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn health(&self) -> Result<NnHealthResponse, CuaError> {
        let body = self.request("GET", "/health", None, DEFAULT_TIMEOUT)?;
        serde_json::from_slice(&body).map_err(|e| {
            CuaError::new(
                CuaErrorCode::InternalError,
                format!("Invalid /health JSON response: {e}"),
            )
        })
    }

    pub fn decide(&self, req: &NnDecideRequest) -> Result<NnDecideResponse, CuaError> {
        let payload = serde_json::to_vec(req).map_err(|e| {
            CuaError::new(
                CuaErrorCode::InternalError,
                format!("Failed to serialize /v2/decide request: {e}"),
            )
        })?;
        let body = self.request("POST", "/v2/decide", Some(&payload), DEFAULT_TIMEOUT)?;
        serde_json::from_slice(&body).map_err(|e| {
            CuaError::new(
                CuaErrorCode::InternalError,
                format!("Invalid /v2/decide JSON response: {e}"),
            )
        })
    }

    pub fn sample(&self, req: &NnSampleRequest) -> Result<NnSampleResponse, CuaError> {
        let payload = serde_json::to_vec(req).map_err(|e| {
            CuaError::new(
                CuaErrorCode::InternalError,
                format!("Failed to serialize /v2/sample request: {e}"),
            )
        })?;
        let body = self.request("POST", "/v2/sample", Some(&payload), DEFAULT_TIMEOUT)?;
        serde_json::from_slice(&body).map_err(|e| {
            CuaError::new(
                CuaErrorCode::InternalError,
                format!("Invalid /v2/sample JSON response: {e}"),
            )
        })
    }

    pub fn train(&self, req: &NnTrainRequest) -> Result<Value, CuaError> {
        let payload = serde_json::to_vec(req).map_err(|e| {
            CuaError::new(
                CuaErrorCode::InternalError,
                format!("Failed to serialize /v2/train request: {e}"),
            )
        })?;
        let body = self.request("POST", "/v2/train", Some(&payload), TRAIN_TIMEOUT)?;
        serde_json::from_slice(&body).map_err(|e| {
            CuaError::new(
                CuaErrorCode::InternalError,
                format!("Invalid /v2/train JSON response: {e}"),
            )
        })
    }

    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<Vec<u8>, CuaError> {
        let sock = SocketAddr::V4(self.addr);
        let mut stream = TcpStream::connect_timeout(&sock, timeout).map_err(|e| {
            CuaError::new(
                CuaErrorCode::InternalError,
                format!("Failed to connect to NN sidecar {}: {e}", self.addr),
            )
        })?;
        stream.set_read_timeout(Some(timeout)).map_err(|e| {
            CuaError::new(CuaErrorCode::InternalError, format!("set_read_timeout: {e}"))
        })?;
        stream.set_write_timeout(Some(timeout)).map_err(|e| {
            CuaError::new(CuaErrorCode::InternalError, format!("set_write_timeout: {e}"))
        })?;

        let body_bytes = body.unwrap_or(&[]);
        let header = if body.is_some() {
            format!(
                "{method} {path} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                self.addr,
                body_bytes.len()
            )
        } else {
            format!(
                "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
                self.addr
            )
        };
        stream.write_all(header.as_bytes()).map_err(|e| {
            CuaError::new(CuaErrorCode::InternalError, format!("HTTP write header: {e}"))
        })?;
        if !body_bytes.is_empty() {
            stream.write_all(body_bytes).map_err(|e| {
                CuaError::new(CuaErrorCode::InternalError, format!("HTTP write body: {e}"))
            })?;
        }
        stream.flush().map_err(|e| {
            CuaError::new(CuaErrorCode::InternalError, format!("HTTP flush: {e}"))
        })?;

        let mut raw = Vec::new();
        stream
            .take((MAX_RESPONSE_BYTES + 4096) as u64)
            .read_to_end(&mut raw)
            .map_err(|e| {
                CuaError::new(CuaErrorCode::InternalError, format!("HTTP read: {e}"))
            })?;

        let (status, resp_body) = parse_http_response(&raw)?;
        if !(200..300).contains(&status) {
            let text = String::from_utf8_lossy(resp_body);
            return Err(CuaError::new(
                CuaErrorCode::InternalError,
                format!("NN sidecar {method} {path} returned HTTP {status}: {text}"),
            ));
        }
        Ok(resp_body.to_vec())
    }
}

fn parse_http_response(raw: &[u8]) -> Result<(u16, &[u8]), CuaError> {
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| CuaError::new(CuaErrorCode::InternalError, "Malformed HTTP response"))?;
    let head = std::str::from_utf8(&raw[..sep]).map_err(|_| {
        CuaError::new(CuaErrorCode::InternalError, "Non-UTF8 HTTP response header")
    })?;
    let status_line = head
        .lines()
        .next()
        .ok_or_else(|| CuaError::new(CuaErrorCode::InternalError, "Empty HTTP response"))?;
    let code_str = status_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| CuaError::new(CuaErrorCode::InternalError, "Missing HTTP status code"))?;
    let status: u16 = code_str.parse().map_err(|_| {
        CuaError::new(
            CuaErrorCode::InternalError,
            format!("Invalid HTTP status code `{code_str}`"),
        )
    })?;
    Ok((status, &raw[sep + 4..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_ipv4_loopback_urls() {
        let ok = NnLoopbackClient::from_url("http://127.0.0.1:17892").expect("loopback ok");
        assert_eq!(ok.addr(), SocketAddrV4::new(Ipv4Addr::LOCALHOST, 17892));
        assert_eq!(ok.base_url(), "http://127.0.0.1:17892");

        for bad in [
            "https://127.0.0.1:17892",
            "http://localhost:17892",
            "http://0.0.0.0:17892",
            "http://192.168.1.5:17892",
            "http://example.com:17892",
            "http://127.0.0.1:17892/v2/decide",
            "http://user@127.0.0.1:17892",
            "http://127.0.0.1",
            "http://127.0.0.1:0",
        ] {
            assert!(
                NnLoopbackClient::from_url(bad).is_err(),
                "expected rejection for {bad}"
            );
        }
    }

    #[test]
    fn parses_http_response_body() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 15\r\n\r\n{\"status\":\"ok\"}";
        let (status, body) = parse_http_response(raw).expect("parse ok");
        assert_eq!(status, 200);
        assert_eq!(body, b"{\"status\":\"ok\"}");
    }
}
