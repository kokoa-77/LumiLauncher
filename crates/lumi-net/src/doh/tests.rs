use super::*;

#[test]
fn poison_prone_overseas_hosts_strictly_exclude_domestic_dns() {
    let doh = Doh::new(true).unwrap();
    for host in [
        "maven.neoforged.net",
        "cdn.modrinth.com",
        "edge.forgecdn.net",
        "api.curseforge.com",
    ] {
        let candidates = doh.candidate_providers(host);
        assert!(
            candidates
                .iter()
                .all(|p| { matches!(p.id, "cf_secondary" | "cf_primary" | "quad9") }),
            "{host} candidates leaked domestic DNS"
        );
    }
    let domestic = doh.candidate_providers("mirrors.tuna.tsinghua.edu.cn");
    assert!(matches!(domestic[0].id, "dnspod" | "alidns"));
}

#[test]
fn domestic_and_global_official_hosts_prioritize_domestic_doh_with_overseas_fallback() {
    let doh = Doh::new(true).unwrap();
    for host in [
        "index-translate.bilibili.com",
        "piston-meta.mojang.com",
        "edge.microsoft.com",
        "bmclapi2.bangbang93.com",
    ] {
        let candidates = doh.candidate_providers(host);
        assert!(
            matches!(candidates[0].id, "dnspod" | "alidns"),
            "{host} should try domestic DoH first: {:?}",
            candidates.iter().map(|p| p.id).collect::<Vec<_>>()
        );
        assert!(
            candidates
                .iter()
                .any(|p| matches!(p.id, "cf_secondary" | "cf_primary" | "quad9")),
            "{host} should keep overseas fallback"
        );
    }
    for host in ["cdn.modrinth.com", "maven.neoforged.net"] {
        assert!(
            doh.candidate_providers(host)
                .iter()
                .all(|p| matches!(p.id, "cf_secondary" | "cf_primary" | "quad9")),
            "{host} must stay overseas-only"
        );
    }
}

#[test]
fn tun_lease_fake_ip_suspect_and_epoch_reset_work() {
    let doh = Doh::new(true).unwrap();
    *doh.tun_state.lock().unwrap() = TunLeaseState::TunActive {
        lease_until: Instant::now() + Duration::from_secs(8),
    };
    assert!(doh.is_tun_active());
    doh.last_served.lock().unwrap().insert(
        "piston-meta.mojang.com".to_owned(),
        ServedRecord {
            ip: "198.18.0.55".parse().unwrap(),
            provider_id: None,
        },
    );
    let action = doh.report_connect_failure_kind(
        "piston-meta.mojang.com",
        ConnectFailureKind::TimeoutOrUnreachable,
    );
    assert_eq!(action, TransportDnsAction::RetryOnceSingleStream);
    assert!(!doh.is_tun_active());
    // 一次失败先待确认（下一次解析前试连），是否进旁路由试连结果决定
    assert!(matches!(
        *doh.tun_state.lock().unwrap(),
        TunLeaseState::FakeIpSuspect { .. }
    ));

    doh.on_network_epoch_change();
    assert!(matches!(
        *doh.tun_state.lock().unwrap(),
        TunLeaseState::Normal
    ));
}

