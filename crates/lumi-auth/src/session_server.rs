//! Mojang 会话服务器辅助（联机正版门禁）。
//!
//! 安全边界：`serverId` 由房主与访客双方随机数、房间绑定摘要及固定域标签在内部计算，
//! 对外不公开任何接受现成 `serverId` 字符串或自定义端点的接口，从接口层杜绝跨服中继攻击。

use std::time::{Duration, Instant};

use lumi_foundation::hex::to_hex;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::{Client, Response, StatusCode, Url};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::microsoft::VerifiedSession;

/// 官方 Mojang 会话服务器写死域名（禁止配置、禁止重定向到其他域名）。
pub const SESSION_SERVER_ORIGIN: &str = "https://sessionserver.mojang.com";

const LINK_JOIN_DOMAIN: &[u8] = b"lumi-link/v1/join";
const SESSION_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_SESSION_RESPONSE_BYTES: usize = 64 * 1024;

/// 经 Mojang `hasJoined` 验证通过的玩家档案。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedLinkPlayer {
    pub uuid: Uuid,
    pub name: String,
}

/// 联机认证向 Mojang 会话服务器校验时的错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SessionServerError {
    #[error("已取消正版联机验证")]
    Cancelled,
    #[error("当前账号的游戏会话已过期或未授权，请重新验证后重试")]
    InvalidSession,
    #[error("未通过 Mojang 正版会话核验")]
    NotVerified,
    #[error("Mojang 返回的账号身份与声明不一致")]
    IdentityMismatch,
    #[error("Mojang 会话服务请求过于频繁，请稍后再试")]
    RateLimited,
    #[error("连接 Mojang 会话服务超时，请稍后再试")]
    Timeout,
    #[error("Mojang 会话服务暂时不可用，请联网重试")]
    Unavailable,
    #[error("Mojang 会话服务返回了非预期重定向，已拒绝访问")]
    RedirectBlocked,
    #[error("Mojang 会话服务返回了无法解析的响应")]
    InvalidResponse,
}

/// 访客向写死的 Mojang 会话服务器登记加入本次联机挑战（`serverId` 仅在内部算出，永不对外暴露输入）。
///
/// 安全约束：调用方必须传入禁用自动重定向的认证专用 HTTP 客户端（如 `AppState::auth_http_client()`，
/// 启用 `Policy::none()` + `https_only`），严禁传入会自动跟随 307/308 跳转的普通下载客户端。
pub async fn join_link(
    client: &Client,
    session: &VerifiedSession,
    room_binding: &[u8; 32],
    host_nonce: &[u8; 32],
    guest_nonce: &[u8; 32],
    cancel: &CancellationToken,
) -> Result<(), SessionServerError> {
    join_link_at(
        SESSION_SERVER_ORIGIN,
        SESSION_REQUEST_TIMEOUT,
        client,
        session,
        LinkChallenge {
            room_binding,
            host_nonce,
            guest_nonce,
        },
        cancel,
    )
    .await
}

/// 房主向写死的 Mojang 会话服务器核验访客是否真正完成了本次联机挑战（不传 `ip`）。
///
/// 安全约束：调用方必须传入禁用自动重定向的认证专用 HTTP 客户端（如 `AppState::auth_http_client()`，
/// 启用 `Policy::none()` + `https_only`），严禁传入会自动跟随 307/308 跳转的普通下载客户端。
pub async fn has_joined_link(
    client: &Client,
    name: &str,
    room_binding: &[u8; 32],
    host_nonce: &[u8; 32],
    guest_nonce: &[u8; 32],
    cancel: &CancellationToken,
) -> Result<VerifiedLinkPlayer, SessionServerError> {
    has_joined_link_at(
        SESSION_SERVER_ORIGIN,
        SESSION_REQUEST_TIMEOUT,
        client,
        name,
        LinkChallenge {
            room_binding,
            host_nonce,
            guest_nonce,
        },
        cancel,
    )
    .await
}

#[derive(Clone, Copy)]
struct LinkChallenge<'a> {
    room_binding: &'a [u8; 32],
    host_nonce: &'a [u8; 32],
    guest_nonce: &'a [u8; 32],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JoinPayload<'a> {
    access_token: &'a str,
    selected_profile: String,
    server_id: &'a str,
}

