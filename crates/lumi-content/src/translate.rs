//! 资源详情（Modrinth / CurseForge）一键机翻引擎：
//!
//! - 保留 Markdown 代码块、行内代码、链接/图片地址与 HTML 标签结构，仅提取可见文本分块翻译；
//! - 复用启动器全局 `reqwest::Client`（自动继承系统/自定义代理与 DoH）；
//! - 支持自动模式（哔哩哔哩 Index → Microsoft Edge `translatetext` → Google 依次回退）或指定单引擎；
//! - 严格限定输入字符上限与单次请求超时，不落地明文隐私日志。

use std::time::Duration;

use lumi_foundation::config::{TranslationProvider, TranslationTarget};
use lumi_net::url_encode;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use super::detail::BodyFormat;

const MAX_DESC_CHARS: usize = 2_000;
const MAX_BODY_CHARS: usize = 24_000;
const MAX_CHUNK_CHARS: usize = 2_400;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(12);
const BILIBILI_TIMEOUT: Duration = Duration::from_secs(30);

fn format_error_chain(err: &(dyn std::error::Error + 'static)) -> String {
    let mut parts = vec![err.to_string()];
    let mut cur = err.source();
    while let Some(src) = cur {
        let msg = src.to_string();
        if parts.last().is_none_or(|prev| prev != &msg) {
            parts.push(msg);
        }
        cur = src.source();
    }
    parts.join(": ")
}

const BILIBILI_INDEX_URL: &str = "https://index-translate.bilibili.com/v1/chat/completions";
const BILIBILI_INDEX_MODEL: &str = "Index-Translate-35B-A3B";
/// Microsoft Edge 内置翻译的免令牌直调接口（旧 `/translate/auth` 令牌接口已下线返回 404）。
const BING_TRANSLATE_URL: &str = "https://edge.microsoft.com/translate/translatetext";
const GOOGLE_TRANSLATE_URL: &str = "https://translate.googleapis.com/translate_a/single";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct TranslatedProjectContent {
    pub description: String,
    pub body: String,
    pub provider: String,
    pub target_lang: String,
    pub cached: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum TranslateError {
    #[error("翻译引擎暂时不可用：{0}")]
    ProviderFailed(String),
    #[error("没有可翻译的文本内容")]
    EmptyContent,
}

/// 解析目标语言代码（`zh-CN` / `zh-TW` / `en`）。
pub fn resolve_target_lang(target: TranslationTarget, ui_language: &str) -> &'static str {
    target.resolve(ui_language)
}

/// 计算翻译缓存键（包含内容 SHA-256、目标语言、引擎与格式，确保任意设置变更自动失效旧缓存）。
pub fn cache_key(
    source_key: &str,
    target_lang: &str,
    provider: TranslationProvider,
    format: BodyFormat,
    description: &str,
    body: &str,
) -> String {
    let mut hasher = Sha1::new();
    hasher.update(source_key.as_bytes());
    hasher.update(b"|");
    hasher.update(target_lang.as_bytes());
    hasher.update(b"|");
    hasher.update(format!("{provider:?}|{format:?}").as_bytes());
    hasher.update(b"|");
    hasher.update(description.as_bytes());
    hasher.update(b"\n---\n");
    hasher.update(body.as_bytes());
    let digest = hasher.finalize();
    lumi_foundation::hex::to_hex(&digest[..16])
}

/// 执行项目简介与正文的整页结构保留机翻。
pub async fn translate_project(
    client: &Client,
    description: &str,
    body: &str,
    body_format: BodyFormat,
    provider: TranslationProvider,
    target: TranslationTarget,
    ui_language: &str,
) -> Result<TranslatedProjectContent, TranslateError> {
    let desc_trimmed = truncate_chars(description.trim(), MAX_DESC_CHARS);
    let body_trimmed = truncate_chars(body.trim(), MAX_BODY_CHARS);
    if desc_trimmed.is_empty() && body_trimmed.is_empty() {
        return Err(TranslateError::EmptyContent);
    }

    let target_lang = resolve_target_lang(target, ui_language);
    let order: &[EngineKind] = match provider {
        TranslationProvider::Auto => &[EngineKind::Bilibili, EngineKind::Bing, EngineKind::Google],
        TranslationProvider::Bilibili => &[EngineKind::Bilibili],
        TranslationProvider::Bing => &[EngineKind::Bing],
        TranslationProvider::Google => &[EngineKind::Google],
    };

    let mut last_err: Option<String> = None;
    for &engine in order {
        match translate_with_engine(
            client,
            desc_trimmed,
            body_trimmed,
            body_format,
            engine,
            target_lang,
        )
        .await
        {
            Ok((translated_desc, translated_body)) => {
                return Ok(TranslatedProjectContent {
                    description: translated_desc,
                    body: translated_body,
                    provider: engine.as_str().to_owned(),
                    target_lang: target_lang.to_owned(),
                    cached: false,
                });
            }
            Err(err) => {
                tracing::warn!(engine = engine.as_str(), error = %err, "翻译引擎请求失败");
                last_err = Some(err);
            }
        }
    }

    Err(TranslateError::ProviderFailed(last_err.unwrap_or_else(
        || "请检查网络连接或代理设置后重试".to_owned(),
    )))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EngineKind {
    Bilibili,
    Bing,
    Google,
}

impl EngineKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Bilibili => "bilibili",
            Self::Bing => "bing",
            Self::Google => "google",
        }
    }

    fn bilibili_lang_desc(target_lang: &str) -> &'static str {
        match target_lang {
            "zh-TW" => "Traditional Chinese (繁體中文)",
            "en" => "English",
            _ => "Simplified Chinese (简体中文)",
        }
    }

    fn bing_lang(target_lang: &str) -> &'static str {
        match target_lang {
            "zh-TW" => "zh-Hant",
            "en" => "en",
            _ => "zh-Hans",
        }
    }

    fn google_lang(target_lang: &str) -> &'static str {
        match target_lang {
            "zh-TW" => "zh-TW",
            "en" => "en",
            _ => "zh-CN",
        }
    }
}

