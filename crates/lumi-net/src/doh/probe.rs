//! DoH 连通性探测、reqwest 解析器适配与域名分级/反重绑定过滤。

use super::*;

/// 「测试 DoH」按钮的一行结果。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct DnsProbe {
    pub name: String,
    pub ms: Option<f64>,
    pub addresses: Vec<String>,
    pub error: Option<String>,
}

/// 测试时问的域名（游戏下载最先用到的那个）。
pub const TEST_HOST: &str = "piston-meta.mojang.com";
pub(super) const SHOWN_ADDRESSES: usize = 3;

impl Doh {
    /// 每个内置 RFC 8484 DoH 节点与系统 DNS 各探测一次（不用缓存，开关关着也测）。
    pub async fn test(&self) -> Vec<DnsProbe> {
        let mut defs: Vec<ProviderSpec> = match &self.custom_servers {
            Some(servers) => servers
                .iter()
                .map(|url| ProviderSpec {
                    id: "custom",
                    endpoint: std::borrow::Cow::Owned(url.clone()),
                })
                .collect(),
            None => OVERSEAS_POOL
                .iter()
                .chain(DOMESTIC_POOL.iter())
                .copied()
                .map(ProviderSpec::from)
                .collect(),
        };
        if self.custom_servers.is_none()
            && let Some(custom_url) = self
                .custom_doh_url
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        {
            defs.insert(
                0,
                ProviderSpec {
                    id: "user_custom",
                    endpoint: std::borrow::Cow::Owned(custom_url),
                },
            );
        }

        let doh_futures = defs.into_iter().map(|def| async move {
            let started = Instant::now();
            let result = self
                .query_wire_with_health(&def, TEST_HOST, TYPE_A, false)
                .await;
            let ms = started.elapsed().as_secs_f64() * 1000.0;
            let name = server_label(def.endpoint.as_ref());
            match result {
                Ok((ips, _)) => probe_ok(name, ms, ips.iter().map(IpAddr::to_string)),
                Err(QueryErr::NoRecords { .. }) => probe_failed(name, "没有这个域名的地址"),
                Err(QueryErr::Poisoned) => probe_failed(name, "返回了异常/保留地址"),
                Err(QueryErr::Transport(reason)) => probe_failed(name, &reason),
                Err(QueryErr::InvalidHost) => probe_failed(name, "域名格式无效"),
            }
        });

        let system_future = async {
            let started = Instant::now();
            let result = system_lookup(TEST_HOST).await;
            let ms = started.elapsed().as_secs_f64() * 1000.0;
            match result {
                Ok(addrs) => probe_ok(
                    if addrs.iter().all(|a| is_fake_ip(a.ip())) {
                        "系统 DNS（代理接管）".to_owned()
                    } else {
                        "系统 DNS".to_owned()
                    },
                    ms,
                    addrs.iter().map(|a| a.ip().to_string()),
                ),
                Err(error) => probe_failed("系统 DNS".to_owned(), &describe(error.as_ref())),
            }
        };

        let (mut probes, system) =
            tokio::join!(futures_util::future::join_all(doh_futures), system_future);
        probes.push(system);
        probes
    }
}

pub(super) enum QueryErr {
    InvalidHost,
    NoRecords {
        #[allow(dead_code)]
        nxdomain: bool,
    },
    Poisoned,
    Transport(String),
}

pub(super) fn build_doh_client(
    proxy: &ProxySettings,
    sys_snap: Option<&SystemProxySnapshot>,
) -> Result<Client, HttpError> {
    let builder = Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(QUERY_CONNECT_TIMEOUT)
        .timeout(QUERY_TOTAL_TIMEOUT)
        .http2_keep_alive_interval(Duration::from_secs(20))
        .http2_keep_alive_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none());
    let builder = apply_proxy_settings(builder, proxy, sys_snap)?;
    builder.build().map_err(HttpError::Build)
}

pub(super) fn probe_ok(name: String, ms: f64, addresses: impl Iterator<Item = String>) -> DnsProbe {
    DnsProbe {
        name,
        ms: Some(ms),
        addresses: addresses.take(SHOWN_ADDRESSES).collect(),
        error: None,
    }
}

