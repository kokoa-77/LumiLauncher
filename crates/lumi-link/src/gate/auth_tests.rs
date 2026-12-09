use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use lumi_auth::session_server::{SessionServerError, VerifiedLinkPlayer};
use lumi_instance::{LoaderKind, LoaderRef};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{BoxFuture, GateConfig, GateRegistry, GuestAuthInput, SessionVerifier};
use crate::code::{GateBinding, RoomCode};
use crate::gate::frame::{GATE_PROTO_VERSION, GatePass, GateRejectCode, Nonce32};
use crate::manifest::PackManifest;

struct MockVerifier {
    calls: AtomicUsize,
    outcome: std::sync::Mutex<Result<Option<(Uuid, String)>, SessionServerError>>,
}

impl MockVerifier {
    fn ok() -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            outcome: std::sync::Mutex::new(Ok(None)),
        })
    }

    fn with_error(err: SessionServerError) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            outcome: std::sync::Mutex::new(Err(err)),
        })
    }

    fn with_fixed_identity(uuid: Uuid, name: &str) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            outcome: std::sync::Mutex::new(Ok(Some((uuid, name.to_owned())))),
        })
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl SessionVerifier for MockVerifier {
    fn has_joined<'a>(
        &'a self,
        name: &'a str,
        _room_binding: &'a GateBinding,
        _host_nonce: &'a Nonce32,
        _guest_nonce: &'a Nonce32,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<VerifiedLinkPlayer, SessionServerError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let res = match &*self.outcome.lock().unwrap() {
            Ok(Some((u, n))) => Ok(VerifiedLinkPlayer {
                uuid: *u,
                name: n.clone(),
            }),
            Ok(None) => Ok(VerifiedLinkPlayer {
                uuid: make_uuid(name),
                name: name.to_owned(),
            }),
            Err(err) => Err(*err),
        };
        Box::pin(async move { res })
    }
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
    RoomCode::from_parts(0x1234_5678, 41234)
        .unwrap()
        .derive_secrets()
        .gate_binding
}

fn make_uuid(name: &str) -> Uuid {
    let digest = blake3::hash(name.as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest.as_bytes()[..16]);
    // 置为标准 v4/variant 形态确保非 nil
    bytes[6] = (bytes[6] & 0x0F) | 0x40;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    Uuid::from_bytes(bytes)
}

#[tokio::test]
async fn authenticates_valid_player_and_rejects_mismatched_identity_or_protocol() {
    let verifier = MockVerifier::ok();
    let registry = GateRegistry::new(
        sample_binding(),
        "HostSteve",
        sample_manifest(),
        Some(25565),
        GateConfig::default(),
        verifier.clone(),
    );
    let cancel = CancellationToken::new();

    // 协议版本不一致给出明确更新方提示
    let older = GateRegistry::check_hello_protocol(GATE_PROTO_VERSION - 1, "0.9.4").unwrap_err();
    assert_eq!(older.code, GateRejectCode::ProtocolMismatch);
    assert!(older.message.contains("你的 Lumi"));

    let newer = GateRegistry::check_hello_protocol(GATE_PROTO_VERSION + 1, "1.0.0").unwrap_err();
    assert_eq!(newer.code, GateRejectCode::ProtocolMismatch);
    assert!(newer.message.contains("房主"));

    assert!(GateRegistry::check_hello_protocol(GATE_PROTO_VERSION, "0.9.4").is_ok());

    let host_nonce = Nonce32::random().unwrap();
    let guest_nonce = Nonce32::random().unwrap();
    let alice_uuid = make_uuid("Alice");

    let session = registry
        .authenticate_guest(GuestAuthInput {
            claimed_name: "Alice",
            claimed_uuid: alice_uuid,
            host_nonce,
            guest_nonce,
            et_hostname: "lumi-alice01",
            cancel: &cancel,
        })
        .await
        .unwrap();
    assert_eq!(session.name, "Alice");
    assert_eq!(session.uuid, alice_uuid);
    assert_eq!(session.players.len(), 1);
    assert_eq!(verifier.call_count(), 1);

    // 核对通行证放行游戏连接
    let handle = registry.verify_pass_for_game(&session.pass).unwrap();
    assert_eq!(handle.uuid, alice_uuid);
    assert_eq!(handle.name, "Alice");
    assert!(
        registry
            .verify_pass_for_game(&GatePass::random().unwrap())
            .is_none()
    );

    // 房主侧 Mojang 返回的 UUID 或名字与声明不一致时拒绝
    let mismatch_verifier = MockVerifier::with_fixed_identity(make_uuid("Bob"), "Bob");
    let mismatch_reg = GateRegistry::new(
        sample_binding(),
        "HostSteve",
        sample_manifest(),
        Some(25565),
        GateConfig::default(),
        mismatch_verifier,
    );
    let err = mismatch_reg
        .authenticate_guest(GuestAuthInput {
            claimed_name: "Alice",
            claimed_uuid: alice_uuid,
            host_nonce,
            guest_nonce,
            et_hostname: "lumi-alice01",
            cancel: &cancel,
        })
        .await
        .unwrap_err();
    assert_eq!(err.code, GateRejectCode::NotGenuine);

    // 非法 et_hostname 拒绝且不调用 Mojang
    let bad_host = GateRegistry::new(
        sample_binding(),
        "HostSteve",
        sample_manifest(),
        Some(25565),
        GateConfig::default(),
        MockVerifier::with_error(SessionServerError::NotVerified),
    );
    let rej = bad_host
        .authenticate_guest(GuestAuthInput {
            claimed_name: "Alice",
            claimed_uuid: alice_uuid,
            host_nonce,
            guest_nonce,
            et_hostname: "not-lumi",
            cancel: &cancel,
        })
        .await
        .unwrap_err();
    assert_eq!(rej.code, GateRejectCode::GateRejected);
}