#[test]
fn two_rst_on_distinct_ips_marks_sni_blocked_without_blaming_doh() {
    let doh = Doh::new(true).unwrap();
    doh.last_served.lock().unwrap().insert(
        "maven.neoforged.net".to_owned(),
        ServedRecord {
            ip: "185.199.108.1".parse().unwrap(),
            provider_id: Some("cf_secondary"),
        },
    );
    assert_eq!(
        doh.report_connect_failure_kind(
            "maven.neoforged.net",
            ConnectFailureKind::HandshakeResetOrEof,
        ),
        TransportDnsAction::RetryOnceSingleStream
    );
    assert!(!doh.is_sni_blocked("maven.neoforged.net"));

    doh.last_served.lock().unwrap().insert(
        "maven.neoforged.net".to_owned(),
        ServedRecord {
            ip: "185.199.109.1".parse().unwrap(),
            provider_id: Some("cf_primary"),
        },
    );
    assert_eq!(
        doh.report_connect_failure_kind(
            "maven.neoforged.net",
            ConnectFailureKind::HandshakeResetOrEof,
        ),
        TransportDnsAction::SniBlockedSwitchSource
    );
    assert!(doh.is_sni_blocked("maven.neoforged.net"));

    let health = doh.providers.lock().unwrap();
    assert!(!health.contains_key("cf_secondary"));
    assert!(!health.contains_key("cf_primary"));
}

#[test]
fn ipv6_suppressed_after_two_failures() {
    let doh = Doh::new(true).unwrap();
    doh.last_served.lock().unwrap().insert(
        "cdn.modrinth.com".to_owned(),
        ServedRecord {
            ip: "2606:4700::1".parse().unwrap(),
            provider_id: Some("cf_secondary"),
        },
    );
    doh.report_connect_failure_kind("cdn.modrinth.com", ConnectFailureKind::TimeoutOrUnreachable);
    assert!(!doh.ipv6_suppressed(Instant::now()));
    doh.report_connect_failure_kind("cdn.modrinth.com", ConnectFailureKind::TimeoutOrUnreachable);
    assert!(doh.ipv6_suppressed(Instant::now()));
}

#[test]
fn local_names_skip_doh() {
    assert!(needs_public_dns("piston-meta.mojang.com"));
    assert!(!needs_public_dns("localhost"));
    assert!(!needs_public_dns("nas"));
    assert!(!needs_public_dns("printer.local"));
    assert!(!needs_public_dns("app.localhost"));
    assert!(!needs_public_dns("127.0.0.1"));
}

#[test]
fn cache_follows_ttl() {
    let doh = Doh::with_servers(true, Vec::new()).unwrap();
    let ip: IpAddr = "1.2.3.4".parse().unwrap();
    doh.remember("a.com", &[ip], "cf_secondary", 9);
    assert_eq!(
        doh.cached("a.com"),
        Some((vec![ip], "cf_secondary")),
        "TTL 太短按 30 秒记"
    );
    doh.cache.lock().unwrap().get_mut("a.com").unwrap().expires = Instant::now();
    assert_eq!(doh.cached("a.com"), None, "过期就不用了");
}

#[test]
fn proxy_fake_ips_are_recognised() {
    for ip in ["198.18.3.1", "198.19.255.1"] {
        assert!(is_fake_ip(ip.parse().unwrap()), "{ip}");
    }
    for ip in ["198.17.0.1", "198.20.0.1", "150.171.110.100"] {
        assert!(!is_fake_ip(ip.parse().unwrap()), "{ip}");
    }
}

#[test]
fn servers_have_readable_names() {
    assert_eq!(
        server_label("https://223.5.5.5/dns-query"),
        "阿里 DoH (223.5.5.5)"
    );
    assert_eq!(
        server_label("https://1.0.0.1/dns-query"),
        "Cloudflare DoH (1.0.0.1)"
    );
    assert_eq!(server_label("https://dns.example/q"), "DoH dns.example");
}

#[tokio::test]
async fn test_lists_every_server_and_the_system() {
    let doh = Doh::with_servers(false, vec!["https://127.0.0.1:9/dns-query".to_owned()]).unwrap();
    let probes = doh.test().await;
    assert_eq!(probes.len(), 2);
    assert_eq!(probes[0].name, "DoH 127.0.0.1");
    assert!(probes[0].ms.is_none());
    assert!(
        matches!(probes[0].error.as_deref(), Some("连不上" | "超时")),
        "{:?}",
        probes[0].error
    );
    assert!(probes[1].name.starts_with("系统 DNS"), "{}", probes[1].name);
    // 测试探针不应把节点写进冷却期
    assert!(doh.providers.lock().unwrap().is_empty());
}

