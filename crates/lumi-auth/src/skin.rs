//! 皮肤图片：检查尺寸、认体型（经典 / 纤细）、按内容的 SHA-256 存进 `skins/`。
//!
//! 皮肤文件很小（64×64 的 PNG 一般几 KB），存在应用数据目录，换游戏目录也还在。

use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use image::{ImageFormat, RgbaImage};
use reqwest::header::ACCEPT;
use reqwest::{Response, StatusCode, Url};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use lumi_foundation::fs::{AtomicWriteError, write_atomic};

/// 官方 Mojang 玩家公开档案接口（仅按 UUID 读取只读皮肤贴图地址，不附带用户凭据）。
pub const OFFICIAL_PROFILE_ORIGIN: &str = "https://sessionserver.mojang.com";
/// 官方 Minecraft 材质服务器域名。
pub const OFFICIAL_TEXTURE_HOST: &str = "textures.minecraft.net";
/// 皮肤文件最多多少字节（正常的几 KB，留足余量；再大就不是皮肤了）
pub const MAX_SKIN_BYTES: usize = 256 * 1024;
const MAX_PROFILE_RESPONSE_BYTES: usize = 64 * 1024;
const PLAYER_SKIN_TIMEOUT: Duration = Duration::from_secs(8);

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// 人物体型：经典（Steve，手臂 4 像素宽）、纤细（Alex，手臂 3 像素宽）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum SkinModel {
    #[default]
    Classic,
    Slim,
}

/// 存好的一张皮肤。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Skin {
    /// 文件内容的 SHA-256（十六进制小写），也是 `skins/` 里的文件名
    pub hash: String,
    pub model: SkinModel,
}

#[derive(Debug, thiserror::Error)]
pub enum SkinError {
    #[error("皮肤文件太大了，正常的皮肤只有几 KB")]
    TooLarge,
    #[error("不是 PNG 图片，皮肤要是 PNG 格式")]
    NotPng,
    #[error("皮肤图片要是 64×64 或 64×32 的，这张是 {0}×{1}")]
    Size(u32, u32),
    #[error("保存皮肤失败")]
    Write(#[from] AtomicWriteError),
}

/// 检查是不是一张能用的皮肤，返回猜出来的体型。
///
/// 先从 PNG 文件头读宽高，对了才真正解码（防止一张超大的图片把内存吃光）。
pub fn check(bytes: &[u8]) -> Result<SkinModel, SkinError> {
    if bytes.len() > MAX_SKIN_BYTES {
        return Err(SkinError::TooLarge);
    }
    let (width, height) = png_size(bytes).ok_or(SkinError::NotPng)?;
    if !matches!((width, height), (64, 64) | (64, 32)) {
        return Err(SkinError::Size(width, height));
    }
    let image = image::load_from_memory_with_format(bytes, ImageFormat::Png)
        .map_err(|_| SkinError::NotPng)?
        .to_rgba8();
    Ok(guess_model(&image))
}

/// 检查是不是一张官方披风贴图（PNG 且宽高在官方披风范围内）。
pub fn check_cape(bytes: &[u8]) -> Result<(), SkinError> {
    if bytes.len() > MAX_SKIN_BYTES {
        return Err(SkinError::TooLarge);
    }
    let (width, height) = png_size(bytes).ok_or(SkinError::NotPng)?;
    if !(64..=512).contains(&width) || !(32..=256).contains(&height) {
        return Err(SkinError::Size(width, height));
    }
    image::load_from_memory_with_format(bytes, ImageFormat::Png).map_err(|_| SkinError::NotPng)?;
    Ok(())
}

/// 清理 `skins/` 中已无任何账户引用的孤儿贴图缓存。
pub fn gc_unused(dir: &Path, keep_hashes: &std::collections::HashSet<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("png") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if stem.len() != 64 || !stem.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let lower = stem.to_ascii_lowercase();
        let recently_written = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| std::time::SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age < std::time::Duration::from_secs(60));
        if !recently_written
            && !keep_hashes.contains(&lower)
            && let Err(error) = std::fs::remove_file(&path)
        {
            tracing::warn!(%error, path = %path.display(), "清理孤儿皮肤或披风缓存失败");
        }
    }
}

