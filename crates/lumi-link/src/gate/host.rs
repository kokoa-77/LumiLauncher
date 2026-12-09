//! 房主正版门禁 TCP 服务端：强制仅监听 `127.0.0.1`，放行控制连接心跳并代理合法游戏流。

use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, OwnedSemaphorePermit, mpsc, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::mc::disconnect::encode_login_disconnect;
use crate::mc::handshake::{
    ClientIntro, LEGACY_PING_MAGIC, MAX_INTRO_BYTES, NextState, parse_handshake, parse_login_start,
};
use crate::mc::varint::{PacketError, read_frame as read_mc_frame};

use super::auth::{
    AuthenticatedControlSession, AuthorizedGameHandle, GateRegistry, GuestAuthInput,
};
use super::frame::{
    ClientFrame, GATE_PROTO_VERSION, GatePass, GateRejectCode, MAX_CONTROL_FRAME_BYTES,
    MAX_MANIFEST_FRAME_BYTES, Nonce32, ServerFrame, read_frame, read_magic, write_frame,
};

const CONTROL_NOTIFY_WRITE_TIMEOUT: Duration = Duration::from_millis(300);
const DISCONNECT_WRITE_TIMEOUT: Duration = Duration::from_secs(2);

/// 房主门禁绑定或运行错误。
#[derive(Debug, thiserror::Error)]
pub enum HostGateError {
    #[error("绑定本机门禁端口 {port} 失败：{source}")]
    Bind {
        port: u16,
        #[source]
        source: std::io::Error,
    },
}

/// 房主门禁 TCP 服务端句柄。
pub struct HostGateServer {
    local_port: u16,
    registry: Arc<GateRegistry>,
    accept_task: Option<JoinHandle<()>>,
}

impl HostGateServer {
    /// 严格只在 `127.0.0.1:<port>` 监听并启动门禁受理循环。
    pub async fn bind(port: u16, registry: Arc<GateRegistry>) -> Result<Self, HostGateError> {
        let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|source| HostGateError::Bind { port, source })?;
        let local_port = listener
            .local_addr()
            .map_err(|source| HostGateError::Bind { port, source })?
            .port();

        let accept_registry = Arc::clone(&registry);
        let accept_task = tokio::spawn(async move {
            run_accept_loop(listener, accept_registry).await;
        });

        Ok(Self {
            local_port,
            registry,
            accept_task: Some(accept_task),
        })
    }

    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    pub fn registry(&self) -> &Arc<GateRegistry> {
        &self.registry
    }

    /// 关闭门禁房间、中止所有连接并等待受理任务退出。
    pub async fn shutdown(mut self) {
        self.registry.close();
        if let Some(task) = self.accept_task.take()
            && let Err(err) = task.await
        {
            tracing::debug!(%err, "等待房主门禁受理任务结束时异常");
        }
    }
}

impl Drop for HostGateServer {
    fn drop(&mut self) {
        self.registry.close();
        if let Some(task) = self.accept_task.take() {
            task.abort();
        }
    }
}

async fn run_accept_loop(listener: TcpListener, registry: Arc<GateRegistry>) {
    let cancel = registry.room_cancel().clone();
    let prune_interval = (registry.config().offline_grace / 2)
        .clamp(Duration::from_millis(50), Duration::from_secs(10));
    let mut prune_ticker = tokio::time::interval(prune_interval);
    prune_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    prune_ticker.tick().await;

    loop {
        let accepted = tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            _ = prune_ticker.tick() => {
                let pruned = registry.prune_expired_offline();
                if !pruned.is_empty() {
                    tracing::debug!(count = pruned.len(), "定期清理离线超时玩家并释放名额");
                }
                continue;
            }
            res = listener.accept() => res,
        };
        let Ok((stream, _)) = accepted else {
            break;
        };
        if let Err(err) = stream.set_nodelay(true) {
            tracing::debug!(%err, "设置门禁 TCP nodelay 失败");
        }
        let Some(unauth_permit) = registry.try_acquire_unauth() else {
            tracing::debug!("未认证门禁连接数已达上限，拒绝新连接");
            drop(stream);
            continue;
        };
        let conn_registry = Arc::clone(&registry);
        tokio::spawn(async move {
            handle_connection(stream, conn_registry, unauth_permit).await;
        });
    }
}

