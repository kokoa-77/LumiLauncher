use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use lumi_auth::session_server::{SessionServerError, VerifiedLinkPlayer};
use lumi_instance::{LoaderKind, LoaderRef};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::HostGateServer;
use crate::code::{GateBinding, RoomCode};
use crate::gate::auth::{BoxFuture, GateConfig, GateRegistry, SessionVerifier};
use crate::gate::frame::{
    ClientFrame, GATE_PROTO_VERSION, GatePass, MAX_CONTROL_FRAME_BYTES, MAX_MANIFEST_FRAME_BYTES,
    Nonce32, ServerFrame, read_frame, write_frame, write_magic,
};
use crate::manifest::PackManifest;
use crate::mc::disconnect::decode_login_disconnect;
use crate::mc::handshake::MAX_INTRO_BYTES;
use crate::mc::varint::{encode_mc_string, encode_varint, frame_packet};

struct TestVerifier {
    calls: AtomicUsize,
}

impl TestVerifier {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
        })
    }
}

impl SessionVerifier for TestVerifier {
    fn has_joined<'a>(
        &'a self,
        name: &'a str,
        _room_binding: &'a GateBinding,
        _host_nonce: &'a Nonce32,
        _guest_nonce: &'a Nonce32,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<VerifiedLinkPlayer, SessionServerError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let uuid = make_uuid(name);
        let owned = name.to_owned();
        Box::pin(async move { Ok(VerifiedLinkPlayer { uuid, name: owned }) })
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
        mods: vec![],
    }
}

