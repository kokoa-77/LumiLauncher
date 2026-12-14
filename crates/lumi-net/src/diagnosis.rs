//! 六层根因网络与磁盘自愈诊断模型（全结构化错误链归因，零脆弱字符串匹配）。

use std::error::Error as StdError;
use std::io;

use lumi_foundation::config::ProxyMode;

pub use lumi_foundation::diagnosis::{
    FailureDiagnosis, QuickFixAction, RootCauseKind, classify_io_error,
};

use super::doh::Doh;

pub fn classify_reqwest_error(
    err: &reqwest::Error,
    host: Option<&str>,
    doh: Option<&Doh>,
    proxy_mode: ProxyMode,
) -> FailureDiagnosis {
    let host_owned = host.map(str::to_owned);
    if let Some(code) = err.status().map(|s| s.as_u16()) {
        if code == 429 {
            return FailureDiagnosis::rate_limited_429(host.unwrap_or("下载源"));
        }
        if matches!(code, 401 | 403) {
            return FailureDiagnosis::auth_denied(host_owned, format!("服务器返回 HTTP {code}"));
        }
    }

    if let Some(h) = host
        && let Some(d) = doh
        && d.is_sni_blocked(h)
    {
        let secondary_fix = Some(QuickFixAction::OpenProxySettings);

        return FailureDiagnosis {
            cause: RootCauseKind::SniBlocked,
            host: host_owned,
            summary: format!("直连 {h} 遭遇 TLS 握手阻断（10054 RST）"),
            explanation: "连续 2 个节点在 TLS 握手期断连，属链路级 SNI 阻断，DoH 无法绕过。可优先切换官方 CDN 或使用可用代理。".to_owned(),
            primary_fix: QuickFixAction::SwitchOfficialCdnAndRetry,
            secondary_fix,
        };
    }

    let mut has_cert_hint = false;
    let mut has_reset_eof = false;
    let mut has_refused = false;
    let mut cur: Option<&(dyn StdError + 'static)> = Some(err);
    while let Some(node) = cur {
        if let Some(io_err) = node.downcast_ref::<io::Error>() {
            match io_err.kind() {
                io::ErrorKind::ConnectionReset | io::ErrorKind::UnexpectedEof => {
                    has_reset_eof = true;
                }
                io::ErrorKind::ConnectionRefused => {
                    has_refused = true;
                }
                _ => {}
            }
            if matches!(io_err.raw_os_error(), Some(10054)) {
                has_reset_eof = true;
            }
            if io_err
                .get_ref()
                .and_then(|inner| inner.downcast_ref::<rustls::Error>())
                .is_some_and(|e| matches!(e, rustls::Error::InvalidCertificate(_)))
            {
                has_cert_hint = true;
            }
        }
        if let Some(tls_err) = node.downcast_ref::<rustls::Error>()
            && matches!(tls_err, rustls::Error::InvalidCertificate(_))
        {
            has_cert_hint = true;
        }
        cur = node.source();
    }

    if has_cert_hint {
        return FailureDiagnosis {
            cause: RootCauseKind::ClockSkewCert,
            host: host_owned,
            summary: "HTTPS 证书校验未通过（可能系统时间不准或节点异常）".to_owned(),
            explanation:
                "请核对 Windows 系统日期、时间与时区是否准确；若时间正常，可能是网络存在 TLS 劫持。"
                    .to_owned(),
            primary_fix: QuickFixAction::OpenDateTimeSettings,
            secondary_fix: Some(QuickFixAction::OpenDiagnostics),
        };
    }

    if matches!(proxy_mode, ProxyMode::Custom | ProxyMode::System)
        && (err.is_connect() || has_refused)
    {
        // 自定义代理：先给「改用直连重试」，再给「前往代理设置」；跟随系统反过来。两个按钮不能一样
        let (primary_fix, secondary_fix) = if proxy_mode == ProxyMode::Custom {
            (
                QuickFixAction::SwitchDirectAndRetry,
                QuickFixAction::OpenProxySettings,
            )
        } else {
            (
                QuickFixAction::OpenProxySettings,
                QuickFixAction::SwitchDirectAndRetry,
            )
        };
        return FailureDiagnosis {
            cause: RootCauseKind::ProxyUnreachable,
            host: host_owned,
            summary: "代理服务器未响应或端口不可达".to_owned(),
            explanation: format!("当前处于代理模式，无法连通代理出口或目标地址（{err}）。"),
            primary_fix,
            secondary_fix: Some(secondary_fix),
        };
    }

    if has_reset_eof {
        let secondary_fix = Some(QuickFixAction::OpenProxySettings);

        return FailureDiagnosis {
            cause: RootCauseKind::SniBlocked,
            host: host_owned,
            summary: "TLS 握手阶段连接被远端重置".to_owned(),
            explanation: format!(
                "建立安全连接被重置（{err}），建议切换官方 CDN 或启用代理后重试。"
            ),
            primary_fix: QuickFixAction::SwitchOfficialCdnAndRetry,
            secondary_fix,
        };
    }

    if err.is_connect() {
        if doh.is_some_and(Doh::is_enabled) {
            return FailureDiagnosis {
                cause: RootCauseKind::TimeoutOrReset,
                host: host_owned,
                summary: "目标下载节点连接失败或超时".to_owned(),
                explanation: format!(
                    "DoH 解析已启用，但直连下载节点仍失败（{err}），多为当前网络下目标 CDN 节点丢包或受限；可降低并发重试，或运行网络诊断检查连通性。"
                ),
                primary_fix: QuickFixAction::LowerConcurrencyAndRetry,
                secondary_fix: Some(QuickFixAction::OpenDiagnostics),
            };
        }
        return FailureDiagnosis {
            cause: RootCauseKind::DnsPoisoned,
            host: host_owned,
            summary: "目标服务器建连失败或域名解析异常".to_owned(),
            explanation: format!(
                "无法稳定连接到下载节点（{err}），可开启 DoH 解析或运行网络诊断检查出口连通性。"
            ),
            primary_fix: QuickFixAction::EnableDohAndRetry,
            secondary_fix: Some(QuickFixAction::OpenDiagnostics),
        };
    }

    if err.is_timeout() {
        return FailureDiagnosis {
            cause: RootCauseKind::TimeoutOrReset,
            host: host_owned,
            summary: "网络请求超时或传输意外中断".to_owned(),
            explanation: err.to_string(),
            primary_fix: QuickFixAction::LowerConcurrencyAndRetry,
            secondary_fix: Some(QuickFixAction::OpenDiagnostics),
        };
    }

    FailureDiagnosis {
        cause: RootCauseKind::Unknown,
        host: host_owned,
        summary: "网络传输意外中断".to_owned(),
        explanation: err.to_string(),
        primary_fix: QuickFixAction::OpenDiagnostics,
        secondary_fix: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_disk_full_and_win_lock_errors() {
        let locked = io::Error::from_raw_os_error(32);
        let diag_locked = classify_io_error(&locked);
        assert_eq!(diag_locked.cause, RootCauseKind::DiskLockedOrFull);
        assert_eq!(
            diag_locked.primary_fix,
            QuickFixAction::LowerDiskPressureAndRetry
        );

        let full = io::Error::from_raw_os_error(112);
        let diag_full = classify_io_error(&full);
        assert_eq!(diag_full.cause, RootCauseKind::DiskLockedOrFull);
        assert_eq!(diag_full.primary_fix, QuickFixAction::OpenStorageClean);
    }

    #[test]
    fn constructs_429_and_integrity_diagnoses() {
        let rate = FailureDiagnosis::rate_limited_429("cdn.modrinth.com");
        assert_eq!(rate.cause, RootCauseKind::RateLimited429);
        assert_eq!(rate.primary_fix, QuickFixAction::LowerConcurrencyAndRetry);

        let integ = FailureDiagnosis::integrity_mismatch(
            Some("edge.forgecdn.net".into()),
            "bad sha1".into(),
        );
        assert_eq!(integ.cause, RootCauseKind::IntegrityMismatch);
        assert_eq!(integ.primary_fix, QuickFixAction::SwitchOfficialCdnAndRetry);
    }

    /// 一个真实的「连不上」错误：持有已绑定但未 listen 的本机套接字，既保证返回 ConnectionRefused，
    /// 又防止并发测试复用同一临时端口产生竞态。
    async fn refused_error() -> reqwest::Error {
        let reserved = tokio::net::TcpSocket::new_v4().unwrap();
        reserved.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let port = reserved.local_addr().unwrap().port();
        assert!(
            std::net::TcpListener::bind(("127.0.0.1", port)).is_err(),
            "保留套接字必须独占该端口以杜绝并发测试复用"
        );
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let err = client
            .get(format!("http://127.0.0.1:{port}/a.jar.sha1"))
            .send()
            .await
            .unwrap_err();
        drop(reserved);
        err
    }

    #[tokio::test]
    async fn follow_system_without_a_system_proxy_is_not_blamed_on_proxy() {
        use crate::proxy_watch::{SystemProxySnapshot, effective_proxy_mode};
        let err = refused_error().await;

        let off = SystemProxySnapshot::default();
        let pac_only = SystemProxySnapshot {
            auto_config_url: Some("http://wpad/wpad.dat".into()),
            ..SystemProxySnapshot::default()
        };
        for snap in [&off, &pac_only] {
            let mode = effective_proxy_mode(ProxyMode::System, snap);
            let diag = classify_reqwest_error(&err, Some("maven.minecraftforge.net"), None, mode);
            assert_ne!(diag.cause, RootCauseKind::ProxyUnreachable);
            assert!(
                !diag.summary.contains("代理") && !diag.explanation.contains("代理"),
                "{diag:?}"
            );
        }

        let on = SystemProxySnapshot {
            enabled: true,
            all_proxy: Some("http://127.0.0.1:7890".into()),
            ..SystemProxySnapshot::default()
        };
        let system_on = effective_proxy_mode(ProxyMode::System, &on);
        let custom = effective_proxy_mode(ProxyMode::Custom, &off);
        for mode in [system_on, custom] {
            let diag = classify_reqwest_error(&err, Some("maven.minecraftforge.net"), None, mode);
            assert_eq!(diag.cause, RootCauseKind::ProxyUnreachable);
        }
    }

    #[tokio::test]
    async fn proxy_unreachable_offers_two_different_fixes() {
        let err = refused_error().await;
        for mode in [ProxyMode::Custom, ProxyMode::System] {
            let diag = classify_reqwest_error(&err, Some("maven.minecraftforge.net"), None, mode);
            assert_eq!(diag.cause, RootCauseKind::ProxyUnreachable);
            assert_ne!(
                Some(diag.primary_fix),
                diag.secondary_fix,
                "{mode:?} 下主次按钮不能一样"
            );
        }
    }

    #[tokio::test]
    async fn connect_failure_does_not_suggest_enabling_doh_when_doh_is_already_enabled() {
        let err = refused_error().await;
        let doh_on = Doh::new(true).unwrap();
        let diag_on = classify_reqwest_error(
            &err,
            Some("cdn.modrinth.com"),
            Some(&doh_on),
            ProxyMode::Direct,
        );
        assert_eq!(diag_on.cause, RootCauseKind::TimeoutOrReset);
        assert_ne!(diag_on.primary_fix, QuickFixAction::EnableDohAndRetry);
        assert_eq!(
            diag_on.primary_fix,
            QuickFixAction::LowerConcurrencyAndRetry
        );

        let doh_off = Doh::new(false).unwrap();
        let diag_off = classify_reqwest_error(
            &err,
            Some("cdn.modrinth.com"),
            Some(&doh_off),
            ProxyMode::Direct,
        );
        assert_eq!(diag_off.cause, RootCauseKind::DnsPoisoned);
        assert_eq!(diag_off.primary_fix, QuickFixAction::EnableDohAndRetry);
    }
}