#[tokio::test]
async fn fast_p0_failure_falls_back_to_p1_instead_of_skipping_it() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // 一个只返回 SERVFAIL (P0)、一个返回合法 A 记录 (P1)，测试本地 HTTP/HTTPS？
    // 这里验证 wire 构建/解析与 2-node custom_servers 下 P0 快速失败时不会跳过 P1：
    let dead = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = dead.local_addr().unwrap();
    drop(dead); // 立刻拒连（<180ms 快速失败）

    // P1 通过明文 HTTP 服务器仅校验是否真的收到请求（即使 HTTPS 失败或端口被测到）
    let p1_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let p1_hits_srv = p1_hits.clone();
    let p1_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let p1_addr = p1_listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = p1_listener.accept().await {
            p1_hits_srv.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            let mut buf = [0u8; 256];
            let _ = sock.read(&mut buf).await;
            let _ = sock.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
        }
    });

    let doh = Doh::with_servers(
        true,
        vec![
            format!("http://{dead_addr}/dns-query"),
            format!("http://{p1_addr}/dns-query"),
        ],
    )
    .unwrap();
    let _ = doh.resolve_via_providers("example.com").await;
    assert!(
        p1_hits.load(std::sync::atomic::Ordering::Acquire) >= 1,
        "P0 快速失败后必须紧接着询问 P1"
    );
}

#[test]
fn cooling_overseas_pool_returns_empty_without_retrying_dead_nodes() {
    let doh = Doh::new(true).unwrap();
    for id in ["cf_secondary", "cf_primary", "quad9"] {
        doh.mark_provider_failure(id);
    }
    assert!(
        doh.candidate_providers("maven.neoforged.net").is_empty(),
        "全员冷却时必须 0ms 跳过，绝不反复超时重试"
    );
}

#[test]
fn two_connect_timeouts_mark_host_degraded_and_reset_on_ok() {
    let doh = Doh::new(true).unwrap();
    assert_eq!(
        doh.report_connect_failure_kind(
            "maven.neoforged.net",
            ConnectFailureKind::TimeoutOrUnreachable,
        ),
        TransportDnsAction::RetryOnceSingleStream
    );
    assert!(!doh.is_host_degraded("maven.neoforged.net"));
    assert_eq!(
        doh.report_connect_failure_kind(
            "maven.neoforged.net",
            ConnectFailureKind::TimeoutOrUnreachable,
        ),
        TransportDnsAction::SniBlockedSwitchSource
    );
    assert!(doh.is_host_degraded("maven.neoforged.net"));

    doh.report_connect_ok("maven.neoforged.net");
    assert!(!doh.is_host_degraded("maven.neoforged.net"));
}

#[test]
fn active_tun_is_preserved_when_single_host_rsts_or_tun_recently_succeeded() {
    let doh = Doh::new(true).unwrap();
    *doh.tun_state.lock().unwrap() = TunLeaseState::TunActive {
        lease_until: Instant::now() + Duration::from_secs(30),
    };
    doh.last_served.lock().unwrap().insert(
        "piston-meta.mojang.com".to_owned(),
        ServedRecord {
            ip: "198.18.0.10".parse().unwrap(),
            provider_id: None,
        },
    );
    doh.report_connect_ok("piston-meta.mojang.com");

    doh.last_served.lock().unwrap().insert(
        "maven.neoforged.net".to_owned(),
        ServedRecord {
            ip: "198.18.0.99".parse().unwrap(),
            provider_id: None,
        },
    );
    doh.report_connect_failure_kind(
        "maven.neoforged.net",
        ConnectFailureKind::TimeoutOrUnreachable,
    );
    assert!(
        doh.is_tun_active(),
        "其他主机刚通过 TUN 建连成功，单主机超时不应误杀全局 TUN 租约"
    );
    let action = doh.report_connect_failure_kind(
        "maven.neoforged.net",
        ConnectFailureKind::TimeoutOrUnreachable,
    );
    assert_eq!(action, TransportDnsAction::SniBlockedSwitchSource);
    assert!(doh.is_host_degraded("maven.neoforged.net"));
    assert!(doh.is_tun_active());
}

