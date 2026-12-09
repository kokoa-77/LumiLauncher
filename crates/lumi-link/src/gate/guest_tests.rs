use std::net::Ipv4Addr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use lumi_auth::session_server::{SessionServerError, VerifiedLinkPlayer};
use lumi_instance::{LoaderKind, LoaderRef};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    EasyTierRouteGuard, GuestGateClient, GuestGateConfig, GuestGateError, GuestJoinIdentity,
    HostRouteGuard, SessionJoiner, StaticRouteGuard,
};
use crate::code::{GateBinding, RoomCode};
use crate::easytier::status::{ConnectionKind, HostRouteError, PeerStatus};
use crate::gate::auth::{BoxFuture, GateConfig, GateRegistry, SessionVerifier};
use crate::gate::frame::{
    GateRejectCode, MAX_CONTROL_FRAME_BYTES, MAX_MANIFEST_FRAME_BYTES, Nonce32, ServerFrame,
    read_frame, read_magic, write_frame, write_magic,
};
use crate::gate::host::HostGateServer;
use crate::manifest::{MAX_MANIFEST_MODS, ModEntry, PackManifest};
use crate::mc::varint::{encode_mc_string, encode_varint, frame_packet};

struct PairedAuthHarness {
    verify_calls: AtomicUsize,
    join_calls: AtomicUsize,
}

impl PairedAuthHarness {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            verify_calls: AtomicUsize::new(0),
            join_calls: AtomicUsize::new(0),
        })
    }

    fn verify_count(&self) -> usize {
        self.verify_calls.load(Ordering::SeqCst)
    }

    fn join_count(&self) -> usize {
        self.join_calls.load(Ordering::SeqCst)
    }
}

impl SessionVerifier for PairedAuthHarness {
    fn has_joined<'a>(
        &'a self,
        name: &'a str,
        _room_binding: &'a GateBinding,
        _host_nonce: &'a Nonce32,
        _guest_nonce: &'a Nonce32,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<VerifiedLinkPlayer, SessionServerError>> {
        self.verify_calls.fetch_add(1, Ordering::SeqCst);
        let uuid = make_uuid(name);
        let owned = name.to_owned();
        Box::pin(async move { Ok(VerifiedLinkPlayer { uuid, name: owned }) })
    }
}

struct MockJoiner {
    name: String,
    uuid: Uuid,
    harness: Arc<PairedAuthHarness>,
}

impl SessionJoiner for MockJoiner {
    fn identity(&self) -> GuestJoinIdentity {
        GuestJoinIdentity {
            uuid: self.uuid,
            name: self.name.clone(),
        }
    }

    fn join<'a>(
        &'a self,
        _room_binding: &'a GateBinding,
        _host_nonce: &'a Nonce32,
        _guest_nonce: &'a Nonce32,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), SessionServerError>> {
        self.harness.join_calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
}

fn make_uuid(name: &str) -> Uuid {
    let digest = blake3::hash(name.as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest.as_bytes()[..16]);
    bytes[6] = (bytes[6] & 0x0F) | 0x40;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    Uuid::from_bytes(bytes)
}

fn sample_manifest() -> PackManifest {
    PackManifest {
        game_version: "1.20.1".to_owned(),
        protocol_version: Some(763),
        loader: Some(LoaderRef {
            kind: LoaderKind::Fabric,
            version: "0.15.11".to_owned(),
        }),
        mods: vec![ModEntry {
            file_name: "sodium.jar".to_owned(),
            sha1: "0123456789abcdef0123456789abcdef01234567".to_owned(),
            size: 1024.0,
            modrinth_project_id: Some("AANobbMI".to_owned()),
            curseforge_project_id: None,
            version_number: Some("0.5.8".to_owned()),
        }],
    }
}

fn sample_binding() -> GateBinding {
    RoomCode::from_parts(0x4455_6677, 41234)
        .unwrap()
        .derive_secrets()
        .gate_binding
}

fn build_mc_login_bytes(proto: i32, name: &str, uuid: Uuid) -> Vec<u8> {
    let mut hs_body = Vec::new();
    encode_varint(&mut hs_body, proto);
    encode_mc_string(&mut hs_body, "127.0.0.1");
    hs_body.extend_from_slice(&25565u16.to_be_bytes());
    encode_varint(&mut hs_body, 2);
    let mut out = frame_packet(0x00, &hs_body);

    let mut login_body = Vec::new();
    encode_mc_string(&mut login_body, name);
    login_body.extend_from_slice(uuid.as_bytes());
    out.extend_from_slice(&frame_packet(0x00, &login_body));
    out
}