pub(super) fn probe_failed(name: String, error: &str) -> DnsProbe {
    DnsProbe {
        name,
        ms: None,
        addresses: Vec::new(),
        error: Some(error.to_owned()),
    }
}

pub(super) fn server_label(server: &str) -> String {
    let host = crate::url_host(server).unwrap_or_else(|| server.to_owned());
    match host.as_str() {
        "223.5.5.5" | "223.6.6.6" => "阿里 DoH (223.5.5.5)".to_owned(),
        "1.12.12.12" => "DNSPod DoH (1.12.12.12)".to_owned(),
        "1.0.0.1" => "Cloudflare DoH (1.0.0.1)".to_owned(),
        "1.1.1.1" => "Cloudflare DoH (1.1.1.1)".to_owned(),
        "9.9.9.9" => "Quad9 DoH (9.9.9.9)".to_owned(),
        other => format!("DoH {other}"),
    }
}

pub(super) fn describe(error: &(dyn std::error::Error + Send + Sync + 'static)) -> String {
    match error.downcast_ref::<reqwest::Error>() {
        Some(e) if e.is_timeout() => "超时".to_owned(),
        Some(e) if e.is_connect() => "连不上".to_owned(),
        Some(e) if e.is_status() => format!(
            "服务返回 {}",
            e.status()
                .map_or_else(String::new, |s| s.as_u16().to_string())
        ),
        _ => "出错了".to_owned(),
    }
}

pub(super) fn classify_connect_error_kind(err: &reqwest::Error) -> ConnectFailureKind {
    let mut cur: Option<&(dyn StdError + 'static)> = Some(err);
    while let Some(node) = cur {
        if let Some(io_err) = node.downcast_ref::<io::Error>() {
            if matches!(
                io_err.kind(),
                io::ErrorKind::ConnectionReset | io::ErrorKind::UnexpectedEof
            ) || matches!(io_err.raw_os_error(), Some(10054))
            {
                return ConnectFailureKind::HandshakeResetOrEof;
            }
            if io_err
                .get_ref()
                .and_then(|inner| inner.downcast_ref::<rustls::Error>())
                .is_some_and(|e| matches!(e, rustls::Error::InvalidCertificate(_)))
            {
                return ConnectFailureKind::TlsCertMismatch;
            }
        }
        if let Some(tls_err) = node.downcast_ref::<rustls::Error>()
            && matches!(tls_err, rustls::Error::InvalidCertificate(_))
        {
            return ConnectFailureKind::TlsCertMismatch;
        }
        cur = node.source();
    }
    if err.is_timeout() || err.is_connect() {
        ConnectFailureKind::TimeoutOrUnreachable
    } else {
        ConnectFailureKind::Other
    }
}

#[derive(Clone)]
pub(crate) struct DohResolver(pub(crate) Arc<Doh>);

impl Resolve for DohResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let doh = self.0.clone();
        let host = normalize_host(name.as_str());
        Box::pin(async move {
            doh.lookup(host)
                .await
                .map(|addrs| Box::new(addrs.into_iter()) as Addrs)
        })
    }
}

/// 启动器统一用的 HTTP 客户端，域名先问 DoH（默认走系统代理策略）。
pub fn build_client_with_doh(doh: Arc<Doh>) -> Result<Client, HttpError> {
    build_client_with_proxy(doh, &ProxySettings::default())
}

/// 带 DoH 与代理设置的 HTTP 客户端（返回兼容 `h2_small` 主客户端）。
pub fn build_client_with_proxy(doh: Arc<Doh>, proxy: &ProxySettings) -> Result<Client, HttpError> {
    crate::http::ClientBundle::build(doh, proxy, None).map(|bundle| bundle.h2_small)
}

pub fn normalize_host(host: &str) -> String {
    host.trim().trim_end_matches('.').to_ascii_lowercase()
}

pub fn is_fake_ip(ip: IpAddr) -> bool {
    matches!(ip, IpAddr::V4(v4) if v4.octets()[0] == 198 && (v4.octets()[1] & 0xfe) == 18)
}