async fn translate_with_engine(
    client: &Client,
    description: &str,
    body: &str,
    body_format: BodyFormat,
    engine: EngineKind,
    target_lang: &str,
) -> Result<(String, String), String> {
    let translated_desc = if description.is_empty() {
        String::new()
    } else {
        translate_plain_chunks(client, description, engine, target_lang).await?
    };

    let translated_body = if body.is_empty() {
        String::new()
    } else {
        match body_format {
            BodyFormat::Markdown => translate_markdown(client, body, engine, target_lang).await?,
            BodyFormat::Html => translate_html(client, body, engine, target_lang).await?,
        }
    };

    Ok((translated_desc, translated_body))
}

async fn translate_markdown(
    client: &Client,
    raw: &str,
    engine: EngineKind,
    target_lang: &str,
) -> Result<String, String> {
    let masked = mask_markdown(raw);
    if masked.text.trim().is_empty() {
        return Ok(raw.to_owned());
    }
    let translated = translate_plain_chunks(client, &masked.text, engine, target_lang).await?;
    Ok(restore_placeholders(&translated, &masked.tokens))
}

async fn translate_html(
    client: &Client,
    raw: &str,
    engine: EngineKind,
    target_lang: &str,
) -> Result<String, String> {
    let mut parts = tokenize_html(raw);
    let mut translatable_indices: Vec<usize> = Vec::new();
    for (idx, token) in parts.iter().enumerate() {
        if let HtmlToken::Text(text) = token
            && is_meaningful_text(text)
        {
            translatable_indices.push(idx);
        }
    }
    if translatable_indices.is_empty() {
        return Ok(raw.to_owned());
    }

    let texts: Vec<&str> = translatable_indices
        .iter()
        .filter_map(|&idx| match &parts[idx] {
            HtmlToken::Text(t) => Some(t.as_str()),
            HtmlToken::Raw(_) => None,
        })
        .collect();
    let translated = translate_batch_segments(client, &texts, engine, target_lang).await?;
    for (slot, replacement) in translatable_indices.into_iter().zip(translated) {
        parts[slot] = HtmlToken::Text(replacement);
    }

    let mut out = String::with_capacity(raw.len() + 128);
    for token in parts {
        match token {
            HtmlToken::Raw(s) | HtmlToken::Text(s) => out.push_str(&s),
        }
    }
    Ok(out)
}