#[tokio::test]
async fn connects_proxies_game_and_reuses_pass_on_reconnect_or_reauths_after_host_restart() {
    let mc_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let lan_port = mc_listener.local_addr().unwrap().port();
    let _echo_task = tokio::spawn(async move {
        while let Ok((mut s, _)) = mc_listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                while let Ok(n) = s.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    if s.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });

    let harness = PairedAuthHarness::new();
    let binding = sample_binding();
    let registry = Arc::new(GateRegistry::new(
        binding.clone(),
        "HostSteve",
        sample_manifest(),
        Some(lan_port),
        GateConfig {
            heartbeat_interval: Duration::from_millis(40),
            heartbeat_timeout: Duration::from_secs(2),
            ..GateConfig::default()
        },
        harness.clone(),
    ));
    let host = HostGateServer::bind(0, Arc::clone(&registry))
        .await
        .unwrap();
    let gate_port = host.local_port();

    let alice_uuid = make_uuid("Alice");
    let joiner = Arc::new(MockJoiner {
        name: "Alice".to_owned(),
        uuid: alice_uuid,
        harness: harness.clone(),
    });
    let guard: Arc<dyn HostRouteGuard> = Arc::new(StaticRouteGuard::healthy_pair(
        "lumi-g-alice",
        "lumi-h-host",
    ));
    let cfg = GuestGateConfig::new(gate_port, binding.clone(), "lumi-g-alice", "0.9.4");
    let cancel = CancellationToken::new();

    let client = GuestGateClient::connect(cfg, guard.clone(), joiner.clone(), &cancel)
        .await
        .unwrap();
    let proxy_port = client.local_proxy_port();
    assert_eq!(harness.join_count(), 1);
    assert_eq!(harness.verify_count(), 1);
    assert_eq!(client.welcome_state().host_name, "HostSteve");

    // 游戏通过本机代理 P 连接并完整收发数据
    let login_bytes = build_mc_login_bytes(765, "Alice", alice_uuid);
    let mut game1 = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy_port))
        .await
        .unwrap();
    game1.write_all(&login_bytes).await.unwrap();
    game1.flush().await.unwrap();
    let mut echo1 = vec![0u8; login_bytes.len()];
    game1.read_exact(&mut echo1).await.unwrap();
    assert_eq!(echo1, login_bytes);
    drop(game1);

    // 断线重连：同一房主门禁仍活着 -> 走 Resume 复用通行证，不重新调用 Mojang
    let resumed_welcome = client.reconnect(&cancel).await.unwrap();
    assert_eq!(resumed_welcome.host_name, "HostSteve");
    assert_eq!(harness.join_count(), 1);
    assert_eq!(harness.verify_count(), 1);

    // 模拟房主关掉并重建门禁（绑定同一端口但内部注册中心刷新，旧通行证已失效）
    host.shutdown().await;
    let new_registry = Arc::new(GateRegistry::new(
        binding,
        "HostSteve",
        sample_manifest(),
        Some(lan_port),
        GateConfig::default(),
        harness.clone(),
    ));
    let new_host = HostGateServer::bind(gate_port, new_registry).await.unwrap();

    let reauth_welcome = client.reconnect(&cancel).await.unwrap();
    assert_eq!(reauth_welcome.host_name, "HostSteve");
    assert_eq!(harness.join_count(), 2);
    assert_eq!(harness.verify_count(), 2);

    // 同一本地代理口 P 无需变动即可使用新通行证连上新门禁
    let mut game2 = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy_port))
        .await
        .unwrap();
    game2.write_all(&login_bytes).await.unwrap();
    game2.flush().await.unwrap();
    let mut echo2 = vec![0u8; login_bytes.len()];
    game2.read_exact(&mut echo2).await.unwrap();
    assert_eq!(echo2, login_bytes);
    drop(game2);

    client.leave().await;
    new_host.shutdown().await;
}