async fn handle_connection(
    mut stream: TcpStream,
    registry: Arc<GateRegistry>,
    unauth_permit: OwnedSemaphorePermit,
) {
    let magic_timeout = registry.config().magic_timeout;
    let first_frame = match tokio::time::timeout(magic_timeout, async {
        read_magic(&mut stream, magic_timeout).await?;
        read_frame::<_, ClientFrame>(&mut stream, MAX_CONTROL_FRAME_BYTES, magic_timeout).await
    })
    .await
    {
        Ok(Ok(frame)) => frame,
        Ok(Err(err)) => {
            tracing::debug!(%err, "读取门禁魔数或首帧失败，断开连接");
            return;
        }
        Err(_) => {
            tracing::debug!("未认证门禁连接等待魔数和首帧超时，断开连接");
            return;
        }
    };

    match first_frame {
        ClientFrame::Hello { proto, lumi } => {
            handle_hello_control(stream, registry, unauth_permit, proto, lumi).await;
        }
        ClientFrame::Resume {
            proto,
            lumi,
            pass,
            et_hostname,
        } => {
            handle_resume_control(
                stream,
                registry,
                unauth_permit,
                proto,
                &lumi,
                &pass,
                &et_hostname,
            )
            .await;
        }
        ClientFrame::Game { pass } => {
            handle_game_connection(stream, registry, unauth_permit, &pass).await;
        }
        _ => {
            send_reject(
                &mut stream,
                GateRejectCode::GateRejected,
                "门禁请求顺序无效".to_owned(),
                Some(GATE_PROTO_VERSION),
            )
            .await;
        }
    }
}

async fn handle_hello_control(
    mut stream: TcpStream,
    registry: Arc<GateRegistry>,
    unauth_permit: OwnedSemaphorePermit,
    proto: u32,
    lumi: String,
) {
    if let Err(rej) = GateRegistry::check_hello_protocol(proto, &lumi) {
        send_reject(&mut stream, rej.code, rej.message, Some(GATE_PROTO_VERSION)).await;
        return;
    }

    let Some(auth_permit) = registry.try_acquire_auth() else {
        send_reject(
            &mut stream,
            GateRejectCode::GateRejected,
            "当前同时加入的玩家过多，请稍后再试".to_owned(),
            None,
        )
        .await;
        return;
    };

    let Ok(host_nonce) = Nonce32::random() else {
        send_reject(
            &mut stream,
            GateRejectCode::GateRejected,
            "生成验证随机数失败，请重试".to_owned(),
            None,
        )
        .await;
        return;
    };

    if let Err(err) = write_frame(
        &mut stream,
        &ServerFrame::Challenge { host_nonce },
        MAX_CONTROL_FRAME_BYTES,
    )
    .await
    {
        tracing::debug!(%err, "发送门禁 Challenge 帧失败");
        return;
    }

    let auth_timeout = registry.config().auth_timeout;
    let room_cancel = registry.room_cancel().clone();
    let joined_frame = tokio::select! {
        biased;
        () = room_cancel.cancelled() => {
            send_reject(
                &mut stream,
                GateRejectCode::GateRejected,
                "房间已关闭".to_owned(),
                None,
            ).await;
            return;
        }
        res = read_frame::<_, ClientFrame>(&mut stream, MAX_CONTROL_FRAME_BYTES, auth_timeout) => res,
    };

    let ClientFrame::Joined {
        name,
        uuid,
        guest_nonce,
        et_hostname,
    } = (match joined_frame {
        Ok(frame) => frame,
        Err(err) => {
            tracing::debug!(%err, "等待门禁 Joined 帧失败");
            return;
        }
    })
    else {
        send_reject(
            &mut stream,
            GateRejectCode::GateRejected,
            "未收到有效的 Joined 验证帧".to_owned(),
            None,
        )
        .await;
        return;
    };

    let auth_res = registry
        .authenticate_guest(GuestAuthInput {
            claimed_name: &name,
            claimed_uuid: uuid,
            host_nonce,
            guest_nonce,
            et_hostname: &et_hostname,
            cancel: &room_cancel,
        })
        .await;
    drop(auth_permit);
    drop(unauth_permit);

    match auth_res {
        Ok(session) => send_welcome_and_loop(stream, registry, session).await,
        Err(rej) => send_reject(&mut stream, rej.code, rej.message, None).await,
    }
}

