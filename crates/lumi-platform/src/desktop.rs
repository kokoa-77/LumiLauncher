//! Linux 宿主机桌面集成原语：AppImage 环境变量净化与外部链接安全拉起（零 `unsafe`、100% 数组传参）。
//!
//! 从 Ubuntu 22.04 打包的 AppImage 启动时，AppRun 会把 `LD_LIBRARY_PATH`、`GIO_MODULE_DIR`、
//! `XDG_DATA_DIRS`、`GTK_PATH` 等指向挂载目录内部的旧共享库。在 Arch Linux 等滚动更新发行版上，
//! 若不清理直接派生 `xdg-open` / 系统浏览器 / `wl-copy`，子进程会因 glibc / GLib / libstdc++ 符号冲突
//! 静默崩溃，导致无法弹出系统登录浏览器。

use std::process::Command;

const COLON_LIST_VARS: &[&str] = &[
    "XDG_DATA_DIRS",
    "QT_PLUGIN_PATH",
    "QML2_IMPORT_PATH",
    "GTK_PATH",
];

const SINGLE_PATH_VARS: &[&str] = &[
    "LD_PRELOAD",
    "GIO_MODULE_DIR",
    "GSETTINGS_SCHEMA_DIR",
    "GTK_IM_MODULE_FILE",
    "GDK_PIXBUF_MODULE_FILE",
    "GDK_PIXBUF_MODULEDIR",
];

const APPIMAGE_MARKER_VARS: &[&str] = &["APPIMAGE", "APPDIR", "OWD", "ARGV0"];