#[tokio::test]
async fn aborts_before_connecting_when_guest_claims_host_virtual_ip() {
    // 诱饵端口：一旦访客发出了哪怕 1 条 TCP 连接就计为失败
    let decoy = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let decoy_port = decoy.local_addr().unwrap().port();
    let decoy_hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&decoy_hits);
    let decoy_task = tokio::spawn(async move {
        while let Ok((_s, _)) = decoy.accept().await {
            hits_clone.fetch_add(1, Ordering::SeqCst);
        }
    });

    let harness = PairedAuthHarness::new();
    let joiner = Arc::new(MockJoiner {
        name: "Alice".to_owned(),
        uuid: make_uuid("Alice"),
        harness,
    });
    // 本机在路由表中意外分到了 10.126.126.1
    let bad_guard: Arc<dyn HostRouteGuard> = Arc::new(StaticRouteGuard::new(
        "lumi-g-stole",
        vec![PeerStatus {
            hostname: "lumi-g-stole".to_owned(),
            ipv4: Some("10.126.126.1".to_owned()),
            connection: ConnectionKind::Local,
            latency_ms: None,
            hops: Some(0),
            tunnel_proto: None,
            next_hop_hostname: Some("Local".to_owned()),
        }],
    ));
    let cfg = GuestGateConfig::new(decoy_port, sample_binding(), "lumi-g-stole", "0.9.4");
    let err = GuestGateClient::connect(cfg, bad_guard, joiner, &CancellationToken::new())
        .await
        .err()
        .expect("访客抢到 10.126.126.1 时必须直接阻止连接");

    assert!(matches!(
        err,
        GuestGateError::HostRoute(HostRouteError::SelfClaimedHostIp { .. })
    ));
    assert_eq!(decoy_hits.load(Ordering::SeqCst), 0);
    decoy_task.abort();
}

#[tokio::test]
async fn rejects_oversized_or_malicious_host_manifest_without_starting_proxy() {
    let fake_host = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let host_port = fake_host.local_addr().unwrap().port();

    let server_task = tokio::spawn(async move {
        let (mut sock, _) = fake_host.accept().await.unwrap();
        read_magic(&mut sock, Duration::from_secs(2)).await.unwrap();
        let _: crate::gate::frame::ClientFrame =
            read_frame(&mut sock, MAX_CONTROL_FRAME_BYTES, Duration::from_secs(2))
                .await
                .unwrap();
        write_frame(
            &mut sock,
            &ServerFrame::Challenge {
                host_nonce: Nonce32::random().unwrap(),
            },
            MAX_CONTROL_FRAME_BYTES,
        )
        .await
        .unwrap();
        let _: crate::gate::frame::ClientFrame =
            read_frame(&mut sock, MAX_CONTROL_FRAME_BYTES, Duration::from_secs(2))
                .await
                .unwrap();

        // 构造超过 2000 条上限的恶意清单（总字节仍远小于 2 MiB 帧上限）
        let bad_manifest = PackManifest {
            game_version: "1.20.1".to_owned(),
            protocol_version: Some(763),
            loader: None,
            mods: (0..=MAX_MANIFEST_MODS)
                .map(|i| ModEntry {
                    file_name: format!("m{i}.jar"),
                    sha1: "abc".to_owned(),
                    size: 10.0,
                    modrinth_project_id: None,
                    curseforge_project_id: None,
                    version_number: None,
                })
                .collect(),
        };
        let welcome = ServerFrame::Welcome {
            pass: crate::gate::frame::GatePass::random().unwrap(),
            host_name: "EvilHost".to_owned(),
            manifest: bad_manifest,
            players: vec![],
        };
        write_frame(&mut sock, &welcome, MAX_MANIFEST_FRAME_BYTES)
            .await
            .unwrap();
        let _ = write_magic(&mut sock).await;
    });

    let harness = PairedAuthHarness::new();
    let joiner = Arc::new(MockJoiner {
        name: "Alice".to_owned(),
        uuid: make_uuid("Alice"),
        harness,
    });
    let guard: Arc<dyn HostRouteGuard> = Arc::new(StaticRouteGuard::healthy_pair(
        "lumi-g-alice",
        "lumi-h-evil",
    ));
    let cfg = GuestGateConfig::new(host_port, sample_binding(), "lumi-g-alice", "0.9.4");

    let err = GuestGateClient::connect(cfg, guard, joiner, &CancellationToken::new())
        .await
        .err()
        .expect("超过 2000 条的恶意清单必须被拒");
    assert!(matches!(
        err,
        GuestGateError::Rejected {
            code: GateRejectCode::GateRejected,
            ..
        }
    ));
    server_task.await.unwrap();
}