async fn handle_resume_control(
    mut stream: TcpStream,
    registry: Arc<GateRegistry>,
    unauth_permit: OwnedSemaphorePermit,
    proto: u32,
    lumi: &str,
    pass: &GatePass,
    et_hostname: &str,
) {
    if let Err(rej) = GateRegistry::check_hello_protocol(proto, lumi) {
        send_reject(&mut stream, rej.code, rej.message, Some(GATE_PROTO_VERSION)).await;
        return;
    }

    let resumed = registry.resume_with_pass(pass, et_hostname);
    drop(unauth_permit);

    match resumed {
        Ok(session) => send_welcome_and_loop(stream, registry, session).await,
        Err(rej) => send_reject(&mut stream, rej.code, rej.message, None).await,
    }
}

async fn send_welcome_and_loop(
    mut stream: TcpStream,
    registry: Arc<GateRegistry>,
    session: AuthenticatedControlSession,
) {
    let mut state_rx = registry.subscribe_state();
    let welcome = ServerFrame::Welcome {
        pass: session.pass.clone(),
        host_name: session.host_name.clone(),
        manifest: session.manifest.clone(),
        players: session.players.clone(),
    };
    if let Err(err) = write_frame(&mut stream, &welcome, MAX_MANIFEST_FRAME_BYTES).await {
        tracing::debug!(%err, "发送门禁 Welcome 帧失败");
        registry.mark_offline(session.uuid, session.session_epoch);
        return;
    }
    state_rx.borrow_and_update();
    if registry.lan_port().is_none() {
        let initial_away = ServerFrame::PlayersUpdate {
            players: registry.players_snapshot(),
            host_away: true,
        };
        if let Err(err) = write_frame(&mut stream, &initial_away, MAX_CONTROL_FRAME_BYTES).await {
            tracing::debug!(%err, "发送门禁初始 host_away 状态失败");
            registry.mark_offline(session.uuid, session.session_epoch);
            return;
        }
    }
    run_control_loop(stream, registry, session, state_rx).await;
}

async fn run_control_loop(
    stream: TcpStream,
    registry: Arc<GateRegistry>,
    session: AuthenticatedControlSession,
    mut state_rx: watch::Receiver<u64>,
) {
    let hb_timeout = registry.config().heartbeat_timeout;
    let (mut reader, mut writer) = stream.into_split();
    let (pong_tx, mut pong_rx) = mpsc::channel::<u32>(16);
    let loop_stop = CancellationToken::new();
    let left_voluntarily = AtomicBool::new(false);
    let shutdown_done = Notify::new();

    tokio::join!(
        run_host_control_reader(
            &mut reader,
            hb_timeout,
            &registry,
            &session,
            &pong_tx,
            &loop_stop,
            &left_voluntarily,
            &shutdown_done,
        ),
        run_host_control_writer(
            &mut writer,
            &registry,
            &session,
            &mut pong_rx,
            &mut state_rx,
            &loop_stop,
            &left_voluntarily,
            &shutdown_done,
        ),
    );
}