fn is_appdir_entry(entry: &str, appdir: Option<&str>) -> bool {
    let trimmed = entry.trim();
    if trimmed.is_empty() {
        return false;
    }
    if let Some(prefix) = appdir
        && !prefix.is_empty()
        && (trimmed == prefix
            || trimmed
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/')))
    {
        return true;
    }
    trimmed.contains("/.mount_")
}

fn filter_colon_list(raw: &str, appdir: Option<&str>) -> Option<String> {
    let kept: Vec<&str> = raw
        .split(':')
        .map(str::trim)
        .filter(|seg| !seg.is_empty() && !is_appdir_entry(seg, appdir))
        .collect();
    if kept.is_empty() {
        None
    } else {
        Some(kept.join(":"))
    }
}

/// 根据给定的进程环境变量快照，计算派发到宿主机外部程序（浏览器、剪贴板等）时应应用的环境修正列表。
///
/// 返回 `(变量名, Some(新值) | None 表示删除)`；仅在检测到 `APPIMAGE` 或 `APPDIR` 时生效，非 AppImage 环境返回空集合。
pub fn host_env_adjustments_from(vars: &[(String, String)]) -> Vec<(String, Option<String>)> {
    let lookup = |name: &str| -> Option<&str> {
        vars.iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    };
    let appimage = lookup("APPIMAGE").filter(|v| !v.trim().is_empty());
    let appdir_raw = lookup("APPDIR").filter(|v| !v.trim().is_empty());
    if appimage.is_none() && appdir_raw.is_none() {
        return Vec::new();
    }
    let appdir = appdir_raw.map(|s| s.trim_end_matches('/'));
    let mut out = Vec::new();

    if let Some(orig) = lookup("APPIMAGE_ORIG_LD_LIBRARY_PATH")
        .or_else(|| lookup("ORIGINAL_LD_LIBRARY_PATH"))
        .map(str::trim)
    {
        let next = if orig.is_empty() {
            None
        } else {
            Some(orig.to_owned())
        };
        out.push(("LD_LIBRARY_PATH".to_owned(), next));
    } else if let Some(ld) = lookup("LD_LIBRARY_PATH") {
        out.push(("LD_LIBRARY_PATH".to_owned(), filter_colon_list(ld, appdir)));
    }

    for &key in COLON_LIST_VARS {
        if let Some(val) = lookup(key) {
            out.push((key.to_owned(), filter_colon_list(val, appdir)));
        }
    }

    for &key in SINGLE_PATH_VARS {
        if let Some(val) = lookup(key)
            && is_appdir_entry(val, appdir)
        {
            out.push((key.to_owned(), None));
        }
    }

    for &key in APPIMAGE_MARKER_VARS {
        if lookup(key).is_some() {
            out.push((key.to_owned(), None));
        }
    }

    out
}

/// 若当前在 Linux AppImage 环境运行，清理会污染宿主机外部进程（浏览器 / `xdg-open` / 剪贴板）的动态库与数据目录变量。
pub fn apply_host_env(cmd: &mut Command) {
    #[cfg(target_os = "linux")]
    {
        let vars: Vec<(String, String)> = std::env::vars().collect();
        for (key, value) in host_env_adjustments_from(&vars) {
            match value {
                Some(v) => {
                    cmd.env(key, v);
                }
                None => {
                    cmd.env_remove(key);
                }
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = cmd;
    }
}

/// 安全解析 `$BROWSER` 环境变量（按 `:` 拆分），拒绝含空白或 Shell 元字符的条目以防止命令注入。
pub fn parse_browser_env(raw: &str) -> Vec<String> {
    raw.split(':')
        .map(str::trim)
        .filter(|entry| {
            !entry.is_empty()
                && !entry.chars().any(|c| {
                    c.is_whitespace()
                        || matches!(c, ';' | '|' | '&' | '$' | '`' | '>' | '<' | '"' | '\'')
                })
        })
        .map(str::to_owned)
        .collect()
}

/// 校验外部 URL 是否为安全 `http(s)://` 链接且不含控制字符。
pub fn validate_external_http_url(url: &str) -> Result<(), String> {
    if url.contains(['\r', '\n', '\0']) {
        return Err("不支持的外部链接协议".to_owned());
    }
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("不支持的外部链接协议".to_owned());
    }
    Ok(())
}

/// 在 Linux 宿主机安全拉起系统浏览器打开 HTTP(S) 链接。
///
/// 会自动剥离 AppImage 注入的库路径环境变量，并在候选器（`xdg-open`、`gio open`、`kde-open*`、
/// `$BROWSER` 与主流浏览器二进制）于短时间内非零退出时自动回退到下一候选。
pub fn open_external_url(url: &str) -> Result<(), String> {
    validate_external_http_url(url)?;

    #[cfg(target_os = "linux")]
    {
        use std::process::Stdio;
        use std::time::{Duration, Instant};

        let mut candidates: Vec<(&'static str, Vec<&str>, Option<String>)> = vec![
            ("xdg-open", vec![url], None),
            ("gio", vec!["open", url], None),
            ("kde-open6", vec!["--", url], None),
            ("kde-open5", vec!["--", url], None),
            ("kde-open", vec!["--", url], None),
        ];

        let browser_bins = std::env::var("BROWSER")
            .ok()
            .map(|raw| parse_browser_env(&raw))
            .unwrap_or_default();
        for bin in browser_bins {
            candidates.push(("", vec![url], Some(bin)));
        }

        for fallback in [
            "firefox",
            "chromium",
            "google-chrome-stable",
            "google-chrome",
            "brave",
            "vivaldi-stable",
            "zen-browser",
            "microsoft-edge-stable",
        ] {
            candidates.push((fallback, vec![url], None));
        }

        let mut last_error = String::from("未找到可用的系统浏览器或桌面打开器");
        for (static_prog, args, owned_prog) in candidates {
            let program = owned_prog.as_deref().unwrap_or(static_prog);
            let mut cmd = Command::new(program);
            cmd.args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            apply_host_env(&mut cmd);

            let mut child = match cmd.spawn() {
                Ok(child) => child,
                Err(error) => {
                    if error.kind() != std::io::ErrorKind::NotFound {
                        last_error = format!("{program}: {error}");
                    }
                    continue;
                }
            };

            let deadline = Instant::now() + Duration::from_millis(350);
            loop {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        if status.success() {
                            return Ok(());
                        }
                        last_error = format!("{program} 退出状态异常（exit {:?}）", status.code());
                        break;
                    }
                    Ok(None) => {
                        if Instant::now() >= deadline {
                            return Ok(());
                        }
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    Err(error) => {
                        last_error = format!("{program}: {error}");
                        break;
                    }
                }
            }
        }

        Err(last_error)
    }

    #[cfg(not(target_os = "linux"))]
    {
        Err("仅用于 Linux 平台".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn find_adj<'a>(
        adjustments: &'a [(String, Option<String>)],
        key: &str,
    ) -> Option<&'a Option<String>> {
        adjustments.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    #[test]
    fn strips_appimage_library_paths_and_restores_original_ld_library_path() {
        let env = pairs(&[
            ("APPIMAGE", "/home/alice/Lumi.AppImage"),
            ("APPDIR", "/tmp/.mount_LumiXYZ"),
            (
                "LD_LIBRARY_PATH",
                "/tmp/.mount_LumiXYZ/usr/lib:/opt/custom/lib",
            ),
            ("APPIMAGE_ORIG_LD_LIBRARY_PATH", "/usr/local/lib"),
            ("GIO_MODULE_DIR", "/tmp/.mount_LumiXYZ/usr/lib/gio/modules"),
            ("LD_PRELOAD", "/tmp/.mount_LumiXYZ/usr/lib/preload.so"),
        ]);

        let adj = host_env_adjustments_from(&env);
        assert_eq!(
            find_adj(&adj, "LD_LIBRARY_PATH"),
            Some(&Some("/usr/local/lib".to_owned()))
        );
        assert_eq!(find_adj(&adj, "GIO_MODULE_DIR"), Some(&None));
        assert_eq!(find_adj(&adj, "LD_PRELOAD"), Some(&None));
        assert_eq!(find_adj(&adj, "APPIMAGE"), Some(&None));
        assert_eq!(find_adj(&adj, "APPDIR"), Some(&None));
    }

    #[test]
    fn strips_appdir_entries_from_colon_lists_while_keeping_host_paths() {
        let env = pairs(&[
            ("APPDIR", "/tmp/.mount_LumiABC/"),
            (
                "LD_LIBRARY_PATH",
                "/tmp/.mount_LumiABC/usr/lib:/usr/lib/custom:/tmp/.mount_Other/lib",
            ),
            (
                "XDG_DATA_DIRS",
                "/tmp/.mount_LumiABC/usr/share:/usr/local/share:/usr/share",
            ),
            ("QT_PLUGIN_PATH", "/tmp/.mount_LumiABC/usr/plugins"),
        ]);

        let adj = host_env_adjustments_from(&env);
        assert_eq!(
            find_adj(&adj, "LD_LIBRARY_PATH"),
            Some(&Some("/usr/lib/custom".to_owned()))
        );
        assert_eq!(
            find_adj(&adj, "XDG_DATA_DIRS"),
            Some(&Some("/usr/local/share:/usr/share".to_owned()))
        );
        assert_eq!(find_adj(&adj, "QT_PLUGIN_PATH"), Some(&None));
    }

    #[test]
    fn leaves_non_appimage_env_untouched() {
        let env = pairs(&[
            ("LD_LIBRARY_PATH", "/usr/local/lib:/opt/rocm/lib"),
            ("XDG_DATA_DIRS", "/usr/local/share:/usr/share"),
            ("GIO_MODULE_DIR", "/usr/lib/gio/modules"),
        ]);
        assert!(host_env_adjustments_from(&env).is_empty());
    }

    #[test]
    fn parses_browser_env_safely_and_rejects_shell_metacharacters() {
        assert_eq!(
            parse_browser_env("firefox:/usr/bin/chromium:bad;rm -rf /:/opt/zen|sh: brave "),
            vec!["firefox", "/usr/bin/chromium", "brave"]
        );
        assert!(validate_external_http_url("https://login.live.com/oauth20_authorize.srf").is_ok());
        assert!(validate_external_http_url("javascript:alert(1)").is_err());
        assert!(validate_external_http_url("https://example.com\nrm -rf /").is_err());
    }
}