fn sample_binding() -> GateBinding {
    RoomCode::from_parts(0x9988_7766, 41234)
        .unwrap()
        .derive_secrets()
        .gate_binding
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CorpusSample {
    login: CorpusLogin,
    status: Option<CorpusStatus>,
    legacy_ping: Option<CorpusLegacy>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CorpusLogin {
    raw_hex: String,
    login_name: String,
    uuid_hex: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CorpusStatus {
    raw_hex: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CorpusLegacy {
    raw_hex: String,
}

fn decode_hex(hex: &str) -> Vec<u8> {
    hex.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

fn corpus_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("corpus")
        .join("mc-handshakes")
}

async fn authenticate_control_conn(
    gate_port: u16,
    name: &str,
    uuid: Uuid,
) -> (TcpStream, GatePass) {
    let mut ctrl = TcpStream::connect((Ipv4Addr::LOCALHOST, gate_port))
        .await
        .unwrap();
    write_magic(&mut ctrl).await.unwrap();
    write_frame(
        &mut ctrl,
        &ClientFrame::Hello {
            proto: GATE_PROTO_VERSION,
            lumi: "0.9.4".to_owned(),
        },
        MAX_CONTROL_FRAME_BYTES,
    )
    .await
    .unwrap();

    let ServerFrame::Challenge { .. } =
        read_frame(&mut ctrl, MAX_CONTROL_FRAME_BYTES, Duration::from_secs(2))
            .await
            .unwrap()
    else {
        panic!("expected Challenge");
    };

    let guest_nonce = Nonce32::random().unwrap();
    write_frame(
        &mut ctrl,
        &ClientFrame::Joined {
            name: name.to_owned(),
            uuid,
            guest_nonce,
            et_hostname: format!("lumi-{}", name.to_ascii_lowercase()),
        },
        MAX_CONTROL_FRAME_BYTES,
    )
    .await
    .unwrap();

    let ServerFrame::Welcome { pass, .. } =
        read_frame(&mut ctrl, MAX_MANIFEST_FRAME_BYTES, Duration::from_secs(2))
            .await
            .unwrap()
    else {
        panic!("expected Welcome");
    };
    (ctrl, pass)
}

async fn spawn_mock_lan_mc_server(
    expected_intro_bytes: Vec<u8>,
    reply_payload: Vec<u8>,
) -> (u16, Arc<AtomicUsize>, tokio::task::JoinHandle<Vec<u8>>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&hits);

    let task = tokio::spawn(async move {
        let mut received = Vec::new();
        if let Ok((mut sock, _)) = listener.accept().await {
            hits_clone.fetch_add(1, Ordering::SeqCst);
            let mut buf = vec![0u8; expected_intro_bytes.len()];
            if sock.read_exact(&mut buf).await.is_ok() {
                received = buf;
                let _ = sock.write_all(&reply_payload).await;
                let _ = sock.flush().await;
            }
        }
        received
    });

    (port, hits, task)
}

fn build_mc_login_bytes(proto: i32, addr: &str, name: &str, uuid: Option<Uuid>) -> Vec<u8> {
    let mut hs_body = Vec::new();
    encode_varint(&mut hs_body, proto);
    encode_mc_string(&mut hs_body, addr);
    hs_body.extend_from_slice(&25565u16.to_be_bytes());
    encode_varint(&mut hs_body, 2);
    let mut out = frame_packet(0x00, &hs_body);

    let mut login_body = Vec::new();
    encode_mc_string(&mut login_body, name);
    if proto >= 764 {
        let u = uuid.unwrap();
        login_body.extend_from_slice(u.as_bytes());
    } else if proto >= 761 {
        if let Some(u) = uuid {
            login_body.push(0x01);
            login_body.extend_from_slice(u.as_bytes());
        } else {
            login_body.push(0x00);
        }
    }
    out.extend_from_slice(&frame_packet(0x00, &login_body));
    out
}

#[tokio::test]
async fn proxies_all_eight_real_handshake_samples_and_status_while_rejecting_bad_packets() {
    let sample_files = [
        "1.8.9-forge-p47.json",
        "1.12.2-forge-p340.json",
        "1.16.5-fabric-p754.json",
        "1.19.2-vanilla-p760.json",
        "1.19.4-vanilla-p762.json",
        "1.20.1-fabric-p763.json",
        "1.21.11-neoforge-p774.json",
        "26.3-vanilla-p777.json",
    ];

    for file in sample_files {
        let raw = std::fs::read_to_string(corpus_dir().join(file)).unwrap();
        let sample: CorpusSample = serde_json::from_str(&raw).unwrap();
        let login_bytes = decode_hex(&sample.login.raw_hex);
        let player_name = sample.login.login_name.clone();
        let player_uuid = sample
            .login
            .uuid_hex
            .as_deref()
            .map(|h| Uuid::parse_str(h).unwrap())
            .unwrap_or_else(|| make_uuid(&player_name));

        let (lan_port, hits, mc_task) =
            spawn_mock_lan_mc_server(login_bytes.clone(), b"MC_PLAY_OK".to_vec()).await;

        let verifier = Arc::new(FixedOrHashVerifier {
            fixed_name: player_name.clone(),
            fixed_uuid: player_uuid,
        });
        let registry = Arc::new(GateRegistry::new(
            sample_binding(),
            "HostSteve",
            sample_manifest(),
            Some(lan_port),
            GateConfig {
                max_players: 8,
                ..GateConfig::default()
            },
            verifier,
        ));
        let server = HostGateServer::bind(0, Arc::clone(&registry))
            .await
            .unwrap();
        let gate_port = server.local_port();

        let (_ctrl, pass) = authenticate_control_conn(gate_port, &player_name, player_uuid).await;

        // 1. 登录字节原样转发到假 MC 服务器并双向回传
        let mut game = TcpStream::connect((Ipv4Addr::LOCALHOST, gate_port))
            .await
            .unwrap();
        write_magic(&mut game).await.unwrap();
        write_frame(
            &mut game,
            &ClientFrame::Game { pass: pass.clone() },
            MAX_CONTROL_FRAME_BYTES,
        )
        .await
        .unwrap();
        game.write_all(&login_bytes).await.unwrap();
        game.flush().await.unwrap();

        let mut reply = vec![0u8; 10];
        game.read_exact(&mut reply).await.unwrap();
        assert_eq!(&reply, b"MC_PLAY_OK", "{file}");
        let forwarded = mc_task.await.unwrap();
        assert_eq!(forwarded, login_bytes, "{file}");
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // 2. Status 列表刷新放行
        if let Some(status) = sample.status {
            let status_bytes = decode_hex(&status.raw_hex);
            let (s_port, s_hits, s_task) =
                spawn_mock_lan_mc_server(status_bytes.clone(), b"STATUS_OK".to_vec()).await;
            registry.set_lan_port(Some(s_port));

            let mut status_conn = TcpStream::connect((Ipv4Addr::LOCALHOST, gate_port))
                .await
                .unwrap();
            write_magic(&mut status_conn).await.unwrap();
            write_frame(
                &mut status_conn,
                &ClientFrame::Game { pass: pass.clone() },
                MAX_CONTROL_FRAME_BYTES,
            )
            .await
            .unwrap();
            status_conn.write_all(&status_bytes).await.unwrap();
            status_conn.flush().await.unwrap();

            let mut s_reply = vec![0u8; 9];
            status_conn.read_exact(&mut s_reply).await.unwrap();
            assert_eq!(&s_reply, b"STATUS_OK", "{file}");
            assert_eq!(s_task.await.unwrap(), status_bytes);
            assert_eq!(s_hits.load(Ordering::SeqCst), 1);
        }

        // 3. 老式 Ping 0xFE 立即拒绝
        if let Some(legacy) = sample.legacy_ping {
            let legacy_bytes = decode_hex(&legacy.raw_hex);
            let mut leg = TcpStream::connect((Ipv4Addr::LOCALHOST, gate_port))
                .await
                .unwrap();
            write_magic(&mut leg).await.unwrap();
            write_frame(
                &mut leg,
                &ClientFrame::Game { pass: pass.clone() },
                MAX_CONTROL_FRAME_BYTES,
            )
            .await
            .unwrap();
            leg.write_all(&legacy_bytes).await.unwrap();
            leg.flush().await.unwrap();
            let mut tmp = [0u8; 32];
            let n = leg.read(&mut tmp).await.unwrap_or(0);
            assert_eq!(n, 0, "{file} 0xFE 应直接断开");
        }

        server.shutdown().await;
    }
}

struct FixedOrHashVerifier {
    fixed_name: String,
    fixed_uuid: Uuid,
}

impl SessionVerifier for FixedOrHashVerifier {
    fn has_joined<'a>(
        &'a self,
        name: &'a str,
        _room_binding: &'a GateBinding,
        _host_nonce: &'a Nonce32,
        _guest_nonce: &'a Nonce32,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<VerifiedLinkPlayer, SessionServerError>> {
        let valid = name == self.fixed_name;
        let uuid = self.fixed_uuid;
        let owned = name.to_owned();
        Box::pin(async move {
            if valid {
                Ok(VerifiedLinkPlayer { uuid, name: owned })
            } else {
                Err(SessionServerError::NotVerified)
            }
        })
    }
}

#[tokio::test]
async fn rejects_mismatched_name_uuid_transfer_old_proto_host_away_and_kicks_active_game() {
    // 准备一个始终在监听的假 MC 服务器（拒绝场景下绝不应接到任何连接）
    let mc_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let lan_port = mc_listener.local_addr().unwrap().port();
    let mc_hits = Arc::new(AtomicUsize::new(0));
    let mc_hits_clone = Arc::clone(&mc_hits);
    let _mc_accept = tokio::spawn(async move {
        while let Ok((mut s, _)) = mc_listener.accept().await {
            mc_hits_clone.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 64];
            while let Ok(n) = s.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                let _ = s.write_all(&buf[..n]).await;
            }
        }
    });

    let registry = Arc::new(GateRegistry::new(
        sample_binding(),
        "HostSteve",
        sample_manifest(),
        Some(lan_port),
        GateConfig {
            heartbeat_timeout: Duration::from_millis(120),
            max_game_conns_per_pass: 2,
            ..GateConfig::default()
        },
        TestVerifier::new(),
    ));
    let server = HostGateServer::bind(0, Arc::clone(&registry))
        .await
        .unwrap();
    let gate_port = server.local_port();

    let alice_uuid = make_uuid("Alice");
    let (_ctrl, pass) = authenticate_control_conn(gate_port, "Alice", alice_uuid).await;

    // 1. 拿 Alice 通行证以 Mallory 登录 -> 中文断开包，假 MC 0 连接
    assert_disconnect_contains(
        gate_port,
        &pass,
        &build_mc_login_bytes(765, "127.0.0.1", "Mallory", Some(alice_uuid)),
        "不一样",
    )
    .await;

    // 2. 名字对但 UUID 不对 -> 中文断开包，假 MC 0 连接
    assert_disconnect_contains(
        gate_port,
        &pass,
        &build_mc_login_bytes(765, "127.0.0.1", "Alice", Some(make_uuid("Other"))),
        "不匹配",
    )
    .await;

    // 3. 1.20.2+ (764+) 缺 UUID -> 立刻返回中文断开包，不傻等 5 秒超时
    let mut bad_p764 = Vec::new();
    let mut hs_body = Vec::new();
    encode_varint(&mut hs_body, 764);
    encode_mc_string(&mut hs_body, "127.0.0.1");
    hs_body.extend_from_slice(&25565u16.to_be_bytes());
    encode_varint(&mut hs_body, 2);
    bad_p764.extend_from_slice(&frame_packet(0x00, &hs_body));
    let mut login_no_uuid = Vec::new();
    encode_mc_string(&mut login_no_uuid, "Alice");
    bad_p764.extend_from_slice(&frame_packet(0x00, &login_no_uuid));
    assert_disconnect_contains(gate_port, &pass, &bad_p764, "无效").await;

    // 4. Transfer (next_state=3) & 协议号 < 4 -> 中文断开包
    let mut transfer_hs = Vec::new();
    encode_varint(&mut transfer_hs, 766);
    encode_mc_string(&mut transfer_hs, "127.0.0.1");
    transfer_hs.extend_from_slice(&25565u16.to_be_bytes());
    encode_varint(&mut transfer_hs, 3);
    assert_disconnect_contains(
        gate_port,
        &pass,
        &frame_packet(0x00, &transfer_hs),
        "Transfer",
    )
    .await;

    let mut old_hs = Vec::new();
    encode_varint(&mut old_hs, 3);
    encode_mc_string(&mut old_hs, "127.0.0.1");
    old_hs.extend_from_slice(&25565u16.to_be_bytes());
    encode_varint(&mut old_hs, 2);
    assert_disconnect_contains(gate_port, &pass, &frame_packet(0x00, &old_hs), "1.7.2").await;

    // 5. 超过 4 KiB 握手负载 -> 中文断开包
    let big_addr = "a".repeat(MAX_INTRO_BYTES);
    assert_disconnect_contains(
        gate_port,
        &pass,
        &build_mc_login_bytes(765, &big_addr, "Alice", Some(alice_uuid)),
        "无效",
    )
    .await;

    // 6. 房主暂时离开（lan_port = None）-> 中文断开包「房主暂时离开了世界」
    registry.set_lan_port(None);
    assert_disconnect_contains(
        gate_port,
        &pass,
        &build_mc_login_bytes(765, "127.0.0.1", "Alice", Some(alice_uuid)),
        "暂时离开了世界",
    )
    .await;
    assert_eq!(mc_hits.load(Ordering::SeqCst), 0);

    // 7. 等待心跳超时后控制连接应断开但通行证仍可连游戏；恢复新端口后成功建立转发，随后踢人立刻切断连接
    tokio::time::sleep(Duration::from_millis(220)).await;
    assert!(registry.verify_pass_for_game(&pass).is_some());
    registry.set_lan_port(Some(lan_port));

    let mut active_game = TcpStream::connect((Ipv4Addr::LOCALHOST, gate_port))
        .await
        .unwrap();
    write_magic(&mut active_game).await.unwrap();
    write_frame(
        &mut active_game,
        &ClientFrame::Game { pass: pass.clone() },
        MAX_CONTROL_FRAME_BYTES,
    )
    .await
    .unwrap();
    let ok_login = build_mc_login_bytes(765, "127.0.0.1", "Alice", Some(alice_uuid));
    active_game.write_all(&ok_login).await.unwrap();
    active_game.flush().await.unwrap();
    let mut echoed = vec![0u8; ok_login.len()];
    active_game.read_exact(&mut echoed).await.unwrap();
    assert_eq!(echoed, ok_login);

    // 踢人应立刻中断正在运行的游戏连接
    assert!(registry.kick_player(alice_uuid));
    let mut after_kick = [0u8; 32];
    let read_res = tokio::time::timeout(Duration::from_secs(1), active_game.read(&mut after_kick))
        .await
        .unwrap();
    assert_eq!(read_res.unwrap_or(0), 0);

    server.shutdown().await;
}