#[test]
fn blocks_dns_rebinding_private_and_metadata_ips() {
    let evil_addrs: Vec<SocketAddr> = [
        "169.254.169.254:443",
        "127.0.0.1:443",
        "[::1]:443",
        "[::ffff:127.0.0.1]:443",
        "10.0.0.8:443",
    ]
    .into_iter()
    .map(|s| s.parse().unwrap())
    .collect();
    assert!(filter_rebinding_addrs("rebind.example.com", evil_addrs, false).is_err());

    let fake_ip_addrs = vec!["198.18.0.42:443".parse().unwrap()];
    assert!(
        filter_rebinding_addrs("cdn.modrinth.com", fake_ip_addrs.clone(), false).is_err(),
        "直连模式必须拦住 Fake-IP / 保留段"
    );
    assert_eq!(
        filter_rebinding_addrs("cdn.modrinth.com", fake_ip_addrs, true).unwrap(),
        vec!["198.18.0.42:443".parse::<SocketAddr>().unwrap()]
    );

    let mixed = vec![
        "169.254.169.254:443".parse().unwrap(),
        "150.171.110.100:443".parse().unwrap(),
    ];
    assert_eq!(
        filter_rebinding_addrs("piston-meta.mojang.com", mixed, false).unwrap(),
        vec!["150.171.110.100:443".parse::<SocketAddr>().unwrap()]
    );
}

#[test]
fn preferred_pop_ip_takes_priority_and_clears_on_failure_and_epoch() {
    let doh = Doh::new(true).unwrap();
    let old_ip: IpAddr = "151.101.1.10".parse().unwrap();
    let best_ip: IpAddr = "151.101.65.10".parse().unwrap();
    let loopback: IpAddr = "127.0.0.1".parse().unwrap();

    // Gate 2：优选 POP 拒绝私网/回环 IP
    assert!(!doh.set_preferred_pop_ip("cdn.modrinth.com", loopback, Duration::from_secs(60)));
    assert!(doh.set_preferred_pop_ip("cdn.modrinth.com", best_ip, Duration::from_secs(60)));

    let picked = doh.select_primary_ip("cdn.modrinth.com", &[old_ip, best_ip], Some("cf_primary"));
    assert_eq!(picked, best_ip);
    assert_eq!(doh.current_served_ip("cdn.modrinth.com"), Some(best_ip));

    // 建连失败立即撤回优选 IP
    let _ = doh
        .report_connect_failure_kind("cdn.modrinth.com", ConnectFailureKind::TimeoutOrUnreachable);
    assert_eq!(doh.preferred_pop_ip("cdn.modrinth.com"), None);

    // 重新设置后，网络代际切换瞬间清空
    let third_ip: IpAddr = "151.101.129.10".parse().unwrap();
    assert!(doh.set_preferred_pop_ip("cdn.modrinth.com", third_ip, Duration::from_secs(60)));
    assert_eq!(doh.preferred_pop_ip("cdn.modrinth.com"), Some(third_ip));
    doh.on_network_epoch_change();
    assert_eq!(doh.preferred_pop_ip("cdn.modrinth.com"), None);
}