#[tokio::test]
async fn enforces_player_limit_kick_ban_leave_and_pass_resume() {
    let verifier = MockVerifier::ok();
    let registry = GateRegistry::new(
        sample_binding(),
        "HostSteve",
        sample_manifest(),
        Some(25565),
        GateConfig {
            max_players: 2,
            ..GateConfig::default()
        },
        verifier.clone(),
    );
    let cancel = CancellationToken::new();
    let host_nonce = Nonce32::random().unwrap();
    let guest_nonce = Nonce32::random().unwrap();

    let s_alice = registry
        .authenticate_guest(GuestAuthInput {
            claimed_name: "Alice",
            claimed_uuid: make_uuid("Alice"),
            host_nonce,
            guest_nonce,
            et_hostname: "lumi-alice01",
            cancel: &cancel,
        })
        .await
        .unwrap();
    let s_bob = registry
        .authenticate_guest(GuestAuthInput {
            claimed_name: "Bob",
            claimed_uuid: make_uuid("Bob"),
            host_nonce,
            guest_nonce,
            et_hostname: "lumi-bob01",
            cancel: &cancel,
        })
        .await
        .unwrap();
    assert_eq!(verifier.call_count(), 2);

    // 第 3 人直接报满员且不浪费 Mojang 次数
    let err_full = registry
        .authenticate_guest(GuestAuthInput {
            claimed_name: "Carol",
            claimed_uuid: make_uuid("Carol"),
            host_nonce,
            guest_nonce,
            et_hostname: "lumi-carol01",
            cancel: &cancel,
        })
        .await
        .unwrap_err();
    assert_eq!(err_full.code, GateRejectCode::RoomFull);
    assert_eq!(verifier.call_count(), 2);

    // Alice 掉线：标为离线但通行证仍有效，断线重连直接走 resume 且不调用 Mojang
    assert!(registry.mark_offline(s_alice.uuid, s_alice.session_epoch));
    assert!(registry.verify_pass_for_game(&s_alice.pass).is_some());
    let resumed = registry
        .resume_with_pass(&s_alice.pass, "lumi-alice02")
        .unwrap();
    assert_eq!(resumed.uuid, s_alice.uuid);
    assert!(resumed.session_epoch > s_alice.session_epoch);
    assert!(s_alice.control_cancel.is_cancelled());
    assert!(!resumed.player_cancel.is_cancelled());
    // 旧控制连接随后退出不会把新连接标离线
    assert!(!registry.mark_offline(s_alice.uuid, s_alice.session_epoch));
    assert_eq!(verifier.call_count(), 2);

    // 踢掉 Bob：通行证立即作废，player_cancel 触发，同 UUID 禁止再进
    assert!(registry.kick_player(s_bob.uuid));
    assert!(s_bob.player_cancel.is_cancelled());
    assert!(registry.verify_pass_for_game(&s_bob.pass).is_none());
    assert_eq!(
        registry
            .resume_with_pass(&s_bob.pass, "lumi-bob02")
            .unwrap_err()
            .code,
        GateRejectCode::PassInvalid
    );
    let err_banned = registry
        .authenticate_guest(GuestAuthInput {
            claimed_name: "Bob",
            claimed_uuid: s_bob.uuid,
            host_nonce,
            guest_nonce,
            et_hostname: "lumi-bob02",
            cancel: &cancel,
        })
        .await
        .unwrap_err();
    assert_eq!(err_banned.code, GateRejectCode::Kicked);
    assert_eq!(verifier.call_count(), 2);

    // 空出名额后 Carol 可进入，主动 Leave 作废通行证但未封禁，再次加入需走认证
    let s_carol = registry
        .authenticate_guest(GuestAuthInput {
            claimed_name: "Carol",
            claimed_uuid: make_uuid("Carol"),
            host_nonce,
            guest_nonce,
            et_hostname: "lumi-carol01",
            cancel: &cancel,
        })
        .await
        .unwrap();
    assert!(registry.leave_player(s_carol.uuid, s_carol.session_epoch));
    assert!(s_carol.player_cancel.is_cancelled());
    assert!(registry.verify_pass_for_game(&s_carol.pass).is_none());
    let s_carol_rejoin = registry
        .authenticate_guest(GuestAuthInput {
            claimed_name: "Carol",
            claimed_uuid: make_uuid("Carol"),
            host_nonce,
            guest_nonce,
            et_hostname: "lumi-carol02",
            cancel: &cancel,
        })
        .await
        .unwrap();
    assert_eq!(s_carol_rejoin.uuid, s_carol.uuid);

    // 人数上限钳位至 16
    let clamped = GateConfig {
        max_players: 99,
        ..GateConfig::default()
    }
    .normalized();
    assert_eq!(clamped.max_players, 16);
}

