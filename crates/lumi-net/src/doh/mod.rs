//! RFC 8484 纯 IP 分层 DoH、Fake-IP 租约状态机、双栈治理与 Transport-to-DNS 精准反馈。
//!
//! - 全程采用纯 IP `POST {endpoint}` + `application/dns-message`（RFC 8484 二进制协议），解析 DoH 端点本身零 DNS 依赖；
//! - `PoisonProneOverseas`（`neoforged.net` / `modrinth.com` / `curseforge.com` / `forgecdn.net` / `github.com` 等）
//!   严格隔离在 `OverseasClean`（`1.0.0.1` / `1.1.1.1` / `9.9.9.9`），绝不回退国内 DNS 防缓存污染；
//! - 30s TUN 租约 + 20s `FakeIpBypass` 冷却：关闭 Clash TUN 后击穿 Windows `Dnscache` 残留 `198.18.x.y`；
//!   Fake-IP 建连失败后先进 `FakeIpSuspect`，下一次解析前试连该 Fake-IP 的 TCP：TUN 开着时本机立刻接住，
//!   继续交给代理；连不上才判定 TUN 已关、进旁路（单个节点抖动不再误杀全局）；
//! - 每次主连接仅投放 1 个优选主 IP 并记 `last_served`，精准支持 `1-Rotate → 2-RST → SniBlocked(60s)` 闭环。

use std::collections::HashMap;
use std::error::Error as StdError;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use reqwest::Client;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use tokio::sync::watch;

use lumi_foundation::config::ProxySettings;

use super::dns_wire::{self, DnsWireOutcome, TYPE_A, TYPE_AAAA};
use super::http::{HttpError, USER_AGENT};
use super::proxy_watch::{SystemProxySnapshot, apply_proxy_settings};

/// 海外干净纯 IP RFC 8484 DoH 节点池（P0 `1.0.0.1` 规避 Cloudflare `1.1.1.1` 部分地区 QoS 限流）。
const OVERSEAS_POOL: &[ProviderDef] = &[
    ProviderDef {
        id: "cf_secondary",
        endpoint: "https://1.0.0.1/dns-query",
    },
    ProviderDef {
        id: "cf_primary",
        endpoint: "https://1.1.1.1/dns-query",
    },
    ProviderDef {
        id: "quad9",
        endpoint: "https://9.9.9.9/dns-query",
    },
];

/// 国内纯 IP RFC 8484 DoH 节点池。
const DOMESTIC_POOL: &[ProviderDef] = &[
    ProviderDef {
        id: "dnspod",
        endpoint: "https://1.12.12.12/dns-query",
    },
    ProviderDef {
        id: "alidns",
        endpoint: "https://223.5.5.5/dns-query",
    },
];

const POISON_PRONE_OVERSEAS: &[&str] = &[
    "neoforged.net",
    "github.com",
    "githubusercontent.com",
    "modrinth.com",
    "curseforge.com",
    "forgecdn.net",
    "minecraftforge.net",
    "fabricmc.net",
    "quiltmc.org",
    "legacyfabric.net",
    "glass-launcher.net",
    "maven.org",
    "adoptium.net",
];

const GLOBAL_ANYCAST_OFFICIAL: &[&str] = &[
    "mojang.com",
    "minecraft.net",
    "minecraftservices.com",
    "microsoftonline.com",
    "microsoft.com",
    "xboxlive.com",
];

/// 国内服务与镜像：优先国内 DoH，拿到就近节点（哔哩哔哩 Index 翻译、BMCLAPI、MCIM 等）。
const DOMESTIC_OR_MIRROR: &[&str] = &[
    "cn",
    "aliyuncs.com",
    "aliyun.com",
    "bilibili.com",
    "bilivideo.com",
    "hdslb.com",
    "bangbang93.com",
    "mcimirror.top",
];

