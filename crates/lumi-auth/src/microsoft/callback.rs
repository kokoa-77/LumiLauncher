//! 本地回环 OAuth 回调接收器与品牌回调页。

use super::*;

pub(super) fn random_secret() -> Result<Secret<String>, AuthError> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| AuthError::CallbackUnavailable)?;
    Ok(Secret::new(URL_SAFE_NO_PAD.encode(bytes)))
}

pub(super) enum Callback {
    Code(Secret<String>),
    Denied,
}

pub(super) enum ParsedHttp {
    Favicon,
    Form(Option<Callback>),
}

pub(super) async fn accept_next(
    v4: &TcpListener,
    v6: Option<&TcpListener>,
) -> std::io::Result<(TcpStream, std::net::SocketAddr)> {
    match v6 {
        Some(v6) => tokio::select! {
            res = v4.accept() => res,
            res = v6.accept() => res,
        },
        None => v4.accept().await,
    }
}

pub(super) async fn wait_for_code(pending: &PendingLogin) -> Result<Secret<String>, AuthError> {
    let semaphore = Arc::new(Semaphore::new(MAX_CALLBACK_CONCURRENCY));
    let (tx, mut rx) = mpsc::channel::<Callback>(4);
    let stop = CancellationToken::new();

    loop {
        tokio::select! {
            biased;
            outcome = rx.recv() => {
                stop.cancel();
                match outcome {
                    Some(Callback::Code(code)) => return Ok(code),
                    Some(Callback::Denied) => return Err(AuthError::Denied),
                    None => return Err(AuthError::CallbackUnavailable),
                }
            }
            accepted = accept_next(&pending.listener, pending.listener_v6.as_ref()) => {
                let (mut stream, source) = accepted.map_err(|_| AuthError::CallbackUnavailable)?;
                if !source.ip().is_loopback() {
                    continue;
                }
                let Ok(permit) = semaphore.clone().acquire_owned().await else {
                    continue;
                };
                let host = pending.host.clone();
                let path = pending.callback_path;
                let expected_state = pending.state.clone();
                let lang = pending.lang.clone();
                let tx = tx.clone();
                let child_stop = stop.child_token();
                tokio::spawn(async move {
                    let _permit = permit;
                    tokio::select! {
                        biased;
                        () = child_stop.cancelled() => {},
                        () = handle_callback_connection(
                            &mut stream,
                            &host,
                            path,
                            expected_state.expose(),
                            &lang,
                            &tx,
                        ) => {},
                    }
                });
            }
        }
    }
}

