//! 资源文件名增强：下载时附加已知中文名前缀，更新时保留本地前后缀。

use lumi_foundation::fs::safe_file_name;

/// 目标文件名最大 UTF-8 字节数（预留实例目录路径与 `.disabled` 后缀余量，防 Windows 260 字符限制）
pub const MAX_FILENAME_BYTES: usize = 200;
/// 中文名前缀最大字符数
pub const MAX_ZH_CHARS: usize = 24;

/// 资源下载与更新时的文件命名策略开关
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileNamingOptions {
    pub append_chinese_name_on_download: bool,
    pub preserve_local_affixes_on_update: bool,
}

impl Default for FileNamingOptions {
    fn default() -> Self {
        Self {
            append_chinese_name_on_download: true,
            preserve_local_affixes_on_update: true,
        }
    }
}

/// 拆分合法的单层 `[标签] 剩余名称` 前缀；标签不可为空或包含括号、路径分隔符，且剩余名称不可为空
fn extract_bracket_prefix(file_name: &str) -> Option<(&str, &str)> {
    let after_open = file_name.strip_prefix('[')?;
    let (prefix, rest) = after_open.split_once("] ")?;
    if prefix.is_empty() || prefix.contains(['[', ']', '/', '\\']) || rest.is_empty() {
        return None;
    }
    Some((prefix, rest))
}

/// 剥离文件名开头的 `[中文名] ` 前缀（更新资源或关闭前缀时保持干净、防双前缀）。
pub fn strip_chinese_prefix(file_name: &str) -> &str {
    match extract_bracket_prefix(file_name) {
        Some((_, rest)) => rest,
        None => file_name,
    }
}

/// 清洗并截断中文名，剔除控制字符、路径分隔符与方括号
fn sanitize_zh_prefix(raw: &str) -> Option<String> {
    let clean: String = raw
        .trim()
        .chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(
                    c,
                    '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '[' | ']'
                )
        })
        .take(MAX_ZH_CHARS)
        .collect();
    let trimmed = clean.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// 校验证书级安全文件名与长度字节上限
fn is_safe_target_name(name: &str) -> bool {
    name.len() <= MAX_FILENAME_BYTES && safe_file_name(name).is_ok()
}

/// 大小写不敏感拆分受支持资源扩展名（保留原有扩展名大小写）
fn split_resource_ext(name: &str) -> (&str, &str) {
    for ext in [".jar", ".litemod", ".zip"] {
        if name.len() > ext.len() {
            let cut = name.len() - ext.len();
            if name.is_char_boundary(cut) && name[cut..].eq_ignore_ascii_case(ext) {
                return (&name[..cut], &name[cut..]);
            }
        }
    }
    (name, "")
}

fn is_loader_token(tok: &str) -> bool {
    matches!(
        tok,
        "fabric" | "forge" | "neoforge" | "quilt" | "liteloader" | "universal"
    )
}

fn is_version_token(tok: &str, after_version_or_dot: bool) -> bool {
    let bytes = tok.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    if bytes[0].is_ascii_digit() {
        return true;
    }
    if let Some(rest) = tok.strip_prefix("mc")
        && rest.as_bytes().first().is_some_and(u8::is_ascii_digit)
    {
        return true;
    }
    if (tok.starts_with('v') || tok.starts_with('r'))
        && bytes.get(1).is_some_and(u8::is_ascii_digit)
    {
        return true;
    }
    // 版本号后附带的单字母修订后缀（例如 `.f`、`1.0-a`）
    after_version_or_dot && bytes.len() == 1 && bytes[0].is_ascii_alphabetic()
}

fn first_raw_token(stem: &str) -> Option<&str> {
    stem.split(['-', '_', '.', '+', ' '])
        .find(|s| !s.is_empty())
}

fn semantic_tokens(stem: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut prev_was_version = false;
    for raw in stem.split(['-', '_', '.', '+', ' ']) {
        if raw.is_empty() {
            continue;
        }
        let lower = raw.to_ascii_lowercase();
        let is_ver = is_version_token(&lower, prev_was_version);
        prev_was_version = is_ver;
        if is_ver || is_loader_token(&lower) {
            continue;
        }
        out.push(lower);
    }
    out
}