/// 开着 TUN 时的测试环境：系统 DNS 给 Fake-IP，DoH 节点连不上（不碰外网），
/// 试连 Fake-IP 时改连 `probe_target`。
async fn tun_fixture(host: &str, fake: IpAddr, probe_target: SocketAddr) -> Arc<Doh> {
    probe::SYSTEM_DNS_STUB.with(|stub| {
        stub.borrow_mut()
            .insert(host.to_owned(), vec![SocketAddr::new(fake, 0)]);
    });
    probe::TUN_PROBE_STUB.with(|stub| {
        stub.borrow_mut().insert(fake, probe_target);
    });
    let dead_doh = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_doh_addr = dead_doh.local_addr().unwrap();
    drop(dead_doh);
    let doh = Arc::new(
        Doh::with_servers(true, vec![format!("http://{dead_doh_addr}/dns-query")]).unwrap(),
    );
    doh.last_served.lock().unwrap().insert(
        host.to_owned(),
        ServedRecord {
            ip: fake,
            provider_id: None,
        },
    );
    doh
}

/// 2026-12-05 整改阶段 2 真机验收第 3 条（s3 全新数据导入 Fabulously Optimized）：
/// 开着 Clash TUN，导入刚开始时 `cdn.modrinth.com` 的一个连接失败一次，Lumi 当成「TUN 关了」
/// 全局切进 20 秒 DoH 旁路，重试全落在旁路里，导入失败两次。TUN 开着时本机能立刻接住 TCP，
/// 这时应该接着用 Fake-IP 重试，而不是切旁路。
#[tokio::test]
async fn single_fake_ip_failure_with_live_tun_keeps_using_fake_ip() {
    let tun = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tun_addr = tun.local_addr().unwrap();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((sock, _)) = tun.accept().await {
            held.push(sock);
        }
    });
    let host = "cdn.modrinth.com";
    let fake: IpAddr = "198.18.0.251".parse().unwrap();
    let doh = tun_fixture(host, fake, tun_addr).await;

    doh.report_connect_failure_kind(host, ConnectFailureKind::TimeoutOrUnreachable);
    let addrs = doh
        .clone()
        .lookup(host.to_owned())
        .await
        .expect("TUN 还开着，重试时应接着用 Fake-IP，不该报解析失败");
    assert_eq!(addrs[0].ip(), fake);
    assert!(
        !matches!(
            *doh.tun_state.lock().unwrap(),
            TunLeaseState::FakeIpBypass { .. }
        ),
        "TUN 还开着，不能全局切进 DoH 旁路"
    );
}

/// 守护：TUN 真关了（Fake-IP 连不上），旁路照旧生效、照旧拦住残留的 Fake-IP。
#[tokio::test]
async fn single_fake_ip_failure_with_dead_tun_still_enters_bypass() {
    let dead_tun = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_tun_addr = dead_tun.local_addr().unwrap();
    drop(dead_tun);
    let host = "cdn.modrinth.com";
    let fake: IpAddr = "198.18.0.251".parse().unwrap();
    let doh = tun_fixture(host, fake, dead_tun_addr).await;

    doh.report_connect_failure_kind(host, ConnectFailureKind::TimeoutOrUnreachable);
    let resolved = doh.clone().lookup(host.to_owned()).await;
    assert!(
        resolved.is_err(),
        "TUN 关了、DoH 也不通时不能交出残留的 Fake-IP：{resolved:?}"
    );
    assert!(matches!(
        *doh.tun_state.lock().unwrap(),
        TunLeaseState::FakeIpBypass { .. }
    ));
}