const SYSTEM_PEEK_TIMEOUT: Duration = Duration::from_millis(400);
const QUERY_CONNECT_TIMEOUT: Duration = Duration::from_millis(1200);
const QUERY_TOTAL_TIMEOUT: Duration = Duration::from_millis(2200);
const HEDGE_DELAY: Duration = Duration::from_millis(180);
const TUN_LEASE_DURATION: Duration = Duration::from_secs(30);
const FAKE_IP_RECENT_OK_WINDOW: Duration = Duration::from_secs(5);
const FAKE_IP_BYPASS_DURATION: Duration = Duration::from_secs(20);
/// 试连 Fake-IP 的 TCP：TUN 开着时由本机协议栈立刻接住（真机日志里 1 毫秒内），1 秒足够。
const TUN_PROBE_TIMEOUT: Duration = Duration::from_secs(1);
const TUN_PROBE_PORT: u16 = 443;
const SNI_BLOCKED_DURATION: Duration = Duration::from_secs(60);
const HOST_DEGRADED_DURATION: Duration = Duration::from_secs(120);
const FIRST_RST_WINDOW: Duration = Duration::from_secs(60);
const BAD_IP_COOLDOWN: Duration = Duration::from_secs(120);
const CERT_POISON_COOLDOWN: Duration = Duration::from_secs(600);
const IPV6_SUPPRESS_DURATION: Duration = Duration::from_secs(600);
const MIN_TTL_SECS: u32 = 30;
const SYSTEM_FALLBACK_TTL_SECS: u32 = 30;
const MAX_TTL_SECS: u32 = 600;
const MAX_CACHED_HOSTS: usize = 512;
const COOLDOWN_STEPS_SECS: [u64; 3] = [30, 60, 120];
const MAX_POP_DISCOVERY_PROVIDERS: usize = 3;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug, Clone, Copy)]
struct ProviderDef {
    id: &'static str,
    endpoint: &'static str,
}

#[derive(Debug, Clone)]
struct ProviderSpec {
    id: &'static str,
    endpoint: std::borrow::Cow<'static, str>,
}

