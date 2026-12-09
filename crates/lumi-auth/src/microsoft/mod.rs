//! Microsoft 桌面登录及 Java 版游玩权验证。
//!
//! 使用系统浏览器和双栈回环表单回调（OAuth 2.1 + PKCE S256 + form_post）。凭据仅供核心库和 Rust 应用壳使用。

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddrV6};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::{Client, RequestBuilder, Response, StatusCode, Url};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc};
use tokio::time::{self, Instant as TokioInstant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use lumi_foundation::redact::{Secret, constant_time_eq};
use lumi_net::http::USER_AGENT;

const AUTHORIZE: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/authorize";
const SCOPE: &str = "XboxLive.SignIn offline_access";
const MICROSOFT: Endpoints<'static> = Endpoints {
    token: "https://login.microsoftonline.com/consumers/oauth2/v2.0/token",
    xbox_user: "https://user.auth.xboxlive.com/user/authenticate",
    xbox_authorize: "https://xsts.auth.xboxlive.com/xsts/authorize",
    minecraft_login: "https://api.minecraftservices.com/authentication/login_with_xbox",
    entitlements: "https://api.minecraftservices.com/entitlements/mcstore",
    profile: "https://api.minecraftservices.com/minecraft/profile",
    skins: "https://api.minecraftservices.com/minecraft/profile/skins",
    skins_active: "https://api.minecraftservices.com/minecraft/profile/skins/active",
    capes_active: "https://api.minecraftservices.com/minecraft/profile/capes/active",
};

