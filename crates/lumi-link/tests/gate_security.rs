//! 联机阶段 3 正版门禁安全与攻击回归测试。
//!
//! 覆盖：未认证直连/伪造/乱序、偷通行证换名、名字对 UUID 错、超大帧/握手包、
//! 恶意房主清单、100 连接洪泛/并发上限/30 次每分限速、慢速攻击超时、
//! 旧 Joined 重放、恶意房主重复 nonce 下的跨服中继防护、不安全路由拦截与日志脱敏。

use std::collections::HashSet;
use std::future::Future;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use lumi_auth::microsoft::VerifiedSession;
use lumi_auth::session_server::{
    SESSION_SERVER_ORIGIN, SessionServerError, VerifiedLinkPlayer, has_joined_link, join_link,
};
use lumi_instance::{LoaderKind, LoaderRef};
use lumi_link::code::{GateBinding, RoomCode};
use lumi_link::easytier::status::{ConnectionKind, HostRouteError, PeerStatus};
use lumi_link::gate::auth::{BoxFuture, GateConfig, GateRegistry, GuestAuthInput, SessionVerifier};
use lumi_link::gate::frame::{
    ClientFrame, FrameError, GATE_PROTO_VERSION, GatePass, GateRejectCode, MAX_CONTROL_FRAME_BYTES,
    MAX_MANIFEST_FRAME_BYTES, Nonce32, ServerFrame, read_frame, read_magic, write_frame,
    write_magic,
};
use lumi_link::gate::guest::{
    GuestGateClient, GuestGateConfig, GuestGateError, GuestJoinIdentity, HostRouteGuard,
    SessionJoiner, StaticRouteGuard,
};
use lumi_link::gate::host::HostGateServer;
use lumi_link::manifest::{MAX_MANIFEST_FIELD_BYTES, MAX_MANIFEST_MODS, ModEntry, PackManifest};
use lumi_link::mc::disconnect::decode_login_disconnect;
use lumi_link::mc::handshake::MAX_INTRO_BYTES;
use lumi_link::mc::varint::{encode_mc_string, encode_varint, frame_packet};
use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, Notify};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Clone, Copy)]
enum LoginUuidMode {
    Required(Uuid),
    Optional(Option<Uuid>),
    OmitRequiredUuid,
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

fn sample_binding() -> TestResult<GateBinding> {
    Ok(RoomCode::from_parts(0x1122_3344, 41234)?
        .derive_secrets()
        .gate_binding)
}

fn build_mc_login_raw(proto: i32, name: &str, mode: LoginUuidMode) -> Vec<u8> {
    let mut hs_body = Vec::new();
    encode_varint(&mut hs_body, proto);
    encode_mc_string(&mut hs_body, "127.0.0.1");
    hs_body.extend_from_slice(&25565u16.to_be_bytes());
    encode_varint(&mut hs_body, 2);
    let mut out = frame_packet(0x00, &hs_body);

    let mut login_body = Vec::new();
    encode_mc_string(&mut login_body, name);
    match mode {
        LoginUuidMode::Required(uuid) => login_body.extend_from_slice(uuid.as_bytes()),
        LoginUuidMode::Optional(Some(uuid)) => {
            login_body.push(1);
            login_body.extend_from_slice(uuid.as_bytes());
        }
        LoginUuidMode::Optional(None) => login_body.push(0),
        LoginUuidMode::OmitRequiredUuid => {}
    }
    out.extend_from_slice(&frame_packet(0x00, &login_body));
    out
}

async fn spawn_counting_lan() -> TestResult<(u16, Arc<AtomicUsize>, tokio::task::JoinHandle<()>)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&hits);
    let task = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            hits_clone.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buf = [0u8; 256];
                while let Ok(n) = sock.read(&mut buf).await {
                    if n == 0 || sock.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    Ok((port, hits, task))
}

struct AlwaysOkVerifier {
    calls: AtomicUsize,
}

impl AlwaysOkVerifier {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
        })
    }
}