#[tokio::test]
async fn enforces_has_joined_rate_limit_and_concurrency_caps() {
    let verifier = MockVerifier::ok();
    let cfg = GateConfig {
        max_players: 16,
        has_joined_rate_limit: 30,
        has_joined_rate_window: Duration::from_secs(60),
        max_concurrent_auths: 4,
        max_unauthenticated_conns: 8,
        ..GateConfig::default()
    };
    let registry = GateRegistry::new(
        sample_binding(),
        "HostSteve",
        sample_manifest(),
        Some(25565),
        cfg,
        verifier.clone(),
    );
    let cancel = CancellationToken::new();
    let base_time = Instant::now();
    let host_nonce = Nonce32::random().unwrap();
    let guest_nonce = Nonce32::random().unwrap();

    // 同一分钟窗口内前 30 次允许通过（使用相同名额内轮换不占满人数上限）
    for i in 0..30usize {
        let name = format!("P{}", i % 10);
        let uuid = make_uuid(&name);
        registry
            .authenticate_guest_at(
                GuestAuthInput {
                    claimed_name: &name,
                    claimed_uuid: uuid,
                    host_nonce,
                    guest_nonce,
                    et_hostname: "lumi-test",
                    cancel: &cancel,
                },
                base_time + Duration::from_secs(i as u64),
            )
            .await
            .unwrap();
    }
    assert_eq!(verifier.call_count(), 30);

    // 第 31 次被 30 次/分钟限流拦下且不打 Mojang
    let err = registry
        .authenticate_guest_at(
            GuestAuthInput {
                claimed_name: "P0",
                claimed_uuid: make_uuid("P0"),
                host_nonce,
                guest_nonce,
                et_hostname: "lumi-test",
                cancel: &cancel,
            },
            base_time + Duration::from_secs(35),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, GateRejectCode::GateRejected);
    assert_eq!(verifier.call_count(), 30);

    // 滑出 60 秒窗口后恢复放行
    registry
        .authenticate_guest_at(
            GuestAuthInput {
                claimed_name: "P0",
                claimed_uuid: make_uuid("P0"),
                host_nonce,
                guest_nonce,
                et_hostname: "lumi-test",
                cancel: &cancel,
            },
            base_time + Duration::from_secs(61),
        )
        .await
        .unwrap();
    assert_eq!(verifier.call_count(), 31);

    // 信号量上限核对：8 条未认证连接、4 个并发认证
    let mut unauth_permits = Vec::new();
    for _ in 0..8 {
        unauth_permits.push(registry.try_acquire_unauth().unwrap());
    }
    assert!(registry.try_acquire_unauth().is_none());
    drop(unauth_permits);
    assert!(registry.try_acquire_unauth().is_some());

    let mut auth_permits = Vec::new();
    for _ in 0..4 {
        auth_permits.push(registry.try_acquire_auth().unwrap());
    }
    assert!(registry.try_acquire_auth().is_none());
}

