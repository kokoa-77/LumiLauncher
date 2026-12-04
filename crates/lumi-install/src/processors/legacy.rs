//! 1.5.2–1.12.2 旧版 Forge 安装器（`install_profile.json` v1 `install` + `versionInfo`）兼容安装路径。

use std::io::Read;
use std::path::Path;

use futures_util::{StreamExt, stream};
use reqwest::Client;
use serde_json::Value;

use super::super::InstallError;
use super::super::vanilla::{library_fallback_urls, normalize_library_repo_url, run_blocking};
use super::{
    InstallerSource, LegacyInstallProfile, LoaderContext, build_receipt, io_error, open_zip,
    read_entry, receipt_path,
};
use lumi_foundation::fs::{safe_join, write_atomic, write_json_atomic};
use lumi_meta::{MavenCoord, VersionJson};
use lumi_net::{DownloadError, sha1_file};

pub(super) struct LegacyLibProbe {
    pub(super) index: usize,
    pub(super) rel: String,
    pub(super) candidates: Vec<String>,
}

struct ProbedLibMeta {
    url: String,
    sha1: Option<String>,
    size: Option<u64>,
}

/// 将 1.5.2–1.12.2 旧版 Forge 安装器的 `versionInfo` 规整为标准 `VersionJson` 骨架：
/// - 统一改写 `id`、`inheritsFrom`（1.7.10 等早期安装器缺省）与 `jar`
/// - 剔除 `clientreq: false` 服务端专用库
/// - 将内嵌 universal jar 锚定为本地 `downloads.artifact`（空 URL + 实测 SHA-1/size）
/// - 为其余无 `downloads` 的库提取官方 HTTPS 候选仓库列表供校验补充
pub(super) fn build_legacy_version_json_skeleton(
    id: &str,
    mc: &str,
    universal_coord_str: &str,
    universal_rel: &str,
    universal_sha1: &str,
    universal_size: u64,
    mut version_info: Value,
) -> Result<(Value, Vec<LegacyLibProbe>), InstallError> {
    let obj = version_info.as_object_mut().ok_or_else(|| {
        InstallError::Installer("旧版 Forge 安装器 versionInfo 不是对象".to_owned())
    })?;
    obj.insert("id".to_owned(), Value::String(id.to_owned()));
    let needs_inherits = obj
        .get("inheritsFrom")
        .and_then(Value::as_str)
        .is_none_or(|s| s.trim().is_empty());
    if needs_inherits {
        obj.insert("inheritsFrom".to_owned(), Value::String(mc.to_owned()));
    }
    let needs_jar = obj
        .get("jar")
        .and_then(Value::as_str)
        .is_none_or(|s| s.trim().is_empty());
    if needs_jar {
        obj.insert("jar".to_owned(), Value::String(mc.to_owned()));
    }

    let raw_libs = obj
        .get_mut("libraries")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| InstallError::Installer("旧版 Forge 安装器缺少 libraries".to_owned()))?;

    let mut kept = Vec::with_capacity(raw_libs.len() + 1);
    let mut probes = Vec::new();
    let mut saw_universal = false;

    for mut lib in std::mem::take(raw_libs) {
        if lib.get("clientreq").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let Some(lib_obj) = lib.as_object_mut() else {
            continue;
        };
        let name = lib_obj
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let coord_path = MavenCoord::parse(&name).map(|c| c.path());

        lib_obj.remove("serverreq");
        lib_obj.remove("clientreq");
        lib_obj.remove("checksums");

        if coord_path.as_deref() == Some(universal_rel) {
            saw_universal = true;
            lib_obj.remove("url");
            lib_obj.insert(
                "downloads".to_owned(),
                serde_json::json!({
                    "artifact": {
                        "path": universal_rel,
                        "url": "",
                        "sha1": universal_sha1,
                        "size": universal_size
                    }
                }),
            );
            kept.push(lib);
            continue;
        }

        let has_artifact_url = lib_obj
            .get("downloads")
            .and_then(|d| d.get("artifact"))
            .and_then(|a| a.get("url"))
            .and_then(Value::as_str)
            .is_some_and(|u| !u.is_empty());
        if has_artifact_url {
            if let Some(url_val) = lib_obj
                .get_mut("downloads")
                .and_then(|d| d.get_mut("artifact"))
                .and_then(|a| a.get_mut("url"))
                && let Some(raw_url) = url_val.as_str()
            {
                let upgraded = normalize_library_repo_url(raw_url);
                *url_val = Value::String(upgraded);
            }
            kept.push(lib);
            continue;
        }

        if let Some(rel) = coord_path {
            let declared = lib_obj
                .remove("url")
                .and_then(|v| v.as_str().map(str::to_owned));
            let candidates = library_fallback_urls(declared.as_deref(), &rel);
            let primary_base = declared
                .as_deref()
                .map(normalize_library_repo_url)
                .unwrap_or_else(|| "https://libraries.minecraft.net".to_owned());
            // 暂写规范化顶层 `url`，待下文联网探测确认后才固化 `downloads.artifact`；
            // 若某个库探测失败则保留顶层 `url`，让下游 `vanilla::main_file` 走三官方源候选回退。
            lib_obj.insert("url".to_owned(), Value::String(primary_base));
            let idx = kept.len();
            kept.push(lib);
            probes.push(LegacyLibProbe {
                index: idx,
                rel,
                candidates,
            });
        } else {
            kept.push(lib);
        }
    }

    if !saw_universal {
        kept.insert(
            0,
            serde_json::json!({
                "name": universal_coord_str,
                "downloads": {
                    "artifact": {
                        "path": universal_rel,
                        "url": "",
                        "sha1": universal_sha1,
                        "size": universal_size
                    }
                }
            }),
        );
        for probe in &mut probes {
            probe.index += 1;
        }
    }

    *raw_libs = kept;
    Ok((version_info, probes))
}