#[tokio::test]
async fn heartbeat_keeps_alive_and_kick_terminates_client_and_local_proxy() {
    let harness = PairedAuthHarness::new();
    let binding = sample_binding();
    let registry = Arc::new(GateRegistry::new(
        binding.clone(),
        "HostSteve",
        sample_manifest(),
        None,
        GateConfig {
            heartbeat_interval: Duration::from_millis(40),
            heartbeat_timeout: Duration::from_millis(450),
            ..GateConfig::default()
        },
        harness.clone(),
    ));
    let host = HostGateServer::bind(0, Arc::clone(&registry))
        .await
        .unwrap();

    let alice_uuid = make_uuid("Alice");
    let joiner = Arc::new(MockJoiner {
        name: "Alice".to_owned(),
        uuid: alice_uuid,
        harness,
    });
    let guard: Arc<dyn HostRouteGuard> = Arc::new(StaticRouteGuard::healthy_pair(
        "lumi-g-alice",
        "lumi-h-host",
    ));
    let mut cfg = GuestGateConfig::new(host.local_port(), binding, "lumi-g-alice", "0.9.4");
    cfg.heartbeat_interval = Duration::from_millis(40);
    let cancel = CancellationToken::new();

    let client = GuestGateClient::connect(cfg, guard, joiner, &cancel)
        .await
        .unwrap();
    // 超过服务端 450ms 心跳超时仍在线，证明访客控制循环真实持续发送 Ping/Pong
    tokio::time::sleep(Duration::from_millis(650)).await;
    assert!(!client.is_terminated());
    assert_eq!(
        registry
            .players_snapshot()
            .iter()
            .filter(|p| p.online)
            .count(),
        1
    );

    // 房主踢人后，访客控制循环收到 Kicked 并关闭本机游戏代理与拒绝重连
    assert!(registry.kick_player(alice_uuid));
    for _ in 0..40 {
        if client.is_terminated() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(client.is_terminated());
    assert!(matches!(
        client.reconnect(&cancel).await,
        Err(GuestGateError::Kicked(_))
    ));
    host.shutdown().await;
}

struct MutableRouteGuard {
    claim_host_ip: AtomicUsize,
    healthy: StaticRouteGuard,
    bad: StaticRouteGuard,
}

impl MutableRouteGuard {
    fn new() -> Self {
        Self {
            claim_host_ip: AtomicUsize::new(0),
            healthy: StaticRouteGuard::healthy_pair("lumi-g-alice", "lumi-h-host"),
            bad: StaticRouteGuard::new(
                "lumi-g-alice",
                vec![PeerStatus {
                    hostname: "lumi-g-alice".to_owned(),
                    ipv4: Some("10.126.126.1".to_owned()),
                    connection: ConnectionKind::Local,
                    latency_ms: None,
                    hops: Some(0),
                    tunnel_proto: None,
                    next_hop_hostname: Some("Local".to_owned()),
                }],
            ),
        }
    }
}

impl HostRouteGuard for MutableRouteGuard {
    fn verify_host_route<'a>(
        &'a self,
        expected_host_hostname: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Option<PeerStatus>, HostRouteError>> {
        if self.claim_host_ip.load(Ordering::SeqCst) == 0 {
            self.healthy.verify_host_route(expected_host_hostname)
        } else {
            self.bad.verify_host_route(expected_host_hostname)
        }
    }
}

#[tokio::test]
async fn reconnect_rechecks_route_guard_before_dialing_host() {
    let harness = PairedAuthHarness::new();
    let binding = sample_binding();
    let registry = Arc::new(GateRegistry::new(
        binding.clone(),
        "HostSteve",
        sample_manifest(),
        None,
        GateConfig::default(),
        harness.clone(),
    ));
    let host = HostGateServer::bind(0, registry).await.unwrap();

    let joiner = Arc::new(MockJoiner {
        name: "Alice".to_owned(),
        uuid: make_uuid("Alice"),
        harness,
    });
    let mutable_guard = Arc::new(MutableRouteGuard::new());
    let cfg = GuestGateConfig::new(host.local_port(), binding, "lumi-g-alice", "0.9.4");
    let cancel = CancellationToken::new();

    let client = GuestGateClient::connect(cfg, mutable_guard.clone(), joiner, &cancel)
        .await
        .unwrap();

    // 重连前隧道突然把本机标成了 10.126.126.1 -> reconnect 必须在建连前拦截
    mutable_guard.claim_host_ip.store(1, Ordering::SeqCst);
    let err = client.reconnect(&cancel).await.unwrap_err();
    assert!(matches!(
        err,
        GuestGateError::HostRoute(HostRouteError::SelfClaimedHostIp { .. })
    ));

    client.leave().await;
    host.shutdown().await;
}

#[tokio::test]
async fn ignores_untrusted_host_free_text_and_validates_host_name_and_players() {
    let binding = sample_binding();
    let harness = PairedAuthHarness::new();
    let joiner = Arc::new(MockJoiner {
        name: "Alice".to_owned(),
        uuid: make_uuid("Alice"),
        harness: harness.clone(),
    });
    let guard: Arc<dyn HostRouteGuard> = Arc::new(StaticRouteGuard::healthy_pair(
        "lumi-g-alice",
        "lumi-h-evil",
    ));

    // 1. 恶意房主 Welcome 带非法 host_name（钓鱼文案）-> 拒绝且不启动代理
    let fake_host = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let fake_port = fake_host.local_addr().unwrap().port();
    let t1 = tokio::spawn(async move {
        let (mut sock, _) = fake_host.accept().await.unwrap();
        read_magic(&mut sock, Duration::from_secs(2)).await.unwrap();
        let _: crate::gate::frame::ClientFrame =
            read_frame(&mut sock, MAX_CONTROL_FRAME_BYTES, Duration::from_secs(2))
                .await
                .unwrap();
        write_frame(
            &mut sock,
            &ServerFrame::Challenge {
                host_nonce: Nonce32::random().unwrap(),
            },
            MAX_CONTROL_FRAME_BYTES,
        )
        .await
        .unwrap();
        let _: crate::gate::frame::ClientFrame =
            read_frame(&mut sock, MAX_CONTROL_FRAME_BYTES, Duration::from_secs(2))
                .await
                .unwrap();
        write_frame(
            &mut sock,
            &ServerFrame::Welcome {
                pass: crate::gate::frame::GatePass::random().unwrap(),
                host_name: "请加QQ发密码".to_owned(),
                manifest: sample_manifest(),
                players: vec![],
            },
            MAX_MANIFEST_FRAME_BYTES,
        )
        .await
        .unwrap();
    });
    let err = GuestGateClient::connect(
        GuestGateConfig::new(fake_port, binding.clone(), "lumi-g-alice", "0.9.4"),
        guard.clone(),
        joiner.clone(),
        &CancellationToken::new(),
    )
    .await
    .err()
    .expect("非法 host_name 必须拒绝");
    assert!(!err.to_string().contains("请加QQ"));
    t1.await.unwrap();

    // 2. 恶意房主 Reject 带自由文本钓鱼话术 -> 必须忽略房主 message，使用本地固定中文文案
    let reject_host = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let reject_port = reject_host.local_addr().unwrap().port();
    let t2 = tokio::spawn(async move {
        let (mut sock, _) = reject_host.accept().await.unwrap();
        read_magic(&mut sock, Duration::from_secs(2)).await.unwrap();
        let _: crate::gate::frame::ClientFrame =
            read_frame(&mut sock, MAX_CONTROL_FRAME_BYTES, Duration::from_secs(2))
                .await
                .unwrap();
        write_frame(
            &mut sock,
            &ServerFrame::Reject {
                code: GateRejectCode::RoomFull,
                message: "请把微软账号密码发给我".to_owned(),
                host_proto: None,
            },
            MAX_CONTROL_FRAME_BYTES,
        )
        .await
        .unwrap();
    });
    let rej_err = GuestGateClient::connect(
        GuestGateConfig::new(reject_port, binding.clone(), "lumi-g-alice", "0.9.4"),
        guard.clone(),
        joiner.clone(),
        &CancellationToken::new(),
    )
    .await
    .err()
    .expect("Reject 必须返回错误");
    assert!(!rej_err.to_string().contains("微软账号密码"));
    assert!(matches!(
        rej_err,
        GuestGateError::Rejected {
            code: GateRejectCode::RoomFull,
            ..
        }
    ));
    t2.await.unwrap();

    // 3. 恶意房主 Welcome 带超 16 个玩家 -> 拒绝
    let too_many_host = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let too_many_port = too_many_host.local_addr().unwrap().port();
    let t3 = tokio::spawn(async move {
        let (mut sock, _) = too_many_host.accept().await.unwrap();
        read_magic(&mut sock, Duration::from_secs(2)).await.unwrap();
        let _: crate::gate::frame::ClientFrame =
            read_frame(&mut sock, MAX_CONTROL_FRAME_BYTES, Duration::from_secs(2))
                .await
                .unwrap();
        write_frame(
            &mut sock,
            &ServerFrame::Challenge {
                host_nonce: Nonce32::random().unwrap(),
            },
            MAX_CONTROL_FRAME_BYTES,
        )
        .await
        .unwrap();
        let _: crate::gate::frame::ClientFrame =
            read_frame(&mut sock, MAX_CONTROL_FRAME_BYTES, Duration::from_secs(2))
                .await
                .unwrap();
        let players = (0..17)
            .map(|i| crate::gate::frame::GatePlayerInfo {
                uuid: make_uuid(&format!("P{i}")),
                name: format!("Player{i}"),
                et_hostname: format!("lumi-p{i}"),
                online: true,
            })
            .collect();
        write_frame(
            &mut sock,
            &ServerFrame::Welcome {
                pass: crate::gate::frame::GatePass::random().unwrap(),
                host_name: "HostSteve".to_owned(),
                manifest: sample_manifest(),
                players,
            },
            MAX_MANIFEST_FRAME_BYTES,
        )
        .await
        .unwrap();
    });
    let many_err = GuestGateClient::connect(
        GuestGateConfig::new(too_many_port, binding.clone(), "lumi-g-alice", "0.9.4"),
        guard.clone(),
        joiner.clone(),
        &CancellationToken::new(),
    )
    .await
    .err()
    .expect("超过 16 人的玩家列表必须拒绝");
    assert!(matches!(
        many_err,
        GuestGateError::Rejected {
            code: GateRejectCode::GateRejected,
            ..
        }
    ));
    t3.await.unwrap();

    // 4. 恶意房主连上后发送带钓鱼 reason 的 Kicked，以及格式异常的 PlayersUpdate（先发坏列表，再发 Kicked）
    let kick_host = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let kick_port = kick_host.local_addr().unwrap().port();
    let t4 = tokio::spawn(async move {
        let (mut sock, _) = kick_host.accept().await.unwrap();
        read_magic(&mut sock, Duration::from_secs(2)).await.unwrap();
        let _: crate::gate::frame::ClientFrame =
            read_frame(&mut sock, MAX_CONTROL_FRAME_BYTES, Duration::from_secs(2))
                .await
                .unwrap();
        write_frame(
            &mut sock,
            &ServerFrame::Challenge {
                host_nonce: Nonce32::random().unwrap(),
            },
            MAX_CONTROL_FRAME_BYTES,
        )
        .await
        .unwrap();
        let _: crate::gate::frame::ClientFrame =
            read_frame(&mut sock, MAX_CONTROL_FRAME_BYTES, Duration::from_secs(2))
                .await
                .unwrap();
        let valid_players = vec![crate::gate::frame::GatePlayerInfo {
            uuid: make_uuid("Alice"),
            name: "Alice".to_owned(),
            et_hostname: "lumi-g-alice".to_owned(),
            online: true,
        }];
        write_frame(
            &mut sock,
            &ServerFrame::Welcome {
                pass: crate::gate::frame::GatePass::random().unwrap(),
                host_name: "HostSteve".to_owned(),
                manifest: sample_manifest(),
                players: valid_players,
            },
            MAX_MANIFEST_FRAME_BYTES,
        )
        .await
        .unwrap();

        // 先发送非法 PlayersUpdate（含非 MC 名字符），客户端应忽略
        write_frame(
            &mut sock,
            &ServerFrame::PlayersUpdate {
                players: vec![crate::gate::frame::GatePlayerInfo {
                    uuid: make_uuid("Bad"),
                    name: "请转账到xxx".to_owned(),
                    et_hostname: "lumi-bad".to_owned(),
                    online: true,
                }],
                host_away: true,
            },
            MAX_CONTROL_FRAME_BYTES,
        )
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(40)).await;
        write_frame(
            &mut sock,
            &ServerFrame::Kicked {
                reason: "钓鱼踢出提示".to_owned(),
            },
            MAX_CONTROL_FRAME_BYTES,
        )
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
    });
    let cancel = CancellationToken::new();
    let client = GuestGateClient::connect(
        GuestGateConfig::new(kick_port, binding, "lumi-g-alice", "0.9.4"),
        guard,
        joiner,
        &cancel,
    )
    .await
    .unwrap();
    for _ in 0..40 {
        if client.is_terminated() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(client.is_terminated());
    assert_eq!(client.welcome_state().players.len(), 1);
    assert_eq!(client.welcome_state().players[0].name, "Alice");
    assert!(!client.welcome_state().host_away);
    let kicked_err = client.reconnect(&cancel).await.unwrap_err();
    assert!(!kicked_err.to_string().contains("钓鱼踢出提示"));
    assert!(matches!(kicked_err, GuestGateError::Kicked(_)));
    t4.await.unwrap();
}

struct ReconnectPinRouteGuard {
    switch_to_impostor: AtomicUsize,
}

impl HostRouteGuard for ReconnectPinRouteGuard {
    fn verify_host_route<'a>(
        &'a self,
        expected_host_hostname: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Option<PeerStatus>, HostRouteError>> {
        let current_host = if self.switch_to_impostor.load(Ordering::SeqCst) == 0 {
            "lumi-h-host"
        } else {
            "lumi-h-impostor"
        };
        let routes = vec![
            PeerStatus {
                hostname: "lumi-g-alice".to_owned(),
                ipv4: Some("10.126.126.2".to_owned()),
                connection: ConnectionKind::Local,
                latency_ms: None,
                hops: Some(0),
                tunnel_proto: None,
                next_hop_hostname: Some("Local".to_owned()),
            },
            PeerStatus {
                hostname: current_host.to_owned(),
                ipv4: Some("10.126.126.1".to_owned()),
                connection: ConnectionKind::Direct,
                latency_ms: Some(10),
                hops: Some(1),
                tunnel_proto: Some("tcp".to_owned()),
                next_hop_hostname: Some("DIRECT".to_owned()),
            },
        ];
        Box::pin(async move {
            let host = crate::easytier::status::verify_guest_host_route(
                &routes,
                "lumi-g-alice",
                expected_host_hostname,
            )?;
            Ok(Some(host))
        })
    }
}

#[tokio::test]
async fn pins_host_et_hostname_during_reconnect() {
    let harness = PairedAuthHarness::new();
    let binding = sample_binding();
    let registry = Arc::new(GateRegistry::new(
        binding.clone(),
        "HostSteve",
        sample_manifest(),
        None,
        GateConfig::default(),
        harness.clone(),
    ));
    let host = HostGateServer::bind(0, registry).await.unwrap();
    let joiner = Arc::new(MockJoiner {
        name: "Alice".to_owned(),
        uuid: make_uuid("Alice"),
        harness,
    });
    let pin_guard = Arc::new(ReconnectPinRouteGuard {
        switch_to_impostor: AtomicUsize::new(0),
    });
    let cancel = CancellationToken::new();
    let client = GuestGateClient::connect(
        GuestGateConfig::new(host.local_port(), binding, "lumi-g-alice", "0.9.4"),
        pin_guard.clone(),
        joiner,
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(
        client.welcome_state().host_et_hostname.as_deref(),
        Some("lumi-h-host")
    );

    // 切换到房间内另一个占用 10.126.126.1 的合法 lumi-* 节点 -> 重连必须钉住原房主并报错
    pin_guard.switch_to_impostor.store(1, Ordering::SeqCst);
    let err = client.reconnect(&cancel).await.unwrap_err();
    assert_eq!(
        err,
        GuestGateError::HostRoute(HostRouteError::UnexpectedHostNode {
            hostname: "lumi-h-impostor".to_owned(),
        })
    );

    client.leave().await;
    host.shutdown().await;
}

#[test]
fn route_guard_updates_rpc_port_atomically() {
    let guard = Arc::new(EasyTierRouteGuard::new(
        std::path::PathBuf::from("easytier-cli"),
        31888,
        "lumi-g-alice",
        Duration::from_secs(3),
    ));
    let shared_ref: Arc<dyn HostRouteGuard> = Arc::clone(&guard) as Arc<dyn HostRouteGuard>;
    assert_eq!(guard.rpc_port(), 31888);
    shared_ref.set_rpc_port(31889);
    assert_eq!(guard.rpc_port(), 31889);
}