pub(super) fn matches_domain_suffix(host: &str, suffix: &str) -> bool {
    host == suffix
        || host
            .strip_suffix(suffix)
            .is_some_and(|rest| rest.ends_with('.'))
}

pub fn classify_domain(host: &str) -> DomainClass {
    let lower = normalize_host(host);
    if POISON_PRONE_OVERSEAS
        .iter()
        .any(|s| matches_domain_suffix(&lower, s))
    {
        DomainClass::PoisonProneOverseas
    } else if GLOBAL_ANYCAST_OFFICIAL
        .iter()
        .any(|s| matches_domain_suffix(&lower, s))
    {
        DomainClass::GlobalAnycastOfficial
    } else if DOMESTIC_OR_MIRROR
        .iter()
        .any(|s| matches_domain_suffix(&lower, s))
    {
        DomainClass::DomesticOrMirror
    } else {
        DomainClass::OtherPublic
    }
}

/// 公网域名才问 DoH：`localhost`、没有点的内网名字、`.local` / `.lan` 这类局域网名字用系统 DNS。
pub(super) fn needs_public_dns(host: &str) -> bool {
    if host.parse::<IpAddr>().is_ok() || !host.contains('.') {
        return false;
    }
    let lower = normalize_host(host);
    ![".local", ".lan", ".home", ".internal", ".localhost"]
        .iter()
        .any(|suffix| lower.ends_with(suffix))
}

/// Gate 2（防 DNS Rebinding）：公网域名解析结果中只保留严格全球单播 IP
/// （当 `allow_fake_ip = true` 时额外放行代理 TUN 的 `198.18.0.0/15`）。
pub fn filter_rebinding_addrs(
    host: &str,
    addrs: Vec<SocketAddr>,
    allow_fake_ip: bool,
) -> Result<Vec<SocketAddr>, String> {
    if !needs_public_dns(host) {
        return Ok(addrs);
    }
    let filtered: Vec<SocketAddr> = addrs
        .into_iter()
        .filter(|addr| {
            let ip = addr.ip();
            dns_wire::is_strictly_global_unicast(ip) || (allow_fake_ip && is_fake_ip(ip))
        })
        .collect();
    if filtered.is_empty() {
        return Err(format!(
            "DNS 解析返回非公网地址（已拦截潜在 DNS 重绑定）：{host}"
        ));
    }
    Ok(filtered)
}

#[cfg(test)]
thread_local! {
    /// 测试里假装系统 DNS 的回答（比如开着 TUN 时全是 Fake-IP），只在本线程生效。
    pub(super) static SYSTEM_DNS_STUB: std::cell::RefCell<HashMap<String, Vec<SocketAddr>>> =
        std::cell::RefCell::new(HashMap::new());
    /// 测试里把「试连 Fake-IP」改连到本机地址：本机有人接 = TUN 还开着，没人接 = TUN 关了。
    pub(super) static TUN_PROBE_STUB: std::cell::RefCell<HashMap<IpAddr, SocketAddr>> =
        std::cell::RefCell::new(HashMap::new());
}

/// 试连 Fake-IP 的 TCP，判断代理的 TUN 还在不在：开着时本机协议栈立刻接住，关了就连不上。
/// 不经过代理设置，只看这一层；连上后马上断开，不发任何数据。
pub(super) async fn tun_accepts_fake_ip(ip: IpAddr) -> bool {
    let target = SocketAddr::new(ip, TUN_PROBE_PORT);
    #[cfg(test)]
    let target = TUN_PROBE_STUB
        .with(|stub| stub.borrow().get(&ip).copied())
        .unwrap_or(target);
    matches!(
        tokio::time::timeout(TUN_PROBE_TIMEOUT, tokio::net::TcpStream::connect(target)).await,
        Ok(Ok(_))
    )
}

pub(super) async fn system_lookup(host: &str) -> Result<Vec<SocketAddr>, BoxError> {
    #[cfg(test)]
    if let Some(addrs) = SYSTEM_DNS_STUB.with(|stub| stub.borrow().get(host).cloned()) {
        return Ok(addrs);
    }
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, 0)).await?.collect();
    if addrs.is_empty() {
        return Err(format!("{host} 解析不到地址").into());
    }
    Ok(addrs)
}