const CALLBACK_WINDOW: Duration = Duration::from_secs(5 * 60);
const CALLBACK_CONNECTION_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_CALLBACK_CONCURRENCY: usize = 8;
const MAX_CALLBACK_HEADERS: usize = 8 * 1024;
const MAX_CALLBACK_BODY: usize = 16 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_RESPONSE: usize = 256 * 1024;
const VERIFICATION_WINDOW: Duration = Duration::from_secs(120);
const TOKEN_MARGIN: Duration = Duration::from_secs(10);
const RETRY_DELAYS_MS: [u64; 2] = [350, 900];

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    #[error("当前版本尚未配置 Lumi 的 Microsoft 登录")]
    Unconfigured,
    #[error("已取消 Microsoft 登录或账号验证")]
    Cancelled,
    #[error("连接或登录等待超时，请重试")]
    Timeout,
    #[error("未完成 Microsoft 授权，请重试")]
    Denied,
    #[error("Microsoft 登录已失效，请重新登录")]
    ReloginRequired,
    #[error("此 Microsoft 账号尚未创建 Xbox 档案")]
    XboxProfileRequired,
    #[error("此 Xbox 账号已被封禁或处于强制限制状态")]
    XboxAccountBanned,
    #[error("所在国家或地区的 Xbox Live 服务暂不可用")]
    XboxRegionBlocked,
    #[error("此账号为未成年人/家庭组受限账号，需要家长在 Microsoft 家庭组中批准")]
    XboxChildAccount,
    #[error("此 Xbox 账号受到限制，请检查 Xbox 账号及家庭设置")]
    AccountRestricted,
    #[error("官方认证服务拒绝了此次访问，请稍后重试")]
    AppAccessDenied,
    #[error("此账号没有 Minecraft Java 版游玩权限")]
    NoJavaLicense,
    #[error("此账号尚未创建 Minecraft Java 版档案")]
    NoJavaProfile,
    #[error("操作过于频繁，请稍后再试")]
    RateLimited,
    #[error("上传的皮肤图片不符合 Mojang 官方规范")]
    SkinUploadRejected,
    #[error("官方认证服务返回的数据无法验证，请重试")]
    InvalidResponse,
    #[error("暂时无法验证账号，请联网重试")]
    Unavailable,
    #[error("打不开本机登录回调，请重试")]
    CallbackUnavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum AuthStage {
    WaitingBrowser,
    ExchangingToken,
    AuthenticatingXbox,
    AuthorizingXsts,
    VerifyingMinecraft,
    SyncingProfile,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginOptions {
    pub lang: String,
}

impl Default for LoginOptions {
    fn default() -> Self {
        Self {
            lang: "zh-CN".to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MinecraftCape {
    pub id: String,
    pub alias: String,
    pub url: String,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MinecraftProfile {
    pub uuid: Uuid,
    pub name: String,
    pub skin_url: Option<String>,
    pub slim: bool,
    pub capes: Vec<MinecraftCape>,
}

/// 同一官方游戏会话的 Java 版游玩权和档案。仅由完整的在线验证生成。
#[derive(Clone)]
pub struct VerifiedSession {
    profile: MinecraftProfile,
    game_token: Secret<String>,
    refresh_token: Secret<String>,
    valid_until: Instant,
}

impl VerifiedSession {
    pub fn profile(&self) -> &MinecraftProfile {
        &self.profile
    }

    pub fn game_token(&self) -> &Secret<String> {
        &self.game_token
    }

    pub fn refresh_token(&self) -> &Secret<String> {
        &self.refresh_token
    }

    pub fn valid_until(&self) -> Instant {
        self.valid_until
    }

    #[cfg(test)]
    pub(crate) fn for_test(profile: MinecraftProfile) -> Self {
        Self::for_test_custom(
            profile,
            "test-game-token",
            Instant::now() + Duration::from_secs(60),
        )
    }

    #[cfg(test)]
    pub(crate) fn for_test_custom(
        profile: MinecraftProfile,
        game_token: &str,
        valid_until: Instant,
    ) -> Self {
        Self {
            profile,
            game_token: Secret::new(game_token.to_owned()),
            refresh_token: Secret::new("test-refresh-token".to_owned()),
            valid_until,
        }
    }
}

fn valid_client_id(input: Option<&str>) -> Option<&str> {
    let input = input?;
    let uuid = Uuid::parse_str(input).ok()?;
    (!uuid.is_nil() && uuid.hyphenated().to_string().eq_ignore_ascii_case(input)).then_some(input)
}

fn client_id() -> Result<&'static str, AuthError> {
    valid_client_id(option_env!("LUMI_MICROSOFT_CLIENT_ID")).ok_or(AuthError::Unconfigured)
}

pub fn configured() -> bool {
    client_id().is_ok()
}

pub fn active_callback_mode() -> &'static str {
    if option_env!("LUMI_MICROSOFT_CALLBACK_PATH") == Some("/lumi-callback") {
        "loopback-ip-127.0.0.1/lumi-callback"
    } else {
        "dualstack-localhost"
    }
}

fn callback_target() -> (&'static str, &'static str) {
    if option_env!("LUMI_MICROSOFT_CALLBACK_PATH") == Some("/lumi-callback") {
        ("127.0.0.1", "/lumi-callback")
    } else {
        ("localhost", "/")
    }
}

/// 此对象持有一次性回调监听器。释放对象时关闭监听器。
pub struct PendingLogin {
    url: Url,
    listener: TcpListener,
    listener_v6: Option<TcpListener>,
    client_id: &'static str,
    redirect_uri: String,
    host: String,
    callback_path: &'static str,
    lang: String,
    state: Secret<String>,
    verifier: Secret<String>,
    deadline: TokioInstant,
}

impl PendingLogin {
    /// 只用于打开系统浏览器或后端直接复制。网址含有一次性随机状态，不交给界面和日志。
    pub fn url(&self) -> &Url {
        &self.url
    }

    pub fn expires_in_secs(&self) -> u32 {
        CALLBACK_WINDOW.as_secs() as u32
    }

    pub async fn finish(self, cancel: &CancellationToken) -> Result<VerifiedSession, AuthError> {
        let client = auth_http()?;
        self.finish_with_client(&client, cancel, |_| {}).await
    }

    pub async fn finish_with_client(
        self,
        client: &Client,
        cancel: &CancellationToken,
        on_stage: impl Fn(AuthStage) + Send + Sync,
    ) -> Result<VerifiedSession, AuthError> {
        let code = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(AuthError::Cancelled),
            outcome = time::timeout_at(self.deadline, wait_for_code(&self)) => {
                outcome.map_err(|_| AuthError::Timeout)??
            }
        };
        let Self {
            listener,
            listener_v6,
            client_id,
            redirect_uri,
            verifier,
            ..
        } = self;
        drop(listener_v6);
        drop(listener);

        on_stage(AuthStage::ExchangingToken);
        let form = [
            ("client_id", client_id),
            ("scope", SCOPE),
            ("grant_type", "authorization_code"),
            ("code", code.expose()),
            ("redirect_uri", &redirect_uri),
            ("code_verifier", verifier.expose()),
        ];
        verify(client, &MICROSOFT, &form, None, cancel, &on_stage).await
    }
}

pub async fn begin() -> Result<PendingLogin, AuthError> {
    begin_with_options(&LoginOptions::default()).await
}

pub async fn begin_with_options(options: &LoginOptions) -> Result<PendingLogin, AuthError> {
    start_login(client_id()?, options).await
}

async fn start_login(
    client_id: &'static str,
    options: &LoginOptions,
) -> Result<PendingLogin, AuthError> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|_| AuthError::CallbackUnavailable)?;
    let port = listener
        .local_addr()
        .map_err(|_| AuthError::CallbackUnavailable)?
        .port();
    let (host_name, callback_path) = callback_target();
    let listener_v6 = if host_name == "localhost" {
        TcpListener::bind(SocketAddrV6::new(Ipv6Addr::LOCALHOST, port, 0, 0))
            .await
            .ok()
    } else {
        None
    };
    let host = format!("{host_name}:{port}");
    let redirect_uri = format!("http://{host}{callback_path}");
    let state = random_secret()?;
    let verifier = random_secret()?;
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.expose()));
    let mut url = Url::parse(AUTHORIZE).map_err(|_| AuthError::InvalidResponse)?;
    url.query_pairs_mut().extend_pairs([
        ("client_id", client_id),
        ("scope", SCOPE),
        ("response_type", "code"),
        ("response_mode", "form_post"),
        ("redirect_uri", &redirect_uri),
        ("state", state.expose()),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("prompt", "select_account"),
    ]);
    Ok(PendingLogin {
        url,
        listener,
        listener_v6,
        client_id,
        redirect_uri,
        host,
        callback_path,
        lang: options.lang.clone(),
        state,
        verifier,
        deadline: TokioInstant::now() + CALLBACK_WINDOW,
    })
}