impl SessionVerifier for AlwaysOkVerifier {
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

async fn bind_host(
    lan_port: Option<u16>,
    config: GateConfig,
    verifier: Arc<dyn SessionVerifier>,
) -> TestResult<HostGateServer> {
    let registry = Arc::new(GateRegistry::new(
        sample_binding()?,
        "HostSteve",
        sample_manifest(),
        lan_port,
        config,
        verifier,
    ));
    Ok(HostGateServer::bind(0, registry).await?)
}

async fn open_hello_challenge(gate_port: u16) -> TestResult<(TcpStream, Nonce32)> {
    let mut ctrl = TcpStream::connect((Ipv4Addr::LOCALHOST, gate_port)).await?;
    write_magic(&mut ctrl).await?;
    let hello = ClientFrame::Hello {
        proto: GATE_PROTO_VERSION,
        lumi: "0.9.4".to_owned(),
    };
    write_frame(&mut ctrl, &hello, MAX_CONTROL_FRAME_BYTES).await?;
    let frame: ServerFrame =
        read_frame(&mut ctrl, MAX_CONTROL_FRAME_BYTES, Duration::from_secs(2)).await?;
    let ServerFrame::Challenge { host_nonce } = frame else {
        return Err("未收到 Challenge".into());
    };
    Ok((ctrl, host_nonce))
}

async fn send_joined(
    ctrl: &mut TcpStream,
    name: &str,
    uuid: Uuid,
    guest_nonce: Nonce32,
    et_hostname: &str,
) -> TestResult {
    let joined = ClientFrame::Joined {
        name: name.to_owned(),
        uuid,
        guest_nonce,
        et_hostname: et_hostname.to_owned(),
    };
    write_frame(ctrl, &joined, MAX_CONTROL_FRAME_BYTES).await?;
    Ok(())
}

async fn auth_guest_control(
    gate_port: u16,
    name: &str,
    uuid: Uuid,
    et_hostname: &str,
) -> TestResult<(TcpStream, GatePass)> {
    let (mut ctrl, _host_nonce) = open_hello_challenge(gate_port).await?;
    send_joined(&mut ctrl, name, uuid, Nonce32::random()?, et_hostname).await?;
    let welcome: ServerFrame =
        read_frame(&mut ctrl, MAX_MANIFEST_FRAME_BYTES, Duration::from_secs(2)).await?;
    let ServerFrame::Welcome { pass, .. } = welcome else {
        return Err("未收到 Welcome".into());
    };
    Ok((ctrl, pass))
}

fn make_peer(hostname: &str, ipv4: &str, connection: ConnectionKind) -> PeerStatus {
    PeerStatus {
        hostname: hostname.to_owned(),
        ipv4: Some(ipv4.to_owned()),
        connection,
        latency_ms: None,
        hops: Some(u32::from(connection != ConnectionKind::Local)),
        tunnel_proto: None,
        next_hop_hostname: (connection == ConnectionKind::Local).then(|| "Local".to_owned()),
    }
}

async fn read_disconnect_text(stream: &mut TcpStream) -> TestResult<String> {
    let mut buf = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut buf)).await??;
    Ok(decode_login_disconnect(&buf)?)
}

async fn send_game_and_read_disconnect(
    gate_port: u16,
    pass: GatePass,
    mc_bytes: &[u8],
) -> TestResult<String> {
    let mut sock = TcpStream::connect((Ipv4Addr::LOCALHOST, gate_port)).await?;
    write_magic(&mut sock).await?;
    write_frame(
        &mut sock,
        &ClientFrame::Game { pass },
        MAX_CONTROL_FRAME_BYTES,
    )
    .await?;
    sock.write_all(mc_bytes).await?;
    sock.flush().await?;
    read_disconnect_text(&mut sock).await
}

#[tokio::test]
async fn rejects_unauthenticated_direct_mc_forged_pass_and_out_of_order_joined() -> TestResult {
    let (lan_port, lan_hits, lan_task) = spawn_counting_lan().await?;
    let host = bind_host(
        Some(lan_port),
        GateConfig::default(),
        AlwaysOkVerifier::new(),
    )
    .await?;
    let port = host.local_port();
    let alice_uuid = make_uuid("Alice");
    let login_bytes = build_mc_login_raw(765, "Alice", LoginUuidMode::Required(alice_uuid));

    // 1. 不发送 LUMILNK1 魔数直接发送 Minecraft Handshake + Login Start -> 必须立即断连
    let mut raw_mc = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
    raw_mc.write_all(&login_bytes).await?;
    raw_mc.flush().await?;
    let mut sink = Vec::new();
    let eof_res = tokio::time::timeout(Duration::from_secs(2), raw_mc.read_to_end(&mut sink)).await;
    assert!(matches!(eof_res, Ok(Ok(0)) | Ok(Err(_))));

    // 2. 携带伪造随机 GatePass 的 Game 帧 -> 返回中文 Login Disconnect 且不能到达局域网
    let forged_msg = send_game_and_read_disconnect(port, GatePass::random()?, &login_bytes).await?;
    assert!(forged_msg.contains("正版"));

    // 3. 跳过 Hello 直接发送 ClientFrame::Joined -> 被 GateRejected 拒绝
    let mut skipped = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
    write_magic(&mut skipped).await?;
    send_joined(
        &mut skipped,
        "Alice",
        alice_uuid,
        Nonce32::random()?,
        "lumi-g-alice",
    )
    .await?;
    let resp: ServerFrame = read_frame(
        &mut skipped,
        MAX_CONTROL_FRAME_BYTES,
        Duration::from_secs(2),
    )
    .await?;
    assert!(matches!(
        resp,
        ServerFrame::Reject {
            code: GateRejectCode::GateRejected,
            ..
        }
    ));

    assert_eq!(lan_hits.load(Ordering::SeqCst), 0);
    host.shutdown().await;
    lan_task.abort();
    Ok(())
}