/// PNG 文件头（IHDR）里的宽高
fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if !bytes.starts_with(PNG_SIGNATURE) || bytes.get(12..16) != Some(b"IHDR") {
        return None;
    }
    let width = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
    let height = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
    Some((width, height))
}

/// 认体型：纤细的手臂只有 3 像素宽，右臂背面右边那两列（x = 54、55，y = 20..32）是空的。
/// 64×32 的老格式只有经典体型。
fn guess_model(image: &RgbaImage) -> SkinModel {
    if image.height() < 64 {
        return SkinModel::Classic;
    }
    let empty = (54..56).all(|x| (20..32).all(|y| image.get_pixel(x, y).0[3] == 0));
    if empty {
        SkinModel::Slim
    } else {
        SkinModel::Classic
    }
}

/// 文件内容的 SHA-256（十六进制小写）
pub fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 存进 `skins/`（已经有同样内容的就不再写），返回哈希。调用前先 [`check`]。
pub fn save(dir: &Path, bytes: &[u8]) -> Result<String, SkinError> {
    let hash = hash(bytes);
    let path = dir.join(format!("{hash}.png"));
    if !path.is_file() {
        write_atomic(&path, bytes)?;
    }
    Ok(hash)
}

/// `skins/` 里这张皮肤的位置。哈希不是 64 位十六进制时返回 `None`（不让外面传进来的值拼出别的路径）
pub fn path_of(dir: &Path, hash: &str) -> Option<PathBuf> {
    let valid = hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit());
    valid.then(|| dir.join(format!("{}.png", hash.to_ascii_lowercase())))
}

/// 读出存好的皮肤（文件被删了返回 `None`）
pub fn read(dir: &Path, hash: &str) -> Option<Vec<u8>> {
    let path = path_of(dir, hash)?;
    match std::fs::read(&path) {
        Ok(bytes) => Some(bytes),
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(%error, path = %path.display(), "读皮肤文件失败");
            }
            None
        }
    }
}

/// 给界面画人物用：`data:image/png;base64,…`（皮肤很小，直接给内容，不给路径）
pub fn data_url(bytes: &[u8]) -> String {
    format!("data:image/png;base64,{}", STANDARD.encode(bytes))
}

/// 角色资料里的 `textures` 属性（base64 的 JSON）→ 皮肤地址和体型。没有皮肤返回 `None`
pub fn parse_textures(value: &str) -> Option<(String, SkinModel)> {
    #[derive(Deserialize)]
    struct Payload {
        #[serde(default)]
        textures: Textures,
    }
    #[derive(Deserialize, Default)]
    struct Textures {
        #[serde(rename = "SKIN")]
        skin: Option<Texture>,
    }
    #[derive(Deserialize)]
    struct Texture {
        url: String,
        #[serde(default)]
        metadata: Option<Metadata>,
    }
    #[derive(Deserialize)]
    struct Metadata {
        model: Option<String>,
    }
    let json = STANDARD.decode(value.trim()).ok()?;
    let payload: Payload = serde_json::from_slice(&json).ok()?;
    let skin = payload.textures.skin?;
    let model = match skin.metadata.and_then(|m| m.model).as_deref() {
        Some("slim") => SkinModel::Slim,
        _ => SkinModel::Classic,
    };
    Some((skin.url, model))
}

/// 解码前端上传的 PNG Base64 数据 URL（支持可选 `data:image/png;base64,` 前缀），
/// 严格校验大小上限与 PNG 文件头魔数。
pub fn decode_png_base64(input: &str, max_bytes: usize) -> Result<Vec<u8>, SkinError> {
    let trimmed = input.trim();
    let raw = trimmed
        .strip_prefix("data:image/png;base64,")
        .unwrap_or(trimmed);
    let compact: String = raw.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if (compact.len() / 4) * 3 > max_bytes.saturating_add(3) {
        return Err(SkinError::TooLarge);
    }
    let decoded = STANDARD.decode(compact).map_err(|_| SkinError::NotPng)?;
    if decoded.len() > max_bytes {
        return Err(SkinError::TooLarge);
    }
    if !decoded.starts_with(PNG_SIGNATURE) {
        return Err(SkinError::NotPng);
    }
    Ok(decoded)
}