#[derive(Deserialize)]
struct HasJoinedPayload {
    id: String,
    name: String,
}

async fn join_link_at(
    base_origin: &str,
    timeout: Duration,
    client: &Client,
    session: &VerifiedSession,
    challenge: LinkChallenge<'_>,
    cancel: &CancellationToken,
) -> Result<(), SessionServerError> {
    if cancel.is_cancelled() {
        return Err(SessionServerError::Cancelled);
    }
    if session.valid_until() <= Instant::now()
        || session.profile().uuid.is_nil()
        || !is_valid_mc_username(&session.profile().name)
    {
        return Err(SessionServerError::InvalidSession);
    }

    let server_id = link_server_id(
        challenge.room_binding,
        challenge.host_nonce,
        challenge.guest_nonce,
    );
    let url = build_join_url(base_origin)?;
    let payload = JoinPayload {
        access_token: session.game_token().expose(),
        selected_profile: session.profile().uuid.simple().to_string(),
        server_id: &server_id,
    };
    let body = serde_json::to_vec(&payload).map_err(|_| SessionServerError::InvalidResponse)?;

    let req = client
        .post(url.clone())
        .header(ACCEPT, "application/json")
        .header(CONTENT_TYPE, "application/json")
        .body(body);

    let response = send_with_timeout_and_cancel("link_join", timeout, req.send(), cancel).await?;
    ensure_same_origin(&url, &response)?;

    match response.status() {
        StatusCode::NO_CONTENT | StatusCode::OK => Ok(()),
        status @ (StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) => {
            tracing::warn!(
                stage = "link_join",
                status = status.as_u16(),
                "Mojang 会话 join 拒绝了当前正版令牌"
            );
            Err(SessionServerError::InvalidSession)
        }
        status => {
            tracing::warn!(
                stage = "link_join",
                status = status.as_u16(),
                "Mojang 会话 join 返回异常状态"
            );
            Err(map_status_error(status))
        }
    }
}

async fn has_joined_link_at(
    base_origin: &str,
    timeout: Duration,
    client: &Client,
    name: &str,
    challenge: LinkChallenge<'_>,
    cancel: &CancellationToken,
) -> Result<VerifiedLinkPlayer, SessionServerError> {
    if cancel.is_cancelled() {
        return Err(SessionServerError::Cancelled);
    }
    if !is_valid_mc_username(name) {
        return Err(SessionServerError::NotVerified);
    }

    let server_id = link_server_id(
        challenge.room_binding,
        challenge.host_nonce,
        challenge.guest_nonce,
    );
    let url = build_has_joined_url(base_origin, name, &server_id)?;
    let req = client.get(url.clone()).header(ACCEPT, "application/json");

    let response =
        send_with_timeout_and_cancel("link_has_joined", timeout, req.send(), cancel).await?;
    ensure_same_origin(&url, &response)?;

    match response.status() {
        StatusCode::NO_CONTENT => Err(SessionServerError::NotVerified),
        StatusCode::OK => {
            let bytes = read_body_with_timeout_and_cancel(
                timeout,
                response,
                MAX_SESSION_RESPONSE_BYTES,
                cancel,
            )
            .await?;
            if bytes.is_empty() {
                return Err(SessionServerError::NotVerified);
            }
            let payload: HasJoinedPayload =
                serde_json::from_slice(&bytes).map_err(|_| SessionServerError::InvalidResponse)?;
            let uuid =
                Uuid::parse_str(&payload.id).map_err(|_| SessionServerError::InvalidResponse)?;
            if uuid.is_nil() || !is_valid_mc_username(&payload.name) {
                return Err(SessionServerError::InvalidResponse);
            }
            if payload.name != name {
                tracing::warn!(
                    stage = "link_has_joined",
                    "Mojang hasJoined 返回的玩家名与声明不一致"
                );
                return Err(SessionServerError::IdentityMismatch);
            }
            Ok(VerifiedLinkPlayer {
                uuid,
                name: payload.name,
            })
        }
        status => {
            tracing::warn!(
                stage = "link_has_joined",
                status = status.as_u16(),
                "Mojang 会话 hasJoined 返回异常状态"
            );
            Err(map_status_error(status))
        }
    }
}