#[tokio::test]
async fn rejects_stolen_pass_with_different_player_name() -> TestResult {
    let (lan_port, lan_hits, lan_task) = spawn_counting_lan().await?;
    let host = bind_host(
        Some(lan_port),
        GateConfig::default(),
        AlwaysOkVerifier::new(),
    )
    .await?;
    let alice_uuid = make_uuid("Alice");
    let (_ctrl, alice_pass) =
        auth_guest_control(host.local_port(), "Alice", alice_uuid, "lumi-g-alice").await?;

    // 偷取 Alice 的通行证但 MC Login Start 冒用名字 "Bob"（哪怕 UUID 也填 Alice）
    let spoof_bytes = build_mc_login_raw(765, "Bob", LoginUuidMode::Required(alice_uuid));
    let msg = send_game_and_read_disconnect(host.local_port(), alice_pass, &spoof_bytes).await?;
    assert!(msg.contains("账号") || msg.contains("一致"));
    assert_eq!(lan_hits.load(Ordering::SeqCst), 0);

    host.shutdown().await;
    lan_task.abort();
    Ok(())
}

#[tokio::test]
async fn rejects_matching_name_with_wrong_or_missing_uuid_across_protocols() -> TestResult {
    let (lan_port, lan_hits, lan_task) = spawn_counting_lan().await?;
    let host = bind_host(
        Some(lan_port),
        GateConfig::default(),
        AlwaysOkVerifier::new(),
    )
    .await?;
    let alice_uuid = make_uuid("Alice");
    let wrong_uuid = make_uuid("Impostor");
    let (_ctrl, pass) =
        auth_guest_control(host.local_port(), "Alice", alice_uuid, "lumi-g-alice").await?;

    let p763 = build_mc_login_raw(763, "Alice", LoginUuidMode::Optional(Some(wrong_uuid)));
    assert!(
        !send_game_and_read_disconnect(host.local_port(), pass.clone(), &p763)
            .await?
            .is_empty()
    );

    let p774 = build_mc_login_raw(774, "Alice", LoginUuidMode::Required(wrong_uuid));
    assert!(
        !send_game_and_read_disconnect(host.local_port(), pass.clone(), &p774)
            .await?
            .is_empty()
    );

    let p764_missing = build_mc_login_raw(764, "Alice", LoginUuidMode::OmitRequiredUuid);
    assert!(
        !send_game_and_read_disconnect(host.local_port(), pass, &p764_missing)
            .await?
            .is_empty()
    );

    assert_eq!(lan_hits.load(Ordering::SeqCst), 0);
    host.shutdown().await;
    lan_task.abort();
    Ok(())
}

async fn assert_header_too_large<T: serde::de::DeserializeOwned>(max_bytes: usize) -> TestResult {
    let (mut w, mut r) = duplex(32);
    let too_big = u32::try_from(max_bytes + 1)?;
    w.write_all(&too_big.to_be_bytes()).await?;
    let err = read_frame::<_, T>(&mut r, max_bytes, Duration::from_secs(1)).await;
    assert!(
        matches!(err, Err(FrameError::FrameTooLarge { len, max }) if len == max_bytes + 1 && max == max_bytes)
    );
    Ok(())
}

#[tokio::test]
async fn rejects_oversized_frames_and_mc_intro_without_allocating_or_forwarding() -> TestResult {
    // 1. 控制帧 64 KiB + 1 与欢迎清单帧 2 MiB + 1 仅凭长度头即被拒绝，不分配缓冲区
    assert_header_too_large::<ClientFrame>(MAX_CONTROL_FRAME_BYTES).await?;
    assert_header_too_large::<ServerFrame>(MAX_MANIFEST_FRAME_BYTES).await?;

    // 2. 连向真实 HostGateServer：发 100 MiB 假长度头立即断开；超 4096 字节 MC 握手包立即拒转
    let (lan_port, lan_hits, lan_task) = spawn_counting_lan().await?;
    let host = bind_host(
        Some(lan_port),
        GateConfig::default(),
        AlwaysOkVerifier::new(),
    )
    .await?;

    let mut bomb = TcpStream::connect((Ipv4Addr::LOCALHOST, host.local_port())).await?;
    write_magic(&mut bomb).await?;
    let len_100m = 100u32 * 1024 * 1024;
    bomb.write_all(&len_100m.to_be_bytes()).await?;
    bomb.flush().await?;
    let mut eof_buf = Vec::new();
    let bomb_res =
        tokio::time::timeout(Duration::from_secs(2), bomb.read_to_end(&mut eof_buf)).await;
    assert!(matches!(bomb_res, Ok(Ok(0)) | Ok(Err(_))));

    let (_ctrl, pass) = auth_guest_control(
        host.local_port(),
        "Alice",
        make_uuid("Alice"),
        "lumi-g-alice",
    )
    .await?;
    let oversized_addr = "a".repeat(MAX_INTRO_BYTES + 100);
    let mut big_hs = Vec::new();
    encode_varint(&mut big_hs, 765);
    encode_mc_string(&mut big_hs, &oversized_addr);
    big_hs.extend_from_slice(&25565u16.to_be_bytes());
    encode_varint(&mut big_hs, 2);
    let msg = send_game_and_read_disconnect(host.local_port(), pass, &frame_packet(0x00, &big_hs))
        .await?;
    assert!(!msg.is_empty());

    assert_eq!(lan_hits.load(Ordering::SeqCst), 0);
    host.shutdown().await;
    lan_task.abort();
    Ok(())
}