/// 下载并缓存 Mojang 官方皮肤与披风贴图。
/// 仅允许 `textures.minecraft.net/texture/...` 且强制升级 HTTPS，绝不发送任何凭据。
pub async fn cache_profile_assets(
    client: &reqwest::Client,
    profile: &super::microsoft::MinecraftProfile,
    directory: &Path,
) -> (Option<Skin>, Option<Vec<super::accounts::AccountCape>>) {
    let skin = match profile.skin_url.as_deref() {
        Some(raw_url) => download_official_texture(client, raw_url)
            .await
            .and_then(|bytes| {
                check(&bytes).ok()?;
                let hash = save(directory, &bytes).ok()?;
                let model = if profile.slim {
                    SkinModel::Slim
                } else {
                    SkinModel::Classic
                };
                Some(Skin { hash, model })
            }),
        None => None,
    };

    let mut capes = Vec::with_capacity(profile.capes.len());
    let mut cape_failed = false;
    for cape in &profile.capes {
        let Some(bytes) = download_official_texture(client, &cape.url).await else {
            cape_failed = true;
            break;
        };
        if check_cape(&bytes).is_err() {
            cape_failed = true;
            break;
        }
        let Ok(hash) = save(directory, &bytes) else {
            cape_failed = true;
            break;
        };
        capes.push(super::accounts::AccountCape {
            id: cape.id.clone(),
            alias: cape.alias.clone(),
            hash,
            active: cape.active,
        });
    }
    let capes_opt = if profile.capes.is_empty() {
        Some(Vec::new())
    } else if cape_failed {
        None
    } else {
        Some(capes)
    };
    (skin, capes_opt)
}

/// 按正版 UUID 从官方 Mojang 档案与材质服务器按需拉取玩家皮肤（返回 `data:image/png;base64,...`）。
///
/// 安全约束：仅请求写死官方域名，拒绝重定向、限制响应字节数并校验 PNG 合法性，失败返回 `None`。
pub async fn fetch_official_player_skin_data_url(
    client: &reqwest::Client,
    uuid: Uuid,
) -> Option<String> {
    fetch_official_player_skin_at(
        client,
        OFFICIAL_PROFILE_ORIGIN,
        OFFICIAL_TEXTURE_HOST,
        true,
        uuid,
        PLAYER_SKIN_TIMEOUT,
    )
    .await
}

async fn fetch_official_player_skin_at(
    client: &reqwest::Client,
    profile_origin: &str,
    expected_texture_host: &str,
    force_https: bool,
    uuid: Uuid,
    timeout: Duration,
) -> Option<String> {
    #[derive(Deserialize)]
    struct ProfilePayload {
        #[serde(default)]
        properties: Vec<ProfileProperty>,
    }
    #[derive(Deserialize)]
    struct ProfileProperty {
        name: String,
        value: String,
    }

    if uuid.is_nil() {
        return None;
    }
    let mut url = Url::parse(profile_origin).ok()?;
    url.set_path(&format!("/session/minecraft/profile/{}", uuid.simple()));
    url.set_query(None);
    url.set_fragment(None);

    let body = fetch_same_origin_bytes(
        client,
        &url,
        Some("application/json"),
        MAX_PROFILE_RESPONSE_BYTES,
        timeout,
    )
    .await?;
    let payload: ProfilePayload = serde_json::from_slice(&body).ok()?;
    let textures_value = payload
        .properties
        .into_iter()
        .find(|prop| prop.name == "textures")?
        .value;
    let (skin_url, _model) = parse_textures(&textures_value)?;
    let bytes = download_official_texture_at(
        client,
        &skin_url,
        expected_texture_host,
        force_https,
        timeout,
    )
    .await?;
    check(&bytes).ok()?;
    Some(data_url(&bytes))
}

async fn download_official_texture(client: &reqwest::Client, raw_url: &str) -> Option<Vec<u8>> {
    download_official_texture_at(
        client,
        raw_url,
        OFFICIAL_TEXTURE_HOST,
        true,
        PLAYER_SKIN_TIMEOUT,
    )
    .await
}