async fn probe_official_library_meta(
    client: &Client,
    candidates: &[String],
) -> Option<ProbedLibMeta> {
    for url in candidates {
        let sha1_url = format!("{url}.sha1");
        if let Ok(resp) = client.get(&sha1_url).send().await
            && resp.status().is_success()
            && let Ok(bytes) = resp.bytes().await
        {
            let text = String::from_utf8_lossy(&bytes);
            if let Some(hash) = text
                .split_whitespace()
                .next()
                .map(str::to_ascii_lowercase)
                .filter(|h| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                let size = head_content_length(client, url).await;
                return Some(ProbedLibMeta {
                    url: url.clone(),
                    sha1: Some(hash),
                    size,
                });
            }
        }
        if let Some(size) = head_content_length(client, url).await {
            return Some(ProbedLibMeta {
                url: url.clone(),
                sha1: None,
                size: Some(size),
            });
        }
    }
    None
}

async fn head_content_length(client: &Client, url: &str) -> Option<u64> {
    client
        .head(url)
        .send()
        .await
        .ok()
        .filter(|r| r.status().is_success())
        .and_then(|r| {
            r.headers()
                .get(reqwest::header::CONTENT_LENGTH)?
                .to_str()
                .ok()?
                .parse::<u64>()
                .ok()
        })
        .filter(|size| *size > 0)
}