pub(super) async fn handle_callback_connection(
    stream: &mut TcpStream,
    host: &str,
    path: &str,
    expected_state: &str,
    lang: &str,
    tx: &mpsc::Sender<Callback>,
) {
    let parsed = time::timeout(
        CALLBACK_CONNECTION_TIMEOUT,
        read_callback(stream, host, path, expected_state),
    )
    .await
    .ok()
    .unwrap_or(ParsedHttp::Form(None));

    match parsed {
        ParsedHttp::Favicon => {
            let reply =
                "HTTP/1.1 204 No Content\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n";
            if let Err(err) = time::timeout(
                CALLBACK_CONNECTION_TIMEOUT,
                stream.write_all(reply.as_bytes()),
            )
            .await
            {
                tracing::debug!(%err, "timed out writing OAuth favicon 204 response");
            }
            if let Err(err) = stream.shutdown().await {
                tracing::debug!(%err, "failed to shutdown OAuth favicon stream");
            }
        }
        ParsedHttp::Form(callback) => {
            let (status, kind) = match &callback {
                Some(Callback::Code(_)) => ("200 OK", HtmlOutcome::Success),
                Some(Callback::Denied) => ("200 OK", HtmlOutcome::Denied),
                None => ("400 Bad Request", HtmlOutcome::Invalid),
            };
            let body = branded_callback_html(lang, kind);
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
                Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n\
                Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'\r\n\
                X-Content-Type-Options: nosniff\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            if let Err(err) = time::timeout(
                CALLBACK_CONNECTION_TIMEOUT,
                stream.write_all(reply.as_bytes()),
            )
            .await
            {
                tracing::debug!(%err, "timed out writing OAuth callback HTML response");
            }
            if let Err(err) = stream.shutdown().await {
                tracing::debug!(%err, "failed to shutdown OAuth callback stream");
            }
            if let Some(cb) = callback
                && tx.send(cb).await.is_err()
            {
                tracing::debug!("OAuth callback receiver dropped before delivery");
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum HtmlOutcome {
    Success,
    Denied,
    Invalid,
}

pub(super) fn branded_callback_html(lang: &str, outcome: HtmlOutcome) -> String {
    let is_en = lang.eq_ignore_ascii_case("en");
    let (title, badge, heading, body, hint) = match (is_en, outcome) {
        (true, HtmlOutcome::Success) => (
            "Microsoft Sign-In Complete · Lumi Launcher",
            "Verified Official Authorization",
            "Microsoft authorization received",
            "Returning to Lumi Launcher to finish verifying your Xbox and Minecraft Java profile.",
            "You can safely close this browser tab.",
        ),
        (true, HtmlOutcome::Denied) => (
            "Sign-In Canceled · Lumi Launcher",
            "Official Authorization",
            "Microsoft sign-in was not completed",
            "No account changes were made. Return to Lumi Launcher if you would like to try again.",
            "You can safely close this browser tab.",
        ),
        (true, HtmlOutcome::Invalid) => (
            "Invalid Callback · Lumi Launcher",
            "Security Check",
            "This callback request is invalid",
            "Please continue signing in only from the browser window opened by Lumi Launcher.",
            "Never enter account codes into third-party websites.",
        ),
        (false, HtmlOutcome::Success) => (
            "Microsoft 登录完成 · Lumi Launcher",
            "官方正版 OAuth 2.1 授权",
            "已收到 Microsoft 安全授权",
            "正在切回 Lumi Launcher 继续核验 Xbox 与 Minecraft Java 版游玩权限。",
            "你可以安全关闭此浏览器标签页。",
        ),
        (false, HtmlOutcome::Denied) => (
            "已取消登录 · Lumi Launcher",
            "官方正版授权",
            "未完成 Microsoft 授权",
            "未对任何账号产生改动；如需重新登录，请回到 Lumi Launcher 再试。",
            "你可以安全关闭此浏览器标签页。",
        ),
        (false, HtmlOutcome::Invalid) => (
            "回调无效 · Lumi Launcher",
            "安全校验拦截",
            "本次回调请求无效",
            "请在由 Lumi Launcher 唤起的浏览器页面中完成登录。",
            "官方唯一门户为 lumilauncher.org，切勿向陌生网页透露授权信息。",
        ),
    };
    let html_lang = if is_en { "en" } else { "zh-CN" };
    let accent = match outcome {
        HtmlOutcome::Success => "oklch(0.62 0.16 245)",
        HtmlOutcome::Denied => "oklch(0.65 0.14 75)",
        HtmlOutcome::Invalid => "oklch(0.60 0.18 25)",
    };
    format!(
        "<!doctype html><html lang=\"{html_lang}\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{title}</title>\
<style>:root{{color-scheme:light dark;--bg:oklch(0.97 0.008 245);--card:oklch(1 0 0);--fg:oklch(0.20 0.02 250);--muted:oklch(0.48 0.02 250);--line:oklch(0.88 0.01 250)}}\
@media(prefers-color-scheme:dark){{:root{{--bg:oklch(0.16 0.015 250);--card:oklch(0.21 0.018 250);--fg:oklch(0.94 0.01 250);--muted:oklch(0.72 0.015 250);--line:oklch(0.30 0.02 250)}}}}\
*{{box-sizing:border-box}}body{{margin:0;min-height:100vh;display:grid;place-items:center;padding:24px;background:var(--bg);color:var(--fg);font:15px/1.6 system-ui,-apple-system,\"Segoe UI\",sans-serif}}\
main{{width:100%;max-width:440px;padding:28px;border-radius:18px;background:var(--card);border:1px solid var(--line);box-shadow:0 18px 48px oklch(0 0 0 / 0.12)}}\
.badge{{display:inline-block;padding:4px 10px;border-radius:999px;font-size:12px;font-weight:600;color:{accent};border:1px solid {accent}}}\
h1{{margin:14px 0 8px;font-size:20px;line-height:1.3}}p{{margin:0 0 12px;color:var(--muted)}}\
.hint{{font-size:13px;padding-top:12px;border-top:1px solid var(--line)}}</style></head>\
<body><main><span class=\"badge\">{badge}</span><h1>{heading}</h1><p>{body}</p><p class=\"hint\">{hint}</p></main></body></html>"
    )
}

pub(super) async fn read_callback(
    stream: &mut TcpStream,
    host: &str,
    path: &str,
    state: &str,
) -> ParsedHttp {
    let mut request = Vec::new();
    let mut buffer = [0u8; 1024];
    let body_start = loop {
        let Ok(read) = stream.read(&mut buffer).await else {
            return ParsedHttp::Form(None);
        };
        if read == 0 {
            return ParsedHttp::Form(None);
        }
        request.extend_from_slice(&buffer[..read]);
        if let Some(end) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
            break end + 4;
        }
        if request.len() >= MAX_CALLBACK_HEADERS {
            return ParsedHttp::Form(None);
        }
    };
    if body_start > MAX_CALLBACK_HEADERS {
        return ParsedHttp::Form(None);
    }
    let Ok(header) = std::str::from_utf8(&request[..body_start - 4]) else {
        return ParsedHttp::Form(None);
    };
    if header.starts_with("GET /favicon.ico HTTP/1.1\r\n") {
        return ParsedHttp::Favicon;
    }
    let Some(body_len) = callback_header(header, host, path) else {
        return ParsedHttp::Form(None);
    };
    let mut body = request.split_off(body_start);
    if body.len() > body_len {
        return ParsedHttp::Form(None);
    }
    let bytes_read = body.len();
    body.resize(body_len, 0);
    if stream.read_exact(&mut body[bytes_read..]).await.is_err() {
        return ParsedHttp::Form(None);
    }
    let Ok(body) = std::str::from_utf8(&body) else {
        return ParsedHttp::Form(None);
    };
    ParsedHttp::Form(callback_form(body, state))
}

pub(super) fn callback_header(header: &str, host: &str, path: &str) -> Option<usize> {
    let mut lines = header.split("\r\n");
    let expected_request_line = format!("POST {path} HTTP/1.1");
    if lines.next()? != expected_request_line {
        return None;
    }
    let mut valid_host = false;
    let mut valid_content_type = false;
    let mut length = None;
    for line in lines {
        let (key, value) = line.split_once(':')?;
        let value = value.trim();
        if key.eq_ignore_ascii_case("host") {
            if valid_host || !host.eq_ignore_ascii_case(value) {
                return None;
            }
            valid_host = true;
        } else if key.eq_ignore_ascii_case("content-type") {
            let media_type = value.split(';').next()?.trim();
            if valid_content_type
                || !media_type.eq_ignore_ascii_case("application/x-www-form-urlencoded")
            {
                return None;
            }
            valid_content_type = true;
        } else if key.eq_ignore_ascii_case("content-length") {
            if length.is_some() {
                return None;
            }
            length = Some(value.parse::<usize>().ok()?);
        } else if key.eq_ignore_ascii_case("transfer-encoding") {
            return None;
        }
    }
    length.filter(|len| valid_host && valid_content_type && (1..=MAX_CALLBACK_BODY).contains(len))
}

pub(super) fn callback_form(body: &str, expected_state: &str) -> Option<Callback> {
    if expected_state.is_empty() || !body.bytes().all(|byte| byte.is_ascii_graphic()) {
        return None;
    }
    let mut form = Url::parse("http://localhost/").ok()?;
    form.set_query(Some(body));
    let mut state = None;
    let mut code = None;
    let mut error = None;
    for (key, value) in form.query_pairs() {
        let target = match key.as_ref() {
            "state" => &mut state,
            "code" => &mut code,
            "error" => &mut error,
            _ => continue,
        };
        if target.replace(value).is_some() {
            return None;
        }
    }
    let received_state = state?;
    if !constant_time_eq(received_state.as_bytes(), expected_state.as_bytes()) {
        return None;
    }
    match (code, error) {
        (Some(code), None) if valid_credential(&code) => {
            Some(Callback::Code(Secret::new(code.into_owned())))
        }
        (None, Some(error)) if !error.is_empty() => Some(Callback::Denied),
        _ => None,
    }
}