async fn translate_plain_chunks(
    client: &Client,
    text: &str,
    engine: EngineKind,
    target_lang: &str,
) -> Result<String, String> {
    let chunks = split_chunks(text, MAX_CHUNK_CHARS);
    let mut out = String::with_capacity(text.len() + 64);
    for (i, chunk) in chunks.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        if chunk.trim().is_empty() {
            out.push_str(chunk);
            continue;
        }
        let translated = translate_single(client, chunk, engine, target_lang).await?;
        out.push_str(&translated);
    }
    Ok(out)
}

async fn translate_batch_segments(
    client: &Client,
    segments: &[&str],
    engine: EngineKind,
    target_lang: &str,
) -> Result<Vec<String>, String> {
    let mut results = Vec::with_capacity(segments.len());
    let mut cursor = 0;

    while cursor < segments.len() {
        let mut batch: Vec<&str> = Vec::new();
        let mut total_chars = 0usize;
        while cursor < segments.len() {
            let seg = segments[cursor];
            let seg_len = seg.chars().count();
            if !batch.is_empty()
                && (total_chars + seg_len + 16 > MAX_CHUNK_CHARS || batch.len() >= 25)
            {
                break;
            }
            batch.push(seg);
            total_chars += seg_len + 16;
            cursor += 1;
        }

        if batch.len() == 1 {
            let (lead, core, trail) = split_edge_ws(batch[0]);
            if core.is_empty() {
                results.push(batch[0].to_owned());
            } else {
                let translated = translate_single(client, core, engine, target_lang).await?;
                results.push(format!("{lead}{translated}{trail}"));
            }
            continue;
        }

        let marker_joined = join_with_markers(&batch);
        let translated_joined =
            translate_single(client, &marker_joined, engine, target_lang).await?;
        match split_by_markers(&translated_joined, batch.len()) {
            Some(items) => {
                for (orig, trans) in batch.iter().zip(items) {
                    let (lead, _, trail) = split_edge_ws(orig);
                    results.push(format!("{lead}{}{trail}", trans.trim()));
                }
            }
            None => {
                // 极少数情况下翻译引擎改写了分隔符，回退逐句翻译确保不丢失段落
                for seg in batch {
                    let (lead, core, trail) = split_edge_ws(seg);
                    if core.is_empty() {
                        results.push(seg.to_owned());
                    } else {
                        let translated =
                            translate_single(client, core, engine, target_lang).await?;
                        results.push(format!("{lead}{translated}{trail}"));
                    }
                }
            }
        }
    }

    Ok(results)
}

async fn translate_single(
    client: &Client,
    text: &str,
    engine: EngineKind,
    target_lang: &str,
) -> Result<String, String> {
    match engine {
        EngineKind::Bilibili => translate_bilibili(client, text, target_lang).await,
        EngineKind::Bing => translate_bing(client, text, target_lang).await,
        EngineKind::Google => translate_google(client, text, target_lang).await,
    }
}

#[derive(Serialize)]
struct BilibiliMessage<'a> {
    role: &'static str,
    content: &'a str,
}

#[derive(Serialize)]
struct BilibiliChatRequest<'a> {
    model: &'static str,
    temperature: f32,
    messages: [BilibiliMessage<'a>; 2],
}