async fn download_official_texture_at(
    client: &reqwest::Client,
    raw_url: &str,
    expected_host: &str,
    force_https: bool,
    timeout: Duration,
) -> Option<Vec<u8>> {
    let mut url = Url::parse(raw_url).ok()?;
    if url.host_str() != Some(expected_host)
        || !url.username().is_empty()
        || url.password().is_some()
        || !url.path().starts_with("/texture/")
    {
        return None;
    }
    if force_https {
        if url.port().is_some() {
            return None;
        }
        url.set_scheme("https").ok()?;
    } else if url.scheme() != "http" && url.scheme() != "https" {
        return None;
    }
    fetch_same_origin_bytes(client, &url, None, MAX_SKIN_BYTES, timeout).await
}

async fn fetch_same_origin_bytes(
    client: &reqwest::Client,
    url: &Url,
    accept: Option<&str>,
    max_bytes: usize,
    timeout: Duration,
) -> Option<Vec<u8>> {
    let mut req = client.get(url.clone());
    if let Some(header_value) = accept {
        req = req.header(ACCEPT, header_value);
    }
    let response = match tokio::time::timeout(timeout, req.send()).await {
        Ok(Ok(res)) => res,
        Ok(Err(err)) => {
            tracing::debug!(%err, host = ?url.host_str(), "拉取官方玩家材质请求失败");
            return None;
        }
        Err(_) => {
            tracing::debug!(host = ?url.host_str(), "拉取官方玩家材质请求超时");
            return None;
        }
    };
    if !ensure_same_origin(url, &response) {
        tracing::debug!(
            status = response.status().as_u16(),
            "官方玩家材质接口返回重定向或跨域响应，已拒绝"
        );
        return None;
    }
    if response.status() != StatusCode::OK {
        return None;
    }
    read_bounded_response(response, max_bytes, timeout).await
}

fn ensure_same_origin(expected: &Url, response: &Response) -> bool {
    if response.status().is_redirection() {
        return false;
    }
    let actual = response.url();
    let same_host = match (expected.host_str(), actual.host_str()) {
        (Some(lhs), Some(rhs)) => lhs.eq_ignore_ascii_case(rhs),
        _ => false,
    };
    actual.scheme() == expected.scheme()
        && same_host
        && actual.port_or_known_default() == expected.port_or_known_default()
}

