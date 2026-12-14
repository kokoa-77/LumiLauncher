//! 网络连通性诊断：并行探测核心官方服务端点（含 NeoForge 主站与官方 CDN 对比）的连通状态与响应耗时。
//! 只做极轻的 HEAD/GET 探测，不携带任何账号凭据或用户标识。

use std::time::{Duration, Instant};

use futures_util::future::join_all;
use reqwest::{Client, Version};
use serde::Serialize;

use lumi_foundation::config::{ProxyMode, ProxySettings};

use super::diagnosis::{RootCauseKind, classify_reqwest_error};
use super::http::USER_AGENT;
use super::proxy_watch::{apply_proxy_settings, read_system_proxy};

const PROBE_TIMEOUT: Duration = Duration::from_secs(6);
const PROXY_TEST_TIMEOUT: Duration = Duration::from_secs(5);
const PROXY_TEST_URL: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ProxyTestResult {
    pub ok: bool,
    pub latency_ms: Option<u32>,
    pub http_status: Option<u16>,
    pub error: Option<String>,
}

/// 5 秒超时实测代理配置是否可连通官方 Mojang 端点。
pub async fn test_proxy(proxy: &ProxySettings) -> Result<ProxyTestResult, super::HttpError> {
    let normalized = proxy.clone().normalized();
    if normalized.mode == ProxyMode::System && read_system_proxy().has_pac_only() {
        return Ok(ProxyTestResult {
            ok: false,
            latency_ms: None,
            http_status: None,
            error: Some(
                "检测到系统代理使用自动配置脚本（PAC），启动器无法直接测试 PAC 规则；请改用「手动代理」填写 HTTP 或 SOCKS5 地址".to_owned(),
            ),
        });
    }
    let builder = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(PROXY_TEST_TIMEOUT)
        .timeout(PROXY_TEST_TIMEOUT);
    let client = apply_proxy_settings(builder, &normalized, None)?
        .build()
        .map_err(super::HttpError::Build)?;

    let started = Instant::now();
    match client.head(PROXY_TEST_URL).send().await {
        Ok(resp) => {
            let ms = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
            let status = resp.status().as_u16();
            let ok = resp.status().is_success() || resp.status().is_redirection();
            Ok(ProxyTestResult {
                ok,
                latency_ms: Some(ms),
                http_status: Some(status),
                error: (!ok).then(|| format!("返回状态码 {status}")),
            })
        }
        Err(err) => Ok(ProxyTestResult {
            ok: false,
            latency_ms: None,
            http_status: None,
            error: Some(lumi_foundation::redact::redact(&err.to_string()).into_owned()),
        }),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum EndpointStatus {
    /// 正常连通（收到 2xx / 3xx 响应）
    Ok,
    /// 可到达但服务端返回受限/鉴权或错误状态码（如 401/403/5xx）
    Restricted,
    /// 无法连接或请求超时
    Failed,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct EndpointProbe {
    /// 稳定标识，前端按它查本地化显示名
    pub id: String,
    pub host: String,
    pub status: EndpointStatus,
    pub http_status: Option<u16>,
    pub latency_ms: Option<u32>,
    pub error: Option<String>,
    pub http_version: Option<String>,
    pub failure_cause: Option<RootCauseKind>,
}

struct Target {
    id: &'static str,
    host: &'static str,
    url: &'static str,
    use_get: bool,
}

const TARGETS: &[Target] = &[
    Target {
        id: "microsoftAuth",
        host: "login.microsoftonline.com",
        url: "https://login.microsoftonline.com/consumers/v2.0/.well-known/openid-configuration",
        use_get: false,
    },
    Target {
        id: "mojang",
        host: "piston-meta.mojang.com",
        url: "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json",
        use_get: false,
    },
    Target {
        id: "modrinth",
        host: "api.modrinth.com",
        url: "https://api.modrinth.com/v2/tag/loader",
        use_get: true,
    },
    Target {
        id: "curseforge",
        host: "api.curseforge.com",
        url: "https://api.curseforge.com/v1/games",
        use_get: true,
    },
    Target {
        id: "modrinthCdn",
        host: "cdn.modrinth.com",
        url: "https://cdn.modrinth.com/",
        use_get: true,
    },
    Target {
        id: "neoforgeMain",
        host: "maven.neoforged.net",
        url: "https://maven.neoforged.net/releases/net/neoforged/neoforge/maven-metadata.xml",
        use_get: false,
    },
    Target {
        id: "neoforgeCdn",
        host: "neoforged.forgecdn.net",
        url: "https://neoforged.forgecdn.net/releases/net/neoforged/neoforge/maven-metadata.xml",
        use_get: false,
    },
    Target {
        id: "lumiUpdater",
        host: "lumilauncher.org",
        url: "https://lumilauncher.org/download/latest.json",
        use_get: true,
    },
];

/// 并行探测核心官方服务端点的连通性与延迟。
pub async fn probe_endpoints(client: &Client) -> Vec<EndpointProbe> {
    let futures = TARGETS
        .iter()
        .map(|target| probe_one(client, target.id, target.host, target.url, target.use_get));
    join_all(futures).await
}

async fn probe_one(
    client: &Client,
    id: &str,
    host: &str,
    url: &str,
    use_get: bool,
) -> EndpointProbe {
    let started = Instant::now();
    let req = if use_get {
        client.get(url)
    } else {
        client.head(url)
    };
    let response = match req.timeout(PROBE_TIMEOUT).send().await {
        Ok(resp) if !use_get && matches!(resp.status().as_u16(), 404 | 405) => {
            // 部分边缘节点不支持 HEAD 或返回 404，自动回退一次轻 GET 复核
            client.get(url).timeout(PROBE_TIMEOUT).send().await
        }
        other => other,
    };
    let elapsed = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);

    match response {
        Ok(resp) => {
            let code = resp.status().as_u16();
            let http_version = Some(match resp.version() {
                Version::HTTP_2 => "H2".to_owned(),
                Version::HTTP_3 => "H3".to_owned(),
                Version::HTTP_11 => "HTTP/1.1".to_owned(),
                _ => format!("{:?}", resp.version()),
            });
            // CurseForge 无 Key 访问返回 403、cdn.modrinth.com 根路径无首页返回 404，但均代表 TLS/H2 连通正常
            let ok = resp.status().is_success()
                || resp.status().is_redirection()
                || (id == "curseforge" && code == 403)
                || (id == "modrinthCdn" && code == 404);
            EndpointProbe {
                id: id.to_owned(),
                host: host.to_owned(),
                status: if ok {
                    EndpointStatus::Ok
                } else {
                    EndpointStatus::Restricted
                },
                http_status: Some(code),
                latency_ms: Some(elapsed),
                error: None,
                http_version,
                failure_cause: (!ok && code == 429).then_some(RootCauseKind::RateLimited429),
            }
        }
        Err(err) => {
            let diag = classify_reqwest_error(&err, Some(host), None, ProxyMode::Direct);
            let reason = if err.is_timeout() {
                "timeout".to_owned()
            } else if err.is_connect() {
                "connect".to_owned()
            } else {
                lumi_foundation::redact::redact(&err.to_string()).into_owned()
            };
            EndpointProbe {
                id: id.to_owned(),
                host: host.to_owned(),
                status: EndpointStatus::Failed,
                http_status: None,
                latency_ms: None,
                error: Some(reason),
                http_version: None,
                failure_cause: Some(diag.cause),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;
    use crate::http::client_builder;

    #[tokio::test]
    async fn probes_local_endpoint_and_handles_head_405_fallback() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut req_buf = Vec::with_capacity(512);
                let mut chunk = [0u8; 512];
                while req_buf.len() < 4096 {
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            req_buf.extend_from_slice(&chunk[..n]);
                            if req_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                                break;
                            }
                        }
                    }
                }
                let req = String::from_utf8_lossy(&req_buf);
                let reply = if req.starts_with("HEAD ") {
                    "HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                };
                let _ = socket.write_all(reply.as_bytes()).await;
                let _ = socket.flush().await;
                let _ = socket.shutdown().await;
            }
        });

        let client = client_builder().no_proxy().build().unwrap();
        let result = probe_one(
            &client,
            "mojang",
            "127.0.0.1",
            &format!("http://{addr}/test"),
            false,
        )
        .await;
        server.abort();
        assert_eq!(result.status, EndpointStatus::Ok, "{result:?}");
        assert_eq!(result.http_status, Some(200));
        assert_eq!(result.http_version.as_deref(), Some("HTTP/1.1"));
        assert!(result.latency_ms.is_some());
    }

    #[tokio::test]
    async fn handles_head_404_fallback_and_modrinth_cdn_404_as_ok() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut req_buf = Vec::with_capacity(512);
                let mut chunk = [0u8; 512];
                while req_buf.len() < 4096 {
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            req_buf.extend_from_slice(&chunk[..n]);
                            if req_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                                break;
                            }
                        }
                    }
                }
                let req = String::from_utf8_lossy(&req_buf);
                let reply = if req.starts_with("HEAD ") || req.contains("/cdn-root") {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                };
                let _ = socket.write_all(reply.as_bytes()).await;
                let _ = socket.flush().await;
                let _ = socket.shutdown().await;
            }
        });

        let client = client_builder().no_proxy().build().unwrap();
        let head_404 = probe_one(
            &client,
            "modrinth",
            "127.0.0.1",
            &format!("http://{addr}/api"),
            false,
        )
        .await;
        assert_eq!(head_404.status, EndpointStatus::Ok, "{head_404:?}");
        assert_eq!(head_404.http_status, Some(200));

        let cdn_404 = probe_one(
            &client,
            "modrinthCdn",
            "127.0.0.1",
            &format!("http://{addr}/cdn-root"),
            true,
        )
        .await;
        server.abort();
        assert_eq!(cdn_404.status, EndpointStatus::Ok, "{cdn_404:?}");
        assert_eq!(cdn_404.http_status, Some(404));
    }
}