/// 无历史 `upstream_file_name` 记录且无 `[tag] ` 前缀时，判断旧名是否只是同项目不同版本的原始文件名
fn looks_like_unmodified_upstream(cur_stem: &str, new_stem: &str) -> bool {
    if cur_stem.eq_ignore_ascii_case(new_stem) {
        return true;
    }
    // 旧名为非纯 ASCII（例如玩家改成的中文名）而新上游名为纯 ASCII 时，视为玩家自定义名
    if !cur_stem.is_ascii() && new_stem.is_ascii() {
        return false;
    }
    if let (Some(cf), Some(nf)) = (first_raw_token(cur_stem), first_raw_token(new_stem)) {
        let cf_low = cf.to_ascii_lowercase();
        let nf_low = nf.to_ascii_lowercase();
        if is_version_token(&cf_low, false) && !is_version_token(&nf_low, false) {
            return false;
        }
    }
    let cur_tokens = semantic_tokens(cur_stem);
    let new_tokens = semantic_tokens(new_stem);
    !cur_tokens.is_empty() && cur_tokens == new_tokens
}

/// 解析下载时的目标文件名；超长或非法时安全回退 `upstream_name`
pub fn resolve_download_filename(
    upstream_name: &str,
    zh_name: Option<&str>,
    append_zh: bool,
) -> String {
    if !append_zh {
        return upstream_name.to_owned();
    }
    let Some(zh) = zh_name.and_then(sanitize_zh_prefix) else {
        return upstream_name.to_owned();
    };
    let stripped = strip_chinese_prefix(upstream_name);
    let base = if stripped.is_empty() {
        upstream_name
    } else {
        stripped
    };
    let candidate = format!("[{zh}] {base}");
    if is_safe_target_name(&candidate) {
        candidate
    } else {
        upstream_name.to_owned()
    }
}

/// 按可选开关将 `[中文名] ` 前置到资源文件名，更新时先去重再拼接并严格过滤路径非法字符。
pub fn format_prefixed_mod_filename(
    file_name: &str,
    zh_name: Option<&str>,
    enabled: bool,
) -> String {
    resolve_download_filename(file_name, zh_name, enabled)
}

