//! IP/CIDR 白名单与受信任反向代理安全中间件。

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::Json;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use ipnet::IpNet;
use serde_json::json;
use tracing::warn;

use crate::state::AppState;

/// 将 IPv4-mapped IPv6（如 `::ffff:127.0.0.1`）规范化为标准 IPv4 地址。
pub fn normalize_ip(ip: IpAddr) -> IpAddr {
  match ip {
    // --- IPv4 映射地址规范化 ---
    IpAddr::V6(v6) => v6
      .to_ipv4_mapped()
      .map(IpAddr::V4)
      .unwrap_or(IpAddr::V6(v6)),
    // --- 原生 IPv4 直接返回 ---
    IpAddr::V4(v4) => IpAddr::V4(v4),
  }
}

/// 判断地址是否为本机回环地址（兼容 IPv4-mapped IPv6）。
pub fn is_loopback_ip(ip: IpAddr) -> bool {
  normalize_ip(ip).is_loopback()
}

/// 判断目标 IP 是否命中给定 CIDR 网段列表。
pub fn matches_ip_list(ip: IpAddr, nets: &[IpNet]) -> bool {
  let normalized = normalize_ip(ip);
  nets.iter().any(|net| net.contains(&normalized))
}

/// 解析真实客户端 IP：仅当直连来源命中 `trusted_proxies` 时采信 `X-Forwarded-For` 最左侧有效 IP。
pub fn resolve_client_ip(
  peer_ip: IpAddr,
  xff_header: Option<&str>,
  trusted_proxies: &[IpNet],
) -> IpAddr {
  let normalized_peer = normalize_ip(peer_ip);
  if !matches_ip_list(normalized_peer, trusted_proxies) {
    return normalized_peer;
  }

  if let Some(raw_xff) = xff_header {
    let candidate = raw_xff
      .split(',')
      .map(str::trim)
      .find_map(|part| part.parse::<IpAddr>().ok());
    if let Some(ip) = candidate {
      return normalize_ip(ip);
    }
  }

  normalized_peer
}

/// Axum 安全准入中间件：校验回环健康放行与 IP/CIDR 白名单。
pub async fn ip_allowlist_middleware(
  State(state): State<Arc<AppState>>,
  req: Request,
  next: Next,
) -> Response {
  let peer_ip = req
    .extensions()
    .get::<ConnectInfo<SocketAddr>>()
    .map(|info| info.0.ip());

  let Some(peer_ip) = peer_ip else {
    warn!(path = %req.uri().path(), "missing ConnectInfo in security middleware");
    return (StatusCode::FORBIDDEN, Json(json!({ "error": "forbidden" }))).into_response();
  };

  // `/api/v1/health` 放行本机回环访问，其余接口一律受白名单约束。
  if req.uri().path() == "/api/v1/health" && is_loopback_ip(peer_ip) {
    return next.run(req).await;
  }

  let xff = req
    .headers()
    .get("x-forwarded-for")
    .and_then(|val| val.to_str().ok());

  let client_ip = resolve_client_ip(peer_ip, xff, &state.config.trusted_proxies);
  if matches_ip_list(client_ip, &state.config.allowed_ips) {
    return next.run(req).await;
  }

  warn!(
    path = %req.uri().path(),
    peer_ip = %peer_ip,
    client_ip = %client_ip,
    "blocked request from disallowed IP"
  );
  (StatusCode::FORBIDDEN, Json(json!({ "error": "forbidden" }))).into_response()
}