async fn read_bounded_response(
    mut response: Response,
    max_bytes: usize,
    timeout: Duration,
) -> Option<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|len| len > max_bytes as u64)
    {
        return None;
    }
    tokio::time::timeout(timeout, async move {
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if bytes.len().saturating_add(chunk.len()) > max_bytes {
                return None;
            }
            bytes.extend_from_slice(&chunk);
        }
        Some(bytes)
    })
    .await
    .ok()?
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 做一张测试用的皮肤：整张填满（经典），`slim` 时把右臂背面右边两列挖空
    pub(crate) fn sample_png(width: u32, height: u32, slim: bool) -> Vec<u8> {
        let mut image = RgbaImage::from_pixel(width, height, image::Rgba([120, 80, 40, 255]));
        if slim {
            for x in 54..56 {
                for y in 20..32 {
                    image.put_pixel(x, y, image::Rgba([0, 0, 0, 0]));
                }
            }
        }
        let mut out = std::io::Cursor::new(Vec::new());
        image
            .write_to(&mut out, ImageFormat::Png)
            .unwrap_or_else(|e| panic!("写 PNG 失败：{e}"));
        out.into_inner()
    }

    #[test]
    fn accepts_both_sizes_and_guesses_the_model() {
        assert_eq!(
            check(&sample_png(64, 64, false)).ok(),
            Some(SkinModel::Classic)
        );
        assert_eq!(check(&sample_png(64, 64, true)).ok(), Some(SkinModel::Slim));
        assert_eq!(
            check(&sample_png(64, 32, false)).ok(),
            Some(SkinModel::Classic)
        );
    }

    #[test]
    fn rejects_wrong_sizes_and_non_png() {
        assert!(matches!(
            check(&sample_png(128, 128, false)),
            Err(SkinError::Size(128, 128))
        ));
        assert!(matches!(check(b"not a png"), Err(SkinError::NotPng)));
        assert!(matches!(
            check(&vec![0u8; MAX_SKIN_BYTES + 1]),
            Err(SkinError::TooLarge)
        ));
    }

    #[test]
    fn saves_by_hash_and_refuses_odd_names() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let png = sample_png(64, 64, false);
        let saved = save(dir.path(), &png).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(saved.len(), 64);
        assert_eq!(read(dir.path(), &saved), Some(png));
        assert!(path_of(dir.path(), "../../evil").is_none());
        assert!(path_of(dir.path(), &"g".repeat(64)).is_none());
    }

    #[test]
    fn reads_textures_property() {
        let json = r#"{"timestamp":1,"profileId":"x","profileName":"Alex",
            "textures":{"SKIN":{"url":"https://textures.minecraft.net/texture/abc","metadata":{"model":"slim"}}}}"#;
        let value = STANDARD.encode(json);
        assert_eq!(
            parse_textures(&value),
            Some((
                "https://textures.minecraft.net/texture/abc".to_owned(),
                SkinModel::Slim
            ))
        );
        let empty = STANDARD.encode(r#"{"textures":{}}"#);
        assert_eq!(parse_textures(&empty), None);
    }

    #[test]
    fn validates_capes_and_gcs_unused_assets() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let cape_png = sample_png(64, 32, false);
        assert!(check_cape(&cape_png).is_ok());
        assert!(matches!(
            check_cape(&sample_png(32, 32, false)),
            Err(SkinError::Size(32, 32))
        ));
        let keep_hash = save(dir.path(), &cape_png).unwrap_or_else(|e| panic!("{e}"));
        let dead_hash = "0".repeat(64);
        let dead_path = dir.path().join(format!("{dead_hash}.png"));
        std::fs::write(&dead_path, b"stale").unwrap();
        let expired = std::time::SystemTime::now() - std::time::Duration::from_secs(120);
        std::fs::File::options()
            .write(true)
            .open(&dead_path)
            .unwrap()
            .set_modified(expired)
            .unwrap();
        let recent_dead_hash = "1".repeat(64);
        let recent_dead_path = dir.path().join(format!("{recent_dead_hash}.png"));
        std::fs::write(&recent_dead_path, b"recent").unwrap();
        std::fs::write(dir.path().join("notes.txt"), b"keep-non-png").unwrap();

        let keep = std::collections::HashSet::from([keep_hash.clone()]);
        gc_unused(dir.path(), &keep);

        assert!(path_of(dir.path(), &keep_hash).unwrap().is_file());
        assert!(!path_of(dir.path(), &dead_hash).unwrap().exists());
        assert!(path_of(dir.path(), &recent_dead_hash).unwrap().is_file());
        assert!(dir.path().join("notes.txt").is_file());
    }

    async fn spawn_mock_skin_server(
        build_routes: impl FnOnce(&str) -> std::collections::HashMap<String, (u16, String, Vec<u8>)>,
        hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) -> (String, tokio_util::sync::CancellationToken) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("绑定测试监听端口");
        let addr = listener.local_addr().expect("读取本地监听地址");
        let origin = format!("http://{addr}");
        let routes = std::sync::Arc::new(build_routes(&origin));
        let cancel = tokio_util::sync::CancellationToken::new();
        let loop_cancel = cancel.clone();

        tokio::spawn(async move {
            loop {
                let accepted = tokio::select! {
                    biased;
                    () = loop_cancel.cancelled() => return,
                    res = listener.accept() => res,
                };
                let Ok((stream, _)) = accepted else {
                    return;
                };
                let routes = std::sync::Arc::clone(&routes);
                let hits = std::sync::Arc::clone(&hits);
                tokio::spawn(async move {
                    hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let mut reader = BufReader::new(stream);
                    let mut req_line = String::new();
                    if reader.read_line(&mut req_line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                            break;
                        }
                        if line == "\r\n" || line == "\n" {
                            break;
                        }
                    }
                    let target = req_line.split_whitespace().nth(1).unwrap_or("");
                    let reply = routes.get(target).cloned();
                    let mut stream = reader.into_inner();
                    let raw = match reply {
                        Some((code @ (301 | 302 | 307 | 308), loc, _)) => format!(
                            "HTTP/1.1 {code} Redirect\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        )
                        .into_bytes(),
                        Some((code, ctype, body)) => {
                            let mut head = format!(
                                "HTTP/1.1 {code} Status\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            )
                            .into_bytes();
                            head.extend_from_slice(&body);
                            head
                        }
                        None => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
                    };
                    let _ = stream.write_all(&raw).await;
                });
            }
        });

        (origin, cancel)
    }

    fn test_skin_client() -> reqwest::Client {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("构造测试 HTTP 客户端")
    }

    fn encoded_textures_profile(skin_url: Option<&str>) -> Vec<u8> {
        let payload = match skin_url {
            Some(url) => serde_json::json!({
                "textures": {
                    "SKIN": { "url": url }
                }
            }),
            None => serde_json::json!({ "textures": {} }),
        };
        let b64 = STANDARD.encode(payload.to_string());
        serde_json::json!({
            "properties": [
                { "name": "textures", "value": b64 }
            ]
        })
        .to_string()
        .into_bytes()
    }

    #[tokio::test]
    async fn fetches_official_player_skin_and_enforces_origin_redirect_size_and_png_bounds() {
        assert_eq!(OFFICIAL_PROFILE_ORIGIN, "https://sessionserver.mojang.com");
        assert_eq!(OFFICIAL_TEXTURE_HOST, "textures.minecraft.net");

        let client = test_skin_client();
        let valid_png = sample_png(64, 64, false);
        let huge_png = sample_png(128, 128, false);

        let u_ok = Uuid::from_u128(0x1111_2222_3333_4444_8000_0000_0000_0001);
        let u_204 = Uuid::from_u128(0x1111_2222_3333_4444_8000_0000_0000_0002);
        let u_404 = Uuid::from_u128(0x1111_2222_3333_4444_8000_0000_0000_0003);
        let u_empty_tex = Uuid::from_u128(0x1111_2222_3333_4444_8000_0000_0000_0004);
        let u_prof_redir = Uuid::from_u128(0x1111_2222_3333_4444_8000_0000_0000_0005);
        let u_prof_huge = Uuid::from_u128(0x1111_2222_3333_4444_8000_0000_0000_0006);
        let u_bad_host = Uuid::from_u128(0x1111_2222_3333_4444_8000_0000_0000_0007);
        let u_bad_path = Uuid::from_u128(0x1111_2222_3333_4444_8000_0000_0000_0008);
        let u_tex_redir = Uuid::from_u128(0x1111_2222_3333_4444_8000_0000_0000_0009);
        let u_tex_not_png = Uuid::from_u128(0x1111_2222_3333_4444_8000_0000_0000_000A);
        let u_tex_bad_dim = Uuid::from_u128(0x1111_2222_3333_4444_8000_0000_0000_000B);
        let u_tex_oversize = Uuid::from_u128(0x1111_2222_3333_4444_8000_0000_0000_000C);

        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let valid_for_server = valid_png.clone();
        let (origin, cancel) = spawn_mock_skin_server(
            |origin| {
                let mut routes = std::collections::HashMap::new();
                routes.insert(
                    format!("/session/minecraft/profile/{}", u_ok.simple()),
                    (
                        200,
                        "application/json".to_owned(),
                        encoded_textures_profile(Some(&format!("{origin}/texture/abc"))),
                    ),
                );
                routes.insert(
                    "/texture/abc".to_owned(),
                    (200, "image/png".to_owned(), valid_for_server),
                );
                routes.insert(
                    format!("/session/minecraft/profile/{}", u_204.simple()),
                    (204, "application/json".to_owned(), Vec::new()),
                );
                routes.insert(
                    format!("/session/minecraft/profile/{}", u_empty_tex.simple()),
                    (
                        200,
                        "application/json".to_owned(),
                        encoded_textures_profile(None),
                    ),
                );
                routes.insert(
                    format!("/session/minecraft/profile/{}", u_prof_redir.simple()),
                    (302, format!("{origin}/other"), Vec::new()),
                );
                routes.insert(
                    format!("/session/minecraft/profile/{}", u_prof_huge.simple()),
                    (
                        200,
                        "application/json".to_owned(),
                        vec![b' '; MAX_PROFILE_RESPONSE_BYTES + 1],
                    ),
                );
                routes.insert(
                    format!("/session/minecraft/profile/{}", u_bad_host.simple()),
                    (
                        200,
                        "application/json".to_owned(),
                        encoded_textures_profile(Some("http://evil.example/texture/abc")),
                    ),
                );
                routes.insert(
                    format!("/session/minecraft/profile/{}", u_bad_path.simple()),
                    (
                        200,
                        "application/json".to_owned(),
                        encoded_textures_profile(Some(&format!("{origin}/not-texture/abc"))),
                    ),
                );
                routes.insert(
                    format!("/session/minecraft/profile/{}", u_tex_redir.simple()),
                    (
                        200,
                        "application/json".to_owned(),
                        encoded_textures_profile(Some(&format!("{origin}/texture/redir"))),
                    ),
                );
                routes.insert(
                    "/texture/redir".to_owned(),
                    (
                        302,
                        "http://evil.example/texture/abc".to_owned(),
                        Vec::new(),
                    ),
                );
                routes.insert(
                    format!("/session/minecraft/profile/{}", u_tex_not_png.simple()),
                    (
                        200,
                        "application/json".to_owned(),
                        encoded_textures_profile(Some(&format!("{origin}/texture/bad-png"))),
                    ),
                );
                routes.insert(
                    "/texture/bad-png".to_owned(),
                    (200, "text/plain".to_owned(), b"not-a-png".to_vec()),
                );
                routes.insert(
                    format!("/session/minecraft/profile/{}", u_tex_bad_dim.simple()),
                    (
                        200,
                        "application/json".to_owned(),
                        encoded_textures_profile(Some(&format!("{origin}/texture/bad-dim"))),
                    ),
                );
                routes.insert(
                    "/texture/bad-dim".to_owned(),
                    (200, "image/png".to_owned(), huge_png),
                );
                routes.insert(
                    format!("/session/minecraft/profile/{}", u_tex_oversize.simple()),
                    (
                        200,
                        "application/json".to_owned(),
                        encoded_textures_profile(Some(&format!("{origin}/texture/oversize"))),
                    ),
                );
                routes.insert(
                    "/texture/oversize".to_owned(),
                    (200, "image/png".to_owned(), vec![0u8; MAX_SKIN_BYTES + 1]),
                );
                routes
            },
            std::sync::Arc::clone(&hits),
        )
        .await;

        assert_eq!(
            fetch_official_player_skin_at(
                &client,
                &origin,
                "127.0.0.1",
                false,
                Uuid::nil(),
                Duration::from_secs(2),
            )
            .await,
            None
        );
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);

        let url = fetch_official_player_skin_at(
            &client,
            &origin,
            "127.0.0.1",
            false,
            u_ok,
            Duration::from_secs(2),
        )
        .await
        .expect("合法正版档案与贴图应返回 data URL");
        assert!(url.starts_with("data:image/png;base64,"));
        let decoded = STANDARD
            .decode(url.trim_start_matches("data:image/png;base64,"))
            .expect("base64 解码应成功");
        assert_eq!(decoded, valid_png);

        for rejected in [
            u_204,
            u_404,
            u_empty_tex,
            u_prof_redir,
            u_prof_huge,
            u_bad_host,
            u_bad_path,
            u_tex_redir,
            u_tex_not_png,
            u_tex_bad_dim,
            u_tex_oversize,
        ] {
            assert_eq!(
                fetch_official_player_skin_at(
                    &client,
                    &origin,
                    "127.0.0.1",
                    false,
                    rejected,
                    Duration::from_secs(2),
                )
                .await,
                None,
                "异常档案或贴图应被安全拦截：{rejected}"
            );
        }

        cancel.cancel();
    }
}