#[expect(
    clippy::too_many_arguments,
    reason = "控制读协程需要共享会话、心跳通道与优雅排空同步信号"
)]
async fn run_host_control_reader(
    reader: &mut OwnedReadHalf,
    hb_timeout: Duration,
    registry: &GateRegistry,
    session: &AuthenticatedControlSession,
    pong_tx: &mpsc::Sender<u32>,
    loop_stop: &CancellationToken,
    left_voluntarily: &AtomicBool,
    shutdown_done: &Notify,
) {
    loop {
        tokio::select! {
            biased;
            () = session.control_cancel.cancelled() => {
                if !left_voluntarily.load(Ordering::SeqCst) {
                    if tokio::time::timeout(
                        CONTROL_NOTIFY_WRITE_TIMEOUT + Duration::from_millis(100),
                        shutdown_done.notified(),
                    )
                    .await
                    .is_err()
                    {
                        tracing::debug!("等待房主控制写端发送关闭通知超时");
                    }
                    drain_control_read(reader).await;
                }
                break;
            }
            () = loop_stop.cancelled() => break,
            frame_res = read_frame::<_, ClientFrame>(reader, MAX_CONTROL_FRAME_BYTES, hb_timeout) => {
                match frame_res {
                    Ok(ClientFrame::Ping { seq }) => {
                        if pong_tx.send(seq).await.is_err() {
                            registry.mark_offline(session.uuid, session.session_epoch);
                            loop_stop.cancel();
                            break;
                        }
                    }
                    Ok(ClientFrame::Leave) => {
                        left_voluntarily.store(true, Ordering::SeqCst);
                        registry.leave_player(session.uuid, session.session_epoch);
                        loop_stop.cancel();
                        break;
                    }
                    Ok(_) | Err(_) => {
                        registry.mark_offline(session.uuid, session.session_epoch);
                        loop_stop.cancel();
                        break;
                    }
                }
            }
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "控制写协程需要同步写帧、状态订阅推送与退出半关闭信号"
)]
async fn run_host_control_writer(
    writer: &mut OwnedWriteHalf,
    registry: &GateRegistry,
    session: &AuthenticatedControlSession,
    pong_rx: &mut mpsc::Receiver<u32>,
    state_rx: &mut watch::Receiver<u64>,
    loop_stop: &CancellationToken,
    left_voluntarily: &AtomicBool,
    shutdown_done: &Notify,
) {
    loop {
        tokio::select! {
            biased;
            () = session.control_cancel.cancelled() => {
                if !left_voluntarily.load(Ordering::SeqCst) {
                    let notice = if registry.room_cancel().is_cancelled() {
                        Some(ServerFrame::RoomClosed)
                    } else if session.player_cancel.is_cancelled() {
                        Some(ServerFrame::Kicked {
                            reason: GateRejectCode::Kicked.default_message().to_owned(),
                        })
                    } else {
                        None
                    };
                    if let Some(frame) = notice {
                        match tokio::time::timeout(
                            CONTROL_NOTIFY_WRITE_TIMEOUT,
                            write_frame(writer, &frame, MAX_CONTROL_FRAME_BYTES),
                        )
                        .await
                        {
                            Ok(Ok(())) => {
                                if let Err(err) = writer.shutdown().await {
                                    tracing::debug!(%err, "控制写端发送半关闭 FIN 失败");
                                }
                            }
                            Ok(Err(err)) => tracing::debug!(%err, "发送控制关闭/踢出通知失败"),
                            Err(err) => tracing::debug!(%err, "发送控制关闭/踢出通知超时"),
                        }
                    }
                    shutdown_done.notify_one();
                }
                break;
            }
            () = loop_stop.cancelled() => break,
            maybe_seq = pong_rx.recv() => {
                let Some(seq) = maybe_seq else { break };
                if let Err(err) = write_frame(writer, &ServerFrame::Pong { seq }, MAX_CONTROL_FRAME_BYTES).await {
                    tracing::debug!(%err, "回复心跳 Pong 失败");
                    registry.mark_offline(session.uuid, session.session_epoch);
                    loop_stop.cancel();
                    break;
                }
            }
            changed = state_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let update = ServerFrame::PlayersUpdate {
                    players: registry.players_snapshot(),
                    host_away: registry.lan_port().is_none(),
                };
                if let Err(err) = write_frame(writer, &update, MAX_CONTROL_FRAME_BYTES).await {
                    tracing::debug!(%err, "推送门禁 PlayersUpdate 帧失败");
                    registry.mark_offline(session.uuid, session.session_epoch);
                    loop_stop.cancel();
                    break;
                }
            }
        }
    }
}