async fn translate_bilibili(
    client: &Client,
    text: &str,
    target_lang: &str,
) -> Result<String, String> {
    let lang_desc = EngineKind::bilibili_lang_desc(target_lang);
    let system_prompt = format!(
        "You are a professional Minecraft resource translator. Translate the user's text faithfully into {lang_desc}. Preserve all placeholders like [[LUMI_PH_0]] or [[LUMI_SEG_0]], Markdown formatting, and line breaks verbatim. Output ONLY the translated text with no explanation."
    );
    let payload = serde_json::to_vec(&BilibiliChatRequest {
        model: BILIBILI_INDEX_MODEL,
        temperature: 0.1,
        messages: [
            BilibiliMessage {
                role: "system",
                content: &system_prompt,
            },
            BilibiliMessage {
                role: "user",
                content: text,
            },
        ],
    })
    .map_err(|e| format!("序列化哔哩哔哩翻译请求失败：{e}"))?;

    let resp = client
        .post(BILIBILI_INDEX_URL)
        .bearer_auth("no-key-required")
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(payload)
        .timeout(BILIBILI_TIMEOUT)
        .send()
        .await
        .map_err(|e| format!("无法连接哔哩哔哩 Index 翻译：{}", format_error_chain(&e)))?;
    if !resp.status().is_success() {
        return Err(format!("哔哩哔哩 Index 翻译返回状态 {}", resp.status()));
    }
    let body = resp
        .text()
        .await
        .map_err(|e| format!("读取哔哩哔哩翻译结果失败：{e}"))?;
    parse_bilibili_response(&body)
}

pub(crate) fn parse_bilibili_response(raw: &str) -> Result<String, String> {
    let value: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("解析哔哩哔哩翻译响应失败：{e}"))?;
    let content = value
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|arr| arr.first())
        .and_then(|item| item.get("message"))
        .and_then(|msg| msg.get("content"))
        .and_then(|s| s.as_str())
        .ok_or_else(|| "哔哩哔哩 Index 翻译响应缺少译文内容".to_owned())?;

    let stripped = match (content.find("<think>"), content.find("</think>")) {
        (Some(start), Some(end)) if end >= start => {
            format!(
                "{}{}",
                &content[..start],
                &content[end + "</think>".len()..]
            )
        }
        _ => content.to_owned(),
    };
    let trimmed = stripped.trim().to_owned();
    if trimmed.is_empty() {
        return Err("哔哩哔哩 Index 翻译返回了空译文".to_owned());
    }
    Ok(trimmed)
}

async fn translate_bing(client: &Client, text: &str, target_lang: &str) -> Result<String, String> {
    translate_bing_to_url(client, BING_TRANSLATE_URL, text, target_lang).await
}

/// Edge `translatetext` 免令牌直调：请求体为 JSON 字符串数组 `["..."]`。
async fn translate_bing_to_url(
    client: &Client,
    endpoint: &str,
    text: &str,
    target_lang: &str,
) -> Result<String, String> {
    let to = EngineKind::bing_lang(target_lang);
    let url = format!("{endpoint}?from=&to={to}");
    let payload = serde_json::to_vec(&[text]).map_err(|e| format!("序列化翻译请求失败：{e}"))?;
    let resp = client
        .post(&url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(payload)
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(|e| format!("请求微软翻译失败：{}", format_error_chain(&e)))?;
    if !resp.status().is_success() {
        return Err(format!("微软翻译服务返回状态 {}", resp.status()));
    }
    let body = resp
        .text()
        .await
        .map_err(|e| format!("读取微软翻译结果失败：{e}"))?;
    parse_bing_response(&body)
}

async fn translate_google(
    client: &Client,
    text: &str,
    target_lang: &str,
) -> Result<String, String> {
    let tl = EngineKind::google_lang(target_lang);
    let encoded_q = url_encode(text);
    let url = format!("{GOOGLE_TRANSLATE_URL}?client=gtx&sl=auto&tl={tl}&dt=t&q={encoded_q}");
    let resp = client
        .get(&url)
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(|e| format!("请求 Google 翻译失败：{}", format_error_chain(&e)))?;
    if !resp.status().is_success() {
        return Err(format!("Google 翻译服务返回状态 {}", resp.status()));
    }
    let body = resp
        .text()
        .await
        .map_err(|e| format!("读取 Google 翻译结果失败：{e}"))?;
    parse_google_response(&body)
}

pub(crate) fn parse_bing_response(raw: &str) -> Result<String, String> {
    let value: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("解析微软翻译响应失败：{e}"))?;
    let first = value
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|item| item.get("translations"))
        .and_then(|t| t.as_array())
        .and_then(|arr| arr.first())
        .and_then(|t| t.get("text"))
        .and_then(|s| s.as_str())
        .ok_or_else(|| "微软翻译响应缺少译文字段".to_owned())?;
    Ok(first.to_owned())
}