async fn assert_disconnect_contains(
    gate_port: u16,
    pass: &GatePass,
    intro: &[u8],
    expected_substr: &str,
) {
    let mut conn = TcpStream::connect((Ipv4Addr::LOCALHOST, gate_port))
        .await
        .unwrap();
    write_magic(&mut conn).await.unwrap();
    write_frame(
        &mut conn,
        &ClientFrame::Game { pass: pass.clone() },
        MAX_CONTROL_FRAME_BYTES,
    )
    .await
    .unwrap();
    conn.write_all(intro).await.unwrap();
    conn.flush().await.unwrap();

    let mut buf = Vec::new();
    conn.read_to_end(&mut buf).await.unwrap();
    let reason = decode_login_disconnect(&buf).expect("门禁拒绝必须返回有效 Minecraft 断开包");
    assert!(
        reason.contains(expected_substr),
        "断开提示 `{reason}` 应包含 `{expected_substr}`"
    );
}

#[tokio::test]
async fn enforces_combined_magic_and_first_frame_timeout() {
    let registry = Arc::new(GateRegistry::new(
        sample_binding(),
        "HostSteve",
        sample_manifest(),
        None,
        GateConfig {
            magic_timeout: Duration::from_millis(180),
            ..GateConfig::default()
        },
        TestVerifier::new(),
    ));
    let server = HostGateServer::bind(0, registry).await.unwrap();

    // 先在 110ms 后发魔数，再等 110ms 才发首帧 Hello（合计 220ms > 180ms），应已被总超时断开
    let mut slow = TcpStream::connect((Ipv4Addr::LOCALHOST, server.local_port()))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(110)).await;
    write_magic(&mut slow).await.unwrap();
    tokio::time::sleep(Duration::from_millis(110)).await;
    let _ = write_frame(
        &mut slow,
        &ClientFrame::Hello {
            proto: GATE_PROTO_VERSION,
            lumi: "0.9.4".to_owned(),
        },
        MAX_CONTROL_FRAME_BYTES,
    )
    .await;
    let mut sink = Vec::new();
    let res = tokio::time::timeout(Duration::from_secs(1), slow.read_to_end(&mut sink)).await;
    assert!(matches!(res, Ok(Ok(0)) | Ok(Err(_))));

    // 快速在总窗口内发完魔数和首帧 Hello 仍能拿到 Challenge
    let mut fast = TcpStream::connect((Ipv4Addr::LOCALHOST, server.local_port()))
        .await
        .unwrap();
    write_magic(&mut fast).await.unwrap();
    write_frame(
        &mut fast,
        &ClientFrame::Hello {
            proto: GATE_PROTO_VERSION,
            lumi: "0.9.4".to_owned(),
        },
        MAX_CONTROL_FRAME_BYTES,
    )
    .await
    .unwrap();
    let resp: ServerFrame = read_frame(&mut fast, MAX_CONTROL_FRAME_BYTES, Duration::from_secs(1))
        .await
        .unwrap();
    assert!(matches!(resp, ServerFrame::Challenge { .. }));

    server.shutdown().await;
}