/// 发出 `Kicked` / `RoomClosed` 通知后短暂排空在途心跳字节，防止 Windows 下直接 close 发出 TCP RST 冲毁客户端未读通知。
async fn drain_control_read(reader: &mut OwnedReadHalf) {
    let drain_res = tokio::time::timeout(Duration::from_millis(100), async {
        let mut buf = [0u8; 256];
        loop {
            match reader.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    })
    .await;
    if drain_res.is_err() {
        tracing::debug!("控制连接排空对端读缓冲达到短超时");
    }
}

async fn handle_game_connection(
    mut stream: TcpStream,
    registry: Arc<GateRegistry>,
    unauth_permit: OwnedSemaphorePermit,
    pass: &GatePass,
) {
    let Some(handle) = registry.verify_pass_for_game(pass) else {
        send_login_disconnect_and_close(&mut stream, "这个房间只允许正版账号进入").await;
        return;
    };
    drop(unauth_permit);

    let intro_timeout = registry.config().intro_read_timeout;
    let (intro, raw_bytes) =
        match read_client_intro(&mut stream, intro_timeout, &handle.player_cancel).await {
            Ok(parsed) => parsed,
            Err(IntroReadError::Cancelled | IntroReadError::Io) => return,
            Err(IntroReadError::Timeout) => {
                send_login_disconnect_and_close(&mut stream, "连接游戏门禁超时，请重试").await;
                return;
            }
            Err(IntroReadError::Packet(pkt_err)) => {
                if pkt_err == PacketError::LegacyPing {
                    return;
                }
                let reason = map_intro_packet_error(&pkt_err);
                send_login_disconnect_and_close(&mut stream, reason).await;
                return;
            }
        };

    match intro {
        ClientIntro::Status { .. } => {
            forward_status_stream(stream, &registry, &handle, &raw_bytes).await;
        }
        ClientIntro::Login { login, .. } => {
            forward_login_stream(
                stream,
                &registry,
                &handle,
                &login.name,
                login.uuid,
                &raw_bytes,
            )
            .await;
        }
    }
}

async fn forward_status_stream(
    mut client_stream: TcpStream,
    registry: &GateRegistry,
    handle: &AuthorizedGameHandle,
    raw_bytes: &[u8],
) {
    let Ok(_status_permit) = Arc::clone(&handle.status_sem).try_acquire_owned() else {
        return;
    };
    let Some(lan_port) = registry.lan_port() else {
        return;
    };
    let timeout = registry.config().status_conn_timeout;
    let Ok(Ok(mut lan_stream)) =
        tokio::time::timeout(timeout, TcpStream::connect((Ipv4Addr::LOCALHOST, lan_port))).await
    else {
        return;
    };
    if let Err(err) = lan_stream.set_nodelay(true) {
        tracing::debug!(%err, "设置 Status 转发局域网连接 nodelay 失败");
    }
    if lan_stream.write_all(raw_bytes).await.is_err() || lan_stream.flush().await.is_err() {
        return;
    }

    tokio::select! {
        biased;
        () = handle.player_cancel.cancelled() => {}
        res = tokio::time::timeout(timeout, tokio::io::copy_bidirectional(&mut client_stream, &mut lan_stream)) => {
            if let Ok(Err(err)) = res {
                tracing::debug!(%err, "转发 Status 刷新连接结束");
            }
        }
    }
}

async fn forward_login_stream(
    mut client_stream: TcpStream,
    registry: &GateRegistry,
    handle: &AuthorizedGameHandle,
    login_name: &str,
    login_uuid: Option<uuid::Uuid>,
    raw_bytes: &[u8],
) {
    let Some(lan_port) = registry.lan_port() else {
        send_login_disconnect_and_close(&mut client_stream, "房主暂时离开了世界，请稍后再试").await;
        return;
    };
    if login_name != handle.name {
        send_login_disconnect_and_close(
            &mut client_stream,
            "登录用的账号和加入房间时的不一样，请使用同一正版账号",
        )
        .await;
        return;
    }
    if let Some(pkt_uuid) = login_uuid
        && pkt_uuid != handle.uuid
    {
        send_login_disconnect_and_close(
            &mut client_stream,
            "登录用的账号标识与当前正版通行证不匹配",
        )
        .await;
        return;
    }

    let Ok(_game_permit) = Arc::clone(&handle.game_sem).try_acquire_owned() else {
        send_login_disconnect_and_close(
            &mut client_stream,
            "当前账号已有过多游戏连接，请关闭多余客户端后再试",
        )
        .await;
        return;
    };

    let connect_timeout = registry.config().intro_read_timeout;
    let Ok(Ok(mut lan_stream)) = tokio::time::timeout(
        connect_timeout,
        TcpStream::connect((Ipv4Addr::LOCALHOST, lan_port)),
    )
    .await
    else {
        send_login_disconnect_and_close(
            &mut client_stream,
            "暂时连不上房主的局域网世界，请确认房主已对局域网开放",
        )
        .await;
        return;
    };
    if let Err(err) = lan_stream.set_nodelay(true) {
        tracing::debug!(%err, "设置游戏转发局域网连接 nodelay 失败");
    }
    if let Err(err) = lan_stream.write_all(raw_bytes).await {
        tracing::debug!(%err, "向房主局域网服务器转发握手字节失败");
        send_login_disconnect_and_close(
            &mut client_stream,
            "暂时连不上房主的局域网世界，请确认房主已对局域网开放",
        )
        .await;
        return;
    }
    if let Err(err) = lan_stream.flush().await {
        tracing::debug!(%err, "刷新房主局域网连接缓冲失败");
        return;
    }

    tokio::select! {
        biased;
        () = handle.player_cancel.cancelled() => {}
        res = tokio::io::copy_bidirectional(&mut client_stream, &mut lan_stream) => {
            if let Err(err) = res {
                tracing::debug!(%err, "游戏连接双向原样转发结束");
            }
        }
    }
}

enum IntroReadError {
    Cancelled,
    Timeout,
    Io,
    Packet(PacketError),
}

async fn read_client_intro(
    stream: &mut TcpStream,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<(ClientIntro, Vec<u8>), IntroReadError> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(IntroReadError::Cancelled),
        res = tokio::time::timeout(timeout, read_client_intro_inner(stream)) => match res {
            Ok(inner) => inner,
            Err(_) => Err(IntroReadError::Timeout),
        },
    }
}