pub(crate) fn parse_google_response(raw: &str) -> Result<String, String> {
    let value: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("解析 Google 翻译响应失败：{e}"))?;
    let sentences = value
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|s| s.as_array())
        .ok_or_else(|| "Google 翻译响应缺少译文数组".to_owned())?;
    let mut out = String::new();
    for item in sentences {
        if let Some(piece) = item
            .as_array()
            .and_then(|a| a.first())
            .and_then(|s| s.as_str())
        {
            out.push_str(piece);
        }
    }
    if out.is_empty() {
        return Err("Google 翻译返回了空译文".to_owned());
    }
    Ok(out)
}

fn truncate_chars(text: &str, max_chars: usize) -> &str {
    match text.char_indices().nth(max_chars) {
        Some((idx, _)) => &text[..idx],
        None => text,
    }
}

pub(crate) fn split_chunks(text: &str, max_chars: usize) -> Vec<String> {
    if text.chars().count() <= max_chars {
        return vec![text.to_owned()];
    }
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut current_chars = 0usize;

    for line in text.split('\n') {
        let line_chars = line.chars().count();
        if line_chars > max_chars {
            if !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
                current_chars = 0;
            }
            let mut slice_start = 0usize;
            let mut count = 0usize;
            for (idx, _) in line.char_indices() {
                if count >= max_chars {
                    chunks.push(line[slice_start..idx].to_owned());
                    slice_start = idx;
                    count = 0;
                }
                count += 1;
            }
            if slice_start < line.len() {
                current.push_str(&line[slice_start..]);
                current_chars = count;
            }
            continue;
        }
        let add_len = if current.is_empty() {
            line_chars
        } else {
            line_chars + 1
        };
        if current_chars + add_len > max_chars && !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
            current_chars = 0;
        }
        if !current.is_empty() {
            current.push('\n');
            current_chars += 1;
        }
        current.push_str(line);
        current_chars += line_chars;
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

pub(crate) struct MaskedMarkdown {
    pub(crate) text: String,
    pub(crate) tokens: Vec<String>,
}

fn push_token(tokens: &mut Vec<String>, out: &mut String, raw: String) {
    let idx = tokens.len();
    tokens.push(raw);
    out.push_str(&format!("⟦LM{idx}⟧"));
}