impl From<ProviderDef> for ProviderSpec {
    fn from(def: ProviderDef) -> Self {
        Self {
            id: def.id,
            endpoint: std::borrow::Cow::Borrowed(def.endpoint),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DomainClass {
    PoisonProneOverseas,
    GlobalAnycastOfficial,
    DomesticOrMirror,
    OtherPublic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportDnsAction {
    RetryOnceSingleStream,
    SniBlockedSwitchSource,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectFailureKind {
    HandshakeResetOrEof,
    TlsCertMismatch,
    TimeoutOrUnreachable,
    Other,
}

#[derive(Debug, Clone)]
enum TunLeaseState {
    Normal,
    TunActive {
        lease_until: Instant,
    },
    /// Fake-IP 建连失败了一次，还不能断定 TUN 已关：下一次解析前先试连 `probe_ip` 的 TCP。
    FakeIpSuspect {
        probe_ip: IpAddr,
    },
    FakeIpBypass {
        until: Instant,
    },
}

#[derive(Debug, Clone)]
struct ProviderHealth {
    ewma_rtt_ms: f64,
    consecutive_failures: u32,
    poison_strikes: u32,
    cooldown_until: Option<Instant>,
    cooldown_level: u8,
}

impl Default for ProviderHealth {
    fn default() -> Self {
        Self {
            ewma_rtt_ms: 120.0,
            consecutive_failures: 0,
            poison_strikes: 0,
            cooldown_until: None,
            cooldown_level: 0,
        }
    }
}

impl ProviderHealth {
    fn is_cooling(&self, now: Instant) -> bool {
        self.cooldown_until.is_some_and(|until| now < until)
    }

    fn score(&self) -> f64 {
        self.ewma_rtt_ms
            + 300.0 * f64::from(self.consecutive_failures)
            + 1000.0 * f64::from(self.poison_strikes)
    }

    fn record_ok(&mut self, rtt_ms: f64) {
        self.ewma_rtt_ms = 0.7 * self.ewma_rtt_ms + 0.3 * rtt_ms.clamp(5.0, 2200.0);
        self.consecutive_failures = 0;
        self.cooldown_until = None;
        self.cooldown_level = 0;
    }

    fn record_failure(&mut self, now: Instant) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        // 节点一旦超时或建连失败立即进入独立指数冷却（30s -> 60s -> 120s），绝不让死节点拖慢每次请求
        let idx = usize::from(self.cooldown_level).min(COOLDOWN_STEPS_SECS.len() - 1);
        self.cooldown_until = Some(now + Duration::from_secs(COOLDOWN_STEPS_SECS[idx]));
        self.cooldown_level = self.cooldown_level.saturating_add(1);
    }

    fn record_poison(&mut self, now: Instant) {
        self.poison_strikes = self.poison_strikes.saturating_add(1);
        self.cooldown_until = Some(now + Duration::from_secs(120));
    }
}

#[derive(Debug, Clone)]
struct CachedHost {
    ips: Vec<IpAddr>,
    provider_id: &'static str,
    expires: Instant,
}

#[derive(Debug, Clone)]
struct ServedRecord {
    ip: IpAddr,
    provider_id: Option<&'static str>,
}

type SingleflightPayload = Option<Result<(Vec<IpAddr>, &'static str), String>>;
type InFlightMap = HashMap<String, watch::Receiver<SingleflightPayload>>;

struct SingleflightGuard<'a> {
    map: &'a Mutex<InFlightMap>,
    host: String,
    tx: Option<watch::Sender<SingleflightPayload>>,
    done: bool,
}

impl Drop for SingleflightGuard<'_> {
    fn drop(&mut self) {
        if !self.done
            && let Some(tx) = self.tx.take()
        {
            let _ = tx.send(Some(Err("DoH 查询被取消".to_owned())));
        }
        self.map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.host);
    }
}

/// DoH 解析器。`Arc<Doh>` 同时服务下载引擎、代理热重载与设置页「测试 DoH」。
pub struct Doh {
    enabled: AtomicBool,
    metered: AtomicBool,
    doh_client: RwLock<Client>,
    custom_servers: Option<Vec<String>>,
    custom_doh_url: RwLock<Option<String>>,
    cache: Mutex<HashMap<String, CachedHost>>,
    in_flight: Mutex<InFlightMap>,
    providers: Mutex<HashMap<String, ProviderHealth>>,
    tun_state: Mutex<TunLeaseState>,
    last_fake_ip_ok: Mutex<Option<Instant>>,
    last_served: Mutex<HashMap<String, ServedRecord>>,
    bad_ips: Mutex<HashMap<(String, IpAddr), Instant>>,
    preferred_pops: Mutex<HashMap<String, (IpAddr, Instant)>>,
    demoted_pops: Mutex<HashMap<(String, IpAddr), Instant>>,
    first_rst: Mutex<HashMap<String, (IpAddr, Instant)>>,
    connect_failures: Mutex<HashMap<String, (u32, Instant)>>,
    sni_blocked_until: Mutex<HashMap<String, Instant>>,
    host_degraded_until: Mutex<HashMap<String, Instant>>,
    ipv6_failures: Mutex<u32>,
    ipv6_suppressed_until: Mutex<Option<Instant>>,
}

impl Doh {
    pub fn new(enabled: bool) -> Result<Self, HttpError> {
        Self::build_internal(enabled, None)
    }

    #[cfg(test)]
    fn with_servers(enabled: bool, servers: Vec<String>) -> Result<Self, HttpError> {
        Self::build_internal(enabled, Some(servers))
    }

    fn build_internal(
        enabled: bool,
        custom_servers: Option<Vec<String>>,
    ) -> Result<Self, HttpError> {
        let doh_client = build_doh_client(&ProxySettings::default(), None)?;
        Ok(Self {
            enabled: AtomicBool::new(enabled),
            metered: AtomicBool::new(false),
            doh_client: RwLock::new(doh_client),
            custom_servers,
            custom_doh_url: RwLock::new(None),
            cache: Mutex::new(HashMap::new()),
            in_flight: Mutex::new(HashMap::new()),
            providers: Mutex::new(HashMap::new()),
            tun_state: Mutex::new(TunLeaseState::Normal),
            last_fake_ip_ok: Mutex::new(None),
            last_served: Mutex::new(HashMap::new()),
            bad_ips: Mutex::new(HashMap::new()),
            preferred_pops: Mutex::new(HashMap::new()),
            demoted_pops: Mutex::new(HashMap::new()),
            first_rst: Mutex::new(HashMap::new()),
            connect_failures: Mutex::new(HashMap::new()),
            sni_blocked_until: Mutex::new(HashMap::new()),
            host_degraded_until: Mutex::new(HashMap::new()),
            ipv6_failures: Mutex::new(0),
            ipv6_suppressed_until: Mutex::new(None),
        })
    }

    /// 同步内部 DoH HTTP 客户端的代理模式（如设为 `Direct` 时 DoH 也绝不走残留系统代理）。
    pub fn sync_proxy(&self, proxy: &ProxySettings) -> Result<(), HttpError> {
        self.sync_proxy_with_snapshot(proxy, None)
    }

    pub fn sync_proxy_with_snapshot(
        &self,
        proxy: &ProxySettings,
        sys_snap: Option<&SystemProxySnapshot>,
    ) -> Result<(), HttpError> {
        let next = build_doh_client(proxy, sys_snap)?;
        *self.doh_client.write().unwrap_or_else(|e| e.into_inner()) = next;
        Ok(())
    }

    pub fn set_enabled(&self, enabled: bool) {
        if self.enabled.swap(enabled, Ordering::Relaxed) != enabled {
            tracing::info!(enabled, "DoH 开关变了");
            self.on_network_epoch_change();
        }
    }

    pub fn set_custom_url(&self, url: Option<String>) {
        let changed = {
            let mut guard = self
                .custom_doh_url
                .write()
                .unwrap_or_else(|e| e.into_inner());
            if *guard != url {
                *guard = url;
                true
            } else {
                false
            }
        };
        if changed {
            tracing::info!("自定义 DoH 地址已更新");
            self.on_network_epoch_change();
        }
    }

    /// 返回当前最健康 DoH 节点的简短摘要（供设置页状态条展示），未启用时返回 `None`。
    pub fn best_provider_summary(&self) -> Option<String> {
        if !self.is_enabled() {
            return None;
        }
        if self.is_tun_active() {
            return Some("代理接管 DNS".to_owned());
        }
        let now = Instant::now();
        let health = self.providers.lock().unwrap_or_else(|e| e.into_inner());
        let mut best: Option<(&str, f64)> = None;
        for (id, st) in health.iter() {
            if st.is_cooling(now) || st.consecutive_failures > 0 {
                continue;
            }
            if best.is_none_or(|(_, ms)| st.ewma_rtt_ms < ms) {
                best = Some((id.as_str(), st.ewma_rtt_ms));
            }
        }
        let (id, rtt) = best?;
        let label = match id {
            "user_custom" => "自定义 DoH",
            "cf_primary" | "cf_secondary" => "Cloudflare DoH",
            "quad9" => "Quad9 DoH",
            "dnspod" => "DNSPod DoH",
            "alidns" => "阿里 DoH",
            _ => "DoH",
        };
        Some(format!("{label} {}ms", rtt.round() as u32))
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn set_metered(&self, metered: bool) {
        self.metered.store(metered, Ordering::Relaxed);
    }

    pub fn is_metered(&self) -> bool {
        self.metered.load(Ordering::Relaxed)
    }

    pub fn is_tun_active(&self) -> bool {
        let mut state = self.tun_state.lock().unwrap_or_else(|e| e.into_inner());
        match *state {
            TunLeaseState::TunActive { lease_until } if Instant::now() < lease_until => true,
            TunLeaseState::TunActive { .. } => {
                *state = TunLeaseState::Normal;
                false
            }
            _ => false,
        }
    }

    pub fn is_sni_blocked(&self, host: &str) -> bool {
        let key = normalize_host(host);
        let mut map = self
            .sni_blocked_until
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match map.get(&key).copied() {
            Some(until) if Instant::now() < until => true,
            Some(_) => {
                map.remove(&key);
                false
            }
            None => false,
        }
    }

    /// 主机是否处于 SNI 阻断或连续建连超时降级状态（供下载器与官方互备 CDN 秒切跳过）。
    pub fn is_host_degraded(&self, host: &str) -> bool {
        if self.is_sni_blocked(host) {
            return true;
        }
        let key = normalize_host(host);
        let mut map = self
            .host_degraded_until
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match map.get(&key).copied() {
            Some(until) if Instant::now() < until => true,
            Some(_) => {
                map.remove(&key);
                false
            }
            None => false,
        }
    }

    /// 一键自愈切官方源重试时显式避让故障主机：
    /// 1. 将最近一次分发给该主机的 IP 放入短期拉黑冷却表并驱逐其优选 POP；
    /// 2. 清空该主机的 DNS 缓存以强制重新解析；
    /// 3. 将该主机标记为降级冷却（120s），令官方互备 CDN 自动切至首位。
    pub fn mark_host_degraded_for_retry(&self, host: &str) {
        let key = normalize_host(host);
        if key.is_empty() {
            return;
        }
        let now = Instant::now();
        let served = self
            .last_served
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        if let Some(record) = served {
            self.bad_ips
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert((key.clone(), record.ip), now + BAD_IP_COOLDOWN);
            self.evict_preferred_if(&key, record.ip);
        }
        self.preferred_pops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        self.host_degraded_until
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, now + HOST_DEGRADED_DURATION);
    }

    /// 注入官方多 `/24` 比测胜出的优选边缘 IP（严格经过 Gate 2 全局单播检查）。
    pub fn set_preferred_pop_ip(&self, host: &str, ip: IpAddr, ttl: Duration) -> bool {
        if !dns_wire::is_strictly_global_unicast(ip) {
            return false;
        }
        let key = normalize_host(host);
        let until = Instant::now() + ttl;
        self.preferred_pops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), (ip, until));
        self.demoted_pops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(key, ip));
        true
    }

    /// 清除当前主机的优选 POP IP，可选将其加入短暂降级名单（避免立即重选回慢边缘）。
    pub fn clear_preferred_pop_ip(&self, host: &str, demote: Option<(IpAddr, Duration)>) {
        let key = normalize_host(host);
        self.preferred_pops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        if let Some((ip, ttl)) = demote {
            self.demoted_pops
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert((key, ip), Instant::now() + ttl);
        }
    }

    /// 读取当前有效（未过期、未拉黑、未降级）的优选 POP IP。
    pub fn preferred_pop_ip(&self, host: &str) -> Option<IpAddr> {
        let key = normalize_host(host);
        let now = Instant::now();
        let candidate = {
            let mut pref = self
                .preferred_pops
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match pref.get(&key).copied() {
                Some((ip, until)) if now < until => Some(ip),
                Some(_) => {
                    pref.remove(&key);
                    None
                }
                None => None,
            }
        }?;
        let bad = self
            .bad_ips
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(key.clone(), candidate))
            .is_some_and(|&u| now < u);
        let demoted = self
            .demoted_pops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(key.clone(), candidate))
            .is_some_and(|&u| now < u);
        if bad || demoted {
            self.preferred_pops
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
            None
        } else {
            Some(candidate)
        }
    }

    /// 查询最近一次分发给该主机的 IP（用于边缘比测对比基线与回滚验证）。
    pub fn current_served_ip(&self, host: &str) -> Option<IpAddr> {
        let key = normalize_host(host);
        self.last_served
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .map(|r| r.ip)
    }

    fn evict_preferred_if(&self, key: &str, bad_ip: IpAddr) {
        let mut pref = self
            .preferred_pops
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if pref.get(key).is_some_and(|&(ip, _)| ip == bad_ip) {
            pref.remove(key);
        }
    }

    /// 异步收集最多 `max_subnets` 个不同 `/24`（或 IPv6 `/48`）的干净公网边缘 IP，供边缘节点优选使用。
    pub async fn discover_distinct_pop_ips(&self, host: &str, max_subnets: usize) -> Vec<IpAddr> {
        let key = normalize_host(host);
        if !self.is_enabled()
            || self.is_metered()
            || self.is_tun_active()
            || !needs_public_dns(&key)
        {
            return Vec::new();
        }
        let mut pool = Vec::new();
        if let Some((ips, _)) = self.cached(&key) {
            pool.extend(ips);
        }
        let providers: Vec<ProviderSpec> = self
            .candidate_providers(&key)
            .into_iter()
            .take(MAX_POP_DISCOVERY_PROVIDERS)
            .collect();
        if !providers.is_empty() {
            let futs = providers.iter().map(|p| self.query_wire(p, &key, TYPE_A));
            for (ips, _) in futures_util::future::join_all(futs)
                .await
                .into_iter()
                .flatten()
            {
                pool.extend(ips);
            }
        }
        let now = Instant::now();
        let bad = self
            .bad_ips
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let demoted = self
            .demoted_pops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        pool.retain(|ip| {
            dns_wire::is_strictly_global_unicast(*ip)
                && !bad.get(&(key.clone(), *ip)).is_some_and(|&u| now < u)
                && !demoted.get(&(key.clone(), *ip)).is_some_and(|&u| now < u)
        });
        super::edge_opt::dedupe_by_subnet(&pool, max_subnets)
    }

    /// 网络变更（代理开关、休眠唤醒、DoH 开关）时立刻清空陈旧缓存与冷却状态。
    pub fn on_network_epoch_change(&self) {
        *self.tun_state.lock().unwrap_or_else(|e| e.into_inner()) = TunLeaseState::Normal;
        *self
            .last_fake_ip_ok
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.last_served
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.bad_ips
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.preferred_pops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.demoted_pops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.first_rst
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.connect_failures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.sni_blocked_until
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.host_degraded_until
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.providers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        *self.ipv6_failures.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        *self
            .ipv6_suppressed_until
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }
}

mod probe;
mod resolve;
pub use probe::*;

#[cfg(test)]
mod tests;