/// 解析更新/切换版本时的目标文件名：
/// 优先按已知原工件名精确替换中间工件部分以保留双侧前后缀；
/// 无原工件名时兼容历史 `[标签] ` 前缀并保护无法匹配的自定义文件名。
pub fn resolve_updated_filename(
    current_name: &str,
    known_upstream_name: Option<&str>,
    new_upstream_name: &str,
    preserve_affixes: bool,
    append_zh: bool,
    zh_name: Option<&str>,
) -> String {
    let current_leaf = current_name.rsplit('/').next().unwrap_or(current_name);
    let fallback = resolve_download_filename(new_upstream_name, zh_name, append_zh);
    if !preserve_affixes {
        return fallback;
    }

    let (cur_stem, cur_ext) = split_resource_ext(current_leaf);
    let (new_stem, new_ext) = split_resource_ext(new_upstream_name);
    let same_ext = cur_ext.eq_ignore_ascii_case(new_ext);

    let known_leaf = known_upstream_name
        .map(|s| s.rsplit('/').next().unwrap_or(s).trim())
        .filter(|s| !s.is_empty());

    if let Some(known) = known_leaf {
        // 原文件就是原工件名（无本地前后缀）时，跟随新版命名策略
        if current_leaf == known {
            return fallback;
        }
        if !same_ext {
            tracing::warn!(
                current = current_leaf,
                new = new_upstream_name,
                "更新前后扩展名不一致，无法沿用本地前后缀，改用标准命名"
            );
            return fallback;
        }
        let (known_stem, known_ext) = split_resource_ext(known);
        if !known_stem.is_empty() && cur_ext.eq_ignore_ascii_case(known_ext) {
            let mut matches = cur_stem.match_indices(known_stem);
            if let Some((pos, _)) = matches.next()
                && matches.next().is_none()
            {
                let prefix = &cur_stem[..pos];
                let suffix = &cur_stem[pos + known_stem.len()..];
                let candidate = format!("{prefix}{new_stem}{suffix}{new_ext}");
                if is_safe_target_name(&candidate) {
                    return candidate;
                }
                tracing::warn!(
                    current = current_leaf,
                    candidate,
                    "拼接前后缀后的文件名超长或不安全，改用标准命名"
                );
                return fallback;
            }
        }
        return if is_safe_target_name(current_leaf) {
            current_leaf.to_owned()
        } else {
            fallback
        };
    }

    // 情形 B：历史记录未持久化 upstream_file_name
    if !same_ext {
        tracing::warn!(
            current = current_leaf,
            new = new_upstream_name,
            "历史文件更新前后扩展名不一致，改用标准命名"
        );
        return fallback;
    }
    if let Some((tag, _)) = extract_bracket_prefix(current_leaf) {
        let candidate = format!("[{tag}] {}", strip_chinese_prefix(new_upstream_name));
        return if is_safe_target_name(&candidate) {
            candidate
        } else {
            tracing::warn!(
                current = current_leaf,
                candidate,
                "保留方括号前缀后的文件名超长或不安全，改用标准命名"
            );
            fallback
        };
    }
    if looks_like_unmodified_upstream(cur_stem, new_stem) {
        return fallback;
    }
    // 情形 C：无法准确匹配的自定义名称完整保留
    if is_safe_target_name(current_leaf) {
        current_leaf.to_owned()
    } else {
        fallback
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_filename_handles_cjk_prefixes_safety_and_types() {
        assert_eq!(
            resolve_download_filename("sodium-fabric-0.6.0.jar", Some("钠"), true),
            "[钠] sodium-fabric-0.6.0.jar"
        );
        assert_eq!(
            resolve_download_filename("ComplementaryReimagined_r5.2.zip", Some("补充光影"), true),
            "[补充光影] ComplementaryReimagined_r5.2.zip"
        );
        assert_eq!(
            resolve_download_filename("FreshAnimations_v1.9.zip", Some("灵动动画"), true),
            "[灵动动画] FreshAnimations_v1.9.zip"
        );
        assert_eq!(
            resolve_download_filename("sodium-fabric-0.6.0.jar", None, true),
            "sodium-fabric-0.6.0.jar"
        );
        assert_eq!(
            resolve_download_filename("sodium-fabric-0.6.0.jar", Some("钠"), false),
            "sodium-fabric-0.6.0.jar"
        );
        // 防双重前缀与非法路径字符过滤
        assert_eq!(
            resolve_download_filename("[钠] sodium-fabric-0.6.0.jar", Some("钠"), true),
            "[钠] sodium-fabric-0.6.0.jar"
        );
        assert_eq!(
            resolve_download_filename("mod.jar", Some("坏/斜:杠[名]称*"), true),
            "[坏斜杠名称] mod.jar"
        );
        // 超过 200 字节上限时安全回退原名
        let long_upstream = format!("{}.jar", "a".repeat(190));
        assert_eq!(
            resolve_download_filename(&long_upstream, Some("超长中文名字"), true),
            long_upstream
        );
    }

    #[test]
    fn updated_filename_preserves_both_affixes_with_known_upstream() {
        // 情形 A：已有 upstream_file_name 时精确替换中间部分，保留双侧前后缀
        assert_eq!(
            resolve_updated_filename(
                "【前置】[钠] sodium-fabric-0.6.0-汉化.jar",
                Some("sodium-fabric-0.6.0.jar"),
                "sodium-fabric-0.6.5.jar",
                true,
                true,
                Some("钠"),
            ),
            "【前置】[钠] sodium-fabric-0.6.5-汉化.jar"
        );
        // 仅有 [钠] 前缀且后来关掉“下载加中文名”时，只要开着“保留本地前后缀”仍保留已有的 [钠]
        assert_eq!(
            resolve_updated_filename(
                "[钠] sodium-fabric-0.6.0.jar",
                Some("sodium-fabric-0.6.0.jar"),
                "sodium-fabric-0.6.5.jar",
                true,
                false,
                Some("钠"),
            ),
            "[钠] sodium-fabric-0.6.5.jar"
        );
        // 原文件没有前后缀（与 known_upstream 相同）：跟随 append_zh 设置
        assert_eq!(
            resolve_updated_filename(
                "sodium-fabric-0.6.0.jar",
                Some("sodium-fabric-0.6.0.jar"),
                "sodium-fabric-0.6.5.jar",
                true,
                false,
                Some("钠"),
            ),
            "sodium-fabric-0.6.5.jar"
        );
        assert_eq!(
            resolve_updated_filename(
                "sodium-fabric-0.6.0.jar",
                Some("sodium-fabric-0.6.0.jar"),
                "sodium-fabric-0.6.5.jar",
                true,
                true,
                Some("钠"),
            ),
            "[钠] sodium-fabric-0.6.5.jar"
        );
    }

    #[test]
    fn updated_filename_handles_legacy_history_custom_names_and_edge_guards() {
        // 情形 B：历史文件无 upstream_file_name，但有 [标签] 前缀
        assert_eq!(
            resolve_updated_filename(
                "[自定义] sodium-0.5.jar",
                None,
                "sodium-0.6.5.jar",
                true,
                true,
                Some("钠"),
            ),
            "[自定义] sodium-0.6.5.jar"
        );
        // 情形 B：历史普通未改名文件，正常更新为新版名
        assert_eq!(
            resolve_updated_filename(
                "sodium-fabric-0.5.8.jar",
                None,
                "sodium-fabric-0.6.5.jar",
                true,
                true,
                Some("钠"),
            ),
            "[钠] sodium-fabric-0.6.5.jar"
        );
        assert_eq!(
            resolve_updated_filename(
                "jei-1.20.1-forge-15.2.0.jar",
                None,
                "jei-1.21.1-neoforge-19.8.2.jar",
                true,
                false,
                Some("物品管理器"),
            ),
            "jei-1.21.1-neoforge-19.8.2.jar"
        );
        assert_eq!(
            resolve_updated_filename(
                "ComplementaryReimagined_r5.1.1.zip",
                None,
                "ComplementaryReimagined_r5.3.0.zip",
                true,
                false,
                None,
            ),
            "ComplementaryReimagined_r5.3.0.zip"
        );

        // 情形 C：无法准确匹配的完全自定义名完整保留
        assert_eq!(
            resolve_updated_filename(
                "我的核心.jar",
                Some("sodium-fabric-0.6.0.jar"),
                "sodium-fabric-0.6.5.jar",
                true,
                true,
                Some("钠"),
            ),
            "我的核心.jar"
        );
        assert_eq!(
            resolve_updated_filename(
                "我的核心.jar",
                None,
                "sodium-fabric-0.6.5.jar",
                true,
                true,
                Some("钠"),
            ),
            "我的核心.jar"
        );
        assert_eq!(
            resolve_updated_filename(
                "my-custom-shader.zip",
                None,
                "ComplementaryReimagined_r5.3.0.zip",
                true,
                false,
                None,
            ),
            "my-custom-shader.zip"
        );
        assert_eq!(
            resolve_updated_filename(
                "01-sodium-fabric-0.5.8.jar",
                None,
                "sodium-fabric-0.6.5.jar",
                true,
                true,
                Some("钠"),
            ),
            "01-sodium-fabric-0.5.8.jar"
        );

        // 扩展名变化（.zip -> .jar）安全退回标准命名
        assert_eq!(
            resolve_updated_filename(
                "我的资源.zip",
                Some("pack-1.0.zip"),
                "mod-2.0.jar",
                true,
                false,
                None,
            ),
            "mod-2.0.jar"
        );

        // 关闭保留本地前后缀开关：按下载命名重置（同时关闭中文前缀则还原干净新名）
        assert_eq!(
            resolve_updated_filename(
                "【前置】[钠] sodium-fabric-0.6.0-汉化.jar",
                Some("sodium-fabric-0.6.0.jar"),
                "sodium-fabric-0.6.5.jar",
                false,
                false,
                Some("钠"),
            ),
            "sodium-fabric-0.6.5.jar"
        );
        assert_eq!(
            resolve_updated_filename(
                "【前置】sodium-fabric-0.6.0.jar",
                Some("sodium-fabric-0.6.0.jar"),
                "sodium-fabric-0.6.5.jar",
                false,
                true,
                Some("钠"),
            ),
            "[钠] sodium-fabric-0.6.5.jar"
        );

        // 版本子目录前缀只取末段文件名进行匹配，结果不携带 `/`
        assert_eq!(
            resolve_updated_filename(
                "1.8.9/[地图] voxelmap-1.0.jar",
                Some("voxelmap-1.0.jar"),
                "voxelmap-1.2.jar",
                true,
                false,
                None,
            ),
            "[地图] voxelmap-1.2.jar"
        );

        // 拼接后超出 200 字节上限回退标准命名
        let huge_prefix = format!("{}-", "前".repeat(60));
        let cur = format!("{huge_prefix}mod-1.0.jar");
        assert_eq!(
            resolve_updated_filename(
                &cur,
                Some("mod-1.0.jar"),
                &format!("mod-{}.jar", "x".repeat(40)),
                true,
                false,
                None,
            ),
            format!("mod-{}.jar", "x".repeat(40))
        );
    }
}