struct MockJoiner {
    name: String,
    uuid: Uuid,
    joins: Arc<AtomicUsize>,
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
        self.joins.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
}

async fn send_welcome_from_evil_host(manifest: PackManifest) -> TestResult<GuestGateError> {
    let fake_host = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let host_port = fake_host.local_addr()?.port();
    let task = tokio::spawn(async move {
        let Ok((mut sock, _)) = fake_host.accept().await else {
            return;
        };
        if read_magic(&mut sock, Duration::from_secs(2)).await.is_err() {
            return;
        }
        if read_frame::<_, ClientFrame>(&mut sock, MAX_CONTROL_FRAME_BYTES, Duration::from_secs(2))
            .await
            .is_err()
        {
            return;
        }
        let Ok(nonce) = Nonce32::random() else {
            return;
        };
        if write_frame(
            &mut sock,
            &ServerFrame::Challenge { host_nonce: nonce },
            MAX_CONTROL_FRAME_BYTES,
        )
        .await
        .is_err()
        {
            return;
        }
        if read_frame::<_, ClientFrame>(&mut sock, MAX_CONTROL_FRAME_BYTES, Duration::from_secs(2))
            .await
            .is_err()
        {
            return;
        }
        let Ok(pass) = GatePass::random() else {
            return;
        };
        let frame = ServerFrame::Welcome {
            pass,
            host_name: "EvilHost".to_owned(),
            manifest,
            players: vec![],
        };
        if write_frame(&mut sock, &frame, MAX_MANIFEST_FRAME_BYTES)
            .await
            .is_err()
        {
            return;
        }
        let _keep = write_frame(&mut sock, &ServerFrame::RoomClosed, MAX_CONTROL_FRAME_BYTES).await;
    });

    let joiner = Arc::new(MockJoiner {
        name: "Alice".to_owned(),
        uuid: make_uuid("Alice"),
        joins: Arc::new(AtomicUsize::new(0)),
    });
    let guard: Arc<dyn HostRouteGuard> = Arc::new(StaticRouteGuard::healthy_pair(
        "lumi-g-alice",
        "lumi-h-evil",
    ));
    let cfg = GuestGateConfig::new(host_port, sample_binding()?, "lumi-g-alice", "0.9.4");
    let res = GuestGateClient::connect(cfg, guard, joiner, &CancellationToken::new()).await;
    let err = match res {
        Ok(_) => return Err("恶意清单必须被 GuestGateClient::connect 拒绝".into()),
        Err(err) => err,
    };
    task.await?;
    Ok(err)
}

#[tokio::test]
async fn rejects_malicious_host_manifests_for_count_field_len_and_path_traversal() -> TestResult {
    // 1. 超过 2000 条模组上限
    let over_count = PackManifest {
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
        ..sample_manifest()
    };
    assert!(matches!(
        send_welcome_from_evil_host(over_count).await?,
        GuestGateError::Rejected {
            code: GateRejectCode::GateRejected,
            ..
        }
    ));

    // 2. 单个文件名超过 256 字节
    let mut long_field = sample_manifest();
    long_field.mods[0].file_name = "a".repeat(MAX_MANIFEST_FIELD_BYTES + 1);
    assert!(matches!(
        send_welcome_from_evil_host(long_field).await?,
        GuestGateError::Rejected {
            code: GateRejectCode::GateRejected,
            ..
        }
    ));

    // 3. 含 `../evil.jar` 路径穿越文件名
    let mut traversal = sample_manifest();
    traversal.mods[0].file_name = "../evil.jar".to_owned();
    assert!(matches!(
        send_welcome_from_evil_host(traversal).await?,
        GuestGateError::Rejected {
            code: GateRejectCode::GateRejected,
            ..
        }
    ));
    Ok(())
}

struct BlockingVerifier {
    entered: Arc<AtomicUsize>,
    all_entered: Arc<Notify>,
    release: Arc<Notify>,
    trigger_at: usize,
}

impl SessionVerifier for BlockingVerifier {
    fn has_joined<'a>(
        &'a self,
        name: &'a str,
        _room_binding: &'a GateBinding,
        _host_nonce: &'a Nonce32,
        _guest_nonce: &'a Nonce32,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<VerifiedLinkPlayer, SessionServerError>> {
        let count = self.entered.fetch_add(1, Ordering::SeqCst) + 1;
        if count >= self.trigger_at {
            self.all_entered.notify_waiters();
        }
        let release = Arc::clone(&self.release);
        let owned = name.to_owned();
        Box::pin(async move {
            release.notified().await;
            Ok(VerifiedLinkPlayer {
                uuid: make_uuid(&owned),
                name: owned,
            })
        })
    }
}