async fn read_client_intro_inner(
    stream: &mut TcpStream,
) -> Result<(ClientIntro, Vec<u8>), IntroReadError> {
    let mut buf = Vec::with_capacity(512);
    let mut chunk = [0u8; 1024];

    loop {
        if let Some(parsed) = try_parse_intro_incremental(&buf).map_err(IntroReadError::Packet)? {
            return Ok((parsed, buf));
        }
        if buf.len() >= MAX_INTRO_BYTES {
            return Err(IntroReadError::Packet(PacketError::LengthExceeded));
        }

        let remain = MAX_INTRO_BYTES - buf.len();
        let to_read = remain.min(chunk.len());
        let n = stream
            .read(&mut chunk[..to_read])
            .await
            .map_err(|_| IntroReadError::Io)?;
        if n == 0 {
            return Err(IntroReadError::Io);
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn try_parse_intro_incremental(buf: &[u8]) -> Result<Option<ClientIntro>, PacketError> {
    let Some(&first) = buf.first() else {
        return Ok(None);
    };
    if first == LEGACY_PING_MAGIC {
        return Err(PacketError::LegacyPing);
    }

    let hs_len = match read_mc_frame(buf, MAX_INTRO_BYTES) {
        Ok((_, consumed)) => consumed,
        Err(PacketError::Incomplete) => return Ok(None),
        Err(err) => return Err(err),
    };

    let (handshake, _) = parse_handshake(&buf[..hs_len])?;
    match handshake.next_state {
        NextState::Status => Ok(Some(ClientIntro::Status {
            handshake,
            consumed: hs_len,
        })),
        NextState::Transfer => Err(PacketError::TransferRejected),
        NextState::Login => {
            let login_slice = &buf[hs_len..];
            let login_len = match read_mc_frame(login_slice, MAX_INTRO_BYTES - hs_len) {
                Ok((_, consumed)) => consumed,
                Err(PacketError::Incomplete) => return Ok(None),
                Err(err) => return Err(err),
            };
            let (login, _) =
                parse_login_start(handshake.protocol_version, &login_slice[..login_len])?;
            let consumed = hs_len + login_len;
            if consumed > MAX_INTRO_BYTES {
                return Err(PacketError::LengthExceeded);
            }
            Ok(Some(ClientIntro::Login {
                handshake,
                login,
                consumed,
            }))
        }
    }
}

fn map_intro_packet_error(err: &PacketError) -> &'static str {
    match err {
        PacketError::TransferRejected => "门禁不支持跨服 Transfer 跳转连接此房间",
        PacketError::UnsupportedProtocol(_) => "当前游戏版本过旧，Lumi 联机支持 1.7.2 及以上版本",
        _ => "游戏握手数据包无效，无法进入房间",
    }
}

async fn send_reject(
    stream: &mut TcpStream,
    code: GateRejectCode,
    message: String,
    host_proto: Option<u32>,
) {
    let frame = ServerFrame::Reject {
        code,
        message,
        host_proto,
    };
    if let Err(err) = tokio::time::timeout(
        CONTROL_NOTIFY_WRITE_TIMEOUT,
        write_frame(stream, &frame, MAX_CONTROL_FRAME_BYTES),
    )
    .await
    {
        tracing::debug!(%err, "发送门禁 Reject 帧超时或失败");
    }
    if let Err(err) = stream.shutdown().await {
        tracing::debug!(%err, "关闭被拒绝的门禁连接失败");
    }
}

async fn send_login_disconnect_and_close(stream: &mut TcpStream, reason: &str) {
    let packet = encode_login_disconnect(reason);
    if let Err(err) = tokio::time::timeout(DISCONNECT_WRITE_TIMEOUT, async {
        stream.write_all(&packet).await?;
        stream.flush().await
    })
    .await
    {
        tracing::debug!(%err, "写回 Minecraft 断开包失败或超时");
    }
    if let Err(err) = stream.shutdown().await {
        tracing::debug!(%err, "关闭断开后的游戏连接失败");
    }
}

#[cfg(test)]
#[path = "host_tests.rs"]
mod tests;