/// 保护 Markdown 中的围栏代码块、行内代码、链接目标 URL、HTML 标签与裸 HTTPS URL。
pub(crate) fn mask_markdown(input: &str) -> MaskedMarkdown {
    let mut out = String::with_capacity(input.len());
    let mut tokens = Vec::new();
    let mut in_fence: Option<char> = None;
    let mut fence_buf = String::new();

    for (line_idx, line) in input.split('\n').enumerate() {
        let trimmed = line.trim_start();
        if let Some(fence_ch) = in_fence {
            fence_buf.push('\n');
            fence_buf.push_str(line);
            let close_seq = if fence_ch == '`' { "```" } else { "~~~" };
            if trimmed.starts_with(close_seq) {
                push_token(&mut tokens, &mut out, std::mem::take(&mut fence_buf));
                in_fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            if line_idx > 0 {
                out.push('\n');
            }
            in_fence = trimmed.chars().next();
            fence_buf.push_str(line);
            continue;
        }
        if line_idx > 0 {
            out.push('\n');
        }
        mask_markdown_inline(line, &mut tokens, &mut out);
    }

    if !fence_buf.is_empty() {
        push_token(&mut tokens, &mut out, fence_buf);
    }

    MaskedMarkdown { text: out, tokens }
}

fn mask_markdown_inline(line: &str, tokens: &mut Vec<String>, out: &mut String) {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        // 行内代码 `...`
        if bytes[i] == b'`'
            && let Some(rel_end) = line[i + 1..].find('`')
        {
            let end = i + 1 + rel_end + 1;
            push_token(tokens, out, line[i..end].to_owned());
            i = end;
            continue;
        }
        // Markdown 链接或图片目标 `](url)`：保留可读锚文本翻译，只保护括号内地址
        if bytes[i] == b']'
            && bytes.get(i + 1) == Some(&b'(')
            && let Some(end) = find_closing_paren(line, i + 2)
        {
            out.push_str("](");
            push_token(tokens, out, line[i + 2..end].to_owned());
            out.push(')');
            i = end + 1;
            continue;
        }
        // 内嵌 HTML 标签 `<...>`
        if bytes[i] == b'<'
            && bytes
                .get(i + 1)
                .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'/' || *b == b'!')
            && let Some(rel_end) = line[i + 1..].find('>')
        {
            let end = i + 1 + rel_end + 1;
            push_token(tokens, out, line[i..end].to_owned());
            i = end;
            continue;
        }
        // 裸 HTTPS/HTTP 链接
        if (line[i..].starts_with("https://") || line[i..].starts_with("http://"))
            && let Some(end) = find_url_end(line, i)
        {
            push_token(tokens, out, line[i..end].to_owned());
            i = end;
            continue;
        }

        let ch = line[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
}

fn find_closing_paren(line: &str, start: usize) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut depth = 1usize;
    let mut idx = start;
    while idx < bytes.len() {
        match bytes[idx] {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(idx);
                }
            }
            b'\\' => idx += 1,
            _ => {}
        }
        idx += 1;
    }
    None
}

fn find_url_end(line: &str, start: usize) -> Option<usize> {
    let mut end = start;
    for (offset, ch) in line[start..].char_indices() {
        if ch.is_whitespace() || matches!(ch, '<' | '>' | '"' | '\'' | ')' | ']') {
            break;
        }
        end = start + offset + ch.len_utf8();
    }
    (end > start + 8).then_some(end)
}

pub(crate) fn restore_placeholders(text: &str, tokens: &[String]) -> String {
    let mut out = text.to_owned();
    for (idx, token) in tokens.iter().enumerate() {
        let exact = format!("⟦LM{idx}⟧");
        if out.contains(&exact) {
            out = out.replace(&exact, token);
            continue;
        }
        // 某些翻译引擎会在括号周围加空格，宽松匹配兜底还原
        let spaced = format!("⟦ LM{idx} ⟧");
        if out.contains(&spaced) {
            out = out.replace(&spaced, token);
        }
    }
    out
}

#[derive(Debug, PartialEq, Eq)]
enum HtmlToken {
    Raw(String),
    Text(String),
}

fn tokenize_html(input: &str) -> Vec<HtmlToken> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut raw_depth_tag: Option<&'static str> = None;

    while pos < input.len() {
        if let Some(tag_name) = raw_depth_tag {
            let close_needle = format!("</{tag_name}>");
            if let Some(found) = find_ascii_case_insensitive(&input[pos..], &close_needle) {
                let end = pos + found + close_needle.len();
                out.push(HtmlToken::Raw(input[pos..end].to_owned()));
                pos = end;
                raw_depth_tag = None;
            } else {
                out.push(HtmlToken::Raw(input[pos..].to_owned()));
                break;
            }
            continue;
        }

        match input[pos..].find('<') {
            None => {
                out.push(HtmlToken::Text(input[pos..].to_owned()));
                break;
            }
            Some(rel_lt) => {
                if rel_lt > 0 {
                    out.push(HtmlToken::Text(input[pos..pos + rel_lt].to_owned()));
                }
                let tag_start = pos + rel_lt;
                match input[tag_start..].find('>') {
                    None => {
                        out.push(HtmlToken::Text(input[tag_start..].to_owned()));
                        break;
                    }
                    Some(rel_gt) => {
                        let tag_end = tag_start + rel_gt + 1;
                        let tag_slice = &input[tag_start..tag_end];
                        out.push(HtmlToken::Raw(tag_slice.to_owned()));
                        let lower = tag_slice.to_ascii_lowercase();
                        for candidate in ["code", "pre", "script", "style"] {
                            if (lower.starts_with(&format!("<{candidate}>"))
                                || lower.starts_with(&format!("<{candidate} ")))
                                && !lower.ends_with("/>")
                            {
                                raw_depth_tag = Some(candidate);
                                break;
                            }
                        }
                        pos = tag_end;
                    }
                }
            }
        }
    }

    out
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    let h_lower = haystack.to_ascii_lowercase();
    h_lower.find(&needle.to_ascii_lowercase())
}