mod callback;
mod chain;
use callback::*;
use chain::*;

pub async fn refresh(
    refresh_token: &Secret<String>,
    cancel: &CancellationToken,
) -> Result<VerifiedSession, AuthError> {
    let client = auth_http()?;
    refresh_with_client(&client, refresh_token, cancel, |_| {}).await
}

pub async fn refresh_with_client(
    client: &Client,
    refresh_token: &Secret<String>,
    cancel: &CancellationToken,
    on_stage: impl Fn(AuthStage) + Send + Sync,
) -> Result<VerifiedSession, AuthError> {
    let client_id = client_id()?;
    if !valid_credential(refresh_token.expose()) {
        return Err(AuthError::ReloginRequired);
    }
    on_stage(AuthStage::ExchangingToken);
    let form = [
        ("client_id", client_id),
        ("scope", SCOPE),
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token.expose()),
    ];
    verify(
        client,
        &MICROSOFT,
        &form,
        Some(refresh_token),
        cancel,
        &on_stage,
    )
    .await
}

pub async fn fetch_profile(
    client: &Client,
    game_token: &Secret<String>,
    cancel: &CancellationToken,
) -> Result<MinecraftProfile, AuthError> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(AuthError::Cancelled),
        res = send_with_retry("profile", true, || {
            Ok(client
                .get(MICROSOFT.profile)
                .header(ACCEPT, "application/json")
                .bearer_auth(game_token.expose()))
        }) => {
            let response = res?;
            match response.status() {
                StatusCode::OK => read_java_profile(&response_body(response).await?),
                StatusCode::NOT_FOUND => Err(AuthError::NoJavaProfile),
                status => {
                    tracing::warn!(stage = "profile", status = status.as_u16(), "Mojang 档案接口返回异常状态");
                    Err(status_error(status))
                }
            }
        }
    }
}