#[tokio::test]
async fn all_bad_doh_ips_fall_back_to_fresh_system_ip() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let host = "cdn.modrinth.com";
    let bad_ip: IpAddr = "146.75.45.242".parse().unwrap();
    let fresh_ip: IpAddr = "151.101.65.10".parse().unwrap();
    probe::SYSTEM_DNS_STUB.with(|stub| {
        stub.borrow_mut()
            .insert(host.to_owned(), vec![SocketAddr::new(fresh_ip, 0)]);
    });

    let wire = dns_wire::build_test_response(
        host,
        TYPE_A,
        0x8180,
        vec![(host, TYPE_A, 120, vec![146, 75, 45, 242])],
    );
    let doh_hits = Arc::new(AtomicUsize::new(0));
    let doh_hits_srv = doh_hits.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            doh_hits_srv.fetch_add(1, Ordering::AcqRel);
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/dns-message\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                wire.len()
            );
            let _ = sock.write_all(header.as_bytes()).await;
            let _ = sock.write_all(&wire).await;
            let _ = sock.shutdown().await;
        }
    });

    let doh =
        Arc::new(Doh::with_servers(true, vec![format!("http://{mock_addr}/dns-query")]).unwrap());
    doh.remember(host, &[bad_ip], "custom", 120);
    doh.last_served.lock().unwrap().insert(
        host.to_owned(),
        ServedRecord {
            ip: bad_ip,
            provider_id: Some("custom"),
        },
    );
    let _ = doh.report_connect_failure_kind(host, ConnectFailureKind::TimeoutOrUnreachable);

    // 首次解析：缓存已被清掉，经本地 DoH 模拟服务拿到全部拉黑的 IP 后应立刻回退到系统 DNS 新 IP
    let addrs = doh.clone().lookup(host.to_owned()).await.unwrap();
    assert_eq!(addrs[0].ip(), fresh_ip);
    assert_eq!(doh_hits.load(Ordering::Acquire), 1);

    // 二次解析：命中本地缓存里同一批全拉黑 IP，仍应直接回退到系统 DNS 而不重打 DoH
    let addrs_cached = doh.clone().lookup(host.to_owned()).await.unwrap();
    assert_eq!(addrs_cached[0].ip(), fresh_ip);
    assert_eq!(doh_hits.load(Ordering::Acquire), 1);
}

#[tokio::test]
async fn system_lookup_prioritized_puts_fresh_ips_before_bad_ips() {
    let host = "cdn.modrinth.com";
    let bad_ip: IpAddr = "146.75.45.242".parse().unwrap();
    let fresh_ip: IpAddr = "151.101.65.10".parse().unwrap();
    probe::SYSTEM_DNS_STUB.with(|stub| {
        stub.borrow_mut().insert(
            host.to_owned(),
            vec![SocketAddr::new(bad_ip, 0), SocketAddr::new(fresh_ip, 0)],
        );
    });

    let doh = Doh::new(true).unwrap();
    doh.bad_ips.lock().unwrap().insert(
        (host.to_owned(), bad_ip),
        Instant::now() + Duration::from_secs(60),
    );

    let addrs = doh.system_lookup_prioritized(host).await.unwrap();
    assert_eq!(addrs[0].ip(), fresh_ip);
    assert_eq!(addrs[1].ip(), bad_ip);
}

#[test]
fn mark_host_degraded_for_retry_blacklists_last_ip_and_promotes_official_fallback() {
    let doh = Doh::new(true).unwrap();
    let host = "maven.neoforged.net";
    let bad_ip: IpAddr = "151.101.1.10".parse().unwrap();
    doh.last_served.lock().unwrap().insert(
        host.to_owned(),
        ServedRecord {
            ip: bad_ip,
            provider_id: Some("cf_secondary"),
        },
    );
    assert!(doh.set_preferred_pop_ip(host, bad_ip, Duration::from_secs(60)));
    assert!(!doh.is_host_degraded(host));

    doh.mark_host_degraded_for_retry(host);

    assert!(doh.is_host_degraded(host));
    assert_eq!(doh.preferred_pop_ip(host), None);
    assert!(doh.all_ips_bad(host, &[bad_ip]));
    let candidates = crate::official_fallback_urls(
        "https://maven.neoforged.net/releases/net/neoforged/neoforge/maven-metadata.xml",
        Some(&doh),
    );
    assert_eq!(
        candidates.first().map(String::as_str),
        Some("https://neoforged.forgecdn.net/releases/net/neoforged/neoforge/maven-metadata.xml")
    );
}