fn is_meaningful_text(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return false;
    }
    trimmed.chars().any(char::is_alphabetic)
}

fn split_edge_ws(text: &str) -> (&str, &str, &str) {
    let start = text
        .char_indices()
        .find(|(_, c)| !c.is_whitespace())
        .map_or(text.len(), |(idx, _)| idx);
    let end = text
        .char_indices()
        .rfind(|(_, c)| !c.is_whitespace())
        .map_or(start, |(idx, ch)| idx + ch.len_utf8());
    (&text[..start], &text[start..end], &text[end..])
}

fn join_with_markers(batch: &[&str]) -> String {
    let mut out = String::new();
    for (idx, seg) in batch.iter().enumerate() {
        if idx > 0 {
            out.push_str(&format!("\n⟦LS{idx}⟧\n"));
        }
        out.push_str(seg.trim());
    }
    out
}

fn split_by_markers(translated: &str, expected: usize) -> Option<Vec<String>> {
    let mut parts = Vec::with_capacity(expected);
    let mut cursor = 0usize;
    for idx in 1..expected {
        let marker = format!("⟦LS{idx}⟧");
        let found = translated[cursor..].find(&marker)?;
        parts.push(translated[cursor..cursor + found].to_owned());
        cursor = cursor + found + marker.len();
    }
    parts.push(translated[cursor..].to_owned());
    Some(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_target_language_consistently() {
        assert_eq!(
            resolve_target_lang(TranslationTarget::FollowLauncher, "zh-CN"),
            "zh-CN"
        );
        assert_eq!(
            resolve_target_lang(TranslationTarget::FollowLauncher, "zh-TW"),
            "zh-TW"
        );
        assert_eq!(
            resolve_target_lang(TranslationTarget::FollowLauncher, "en"),
            "en"
        );
        assert_eq!(resolve_target_lang(TranslationTarget::ZhCn, "en"), "zh-CN");
        assert_eq!(resolve_target_lang(TranslationTarget::EnUs, "zh-CN"), "en");
    }

    #[test]
    fn markdown_masking_preserves_code_links_and_tags() {
        let md = "# Title\nUse `sodium-fabric` and see [Wiki](https://example.com/wiki).\n```toml\nname = \"Sodium\"\n```\nVisit https://modrinth.com/mod/sodium now.";
        let masked = mask_markdown(md);
        assert!(!masked.text.contains("sodium-fabric"));
        assert!(!masked.text.contains("https://example.com/wiki"));
        assert!(!masked.text.contains("name = \"Sodium\""));
        assert!(!masked.text.contains("https://modrinth.com/mod/sodium"));
        assert!(masked.text.contains("[Wiki]("));

        let simulated = masked
            .text
            .replace("# Title", "# 标题")
            .replace("Use ", "使用 ")
            .replace(" and see [Wiki]", " 并查看 [百科]");
        let restored = restore_placeholders(&simulated, &masked.tokens);
        assert!(restored.contains("`sodium-fabric`"));
        assert!(restored.contains("[百科](https://example.com/wiki)"));
        assert!(restored.contains("```toml\nname = \"Sodium\"\n```"));
        assert!(restored.contains("https://modrinth.com/mod/sodium"));
    }

    #[test]
    fn html_tokenizer_skips_code_and_preserves_tags() {
        let html = "<p>Hello <code>world_id</code> and <a href=\"https://a.example\">Docs</a></p>";
        let tokens = tokenize_html(html);
        let translatable: Vec<&str> = tokens
            .iter()
            .filter_map(|t| match t {
                HtmlToken::Text(s) if is_meaningful_text(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(translatable, vec!["Hello ", " and ", "Docs"]);
    }

    #[test]
    fn parses_bing_and_google_json_responses() {
        let bing_json = r#"[{"translations":[{"text":"你好世界","to":"zh-Hans"}]}]"#;
        assert_eq!(parse_bing_response(bing_json).unwrap(), "你好世界");

        let google_json =
            r#"[[["你好","Hello",null,null,10],["世界"," world",null,null,10]],null,"en"]"#;
        assert_eq!(parse_google_response(google_json).unwrap(), "你好世界");

        assert!(parse_bing_response(r#"[{"translations":[]}]"#).is_err());
        assert!(parse_google_response(r#"[[]]"#).is_err());

        let bili_json = r#"{"choices":[{"message":{"content":"<think>reasoning</think>\n优化渲染性能的模组"}}]}"#;
        assert_eq!(
            parse_bilibili_response(bili_json).unwrap(),
            "优化渲染性能的模组"
        );
        assert!(parse_bilibili_response(r#"{"choices":[]}"#).is_err());
    }

    #[test]
    fn marker_join_and_split_round_trip() {
        let joined = join_with_markers(&["First", "Second", "Third"]);
        let split = split_by_markers(&joined, 3).unwrap();
        assert_eq!(
            split.iter().map(|s| s.trim()).collect::<Vec<_>>(),
            vec!["First", "Second", "Third"]
        );
    }

    #[tokio::test]
    async fn bing_translatetext_sends_json_string_array_without_auth_token() {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut buf = Vec::with_capacity(2048);
            let mut chunk = [0u8; 1024];
            loop {
                let n = socket.read(&mut chunk).unwrap();
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf);
                if let Some(head_end) = text.find("\r\n\r\n") {
                    let len = text[..head_end]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    if buf.len() >= head_end + 4 + len {
                        break;
                    }
                }
            }
            let reply_body = r#"[{"translations":[{"text":"查看物品和食谱","to":"zh-Hans"}]}]"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply_body}",
                reply_body.len()
            );
            socket.write_all(reply.as_bytes()).unwrap();
            let _ = socket.shutdown(std::net::Shutdown::Both);
            String::from_utf8_lossy(&buf).into_owned()
        });

        let client = Client::builder().no_proxy().build().unwrap();
        let endpoint = format!("http://{addr}/translate/translatetext");
        let out = translate_bing_to_url(&client, &endpoint, "View Items and Recipes", "zh-CN")
            .await
            .unwrap();
        assert_eq!(out, "查看物品和食谱");

        let request = server.join().unwrap();
        assert!(
            request.starts_with("POST /translate/translatetext?from=&to=zh-Hans "),
            "{request}"
        );
        assert!(
            request.ends_with(r#"["View Items and Recipes"]"#),
            "{request}"
        );
        assert!(
            !request.to_ascii_lowercase().contains("authorization:"),
            "{request}"
        );
    }

    #[test]
    fn format_error_chain_surfaces_nested_causes() {
        use std::fmt;

        #[derive(Debug)]
        struct Outer(std::io::Error);
        impl fmt::Display for Outer {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("request failed")
            }
        }
        impl std::error::Error for Outer {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }

        let err = Outer(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "connection reset by peer",
        ));
        let formatted = format_error_chain(&err);
        assert!(formatted.contains("request failed"), "{formatted}");
        assert!(
            formatted.contains("connection reset by peer"),
            "{formatted}"
        );
    }
}
