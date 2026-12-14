//! DoH 缓存、供应商选择、Wire 查询、Singleflight 与连接反馈。

use super::*;

impl Doh {
    pub(super) fn doh_http(&self) -> Client {
        self.doh_client
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(super) fn ipv6_suppressed(&self, now: Instant) -> bool {
        let mut guard = self
            .ipv6_suppressed_until
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match *guard {
            Some(until) if now < until => true,
            Some(_) => {
                *guard = None;
                false
            }
            None => false,
        }
    }

    pub(super) fn cached(&self, host: &str) -> Option<(Vec<IpAddr>, &'static str)> {
        let now = Instant::now();
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        match cache.get(host) {
            Some(entry) if now < entry.expires => Some((entry.ips.clone(), entry.provider_id)),
            Some(_) => {
                cache.remove(host);
                None
            }
            None => None,
        }
    }

    pub(super) fn remember(&self, host: &str, ips: &[IpAddr], provider_id: &'static str, ttl: u32) {
        let now = Instant::now();
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= MAX_CACHED_HOSTS {
            cache.retain(|_, e| now < e.expires);
            if cache.len() >= MAX_CACHED_HOSTS {
                cache.clear();
            }
        }
        cache.insert(
            host.to_owned(),
            CachedHost {
                ips: ips.to_vec(),
                provider_id,
                expires: now
                    + Duration::from_secs(u64::from(ttl.clamp(MIN_TTL_SECS, MAX_TTL_SECS))),
            },
        );
    }

    pub(super) fn select_primary_ip(
        &self,
        host: &str,
        ips: &[IpAddr],
        provider_id: Option<&'static str>,
    ) -> IpAddr {
        if let Some(pref_ip) = self.preferred_pop_ip(host) {
            self.last_served
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    host.to_owned(),
                    ServedRecord {
                        ip: pref_ip,
                        provider_id,
                    },
                );
            return pref_ip;
        }
        let now = Instant::now();
        let ipv6_suppressed = self.ipv6_suppressed(now);
        let mut bad = self.bad_ips.lock().unwrap_or_else(|e| e.into_inner());
        bad.retain(|_, until| now < *until);
        let mut demoted = self.demoted_pops.lock().unwrap_or_else(|e| e.into_inner());
        demoted.retain(|_, until| now < *until);

        let is_bad = |ip: &IpAddr| bad.contains_key(&(host.to_owned(), *ip));
        let is_avoided = |ip: &IpAddr| is_bad(ip) || demoted.contains_key(&(host.to_owned(), *ip));
        let picked = ips
            .iter()
            .copied()
            .find(|ip| ip.is_ipv4() && !is_avoided(ip))
            .or_else(|| {
                (!ipv6_suppressed)
                    .then(|| {
                        ips.iter()
                            .copied()
                            .find(|ip| ip.is_ipv6() && !is_avoided(ip))
                    })
                    .flatten()
            })
            .or_else(|| ips.iter().copied().find(|ip| ip.is_ipv4() && !is_bad(ip)))
            .or_else(|| ips.iter().copied().find(|ip| !is_bad(ip)))
            .unwrap_or(ips[0]);

        drop(demoted);
        drop(bad);
        self.last_served
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                host.to_owned(),
                ServedRecord {
                    ip: picked,
                    provider_id,
                },
            );
        picked
    }

    pub(super) fn all_ips_bad(&self, host: &str, ips: &[IpAddr]) -> bool {
        if ips.is_empty() {
            return false;
        }
        let key = normalize_host(host);
        let now = Instant::now();
        let mut bad = self.bad_ips.lock().unwrap_or_else(|e| e.into_inner());
        bad.retain(|_, until| now < *until);
        ips.iter().all(|ip| bad.contains_key(&(key.clone(), *ip)))
    }

    pub(super) fn candidate_providers(&self, host: &str) -> Vec<ProviderSpec> {
        if let Some(custom) = &self.custom_servers {
            // 测试用自定义端点
            return custom
                .iter()
                .map(|url| ProviderSpec {
                    id: "custom",
                    endpoint: std::borrow::Cow::Owned(url.clone()),
                })
                .collect();
        }
        let now = Instant::now();
        let health = self.providers.lock().unwrap_or_else(|e| e.into_inner());
        let custom_user = self
            .custom_doh_url
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .filter(|_| !health.get("user_custom").is_some_and(|h| h.is_cooling(now)))
            .map(|url| ProviderSpec {
                id: "user_custom",
                endpoint: std::borrow::Cow::Owned(url),
            });

        let sort_pool = |pool: &[ProviderDef]| -> Vec<ProviderSpec> {
            let mut active: Vec<ProviderDef> = pool
                .iter()
                .copied()
                .filter(|p| !health.get(p.id).is_some_and(|h| h.is_cooling(now)))
                .collect();
            active.sort_by(|a, b| {
                let sa = health.get(a.id).map_or(120.0, ProviderHealth::score);
                let sb = health.get(b.id).map_or(120.0, ProviderHealth::score);
                sa.total_cmp(&sb)
            });
            active.into_iter().map(ProviderSpec::from).collect()
        };

        let mut out = Vec::new();
        if let Some(u) = custom_user {
            out.push(u);
        }
        match classify_domain(host) {
            DomainClass::PoisonProneOverseas => {
                // 污染高危域严禁回退国内 DNS；若海外节点全部处于冷却，必须尊重冷却直接返回空（0ms 跳过）
                out.extend(sort_pool(OVERSEAS_POOL));
            }
            DomainClass::GlobalAnycastOfficial => {
                let mut list = sort_pool(OVERSEAS_POOL);
                if list.is_empty() && out.is_empty() {
                    // 海外节点全冷却时仅允许尝试 DNSPod（且仍过 Bogon 校验）
                    list = sort_pool(&DOMESTIC_POOL[..1]);
                }
                out.extend(list);
            }
            DomainClass::DomesticOrMirror => {
                out.extend(sort_pool(DOMESTIC_POOL));
                out.extend(sort_pool(OVERSEAS_POOL));
            }
            DomainClass::OtherPublic => {
                out.extend(sort_pool(OVERSEAS_POOL));
                out.extend(sort_pool(DOMESTIC_POOL));
            }
        }
        out
    }

    /// 按 RFC 8484 二进制查询单个节点，按 `record_health` 决定是否计入运行期 EWMA 与冷却状态。
    pub(super) async fn query_wire(
        &self,
        provider: &ProviderSpec,
        host: &str,
        qtype: u16,
    ) -> Result<(Vec<IpAddr>, u32), QueryErr> {
        self.query_wire_with_health(provider, host, qtype, true)
            .await
    }

    pub(super) async fn query_wire_with_health(
        &self,
        provider: &ProviderSpec,
        host: &str,
        qtype: u16,
        record_health: bool,
    ) -> Result<(Vec<IpAddr>, u32), QueryErr> {
        let wire_req = dns_wire::build_query(0x0000, host, qtype).ok_or(QueryErr::InvalidHost)?;
        let started = Instant::now();
        let resp = self
            .doh_http()
            .post(provider.endpoint.as_ref())
            .header(reqwest::header::CONTENT_TYPE, "application/dns-message")
            .header(reqwest::header::ACCEPT, "application/dns-message")
            .body(wire_req)
            .send()
            .await
            .map_err(|e| {
                if record_health {
                    self.mark_provider_failure(provider.id);
                }
                QueryErr::Transport(describe(&e))
            })?;
        if !resp.status().is_success() {
            let code = resp.status().as_u16();
            if record_health {
                self.mark_provider_failure(provider.id);
            }
            return Err(QueryErr::Transport(format!("服务返回 {code}")));
        }
        let bytes = resp.bytes().await.map_err(|e| {
            if record_health {
                self.mark_provider_failure(provider.id);
            }
            QueryErr::Transport(describe(&e))
        })?;
        let rtt_ms = started.elapsed().as_secs_f64() * 1000.0;
        match dns_wire::parse_ip_response(&bytes, host, qtype) {
            DnsWireOutcome::Records { ips, min_ttl } => {
                if record_health {
                    self.providers
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .entry(provider.id.to_owned())
                        .or_default()
                        .record_ok(rtt_ms);
                }
                Ok((ips, min_ttl))
            }
            DnsWireOutcome::NoData { nxdomain } => {
                if record_health {
                    self.providers
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .entry(provider.id.to_owned())
                        .or_default()
                        .record_ok(rtt_ms);
                }
                Err(QueryErr::NoRecords { nxdomain })
            }
            DnsWireOutcome::PoisonedOrBogon => {
                if record_health {
                    self.providers
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .entry(provider.id.to_owned())
                        .or_default()
                        .record_poison(Instant::now());
                }
                Err(QueryErr::Poisoned)
            }
            DnsWireOutcome::Malformed | DnsWireOutcome::ServerFailure => {
                if record_health {
                    self.mark_provider_failure(provider.id);
                }
                Err(QueryErr::Transport("DNS 报文异常".to_owned()))
            }
        }
    }

    pub(super) fn mark_provider_failure(&self, id: &str) {
        self.providers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(id.to_owned())
            .or_default()
            .record_failure(Instant::now());
    }

    pub(super) async fn resolve_via_providers(
        &self,
        host: &str,
    ) -> Option<(Vec<IpAddr>, &'static str, u32)> {
        let candidates = self.candidate_providers(host);
        if candidates.is_empty() {
            return None;
        }
        let suppress_v6 = self.ipv6_suppressed(Instant::now());

        if self.is_metered() || candidates.len() == 1 {
            for provider in candidates {
                if let Some(found) = self.query_provider_dual(&provider, host, suppress_v6).await {
                    return Some((found.0, provider.id, found.1));
                }
            }
            return None;
        }

        // 180ms 阶梯竞速：先发最优 P0，若 180ms 未返立刻拉起 P1 竞速
        let p0 = candidates[0].clone();
        let p1 = candidates[1].clone();
        let f0 = self.query_provider_dual(&p0, host, suppress_v6);
        tokio::pin!(f0);

        tokio::select! {
            res0 = &mut f0 => {
                if let Some((ips, ttl)) = res0 {
                    return Some((ips, p0.id, ttl));
                }
                // P0 在 180ms 内快速失败：必须接着询问 P1，不能直接跳过 P1 落入 candidates[2..]
                if let Some((ips, ttl)) = self.query_provider_dual(&p1, host, suppress_v6).await {
                    return Some((ips, p1.id, ttl));
                }
            }
            () = tokio::time::sleep(HEDGE_DELAY) => {
                let f1 = self.query_provider_dual(&p1, host, suppress_v6);
                tokio::pin!(f1);
                tokio::select! {
                    res0 = &mut f0 => {
                        if let Some((ips, ttl)) = res0 {
                            return Some((ips, p0.id, ttl));
                        }
                        if let Some((ips, ttl)) = f1.await {
                            return Some((ips, p1.id, ttl));
                        }
                    }
                    res1 = &mut f1 => {
                        if let Some((ips, ttl)) = res1 {
                            return Some((ips, p1.id, ttl));
                        }
                        if let Some((ips, ttl)) = f0.await {
                            return Some((ips, p0.id, ttl));
                        }
                    }
                }
            }
        }

        for provider in &candidates[2..] {
            if let Some(found) = self.query_provider_dual(provider, host, suppress_v6).await {
                return Some((found.0, provider.id, found.1));
            }
        }
        None
    }

    /// 先查 `TYPE_A`，仅明确 `NoData { nxdomain: false }` 且未抑制 IPv6 时查 `TYPE_AAAA`。
    pub(super) async fn query_provider_dual(
        &self,
        provider: &ProviderSpec,
        host: &str,
        suppress_v6: bool,
    ) -> Option<(Vec<IpAddr>, u32)> {
        match self.query_wire(provider, host, TYPE_A).await {
            Ok((ips, ttl)) => Some((ips, ttl)),
            Err(QueryErr::NoRecords { nxdomain: false }) if !suppress_v6 => {
                self.query_wire(provider, host, TYPE_AAAA).await.ok()
            }
            Err(_) => None,
        }
    }

    pub(super) async fn resolve_with_singleflight(
        &self,
        host: &str,
    ) -> Result<(Vec<IpAddr>, &'static str), String> {
        enum Role {
            Leader(watch::Sender<SingleflightPayload>),
            Follower(watch::Receiver<SingleflightPayload>),
        }

        let role = {
            let mut map = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(rx) = map.get(host) {
                Role::Follower(rx.clone())
            } else {
                let (tx, rx) = watch::channel(None);
                map.insert(host.to_owned(), rx);
                Role::Leader(tx)
            }
        };

        match role {
            Role::Follower(mut rx) => loop {
                if let Some(res) = rx.borrow().clone() {
                    return res;
                }
                if rx.changed().await.is_err() {
                    return Err("DoH 查询未返回".to_owned());
                }
            },
            Role::Leader(tx) => {
                let mut guard = SingleflightGuard {
                    map: &self.in_flight,
                    host: host.to_owned(),
                    tx: Some(tx),
                    done: false,
                };
                let outcome = match self.resolve_via_providers(host).await {
                    Some((ips, provider_id, ttl)) => {
                        self.remember(host, &ips, provider_id, ttl);
                        Ok((ips, provider_id))
                    }
                    None => {
                        // Leader 统一回退一次系统 DNS 并短缓存 30s，避免 24 并发 follower 重复刷日志与重查
                        match self.system_lookup_prioritized(host).await {
                            Ok(addrs) if !addrs.is_empty() => {
                                let ips: Vec<IpAddr> = addrs.iter().map(SocketAddr::ip).collect();
                                if !ips.iter().all(|ip| is_fake_ip(*ip)) {
                                    tracing::debug!(
                                        host,
                                        "DoH 节点冷却或未命中，已回退系统 DNS（IPv4 优先，缓存 30s）"
                                    );
                                    self.remember(host, &ips, "system", SYSTEM_FALLBACK_TTL_SECS);
                                }
                                Ok((ips, "system"))
                            }
                            _ => Err("DoH 与系统 DNS 均不可用".to_owned()),
                        }
                    }
                };
                guard.done = true;
                if let Some(tx) = guard.tx.take() {
                    let _ = tx.send(Some(outcome.clone()));
                }
                outcome
            }
        }
    }

    pub(super) async fn lookup(self: Arc<Self>, host: String) -> Result<Vec<SocketAddr>, BoxError> {
        let host = normalize_host(&host);
        if !self.is_enabled() || !needs_public_dns(&host) {
            return self.system_lookup_prioritized(&host).await;
        }

        // 先检查 Fake-IP / TUN 租约与旁路冷却状态机
        let now = Instant::now();
        let (mut tun_action, suspect_ip) = {
            let mut state = self.tun_state.lock().unwrap_or_else(|e| e.into_inner());
            match *state {
                TunLeaseState::TunActive { lease_until } if now < lease_until => (1, None), // direct TUN
                TunLeaseState::TunActive { .. } => {
                    *state = TunLeaseState::Normal;
                    (0, None)
                }
                TunLeaseState::FakeIpSuspect { probe_ip } => (0, Some(probe_ip)),
                TunLeaseState::FakeIpBypass { until } if now < until => (2, None), // bypass system_peek -> DoH
                TunLeaseState::FakeIpBypass { .. } => {
                    *state = TunLeaseState::Normal;
                    (0, None)
                }
                TunLeaseState::Normal => (0, None),
            }
        };
        if let Some(ip) = suspect_ip {
            tun_action = if self.confirm_tun_alive(ip).await {
                1
            } else {
                2
            };
        }

        if tun_action == 1
            && let Ok(addrs) = self.system_lookup_prioritized(&host).await
        {
            if let Some(first) = addrs.first() {
                self.last_served
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(
                        host.clone(),
                        ServedRecord {
                            ip: first.ip(),
                            provider_id: None,
                        },
                    );
            }
            return Ok(addrs);
        }

        if tun_action != 1
            && let Some(pref_ip) = self.preferred_pop_ip(&host)
        {
            self.last_served
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    host.clone(),
                    ServedRecord {
                        ip: pref_ip,
                        provider_id: None,
                    },
                );
            return filter_rebinding_addrs(&host, vec![SocketAddr::new(pref_ip, 0)], false)
                .map_err(Box::<dyn std::error::Error + Send + Sync>::from);
        }

        if let Some((ips, provider_id)) = self.cached(&host) {
            if provider_id != "system"
                && tun_action != 2
                && self.all_ips_bad(&host, &ips)
                && let Ok(addrs) = self.system_lookup_prioritized(&host).await
                && !addrs.is_empty()
            {
                let sys_ips: Vec<IpAddr> = addrs.iter().map(SocketAddr::ip).collect();
                if !self.all_ips_bad(&host, &sys_ips) {
                    return Ok(addrs);
                }
            }
            let primary = self.select_primary_ip(&host, &ips, Some(provider_id));
            return filter_rebinding_addrs(
                &host,
                vec![SocketAddr::new(primary, 0)],
                provider_id == "system",
            )
            .map_err(Box::<dyn std::error::Error + Send + Sync>::from);
        }

        if tun_action == 0
            && let Ok(Ok(addrs)) =
                tokio::time::timeout(SYSTEM_PEEK_TIMEOUT, system_lookup(&host)).await
            && !addrs.is_empty()
            && addrs.iter().all(|a| is_fake_ip(a.ip()))
        {
            tracing::info!(
                host,
                "检测到代理软件 Fake-IP（198.18.x.y）：授予 30s TUN 租约交由代理接管"
            );
            *self.tun_state.lock().unwrap_or_else(|e| e.into_inner()) = TunLeaseState::TunActive {
                lease_until: Instant::now() + TUN_LEASE_DURATION,
            };
            self.last_served
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    host.clone(),
                    ServedRecord {
                        ip: addrs[0].ip(),
                        provider_id: None,
                    },
                );
            return Ok(addrs);
        }

        if let Ok((ips, provider_id)) = self.resolve_with_singleflight(&host).await
            && !ips.is_empty()
        {
            if provider_id != "system"
                && tun_action != 2
                && self.all_ips_bad(&host, &ips)
                && let Ok(addrs) = self.system_lookup_prioritized(&host).await
                && !addrs.is_empty()
            {
                let sys_ips: Vec<IpAddr> = addrs.iter().map(SocketAddr::ip).collect();
                if !self.all_ips_bad(&host, &sys_ips) {
                    return Ok(addrs);
                }
            }
            let provider = (provider_id != "system").then_some(provider_id);
            let primary = self.select_primary_ip(&host, &ips, provider);
            return filter_rebinding_addrs(
                &host,
                vec![SocketAddr::new(primary, 0)],
                provider_id == "system",
            )
            .map_err(Box::<dyn std::error::Error + Send + Sync>::from);
        }

        self.system_lookup_prioritized(&host).await
    }

    pub(super) async fn system_lookup_prioritized(
        &self,
        host: &str,
    ) -> Result<Vec<SocketAddr>, BoxError> {
        let mut addrs = system_lookup(host).await?;
        let now = Instant::now();
        // 系统 DNS 返回全 Fake-IP 且不在 FakeIpBypass 冷却期时，立即激活 TUN 租约防止后续再卡 DoH
        let in_bypass = {
            let mut state = self.tun_state.lock().unwrap_or_else(|e| e.into_inner());
            let bypass = matches!(*state, TunLeaseState::FakeIpBypass { until } if now < until);
            if !bypass && !addrs.is_empty() && addrs.iter().all(|a| is_fake_ip(a.ip())) {
                *state = TunLeaseState::TunActive {
                    lease_until: now + TUN_LEASE_DURATION,
                };
            }
            bypass
        };
        addrs = filter_rebinding_addrs(host, addrs, !in_bypass)
            .map_err(Box::<dyn std::error::Error + Send + Sync>::from)?;
        let key = normalize_host(host);
        let suppress_v6 = self.ipv6_suppressed(now);
        if suppress_v6 && addrs.iter().any(SocketAddr::is_ipv4) {
            addrs.retain(SocketAddr::is_ipv4);
        }
        let mut bad = self.bad_ips.lock().unwrap_or_else(|e| e.into_inner());
        bad.retain(|_, until| now < *until);
        // 优先使用未拉黑的可用 IP，再重排为 IPv4 在前，消除坏节点与坏 IPv6 长尾
        addrs.sort_by_key(|a| {
            (
                u8::from(bad.contains_key(&(key.clone(), a.ip()))),
                u8::from(a.is_ipv6()),
            )
        });
        drop(bad);
        if let Some(first) = addrs.first() {
            self.last_served
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    host.to_owned(),
                    ServedRecord {
                        ip: first.ip(),
                        provider_id: None,
                    },
                );
        }
        Ok(addrs)
    }

    /// `FakeIpSuspect` 时试连 Fake-IP：本机接得住就续 TUN 租约、继续交给代理，接不住才进 20s 旁路。
    /// 返回试连结果；并发的几次解析各试一次，只有第一个看到待确认状态的负责改状态和写日志。
    pub(super) async fn confirm_tun_alive(&self, ip: IpAddr) -> bool {
        let alive = tun_accepts_fake_ip(ip).await;
        let now = Instant::now();
        let mut state = self.tun_state.lock().unwrap_or_else(|e| e.into_inner());
        let first = matches!(*state, TunLeaseState::FakeIpSuspect { .. });
        if alive {
            if first {
                tracing::info!(ip = %ip, "试连 Fake-IP 成功，TUN 还开着：继续交由代理接管");
                *state = TunLeaseState::TunActive {
                    lease_until: now + TUN_LEASE_DURATION,
                };
            }
            drop(state);
            *self
                .last_fake_ip_ok
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(now);
        } else if first {
            tracing::warn!(ip = %ip, "试连 Fake-IP 失败（TUN 已关闭），切入 20s DoH 旁路冷却");
            *state = TunLeaseState::FakeIpBypass {
                until: now + FAKE_IP_BYPASS_DURATION,
            };
        }
        alive
    }

    /// 传输建连成功滑动续期 TUN 租约并清理临时 RST / 降级状态。
    pub fn report_connect_ok(&self, host: &str) {
        let key = normalize_host(host);
        let now = Instant::now();
        self.first_rst
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        self.connect_failures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        self.host_degraded_until
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        let served = self
            .last_served
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned();
        if let Some(record) = served {
            if record.ip.is_ipv4() {
                *self.ipv6_failures.lock().unwrap_or_else(|e| e.into_inner()) = 0;
            }
            if is_fake_ip(record.ip) {
                *self
                    .last_fake_ip_ok
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(now);
                let mut tun = self.tun_state.lock().unwrap_or_else(|e| e.into_inner());
                if matches!(*tun, TunLeaseState::TunActive { .. }) {
                    *tun = TunLeaseState::TunActive {
                        lease_until: now + TUN_LEASE_DURATION,
                    };
                }
            }
        }
    }

    /// 传输建连/握手失败归因闭环（由 `reqwest::Error` 错误链驱动）。
    pub fn report_connect_failure(&self, host: &str, err: &reqwest::Error) -> TransportDnsAction {
        let kind = classify_connect_error_kind(err);
        self.report_connect_failure_kind(host, kind)
    }

    /// 可测试的纯状态机版本，不依赖造假 `reqwest::Error`。
    pub fn report_connect_failure_kind(
        &self,
        host: &str,
        kind: ConnectFailureKind,
    ) -> TransportDnsAction {
        let key = normalize_host(host);
        let now = Instant::now();
        let served = self
            .last_served
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned();

        // 1) Fake-IP 建连失败：区分「TUN 刚关闭导致的残留 Fake-IP」与「TUN 存活但单个远端主机不可达」
        if let Some(ref record) = served
            && is_fake_ip(record.ip)
        {
            let recent_tun_ok = self
                .last_fake_ip_ok
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some_and(|at| now.duration_since(at) <= FAKE_IP_RECENT_OK_WINDOW);
            if matches!(kind, ConnectFailureKind::TimeoutOrUnreachable) && !recent_tun_ok {
                // 一次失败分不清是 TUN 关了还是单个节点抖动（超时的错误长得一样），
                // 先记为待确认，下一次解析前试连这个 Fake-IP 再定（见 `confirm_tun_alive`）
                let mut tun = self.tun_state.lock().unwrap_or_else(|e| e.into_inner());
                if !matches!(*tun, TunLeaseState::FakeIpBypass { until } if now < until) {
                    tracing::info!(host = %key, ip = %record.ip, "Fake-IP 建连失败，下次解析前先试连确认 TUN 是否还在");
                    *tun = TunLeaseState::FakeIpSuspect {
                        probe_ip: record.ip,
                    };
                }
                drop(tun);
                self.cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&key);
                return TransportDnsAction::RetryOnceSingleStream;
            }
            // TUN 仍在工作（仅该目标主机握手被重置或远端超时）：仅降级该主机，绝不破坏全局 TUN 租约
            if self.record_host_connect_failure(&key, now) >= 2 {
                self.host_degraded_until
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key, now + HOST_DEGRADED_DURATION);
                return TransportDnsAction::SniBlockedSwitchSource;
            }
            return TransportDnsAction::RetryOnceSingleStream;
        }

        // 2) IPv6 连接黑洞熔断
        if let Some(ref record) = served
            && record.ip.is_ipv6()
            && matches!(
                kind,
                ConnectFailureKind::TimeoutOrUnreachable | ConnectFailureKind::HandshakeResetOrEof
            )
        {
            let mut fails = self.ipv6_failures.lock().unwrap_or_else(|e| e.into_inner());
            *fails = fails.saturating_add(1);
            if *fails >= 2 {
                *self
                    .ipv6_suppressed_until
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(now + IPV6_SUPPRESS_DURATION);
                self.cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&key);
                return TransportDnsAction::RetryOnceSingleStream;
            }
        }

        match kind {
            // 3) GFW TLS SNI 10054 RST 闭环：`1-Rotate → 2-RST → SniBlocked(60s)`（绝不误扣 DoH 节点分）
            ConnectFailureKind::HandshakeResetOrEof => {
                if let Some(ref record) = served {
                    self.bad_ips
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert((key.clone(), record.ip), now + BAD_IP_COOLDOWN);
                    self.evict_preferred_if(&key, record.ip);
                }
                self.cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&key);

                let mut rst = self.first_rst.lock().unwrap_or_else(|e| e.into_inner());
                let cur_ip = served.as_ref().map(|r| r.ip);
                match (rst.get(&key).copied(), cur_ip) {
                    (Some((prev_ip, first_at)), Some(ip))
                        if prev_ip != ip && now.duration_since(first_at) <= FIRST_RST_WINDOW =>
                    {
                        rst.remove(&key);
                        self.sni_blocked_until
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(key.clone(), now + SNI_BLOCKED_DURATION);
                        self.host_degraded_until
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(key, now + HOST_DEGRADED_DURATION);
                        TransportDnsAction::SniBlockedSwitchSource
                    }
                    (_, Some(ip)) => {
                        rst.insert(key, (ip, now));
                        TransportDnsAction::RetryOnceSingleStream
                    }
                    _ => {
                        if self.record_host_connect_failure(&key, now) >= 2 {
                            self.host_degraded_until
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(key, now + HOST_DEGRADED_DURATION);
                            TransportDnsAction::SniBlockedSwitchSource
                        } else {
                            TransportDnsAction::RetryOnceSingleStream
                        }
                    }
                }
            }
            // 4) 证书名/签发者错配：高置信污染 IP，拉黑 600s 并对对应 DoH 节点加污染罚分
            ConnectFailureKind::TlsCertMismatch => {
                if let Some(ref record) = served {
                    self.bad_ips
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert((key.clone(), record.ip), now + CERT_POISON_COOLDOWN);
                    self.evict_preferred_if(&key, record.ip);
                    if let Some(pid) = record.provider_id {
                        self.providers
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .entry(pid.to_owned())
                            .or_default()
                            .record_poison(now);
                    }
                }
                self.cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&key);
                TransportDnsAction::RetryOnceSingleStream
            }
            // 5) 连续建连超时/黑洞 IP（如被污染或静默丢 SYN 的源）：2 次即标主机降级 120s 秒切官方互备 CDN
            ConnectFailureKind::TimeoutOrUnreachable => {
                if let Some(ref record) = served {
                    self.bad_ips
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert((key.clone(), record.ip), now + BAD_IP_COOLDOWN);
                    self.evict_preferred_if(&key, record.ip);
                }
                self.cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&key);
                if self.record_host_connect_failure(&key, now) >= 2 {
                    self.host_degraded_until
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(key, now + HOST_DEGRADED_DURATION);
                    TransportDnsAction::SniBlockedSwitchSource
                } else {
                    TransportDnsAction::RetryOnceSingleStream
                }
            }
            ConnectFailureKind::Other => TransportDnsAction::None,
        }
    }

    pub(super) fn record_host_connect_failure(&self, key: &str, now: Instant) -> u32 {
        let mut map = self
            .connect_failures
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entry = map.entry(key.to_owned()).or_insert((0, now));
        if now.duration_since(entry.1) > FIRST_RST_WINDOW {
            *entry = (1, now);
        } else {
            entry.0 = entry.0.saturating_add(1);
            entry.1 = now;
        }
        entry.0
    }
}