pub(super) async fn install_legacy_forge(
    ctx: &LoaderContext<'_>,
    src: &InstallerSource,
    installer: &Path,
    installer_sha1: String,
    legacy: LegacyInstallProfile,
) -> Result<String, InstallError> {
    let id = src.expected_id.clone();
    if legacy.install.minecraft != src.game_version {
        return Err(InstallError::Installer(format!(
            "安装器对应的游戏版本是 {}，不是 {}",
            legacy.install.minecraft, src.game_version
        )));
    }
    let coord = MavenCoord::parse(&legacy.install.path).ok_or_else(|| {
        InstallError::Installer(format!("无法识别的库坐标：{}", legacy.install.path))
    })?;
    let universal_rel = coord.path();
    let universal_dest = ctx.game.library(&universal_rel)?;
    let entry_name = legacy.install.file_path.trim_start_matches('/').to_owned();
    let maven_fallback = format!("maven/{universal_rel}");
    let maven_dir = ctx.game.libraries();
    {
        let installer = installer.to_path_buf();
        let dest = universal_dest.clone();
        let maven_dir = maven_dir.clone();
        run_blocking(move || {
            let mut archive = open_zip(&installer)?;
            let bytes = read_entry(&mut archive, &installer, &entry_name)
                .or_else(|_| read_entry(&mut archive, &installer, &maven_fallback))?;
            write_atomic(&dest, &bytes)?;
            // 同步提取旧版 Forge 安装器 `maven/` 下全部内嵌依赖 Jar，避免遇到首个库即中止
            for idx in 0..archive.len() {
                let mut entry = match archive.by_index(idx) {
                    Ok(e) => e,
                    Err(_) => continue,
                };
                if entry.is_dir() {
                    continue;
                }
                let name = lumi_foundation::zip_name::decode_entry_name(entry.name_raw());
                let Some(rel) = name.strip_prefix("maven/") else {
                    continue;
                };
                if rel.is_empty() || !rel.ends_with(".jar") {
                    continue;
                }
                let Ok(target) = safe_join(&maven_dir, rel) else {
                    continue;
                };
                if target == dest || target.is_file() {
                    continue;
                }
                let mut extra = Vec::new();
                if entry.read_to_end(&mut extra).is_ok() && !extra.is_empty() {
                    let _ = write_atomic(&target, &extra);
                }
            }
            Ok(())
        })
        .await?;
    }

    let universal_size = tokio::fs::metadata(&universal_dest)
        .await
        .map_err(|source| io_error(&universal_dest, source))?
        .len();
    let universal_sha1 = sha1_file(&universal_dest)
        .await
        .map_err(|source| io_error(&universal_dest, source))?;

    let (mut json, probes) = build_legacy_version_json_skeleton(
        &id,
        &src.game_version,
        &legacy.install.path,
        &universal_rel,
        &universal_sha1,
        universal_size,
        legacy.version_info,
    )?;

    let enriched: Vec<(usize, String, Option<ProbedLibMeta>)> = stream::iter(probes)
        .map(|probe| async move {
            let found = probe_official_library_meta(ctx.client, &probe.candidates).await;
            (probe.index, probe.rel, found)
        })
        .buffer_unordered(8)
        .collect()
        .await;
    if ctx.cancel.is_cancelled() {
        return Err(DownloadError::Cancelled.into());
    }
    if let Some(libs) = json.get_mut("libraries").and_then(Value::as_array_mut) {
        for (idx, rel, found) in enriched {
            if let Some(meta) = found
                && let Some(lib_obj) = libs.get_mut(idx).and_then(Value::as_object_mut)
            {
                lib_obj.remove("url");
                let mut artifact = serde_json::Map::from_iter([
                    ("path".to_owned(), Value::String(rel)),
                    ("url".to_owned(), Value::String(meta.url)),
                ]);
                if let Some(sha1) = meta.sha1 {
                    artifact.insert("sha1".to_owned(), Value::String(sha1));
                }
                if let Some(size) = meta.size {
                    artifact.insert("size".to_owned(), Value::from(size));
                }
                lib_obj.insert(
                    "downloads".to_owned(),
                    serde_json::json!({ "artifact": Value::Object(artifact) }),
                );
            }
        }
    }

    let normalized_bytes = serde_json::to_vec_pretty(&json)
        .map_err(|e| InstallError::Installer(format!("生成版本描述失败：{e}")))?;
    VersionJson::parse(&id, &normalized_bytes)?;
    write_atomic(&ctx.game.version_json(&id)?, &normalized_bytes)?;

    let receipt = build_receipt(ctx.game, installer_sha1, &[universal_dest]).await?;
    write_json_atomic(&receipt_path(ctx.game, &id)?, &receipt)?;
    if let Err(error) = tokio::fs::remove_dir_all(ctx.work_dir).await {
        tracing::warn!(%error, dir = %ctx.work_dir.display(), "清理临时目录失败");
    }
    tracing::info!(version = %id, "旧版 Forge 安装完成");
    Ok(id)
}