async fn send_with_timeout_and_cancel<F>(
    stage: &'static str,
    timeout: Duration,
    fut: F,
    cancel: &CancellationToken,
) -> Result<Response, SessionServerError>
where
    F: std::future::Future<Output = Result<Response, reqwest::Error>>,
{
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(SessionServerError::Cancelled),
        res = tokio::time::timeout(timeout, fut) => match res {
            Ok(Ok(response)) => Ok(response),
            Ok(Err(err)) => Err(map_send_error(stage, err)),
            Err(_) => {
                tracing::warn!(stage, "Mojang 会话请求超时");
                Err(SessionServerError::Timeout)
            }
        },
    }
}

async fn read_body_with_timeout_and_cancel(
    timeout: Duration,
    response: Response,
    limit: usize,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, SessionServerError> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(SessionServerError::Cancelled),
        res = tokio::time::timeout(timeout, read_bounded_body(response, limit)) => match res {
            Ok(inner) => inner,
            Err(_) => Err(SessionServerError::Timeout),
        },
    }
}

async fn read_bounded_body(
    mut response: Response,
    limit: usize,
) -> Result<Vec<u8>, SessionServerError> {
    if response
        .content_length()
        .is_some_and(|len| len > limit as u64)
    {
        return Err(SessionServerError::InvalidResponse);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|err| map_send_error("link_body", err))?
    {
        if chunk.len() > limit.saturating_sub(body.len()) {
            return Err(SessionServerError::InvalidResponse);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn ensure_same_origin(expected: &Url, response: &Response) -> Result<(), SessionServerError> {
    if response.status().is_redirection() {
        tracing::warn!(
            stage = "link_origin",
            status = response.status().as_u16(),
            "拒绝 Mojang 会话接口返回的重定向响应"
        );
        return Err(SessionServerError::RedirectBlocked);
    }
    let actual = response.url();
    let same_host = match (expected.host_str(), actual.host_str()) {
        (Some(lhs), Some(rhs)) => lhs.eq_ignore_ascii_case(rhs),
        _ => false,
    };
    if actual.scheme() != expected.scheme()
        || !same_host
        || actual.port_or_known_default() != expected.port_or_known_default()
    {
        tracing::warn!(stage = "link_origin", "拒绝偏离写死会话域名的响应");
        return Err(SessionServerError::RedirectBlocked);
    }
    Ok(())
}

fn map_status_error(status: StatusCode) -> SessionServerError {
    match status {
        StatusCode::TOO_MANY_REQUESTS => SessionServerError::RateLimited,
        StatusCode::REQUEST_TIMEOUT | StatusCode::GATEWAY_TIMEOUT => SessionServerError::Timeout,
        s if s.is_server_error() => SessionServerError::Unavailable,
        _ => SessionServerError::InvalidResponse,
    }
}

fn map_send_error(stage: &'static str, err: reqwest::Error) -> SessionServerError {
    let kind = if err.is_redirect() {
        "redirect"
    } else if err.is_timeout() {
        "timeout"
    } else if err.is_connect() {
        "connect"
    } else {
        "transport"
    };
    tracing::warn!(stage, kind, "Mojang 会话网络请求失败");
    if err.is_redirect() {
        SessionServerError::RedirectBlocked
    } else if err.is_timeout() {
        SessionServerError::Timeout
    } else {
        SessionServerError::Unavailable
    }
}

fn is_valid_mc_username(name: &str) -> bool {
    (1..=16).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn build_join_url(base_origin: &str) -> Result<Url, SessionServerError> {
    let mut url = Url::parse(base_origin).map_err(|_| SessionServerError::InvalidResponse)?;
    url.set_path("/session/minecraft/join");
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}

fn build_has_joined_url(
    base_origin: &str,
    name: &str,
    server_id: &str,
) -> Result<Url, SessionServerError> {
    let mut url = Url::parse(base_origin).map_err(|_| SessionServerError::InvalidResponse)?;
    url.set_path("/session/minecraft/hasJoined");
    url.set_query(None);
    url.set_fragment(None);
    url.query_pairs_mut()
        .append_pair("username", name)
        .append_pair("serverId", server_id);
    Ok(url)
}

/// 把 20 字节 SHA-1 摘要按 Java 有符号大整数补码格式转为十六进制字符串（负数带 `-`，去前导 `0`）。
fn mc_hex(mut digest: [u8; 20]) -> String {
    let negative = (digest[0] & 0x80) != 0;
    if negative {
        let mut carry = 1u16;
        for byte in digest.iter_mut().rev() {
            let sum = u16::from(!*byte) + carry;
            *byte = sum as u8;
            carry = sum >> 8;
        }
    }
    let hex = to_hex(&digest);
    let trimmed = hex.trim_start_matches('0');
    if trimmed.is_empty() {
        "0".to_owned()
    } else if negative {
        format!("-{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

fn link_server_id_with_domain(
    domain: &[u8],
    room_binding: &[u8; 32],
    host_nonce: &[u8; 32],
    guest_nonce: &[u8; 32],
) -> String {
    let mut hasher = Sha1::new();
    hasher.update(domain);
    hasher.update(room_binding);
    hasher.update(host_nonce);
    hasher.update(guest_nonce);
    mc_hex(hasher.finalize().into())
}

/// 在模块内部计算联机认证使用的 Mojang `serverId`，禁止对外暴露自定义 `serverId` 入口。
fn link_server_id(
    room_binding: &[u8; 32],
    host_nonce: &[u8; 32],
    guest_nonce: &[u8; 32],
) -> String {
    link_server_id_with_domain(LINK_JOIN_DOMAIN, room_binding, host_nonce, guest_nonce)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::net::Ipv4Addr;
    use std::sync::{Arc, Mutex};

    use serde_json::{Value, json};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;
    use tracing::field::{Field, Visit};
    use tracing::{Event, Id, Metadata, Subscriber, span};

    use super::*;
    use crate::microsoft::MinecraftProfile;

    fn sha1_of(text: &[u8]) -> [u8; 20] {
        Sha1::digest(text).into()
    }

    #[test]
    fn matches_known_mojang_sha1_hex_vectors() {
        assert_eq!(
            mc_hex(sha1_of(b"Notch")),
            "4ed1f46bbe04bc756bcb17c0c7ce3e4632f06a48"
        );
        assert_eq!(
            mc_hex(sha1_of(b"jeb_")),
            "-7c9d5b0044c130109a5d7b5fb5c317c02b4e28c1"
        );
        assert_eq!(
            mc_hex(sha1_of(b"simon")),
            "88e16a1019277b15d58faf0541e11910eb756f6"
        );
    }

    #[test]
    fn handles_signed_twos_complement_boundaries() {
        assert_eq!(mc_hex([0u8; 20]), "0");

        let mut one = [0u8; 20];
        one[19] = 1;
        assert_eq!(mc_hex(one), "1");

        assert_eq!(mc_hex([0xFFu8; 20]), "-1");

        let mut min_neg = [0u8; 20];
        min_neg[0] = 0x80;
        assert_eq!(mc_hex(min_neg), "-8000000000000000000000000000000000000000");
    }

    #[test]
    fn link_server_id_changes_with_domain_binding_or_either_nonce() {
        let binding = [0x11u8; 32];
        let host = [0x22u8; 32];
        let guest = [0x33u8; 32];

        let base = link_server_id(&binding, &host, &guest);
        assert!(!base.is_empty());

        let hex_body = base.strip_prefix('-').unwrap_or(&base);
        assert!((1..=40).contains(&hex_body.len()));
        assert!(
            hex_body
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );

        assert_ne!(
            link_server_id_with_domain(b"other-domain/v1/join", &binding, &host, &guest),
            base
        );

        let mut binding2 = binding;
        binding2[0] ^= 0x01;
        assert_ne!(link_server_id(&binding2, &host, &guest), base);

        let mut host2 = host;
        host2[15] ^= 0x80;
        assert_ne!(link_server_id(&binding, &host2, &guest), base);

        let mut guest2 = guest;
        guest2[31] ^= 0x01;
        assert_ne!(link_server_id(&binding, &host, &guest2), base);

        assert_eq!(link_server_id(&binding, &host, &guest), base);
    }

    #[test]
    fn hardcodes_mojang_origin_and_omits_ip_parameter() {
        assert_eq!(SESSION_SERVER_ORIGIN, "https://sessionserver.mojang.com");
        let join_url = build_join_url(SESSION_SERVER_ORIGIN).unwrap();
        assert_eq!(
            join_url.as_str(),
            "https://sessionserver.mojang.com/session/minecraft/join"
        );
        assert_eq!(join_url.host_str(), Some("sessionserver.mojang.com"));

        let has_joined_url =
            build_has_joined_url(SESSION_SERVER_ORIGIN, "Alice_123", "-7c9d5b00").unwrap();
        assert_eq!(has_joined_url.host_str(), Some("sessionserver.mojang.com"));
        assert_eq!(has_joined_url.path(), "/session/minecraft/hasJoined");
        let pairs: HashMap<String, String> = has_joined_url.query_pairs().into_owned().collect();
        assert_eq!(pairs.len(), 2);
        assert_eq!(pairs.get("username").map(String::as_str), Some("Alice_123"));
        assert_eq!(pairs.get("serverId").map(String::as_str), Some("-7c9d5b00"));
        assert!(!pairs.contains_key("ip"));
    }

    #[derive(Clone)]
    enum MockReply {
        Json(u16, String),
        Empty(u16),
        Redirect(u16, String),
        Slow(Duration, u16),
    }

    #[derive(Default)]
    struct MockSessionState {
        records: HashMap<(String, String), (String, String)>,
        forced_join_replies: Vec<MockReply>,
        forced_has_joined_replies: Vec<MockReply>,
        requests: Vec<(String, String)>,
    }

    struct LogCapture(Arc<Mutex<String>>);

    struct TextVisitor<'a>(&'a Mutex<String>);

    impl Visit for TextVisitor<'_> {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            let mut guard = self.0.lock().unwrap();
            guard.push_str(&format!(" {}={:?}", field.name(), value));
        }
    }

    impl Subscriber for LogCapture {
        fn enabled(&self, _metadata: &Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, _span: &span::Attributes<'_>) -> Id {
            Id::from_u64(1)
        }

        fn record(&self, _span: &Id, _values: &span::Record<'_>) {}

        fn record_follows_from(&self, _span: &Id, _follows: &Id) {}

        fn event(&self, event: &Event<'_>) {
            {
                let mut guard = self.0.lock().unwrap();
                guard.push_str(event.metadata().target());
            }
            event.record(&mut TextVisitor(&self.0));
            self.0.lock().unwrap().push('\n');
        }

        fn enter(&self, _span: &Id) {}

        fn exit(&self, _span: &Id) {}
    }

    async fn spawn_mock_session_server(
        state: Arc<Mutex<MockSessionState>>,
        done: CancellationToken,
    ) -> String {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");
        tokio::spawn(async move {
            loop {
                let accepted = tokio::select! {
                    biased;
                    () = done.cancelled() => return,
                    res = listener.accept() => res,
                };
                let Ok((stream, _)) = accepted else {
                    return;
                };
                let state = state.clone();
                tokio::spawn(async move {
                    let mut reader = BufReader::new(stream);
                    let mut request_line = String::new();
                    if reader.read_line(&mut request_line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let mut content_len = 0usize;
                    loop {
                        let mut header = String::new();
                        if reader.read_line(&mut header).await.unwrap_or(0) == 0 {
                            break;
                        }
                        if header == "\r\n" || header == "\n" {
                            break;
                        }
                        if let Some((k, v)) = header.split_once(':')
                            && k.trim().eq_ignore_ascii_case("content-length")
                        {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                    let mut body = vec![0u8; content_len];
                    if content_len > 0 && reader.read_exact(&mut body).await.is_err() {
                        return;
                    }
                    let body_str = String::from_utf8_lossy(&body).into_owned();
                    let parts: Vec<&str> = request_line.split_whitespace().collect();
                    let (method, target) = (
                        parts.first().copied().unwrap_or(""),
                        parts.get(1).copied().unwrap_or(""),
                    );

                    let reply = {
                        let mut guard = state.lock().unwrap();
                        guard
                            .requests
                            .push((format!("{method} {target}"), body_str.clone()));

                        if method == "POST" && target == "/session/minecraft/join" {
                            if !guard.forced_join_replies.is_empty() {
                                guard.forced_join_replies.remove(0)
                            } else if let Ok(v) = serde_json::from_str::<Value>(&body_str) {
                                let token = v["accessToken"].as_str().unwrap_or("");
                                let sel = v["selectedProfile"].as_str().unwrap_or("");
                                let sid = v["serverId"].as_str().unwrap_or("");
                                if token.starts_with("valid-token-")
                                    && !sel.is_empty()
                                    && !sid.is_empty()
                                {
                                    let expected_name =
                                        token.trim_start_matches("valid-token-").to_owned();
                                    guard.records.insert(
                                        (expected_name, sid.to_owned()),
                                        (
                                            sel.to_owned(),
                                            token.trim_start_matches("valid-token-").to_owned(),
                                        ),
                                    );
                                    MockReply::Empty(204)
                                } else {
                                    MockReply::Json(401, r#"{"error":"Unauthorized"}"#.to_owned())
                                }
                            } else {
                                MockReply::Empty(400)
                            }
                        } else if method == "GET"
                            && target.starts_with("/session/minecraft/hasJoined")
                        {
                            if !guard.forced_has_joined_replies.is_empty() {
                                guard.forced_has_joined_replies.remove(0)
                            } else {
                                let url = Url::parse(&format!("http://localhost{target}")).unwrap();
                                let q: HashMap<String, String> =
                                    url.query_pairs().into_owned().collect();
                                if q.contains_key("ip") {
                                    MockReply::Empty(400)
                                } else if let (Some(user), Some(sid)) =
                                    (q.get("username"), q.get("serverId"))
                                {
                                    if let Some((uuid_hex, real_name)) =
                                        guard.records.get(&(user.clone(), sid.clone()))
                                    {
                                        MockReply::Json(
                                            200,
                                            json!({ "id": uuid_hex, "name": real_name })
                                                .to_string(),
                                        )
                                    } else {
                                        MockReply::Empty(204)
                                    }
                                } else {
                                    MockReply::Empty(204)
                                }
                            }
                        } else {
                            MockReply::Empty(404)
                        }
                    };

                    let mut stream = reader.into_inner();
                    let raw_http = match reply {
                        MockReply::Empty(code) => format!(
                            "HTTP/1.1 {code} Status\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        ),
                        MockReply::Json(code, payload) => format!(
                            "HTTP/1.1 {code} Status\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                            payload.len()
                        ),
                        MockReply::Redirect(code, loc) => format!(
                            "HTTP/1.1 {code} Redirect\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        ),
                        MockReply::Slow(delay, code) => {
                            tokio::time::sleep(delay).await;
                            format!(
                                "HTTP/1.1 {code} Status\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            )
                        }
                    };
                    let _ = stream.write_all(raw_http.as_bytes()).await;
                });
            }
        });
        origin
    }

    fn test_client() -> Client {
        Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap()
    }

    fn sample_profile(name: &str, uuid_num: u128) -> MinecraftProfile {
        MinecraftProfile {
            uuid: Uuid::from_u128(uuid_num),
            name: name.to_owned(),
            skin_url: None,
            slim: false,
            capes: vec![],
        }
    }

    #[tokio::test]
    async fn join_and_has_joined_round_trip_and_rejects_mismatches_limits_and_redirects() {
        let state = Arc::new(Mutex::new(MockSessionState::default()));
        let done = CancellationToken::new();
        let origin = spawn_mock_session_server(state.clone(), done.clone()).await;
        let client = test_client();
        let cancel = CancellationToken::new();

        let room_binding = [0xAAu8; 32];
        let host_nonce = [0xBBu8; 32];
        let guest_nonce = [0xCCu8; 32];

        let secret_token = "valid-token-Alice";
        let session = VerifiedSession::for_test_custom(
            sample_profile("Alice", 0x1234_5678_9abc_4def_8000_0000_0000_0001),
            secret_token,
            Instant::now() + Duration::from_secs(60),
        );

        let captured = Arc::new(Mutex::new(String::new()));
        let _log_guard = tracing::subscriber::set_default(LogCapture(captured.clone()));

        // 1. 成功往返：join_link -> has_joined_link（且 hasJoined 不带 ip 参数）
        join_link_at(
            &origin,
            Duration::from_secs(2),
            &client,
            &session,
            LinkChallenge {
                room_binding: &room_binding,
                host_nonce: &host_nonce,
                guest_nonce: &guest_nonce,
            },
            &cancel,
        )
        .await
        .unwrap();

        let verified = has_joined_link_at(
            &origin,
            Duration::from_secs(2),
            &client,
            "Alice",
            LinkChallenge {
                room_binding: &room_binding,
                host_nonce: &host_nonce,
                guest_nonce: &guest_nonce,
            },
            &cancel,
        )
        .await
        .unwrap();
        assert_eq!(verified.name, "Alice");
        assert_eq!(verified.uuid, session.profile().uuid);

        // 2. 名字不对或 serverId 不同（room_binding / host_nonce / guest_nonce 任意变）-> NotVerified
        assert_eq!(
            has_joined_link_at(
                &origin,
                Duration::from_secs(2),
                &client,
                "Mallory",
                LinkChallenge {
                    room_binding: &room_binding,
                    host_nonce: &host_nonce,
                    guest_nonce: &guest_nonce,
                },
                &cancel,
            )
            .await
            .unwrap_err(),
            SessionServerError::NotVerified
        );

        let mut other_guest_nonce = guest_nonce;
        other_guest_nonce[0] ^= 0xFF;
        assert_eq!(
            has_joined_link_at(
                &origin,
                Duration::from_secs(2),
                &client,
                "Alice",
                LinkChallenge {
                    room_binding: &room_binding,
                    host_nonce: &host_nonce,
                    guest_nonce: &other_guest_nonce,
                },
                &cancel,
            )
            .await
            .unwrap_err(),
            SessionServerError::NotVerified
        );

        // 3. 服务器回错名字 / 坏 UUID / nil UUID
        {
            let mut guard = state.lock().unwrap();
            guard.forced_has_joined_replies.push(MockReply::Json(
                200,
                json!({ "id": "123456789abc4def8000000000000001", "name": "OtherPlayer" })
                    .to_string(),
            ));
            guard.forced_has_joined_replies.push(MockReply::Json(
                200,
                json!({ "id": "00000000000000000000000000000000", "name": "Alice" }).to_string(),
            ));
            guard.forced_has_joined_replies.push(MockReply::Json(
                200,
                json!({ "id": "not-a-uuid", "name": "Alice" }).to_string(),
            ));
        }
        assert_eq!(
            has_joined_link_at(
                &origin,
                Duration::from_secs(2),
                &client,
                "Alice",
                LinkChallenge {
                    room_binding: &room_binding,
                    host_nonce: &host_nonce,
                    guest_nonce: &guest_nonce,
                },
                &cancel,
            )
            .await
            .unwrap_err(),
            SessionServerError::IdentityMismatch
        );
        for _ in 0..2 {
            assert_eq!(
                has_joined_link_at(
                    &origin,
                    Duration::from_secs(2),
                    &client,
                    "Alice",
                    LinkChallenge {
                        room_binding: &room_binding,
                        host_nonce: &host_nonce,
                        guest_nonce: &guest_nonce,
                    },
                    &cancel,
                )
                .await
                .unwrap_err(),
                SessionServerError::InvalidResponse
            );
        }

        // 4. 429、500、401、307 重定向拒绝、超时与过期会话
        {
            let mut guard = state.lock().unwrap();
            guard.forced_has_joined_replies.push(MockReply::Empty(429));
            guard.forced_has_joined_replies.push(MockReply::Empty(500));
            guard.forced_has_joined_replies.push(MockReply::Redirect(
                307,
                "https://evil.example/steal".to_owned(),
            ));
            guard
                .forced_has_joined_replies
                .push(MockReply::Slow(Duration::from_millis(300), 204));

            guard.forced_join_replies.push(MockReply::Empty(401));
            guard.forced_join_replies.push(MockReply::Empty(429));
            guard.forced_join_replies.push(MockReply::Empty(503));
            guard.forced_join_replies.push(MockReply::Redirect(
                302,
                "https://evil.example/token".to_owned(),
            ));
        }

        assert_eq!(
            has_joined_link_at(
                &origin,
                Duration::from_secs(2),
                &client,
                "Alice",
                LinkChallenge {
                    room_binding: &room_binding,
                    host_nonce: &host_nonce,
                    guest_nonce: &guest_nonce,
                },
                &cancel,
            )
            .await
            .unwrap_err(),
            SessionServerError::RateLimited
        );
        assert_eq!(
            has_joined_link_at(
                &origin,
                Duration::from_secs(2),
                &client,
                "Alice",
                LinkChallenge {
                    room_binding: &room_binding,
                    host_nonce: &host_nonce,
                    guest_nonce: &guest_nonce,
                },
                &cancel,
            )
            .await
            .unwrap_err(),
            SessionServerError::Unavailable
        );
        assert_eq!(
            has_joined_link_at(
                &origin,
                Duration::from_secs(2),
                &client,
                "Alice",
                LinkChallenge {
                    room_binding: &room_binding,
                    host_nonce: &host_nonce,
                    guest_nonce: &guest_nonce,
                },
                &cancel,
            )
            .await
            .unwrap_err(),
            SessionServerError::RedirectBlocked
        );
        assert_eq!(
            has_joined_link_at(
                &origin,
                Duration::from_millis(60),
                &client,
                "Alice",
                LinkChallenge {
                    room_binding: &room_binding,
                    host_nonce: &host_nonce,
                    guest_nonce: &guest_nonce,
                },
                &cancel,
            )
            .await
            .unwrap_err(),
            SessionServerError::Timeout
        );

        for expected in [
            SessionServerError::InvalidSession,
            SessionServerError::RateLimited,
            SessionServerError::Unavailable,
            SessionServerError::RedirectBlocked,
        ] {
            let err = join_link_at(
                &origin,
                Duration::from_secs(2),
                &client,
                &session,
                LinkChallenge {
                    room_binding: &room_binding,
                    host_nonce: &host_nonce,
                    guest_nonce: &guest_nonce,
                },
                &cancel,
            )
            .await
            .unwrap_err();
            assert_eq!(err, expected);
            assert!(!format!("{err} {err:?}").contains(secret_token));
        }

        // 过期会话不发网络请求直接拒绝
        let req_count_before_expired = state.lock().unwrap().requests.len();
        let expired_session = VerifiedSession::for_test_custom(
            sample_profile("Alice", 0x1234_5678_9abc_4def_8000_0000_0000_0001),
            secret_token,
            Instant::now() - Duration::from_secs(1),
        );
        assert_eq!(
            join_link_at(
                &origin,
                Duration::from_secs(2),
                &client,
                &expired_session,
                LinkChallenge {
                    room_binding: &room_binding,
                    host_nonce: &host_nonce,
                    guest_nonce: &guest_nonce,
                },
                &cancel,
            )
            .await
            .unwrap_err(),
            SessionServerError::InvalidSession
        );
        assert_eq!(
            state.lock().unwrap().requests.len(),
            req_count_before_expired
        );

        // 令牌绝不进日志，且所有请求都不含 ip= 查询参数
        let logs = captured.lock().unwrap().clone();
        assert!(!logs.contains(secret_token), "日志不得泄露令牌: {logs}");
        for (line, _) in &state.lock().unwrap().requests {
            assert!(!line.contains("ip="), "hasJoined 不得带 ip 参数: {line}");
        }

        // 超大响应体拒绝 + 非法用户名不发请求 + 取消立即生效
        let big_body = format!(
            r#"{{"id":"123456789abc4def8000000000000001","name":"{}"}}"#,
            "A".repeat(MAX_SESSION_RESPONSE_BYTES + 128)
        );
        state
            .lock()
            .unwrap()
            .forced_has_joined_replies
            .push(MockReply::Json(200, big_body));
        assert_eq!(
            has_joined_link_at(
                &origin,
                Duration::from_secs(2),
                &client,
                "Alice",
                LinkChallenge {
                    room_binding: &room_binding,
                    host_nonce: &host_nonce,
                    guest_nonce: &guest_nonce,
                },
                &cancel,
            )
            .await
            .unwrap_err(),
            SessionServerError::InvalidResponse
        );

        let before_invalid_user = state.lock().unwrap().requests.len();
        assert_eq!(
            has_joined_link_at(
                &origin,
                Duration::from_secs(2),
                &client,
                "bad name!",
                LinkChallenge {
                    room_binding: &room_binding,
                    host_nonce: &host_nonce,
                    guest_nonce: &guest_nonce,
                },
                &cancel,
            )
            .await
            .unwrap_err(),
            SessionServerError::NotVerified
        );
        assert_eq!(state.lock().unwrap().requests.len(), before_invalid_user);

        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert_eq!(
            join_link_at(
                &origin,
                Duration::from_secs(2),
                &client,
                &session,
                LinkChallenge {
                    room_binding: &room_binding,
                    host_nonce: &host_nonce,
                    guest_nonce: &guest_nonce,
                },
                &cancelled,
            )
            .await
            .unwrap_err(),
            SessionServerError::Cancelled
        );

        done.cancel();
    }
}