#[tokio::test]
async fn enforces_unauth_flood_concurrent_auth_and_has_joined_rate_limits() -> TestResult {
    // 1. 100 条只建连不发数据的未认证连接洪泛后，服务端凭 magic_timeout 自动回收且正常玩家立即可入房
    let flood_host = bind_host(
        None,
        GateConfig {
            max_unauthenticated_conns: 8,
            magic_timeout: Duration::from_millis(120),
            ..GateConfig::default()
        },
        AlwaysOkVerifier::new(),
    )
    .await?;
    let mut flood_socks = Vec::with_capacity(100);
    for _ in 0..100 {
        if let Ok(sock) = TcpStream::connect((Ipv4Addr::LOCALHOST, flood_host.local_port())).await {
            flood_socks.push(sock);
        }
    }
    tokio::time::sleep(Duration::from_millis(280)).await;
    let (_ctrl, _pass) = auth_guest_control(
        flood_host.local_port(),
        "Alice",
        make_uuid("Alice"),
        "lumi-g-alice",
    )
    .await?;
    drop(flood_socks);
    flood_host.shutdown().await;

    // 2. 4 个并发认证槽被阻塞时，第 5 个立即收到 GateRejected；释放后可正常认证
    let blocker = Arc::new(BlockingVerifier {
        entered: Arc::new(AtomicUsize::new(0)),
        all_entered: Arc::new(Notify::new()),
        release: Arc::new(Notify::new()),
        trigger_at: 4,
    });
    let conc_host = bind_host(
        None,
        GateConfig {
            max_players: 10,
            max_unauthenticated_conns: 16,
            max_concurrent_auths: 4,
            ..GateConfig::default()
        },
        blocker.clone(),
    )
    .await?;
    let conc_port = conc_host.local_port();
    let mut inflight = Vec::new();
    for i in 0..4 {
        let pname = format!("Player{i}");
        let host_et = format!("lumi-g-p{i}");
        inflight.push(tokio::spawn(async move {
            auth_guest_control(conc_port, &pname, make_uuid(&pname), &host_et).await
        }));
    }
    tokio::time::timeout(Duration::from_secs(2), blocker.all_entered.notified()).await?;

    let mut fifth = TcpStream::connect((Ipv4Addr::LOCALHOST, conc_port)).await?;
    write_magic(&mut fifth).await?;
    write_frame(
        &mut fifth,
        &ClientFrame::Hello {
            proto: GATE_PROTO_VERSION,
            lumi: "0.9.4".to_owned(),
        },
        MAX_CONTROL_FRAME_BYTES,
    )
    .await?;
    let fifth_resp: ServerFrame =
        read_frame(&mut fifth, MAX_CONTROL_FRAME_BYTES, Duration::from_secs(2)).await?;
    assert!(matches!(
        fifth_resp,
        ServerFrame::Reject {
            code: GateRejectCode::GateRejected,
            ..
        }
    ));

    blocker.release.notify_waiters();
    for task in inflight {
        let _res = task.await??;
    }
    conc_host.shutdown().await;

    // 3. 全局 hasJoined 30 次/60 秒限速滑动窗口
    let counter_verifier = AlwaysOkVerifier::new();
    let rate_reg = GateRegistry::new(
        sample_binding()?,
        "HostSteve",
        sample_manifest(),
        None,
        GateConfig {
            max_players: 16,
            has_joined_rate_limit: 30,
            has_joined_rate_window: Duration::from_secs(60),
            ..GateConfig::default()
        },
        counter_verifier.clone(),
    );
    let now = Instant::now();
    let cancel = CancellationToken::new();
    let h_nonce = Nonce32::random()?;
    for idx in 0..30 {
        let name = format!("User{}", idx % 10);
        assert!(
            try_auth_at(&rate_reg, &name, h_nonce, &cancel, now)
                .await?
                .is_ok()
        );
    }
    assert_eq!(counter_verifier.calls.load(Ordering::SeqCst), 30);

    let err_31 = try_auth_at(&rate_reg, "User0", h_nonce, &cancel, now).await?;
    assert_eq!(err_31, Err(GateRejectCode::GateRejected));
    assert_eq!(counter_verifier.calls.load(Ordering::SeqCst), 30);

    let after = try_auth_at(
        &rate_reg,
        "User0",
        h_nonce,
        &cancel,
        now + Duration::from_secs(61),
    )
    .await?;
    assert!(after.is_ok());
    assert_eq!(counter_verifier.calls.load(Ordering::SeqCst), 31);
    Ok(())
}

async fn try_auth_at(
    reg: &GateRegistry,
    name: &str,
    host_nonce: Nonce32,
    cancel: &CancellationToken,
    at: Instant,
) -> TestResult<Result<(), GateRejectCode>> {
    let input = GuestAuthInput {
        claimed_name: name,
        claimed_uuid: make_uuid(name),
        host_nonce,
        guest_nonce: Nonce32::random()?,
        et_hostname: "lumi-g-rate",
        cancel,
    };
    Ok(reg
        .authenticate_guest_at(input, at)
        .await
        .map(|_| ())
        .map_err(|rej| rej.code))
}