struct MockGuestJoiner {
    name: String,
    uuid: Uuid,
}

impl crate::gate::guest::SessionJoiner for MockGuestJoiner {
    fn identity(&self) -> crate::gate::guest::GuestJoinIdentity {
        crate::gate::guest::GuestJoinIdentity {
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
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn broadcasts_players_update_on_join_lan_port_change_and_offline_prune() {
    use crate::gate::guest::{GuestGateClient, GuestGateConfig, HostRouteGuard, StaticRouteGuard};

    let registry = Arc::new(GateRegistry::new(
        sample_binding(),
        "HostSteve",
        sample_manifest(),
        None,
        GateConfig {
            offline_grace: Duration::from_millis(180),
            heartbeat_interval: Duration::from_millis(40),
            heartbeat_timeout: Duration::from_millis(300),
            ..GateConfig::default()
        },
        TestVerifier::new(),
    ));
    let server = HostGateServer::bind(0, Arc::clone(&registry))
        .await
        .unwrap();
    let gate_port = server.local_port();

    let alice_guard: Arc<dyn HostRouteGuard> = Arc::new(StaticRouteGuard::healthy_pair(
        "lumi-g-alice",
        "lumi-h-host",
    ));
    let alice_joiner = Arc::new(MockGuestJoiner {
        name: "Alice".to_owned(),
        uuid: make_uuid("Alice"),
    });
    let cancel = CancellationToken::new();
    let mut alice_cfg = GuestGateConfig::new(gate_port, sample_binding(), "lumi-g-alice", "0.9.4");
    alice_cfg.heartbeat_interval = Duration::from_millis(40);
    let alice = GuestGateClient::connect(alice_cfg, alice_guard, alice_joiner, &cancel)
        .await
        .unwrap();

    // 初始 lan_port = None，Alice 应立即收到 host_away = true
    let mut saw_initial_away = false;
    for _ in 0..40 {
        if alice.welcome_state().host_away {
            saw_initial_away = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(saw_initial_away);

    // 房主开放局域网后应实时同步 host_away = false
    registry.set_lan_port(Some(25565));
    let mut saw_ready = false;
    for _ in 0..40 {
        if !alice.welcome_state().host_away {
            saw_ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(saw_ready);

    // Bob 加入后 Alice 应实时看到两名成员，Bob 掉线并过宽限期后后台定时器应自动清理并广播更新
    let bob_uuid = make_uuid("Bob");
    let (bob_ctrl, _bob_pass) = authenticate_control_conn(gate_port, "Bob", bob_uuid).await;
    let mut saw_bob = false;
    for _ in 0..40 {
        if alice.welcome_state().players.len() == 2 {
            saw_bob = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(saw_bob);

    // 断开 Bob 控制连接（不发 Leave），等待心跳超时 + 宽限期清理，确认 Bob 最终被移出房间列表
    drop(bob_ctrl);
    let mut bob_pruned = false;
    for _ in 0..60 {
        if alice.welcome_state().players.len() == 1 {
            bob_pruned = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(bob_pruned);

    // 房主回到主菜单再次将 host_away 同步给访客
    registry.set_lan_port(None);
    let mut saw_away_again = false;
    for _ in 0..40 {
        if alice.welcome_state().host_away {
            saw_away_again = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(saw_away_again);

    alice.leave().await;
    server.shutdown().await;
}