pub async fn upload_skin(
    client: &Client,
    game_token: &Secret<String>,
    png_bytes: &[u8],
    slim: bool,
    cancel: &CancellationToken,
) -> Result<MinecraftProfile, AuthError> {
    let (boundary, body) = build_skin_multipart(png_bytes, slim)?;
    let content_type = format!("multipart/form-data; boundary={boundary}");
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(AuthError::Cancelled),
        res = send_once("upload_skin", || {
            Ok(client
                .post(MICROSOFT.skins)
                .header(ACCEPT, "application/json")
                .header(CONTENT_TYPE, &content_type)
                .bearer_auth(game_token.expose())
                .body(body.clone()))
        }) => {
            let response = res?;
            match response.status() {
                StatusCode::OK => {
                    let bytes = response_body(response).await?;
                    if bytes.is_empty() {
                        fetch_profile(client, game_token, cancel).await
                    } else {
                        read_java_profile(&bytes)
                    }
                }
                StatusCode::NO_CONTENT => fetch_profile(client, game_token, cancel).await,
                StatusCode::BAD_REQUEST => {
                    tracing::warn!(stage = "upload_skin", status = 400, "Mojang 拒绝了上传的皮肤文件");
                    Err(AuthError::SkinUploadRejected)
                }
                StatusCode::TOO_MANY_REQUESTS => {
                    tracing::warn!(stage = "upload_skin", status = 429, "Mojang 皮肤接口限流");
                    Err(AuthError::RateLimited)
                }
                status => {
                    tracing::warn!(stage = "upload_skin", status = status.as_u16(), "Mojang 上传皮肤失败");
                    Err(status_error(status))
                }
            }
        }
    }
}

pub async fn reset_skin(
    client: &Client,
    game_token: &Secret<String>,
    cancel: &CancellationToken,
) -> Result<MinecraftProfile, AuthError> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(AuthError::Cancelled),
        res = send_once("reset_skin", || {
            Ok(client
                .delete(MICROSOFT.skins_active)
                .header(ACCEPT, "application/json")
                .bearer_auth(game_token.expose()))
        }) => {
            let response = res?;
            match response.status() {
                StatusCode::OK | StatusCode::NO_CONTENT => fetch_profile(client, game_token, cancel).await,
                StatusCode::TOO_MANY_REQUESTS => Err(AuthError::RateLimited),
                status => {
                    tracing::warn!(stage = "reset_skin", status = status.as_u16(), "Mojang 重置皮肤失败");
                    Err(status_error(status))
                }
            }
        }
    }
}

pub async fn set_active_cape(
    client: &Client,
    game_token: &Secret<String>,
    cape_id: Option<&str>,
    cancel: &CancellationToken,
) -> Result<MinecraftProfile, AuthError> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(AuthError::Cancelled),
        res = send_once("cape_set", || {
            if let Some(id) = cape_id {
                post_json_method(
                    client.put(MICROSOFT.capes_active),
                    &json!({ "capeId": id }),
                )
                .map(|builder| builder.bearer_auth(game_token.expose()))
            } else {
                Ok(client
                    .delete(MICROSOFT.capes_active)
                    .header(ACCEPT, "application/json")
                    .bearer_auth(game_token.expose()))
            }
        }) => {
            let response = res?;
            match response.status() {
                StatusCode::OK => {
                    let bytes = response_body(response).await?;
                    if bytes.is_empty() {
                        fetch_profile(client, game_token, cancel).await
                    } else {
                        read_java_profile(&bytes)
                    }
                }
                StatusCode::NO_CONTENT => fetch_profile(client, game_token, cancel).await,
                StatusCode::TOO_MANY_REQUESTS => Err(AuthError::RateLimited),
                status => {
                    tracing::warn!(stage = "cape_set", status = status.as_u16(), "Mojang 切换披风失败");
                    Err(status_error(status))
                }
            }
        }
    }
}

fn build_skin_multipart(png_bytes: &[u8], slim: bool) -> Result<(String, Vec<u8>), AuthError> {
    let mut rand = [0u8; 16];
    getrandom::fill(&mut rand).map_err(|_| AuthError::InvalidResponse)?;
    let boundary: String = rand.iter().map(|b| format!("{b:02x}")).collect();
    let variant = if slim { "slim" } else { "classic" };
    let mut body = Vec::with_capacity(png_bytes.len() + 256);
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"variant\"\r\n\r\n{variant}\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"skin.png\"\r\n\
             Content-Type: image/png\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(png_bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    Ok((boundary, body))
}

#[cfg(test)]
mod tests;