#[tokio::test]
async fn disconnects_slowloris_magic_and_partial_mc_handshake_on_timeout() -> TestResult {
    let (lan_port, lan_hits, lan_task) = spawn_counting_lan().await?;
    let host = bind_host(
        Some(lan_port),
        GateConfig {
            magic_timeout: Duration::from_millis(120),
            intro_read_timeout: Duration::from_millis(120),
            ..GateConfig::default()
        },
        AlwaysOkVerifier::new(),
    )
    .await?;

    // 1. 慢速发包只写 3 字节 "LUM" 保持写端不关闭 -> 超时自动断开
    let mut slow_magic = TcpStream::connect((Ipv4Addr::LOCALHOST, host.local_port())).await?;
    slow_magic.write_all(b"LUM").await?;
    slow_magic.flush().await?;
    let mut magic_eof = Vec::new();
    let res = tokio::time::timeout(
        Duration::from_secs(2),
        slow_magic.read_to_end(&mut magic_eof),
    )
    .await;
    assert!(matches!(res, Ok(Ok(0)) | Ok(Err(_))));

    // 2. 拿真通行证发 Game 后只写半截 MC 握手包并保持不发剩余字节 -> 超时收到中文断开包
    let (_ctrl, pass) = auth_guest_control(
        host.local_port(),
        "Alice",
        make_uuid("Alice"),
        "lumi-g-alice",
    )
    .await?;
    let msg = send_game_and_read_disconnect(host.local_port(), pass, &[0x14, 0x00, 0x05]).await?;
    assert!(msg.contains("超时"));

    assert_eq!(lan_hits.load(Ordering::SeqCst), 0);
    host.shutdown().await;
    lan_task.abort();
    Ok(())
}

type ChallengeTicket = (String, [u8; 32], [u8; 32], [u8; 32]);

struct StrictReplayVerifier {
    pending: Mutex<HashSet<ChallengeTicket>>,
}

impl StrictReplayVerifier {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            pending: Mutex::new(HashSet::new()),
        })
    }

    async fn record_join(
        &self,
        name: &str,
        binding: &GateBinding,
        host: &Nonce32,
        guest: &Nonce32,
    ) {
        self.pending.lock().await.insert((
            name.to_owned(),
            *binding.as_bytes(),
            *host.as_bytes(),
            *guest.as_bytes(),
        ));
    }
}

impl SessionVerifier for StrictReplayVerifier {
    fn has_joined<'a>(
        &'a self,
        name: &'a str,
        room_binding: &'a GateBinding,
        host_nonce: &'a Nonce32,
        guest_nonce: &'a Nonce32,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<VerifiedLinkPlayer, SessionServerError>> {
        let ticket = (
            name.to_owned(),
            *room_binding.as_bytes(),
            *host_nonce.as_bytes(),
            *guest_nonce.as_bytes(),
        );
        let owned = name.to_owned();
        Box::pin(async move {
            if self.pending.lock().await.remove(&ticket) {
                Ok(VerifiedLinkPlayer {
                    uuid: make_uuid(&owned),
                    name: owned,
                })
            } else {
                Err(SessionServerError::NotVerified)
            }
        })
    }
}

#[tokio::test]
async fn rejects_replayed_old_joined_frame_against_fresh_host_nonce() -> TestResult {
    let verifier = StrictReplayVerifier::new();
    let binding = sample_binding()?;
    let host = bind_host(None, GateConfig::default(), verifier.clone()).await?;
    let alice_uuid = make_uuid("Alice");

    // 连接 1 完成合法挑战登记，记录旧的 guest_nonce_1
    let (mut c1, host_nonce_1) = open_hello_challenge(host.local_port()).await?;
    let guest_nonce_1 = Nonce32::random()?;
    verifier
        .record_join("Alice", &binding, &host_nonce_1, &guest_nonce_1)
        .await;
    send_joined(&mut c1, "Alice", alice_uuid, guest_nonce_1, "lumi-g-alice").await?;
    let w1: ServerFrame =
        read_frame(&mut c1, MAX_MANIFEST_FRAME_BYTES, Duration::from_secs(2)).await?;
    assert!(matches!(w1, ServerFrame::Welcome { .. }));

    // 连接 2 收到新 host_nonce_2，攻击者重放旧 Joined 帧 -> 必须因 serverId 不匹配被拒
    let (mut c2, host_nonce_2) = open_hello_challenge(host.local_port()).await?;
    assert_ne!(host_nonce_1, host_nonce_2);
    send_joined(&mut c2, "Alice", alice_uuid, guest_nonce_1, "lumi-g-alice").await?;
    let r2: ServerFrame =
        read_frame(&mut c2, MAX_CONTROL_FRAME_BYTES, Duration::from_secs(2)).await?;
    assert!(matches!(
        r2,
        ServerFrame::Reject {
            code: GateRejectCode::NotGenuine,
            ..
        }
    ));

    host.shutdown().await;
    Ok(())
}