#[tokio::test]
async fn prunes_expired_offline_players_after_grace_and_frees_room_slots() {
    let verifier = MockVerifier::ok();
    let cfg = GateConfig {
        max_players: 2,
        offline_grace: Duration::from_secs(600),
        ..GateConfig::default()
    };
    let registry = GateRegistry::new(
        sample_binding(),
        "HostSteve",
        sample_manifest(),
        Some(25565),
        cfg,
        verifier,
    );
    let cancel = CancellationToken::new();
    let host_nonce = Nonce32::random().unwrap();
    let guest_nonce = Nonce32::random().unwrap();
    let base = Instant::now();

    let alice_uuid = make_uuid("Alice");
    let bob_uuid = make_uuid("Bob");
    let carol_uuid = make_uuid("Carol");

    let s_alice = registry
        .authenticate_guest_at(
            GuestAuthInput {
                claimed_name: "Alice",
                claimed_uuid: alice_uuid,
                host_nonce,
                guest_nonce,
                et_hostname: "lumi-alice",
                cancel: &cancel,
            },
            base,
        )
        .await
        .unwrap();
    let s_bob = registry
        .authenticate_guest_at(
            GuestAuthInput {
                claimed_name: "Bob",
                claimed_uuid: bob_uuid,
                host_nonce,
                guest_nonce,
                et_hostname: "lumi-bob",
                cancel: &cancel,
            },
            base,
        )
        .await
        .unwrap();

    // 1. Alice 掉线但未超 10 分钟（599 秒）：名额仍保留，Carol 进不来，Alice 可重连与进游戏
    assert!(registry.mark_offline_at(alice_uuid, s_alice.session_epoch, base));
    let before_grace = base + Duration::from_secs(599);
    assert!(registry.prune_expired_offline_at(before_grace).is_empty());
    assert!(
        registry
            .verify_pass_for_game_at(&s_alice.pass, before_grace)
            .is_some()
    );
    let carol_early = registry
        .authenticate_guest_at(
            GuestAuthInput {
                claimed_name: "Carol",
                claimed_uuid: carol_uuid,
                host_nonce,
                guest_nonce,
                et_hostname: "lumi-carol",
                cancel: &cancel,
            },
            before_grace,
        )
        .await
        .unwrap_err();
    assert_eq!(carol_early.code, GateRejectCode::RoomFull);

    // 宽限期内恢复后，重新离线再计满 600 秒
    let resumed_alice = registry
        .resume_with_pass_at(&s_alice.pass, "lumi-alice2", before_grace)
        .unwrap();
    assert!(registry.mark_offline_at(alice_uuid, resumed_alice.session_epoch, before_grace));

    // 2. 离线满 600 秒：自动移出房间、作废通行证并取消控制与游戏令牌，Carol 顺利空位入房
    let expired_at = before_grace + Duration::from_secs(600);
    let pruned = registry.prune_expired_offline_at(expired_at);
    assert_eq!(pruned, vec![alice_uuid]);
    assert!(resumed_alice.player_cancel.is_cancelled());
    assert!(
        registry
            .verify_pass_for_game_at(&s_alice.pass, expired_at)
            .is_none()
    );
    assert_eq!(
        registry
            .resume_with_pass_at(&s_alice.pass, "lumi-alice3", expired_at)
            .unwrap_err()
            .code,
        GateRejectCode::PassInvalid
    );

    registry
        .authenticate_guest_at(
            GuestAuthInput {
                claimed_name: "Carol",
                claimed_uuid: carol_uuid,
                host_nonce,
                guest_nonce,
                et_hostname: "lumi-carol",
                cancel: &cancel,
            },
            expired_at,
        )
        .await
        .unwrap();

    // 3. Bob 离线超期后即使没主动调 prune，authenticate_guest_at / verify_pass_for_game_at 也会自动清出并允许 Alice 重新认证
    assert!(registry.mark_offline_at(bob_uuid, s_bob.session_epoch, expired_at));
    let later = expired_at + Duration::from_secs(600);
    let alice_rejoin = registry
        .authenticate_guest_at(
            GuestAuthInput {
                claimed_name: "Alice",
                claimed_uuid: alice_uuid,
                host_nonce,
                guest_nonce,
                et_hostname: "lumi-alice4",
                cancel: &cancel,
            },
            later,
        )
        .await
        .unwrap();
    assert_eq!(alice_rejoin.uuid, alice_uuid);
    assert!(
        registry
            .verify_pass_for_game_at(&s_bob.pass, later)
            .is_none()
    );
    assert_eq!(
        registry
            .resume_with_pass_at(&s_bob.pass, "lumi-bob2", later)
            .unwrap_err()
            .code,
        GateRejectCode::PassInvalid
    );
}
