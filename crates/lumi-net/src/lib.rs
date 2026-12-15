//! 网络层：统一的 HTTP 客户端、分段/并发校验下载引擎、本地水合复用、网络指纹记忆、DoH 与连通性诊断。
//!
//! 所有元数据与文件下载均直连官方源（Mojang、各加载器官方仓库、Modrinth、CurseForge）。

pub mod diagnosis;
pub mod diagnostics;
pub mod dns_wire;
pub mod doh;
pub mod download;
pub mod edge_opt;
pub mod http;
pub mod mclogs;
pub mod metrics;
pub mod profile;
pub mod proxy_watch;
pub mod segmented;
pub mod srv;
pub mod status;
pub mod telemetry;
pub mod throttle;

pub use diagnosis::{FailureDiagnosis, QuickFixAction, RootCauseKind};
pub use diagnostics::{
    EndpointProbe, EndpointStatus, ProxyTestResult, probe_endpoints, test_proxy,
};
pub use doh::{DnsProbe, Doh, TransportDnsAction, build_client_with_doh, build_client_with_proxy};
/// 跨 Crate 传递的不透明 HTTP 客户端别名，避免桌面壳直接依赖 `reqwest`。
pub type HttpClient = reqwest::Client;
pub use download::{
    DENIED_PREFIX, DownloadEngine, DownloadError, DownloadItem, DownloadPriority, DownloadProgress,
    DownloadReport, Downloader, FailedDownloadEntry, FileFailure, HostHeader,
    PartialFailureReceipt, sha1_file, sha256_file, sha512_file,
};
pub use http::{
    ClientBundle, HttpError, apply_transport_policy, build_auth_client, build_client,
    expand_official_fallbacks, get_bytes, get_bytes_cancellable, get_bytes_cancellable_with_doh,
    get_bytes_with_doh, get_json, official_fallback_urls,
};
pub use lumi_foundation::hex::to_hex;
pub use lumi_foundation::hydrator::{HydrateRequest, Hydrator, NoopHydrator};
pub use mclogs::{MclogsError, MclogsUpload, sanitize_for_upload, upload_log};
pub use metrics::{
    ActiveRouteKind, TransferMetricEvent, TransferMetricEventKind, TransferMetrics,
    TransferMetricsHub, TransportProtocol,
};
pub use profile::{HostPerfProfile, NetworkProfileStore, compute_network_signature};
pub use proxy_watch::{ProxyWatcher, RedactedProxySummary, SystemProxySnapshot, summarize_proxy};
pub use segmented::{clean_orphan_part_files, has_resumable_artifacts, scan_orphan_part_files};
pub use throttle::{DiskMediaDetector, DiskMediaKind, TokenBucket, is_metered_network};

/// `https://` 地址的主机名（小写，去掉用户名和端口）。不是 https 的返回 `None`。
pub fn url_host(url: &str) -> Option<String> {
    let scheme = url.get(..8)?;
    if !scheme.eq_ignore_ascii_case("https://") {
        return None;
    }
    let rest = &url[8..];
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = host.split(':').next().unwrap_or(host);
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// 网址参数编码（只保留字母数字和 `-_.~`，其余按 UTF-8 字节转义）
pub fn url_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_https_hosts_only() {
        assert_eq!(
            url_host("https://cdn.modrinth.com/data/x").as_deref(),
            Some("cdn.modrinth.com")
        );
        assert_eq!(
            url_host("HTTPS://User@Edge.ForgeCDN.net:443/a?b").as_deref(),
            Some("edge.forgecdn.net")
        );
        assert_eq!(url_host("http://cdn.modrinth.com/x"), None);
        assert_eq!(url_host("https:///x"), None);
        assert_eq!(url_host("ftp://x"), None);
    }
}