struct RelayCheckJoiner {
    records: Arc<std::sync::Mutex<Vec<(Nonce32, Nonce32)>>>,
}

impl SessionJoiner for RelayCheckJoiner {
    fn identity(&self) -> GuestJoinIdentity {
        GuestJoinIdentity {
            uuid: make_uuid("Alice"),
            name: "Alice".to_owned(),
        }
    }

    fn join<'a>(
        &'a self,
        _room_binding: &'a GateBinding,
        host_nonce: &'a Nonce32,
        guest_nonce: &'a Nonce32,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), SessionServerError>> {
        if let Ok(mut guard) = self.records.lock() {
            guard.push((*host_nonce, *guest_nonce));
        }
        Box::pin(async { Ok(()) })
    }
}

fn _assert_join_link_has_no_server_id<'a>(
    client: &'a reqwest::Client,
    session: &'a VerifiedSession,
    room_binding: &'a [u8; 32],
    host_nonce: &'a [u8; 32],
    guest_nonce: &'a [u8; 32],
    cancel: &'a CancellationToken,
) -> impl Future<Output = Result<(), SessionServerError>> + 'a {
    join_link(
        client,
        session,
        room_binding,
        host_nonce,
        guest_nonce,
        cancel,
    )
}

fn _assert_has_joined_link_has_no_server_id<'a>(
    client: &'a reqwest::Client,
    name: &'a str,
    room_binding: &'a [u8; 32],
    host_nonce: &'a [u8; 32],
    guest_nonce: &'a [u8; 32],
    cancel: &'a CancellationToken,
) -> impl Future<Output = Result<VerifiedLinkPlayer, SessionServerError>> + 'a {
    has_joined_link(client, name, room_binding, host_nonce, guest_nonce, cancel)
}

#[tokio::test]
async fn prevents_cross_server_relay_even_when_malicious_host_repeats_nonce() -> TestResult {
    // 静态编译期绑定 + 常量断言：确认唯一暴露的接口只接 3 组 32 字节原料且固定官方域名
    assert_eq!(SESSION_SERVER_ORIGIN, "https://sessionserver.mojang.com");
    let _join_sig_check = _assert_join_link_has_no_server_id;
    let _verify_sig_check = _assert_has_joined_link_has_no_server_id;

    let fixed_malicious_host_nonce = Nonce32::random()?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let wire_guest_nonces = Arc::new(Mutex::new(Vec::<Nonce32>::new()));
    let wire_clone = Arc::clone(&wire_guest_nonces);

    let host_task = tokio::spawn(async move {
        for _ in 0..2 {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            if read_magic(&mut sock, Duration::from_secs(2)).await.is_err() {
                return;
            }
            if read_frame::<_, ClientFrame>(
                &mut sock,
                MAX_CONTROL_FRAME_BYTES,
                Duration::from_secs(2),
            )
            .await
            .is_err()
            {
                return;
            }
            if write_frame(
                &mut sock,
                &ServerFrame::Challenge {
                    host_nonce: fixed_malicious_host_nonce,
                },
                MAX_CONTROL_FRAME_BYTES,
            )
            .await
            .is_err()
            {
                return;
            }
            let Ok(ClientFrame::Joined { guest_nonce, .. }) = read_frame::<_, ClientFrame>(
                &mut sock,
                MAX_CONTROL_FRAME_BYTES,
                Duration::from_secs(2),
            )
            .await
            else {
                return;
            };
            wire_clone.lock().await.push(guest_nonce);
            let _done = write_frame(
                &mut sock,
                &ServerFrame::Reject {
                    code: GateRejectCode::GateRejected,
                    message: "本次测验结束".to_owned(),
                    host_proto: None,
                },
                MAX_CONTROL_FRAME_BYTES,
            )
            .await;
        }
    });

    let records = Arc::new(std::sync::Mutex::new(Vec::new()));
    let joiner: Arc<dyn SessionJoiner> = Arc::new(RelayCheckJoiner {
        records: Arc::clone(&records),
    });
    let guard: Arc<dyn HostRouteGuard> = Arc::new(StaticRouteGuard::healthy_pair(
        "lumi-g-alice",
        "lumi-h-evil",
    ));
    let binding = sample_binding()?;
    let cancel = CancellationToken::new();

    for _ in 0..2 {
        let cfg = GuestGateConfig::new(port, binding.clone(), "lumi-g-alice", "0.9.4");
        let res =
            GuestGateClient::connect(cfg, Arc::clone(&guard), Arc::clone(&joiner), &cancel).await;
        assert!(matches!(
            res,
            Err(GuestGateError::Rejected {
                code: GateRejectCode::GateRejected,
                ..
            })
        ));
    }
    host_task.await?;

    let join_calls = records
        .lock()
        .map_err(|_| "records 锁异常".to_owned())?
        .clone();
    let wire_nonces = wire_guest_nonces.lock().await.clone();
    assert_eq!(join_calls.len(), 2);
    assert_eq!(wire_nonces.len(), 2);
    assert_eq!(join_calls[0].0, fixed_malicious_host_nonce);
    assert_eq!(join_calls[1].0, fixed_malicious_host_nonce);
    assert_eq!(join_calls[0].1, wire_nonces[0]);
    assert_eq!(join_calls[1].1, wire_nonces[1]);
    assert_ne!(join_calls[0].1, join_calls[1].1);
    Ok(())
}

#[tokio::test]
async fn blocks_guest_connection_before_dialing_when_route_is_unsafe() -> TestResult {
    let decoy = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let decoy_port = decoy.local_addr()?.port();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&hits);
    let decoy_task = tokio::spawn(async move {
        while let Ok((_sock, _)) = decoy.accept().await {
            hits_clone.fetch_add(1, Ordering::SeqCst);
        }
    });

    let joiner: Arc<dyn SessionJoiner> = Arc::new(MockJoiner {
        name: "Alice".to_owned(),
        uuid: make_uuid("Alice"),
        joins: Arc::new(AtomicUsize::new(0)),
    });
    let binding = sample_binding()?;
    let cancel = CancellationToken::new();

    let connect_with_guard = |local: &str, peer: PeerStatus| {
        let guard: Arc<dyn HostRouteGuard> = Arc::new(StaticRouteGuard::new(local, vec![peer]));
        let cfg = GuestGateConfig::new(decoy_port, binding.clone(), local, "0.9.4");
        GuestGateClient::connect(cfg, guard, Arc::clone(&joiner), &cancel)
    };

    // 1. 本机抢占 10.126.126.1
    let err1 = connect_with_guard(
        "lumi-g-self",
        make_peer("lumi-g-self", "10.126.126.1", ConnectionKind::Local),
    )
    .await;
    assert!(matches!(
        err1,
        Err(GuestGateError::HostRoute(
            HostRouteError::SelfClaimedHostIp { .. }
        ))
    ));

    // 2. 路由表里找不到 10.126.126.1
    let err2 = connect_with_guard(
        "lumi-g-alice",
        make_peer("lumi-g-alice", "10.126.126.2", ConnectionKind::Local),
    )
    .await;
    assert!(matches!(
        err2,
        Err(GuestGateError::HostRoute(HostRouteError::HostNotFound))
    ));

    // 3. 10.126.126.1 被非 lumi- 前缀节点占用
    let err3 = connect_with_guard(
        "lumi-g-alice",
        make_peer("rogue-node", "10.126.126.1", ConnectionKind::Relay),
    )
    .await;
    assert!(matches!(
        err3,
        Err(GuestGateError::HostRoute(
            HostRouteError::UnexpectedHostNode { .. }
        ))
    ));

    assert_eq!(hits.load(Ordering::SeqCst), 0);
    decoy_task.abort();
    Ok(())
}

#[test]
fn redacts_secrets_in_debug_outputs_and_errors() -> TestResult {
    let secret_pass = GatePass::from_bytes([0xAB; 32]);
    let secret_nonce = Nonce32::from_bytes([0xCD; 32]);
    let pass_hex = "abababababababab";
    let nonce_hex = "cdcdcdcdcdcdcdcd";

    let pass_dbg = format!("{secret_pass:?}");
    let nonce_dbg = format!("{secret_nonce:?}");
    assert!(pass_dbg.contains("<redacted>"));
    assert!(nonce_dbg.contains("<redacted>"));
    assert!(!pass_dbg.contains(pass_hex));
    assert!(!nonce_dbg.contains(nonce_hex));

    let welcome = ServerFrame::Welcome {
        pass: secret_pass.clone(),
        host_name: "HostSteve".to_owned(),
        manifest: sample_manifest(),
        players: vec![],
    };
    let game = ClientFrame::Game {
        pass: secret_pass.clone(),
    };
    let resume = ClientFrame::Resume {
        proto: GATE_PROTO_VERSION,
        lumi: "0.9.4".to_owned(),
        pass: secret_pass,
        et_hostname: "lumi-g-alice".to_owned(),
    };
    let joined = ClientFrame::Joined {
        name: "Alice".to_owned(),
        uuid: make_uuid("Alice"),
        guest_nonce: secret_nonce,
        et_hostname: "lumi-g-alice".to_owned(),
    };
    for dbg in [
        format!("{welcome:?}"),
        format!("{game:?}"),
        format!("{resume:?}"),
        format!("{joined:?}"),
    ] {
        assert!(!dbg.contains(pass_hex));
        assert!(!dbg.contains(nonce_hex));
    }

    let raw_rand = 0x0123_4567_89AB_u64;
    let room_code = RoomCode::from_parts(raw_rand, 41234)?;
    let binding = room_code.derive_secrets().gate_binding;
    let room_dbg = format!("{room_code:?}");
    let binding_dbg = format!("{binding:?}");
    assert!(room_dbg.contains("<redacted>"));
    assert!(binding_dbg.contains("<redacted>"));
    assert!(!room_dbg.contains(&raw_rand.to_string()));
    assert!(!room_dbg.contains("123456789ab"));
    Ok(())
}
