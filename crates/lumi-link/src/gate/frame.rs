//! 门禁传输帧编解码：8 字节魔数 `LUMILNK1` + `[4 字节大端长度][JSON]`。
//!
//! 安全边界：
//! - 先校验长度上限再分配缓冲区，防恶意超大长度头 OOM；
//! - 魔数与控制帧均带显式总超时，防慢速发包（Slowloris）耗尽连接槽位；
//! - `GatePass` 与 `Nonce32` 手写脱敏 `Debug`，防止通行证与随机数进入日志。

use std::collections::HashSet;
use std::fmt;
use std::io::ErrorKind;
use std::time::Duration;

use lumi_foundation::hex::to_hex;
use lumi_foundation::redact::{Secret, constant_time_eq};
use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use uuid::Uuid;

use crate::manifest::PackManifest;

/// 每条门禁连接起始必须携带的 8 字节协议魔数。
pub const GATE_MAGIC: &[u8; 8] = b"LUMILNK1";
/// 当前门禁协议版本号。
pub const GATE_PROTO_VERSION: u32 = 1;
/// 普通控制帧与游戏头帧的最大字节上限（64 KiB）。
pub const MAX_CONTROL_FRAME_BYTES: usize = 64 * 1024;
/// 携带模组清单的 `Welcome` 帧最大字节上限（2 MiB）。
pub const MAX_MANIFEST_FRAME_BYTES: usize = 2 * 1024 * 1024;
/// 连接建立后等待魔数的最长时间（3 秒）。
pub const MAGIC_READ_TIMEOUT: Duration = Duration::from_secs(3);
/// `lumi` 客户端版本号字符串上限。
pub const MAX_LUMI_VERSION_BYTES: usize = 64;
/// EasyTier 节点主机名长度上限。
pub const MAX_ET_HOSTNAME_BYTES: usize = 64;
/// 单房间允许同步的玩家信息条数上限。
pub const MAX_GATE_PLAYERS: usize = 16;

/// 门禁帧读写错误。
#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("传输读写失败：{0}")]
    Io(#[from] std::io::Error),
    #[error("等待门禁帧超时")]
    Timeout,
    #[error("门禁协议魔数无效")]
    InvalidMagic,
    #[error("对端提前关闭了门禁连接")]
    UnexpectedEof,
    #[error("门禁帧长度不能为 0")]
    EmptyFrame,
    #[error("门禁帧长度（{len} 字节）超出上限（{max} 字节）")]
    FrameTooLarge { len: usize, max: usize },
    #[error("门禁帧 JSON 解析失败：{0}")]
    Json(#[from] serde_json::Error),
    #[error("生成门禁随机凭据失败：{0}")]
    RandomSource(String),
}

/// 32 字节随机门禁通行证（仅存内存，打印与日志均显示 `<redacted>`，比对采用常量时间）。
#[derive(Clone)]
pub struct GatePass(Secret<[u8; 32]>);

impl GatePass {
    /// 使用系统安全随机源生成 32 字节通行证。
    pub fn random() -> Result<Self, FrameError> {
        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw).map_err(|err| FrameError::RandomSource(err.to_string()))?;
        Ok(Self(Secret::new(raw)))
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(Secret::new(bytes))
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        self.0.expose()
    }

    /// 常量时间比对通行证内容。
    pub fn constant_time_eq(&self, other: &Self) -> bool {
        constant_time_eq(self.0.expose(), other.0.expose())
    }
}

impl PartialEq for GatePass {
    fn eq(&self, other: &Self) -> bool {
        self.constant_time_eq(other)
    }
}

impl Eq for GatePass {}

impl fmt::Debug for GatePass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GatePass(<redacted>)")
    }
}

impl Serialize for GatePass {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&to_hex(self.0.expose()))
    }
}

impl<'de> Deserialize<'de> for GatePass {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let bytes = deserializer.deserialize_str(Hex32Visitor)?;
        Ok(Self::from_bytes(bytes))
    }
}

/// 32 字节一次性挑战随机数（打印与日志均显示 `<redacted>`）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Nonce32([u8; 32]);

impl Nonce32 {
    /// 生成新的 32 字节加密随机数。
    pub fn random() -> Result<Self, FrameError> {
        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw).map_err(|err| FrameError::RandomSource(err.to_string()))?;
        Ok(Self(raw))
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for Nonce32 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Nonce32(<redacted>)")
    }
}

impl Serialize for Nonce32 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&to_hex(&self.0))
    }
}

impl<'de> Deserialize<'de> for Nonce32 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let bytes = deserializer.deserialize_str(Hex32Visitor)?;
        Ok(Self::from_bytes(bytes))
    }
}

struct Hex32Visitor;

impl Visitor<'_> for Hex32Visitor {
    type Value = [u8; 32];

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("64 个十六进制字符表示的 32 字节凭据")
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        decode_hex_32(value).ok_or_else(|| E::custom("必须是恰好 64 位有效十六进制字符"))
    }
}

fn decode_hex_32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.is_ascii() {
        return None;
    }
    let mut out = [0u8; 32];
    let bytes = text.as_bytes();
    let (pairs, _) = bytes.as_chunks::<2>();
    for (idx, chunk) in pairs.iter().enumerate() {
        let hi = hex_nibble(chunk[0])?;
        let lo = hex_nibble(chunk[1])?;
        out[idx] = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// 门禁控制连接拒绝原因码。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateRejectCode {
    ProtocolMismatch,
    NotGenuine,
    MojangUnavailable,
    GateRejected,
    RoomFull,
    Kicked,
    HostAway,
    PassInvalid,
}

impl GateRejectCode {
    /// 映射为 Lumi 联机统一错误码。
    pub const fn as_link_error_code(self) -> &'static str {
        match self {
            Self::ProtocolMismatch => "link.protocolMismatch",
            Self::NotGenuine => "link.notGenuine",
            Self::MojangUnavailable => "link.mojangUnavailable",
            Self::GateRejected | Self::PassInvalid => "link.gateRejected",
            Self::RoomFull => "link.roomFull",
            Self::Kicked => "link.kicked",
            Self::HostAway => "link.hostAway",
        }
    }

    /// 对应默认中文提示文案。
    pub const fn default_message(self) -> &'static str {
        match self {
            Self::ProtocolMismatch => "房主与访客的 Lumi 联机协议版本不一致，请更新启动器",
            Self::NotGenuine => "这个房间只允许正版账号进入",
            Self::MojangUnavailable => "暂时无法向 Mojang 核验正版会话，请稍后重试",
            Self::GateRejected => "门禁验证未通过，请稍后再试",
            Self::RoomFull => "房间人数已满",
            Self::Kicked => "你已被房主请出该房间",
            Self::HostAway => "房主暂时离开了世界，请稍后再试",
            Self::PassInvalid => "原通行证已失效，需要重新进行正版验证",
        }
    }
}

/// 房主发给访客的房间在线成员摘要（用于对应节点延迟与展示成员）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GatePlayerInfo {
    #[serde(with = "serde_uuid")]
    pub uuid: Uuid,
    pub name: String,
    pub et_hostname: String,
    pub online: bool,
}

/// 访客向房主发送的控制/游戏帧。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientFrame {
    Hello {
        proto: u32,
        lumi: String,
    },
    Resume {
        proto: u32,
        lumi: String,
        pass: GatePass,
        et_hostname: String,
    },
    Game {
        pass: GatePass,
    },
    Joined {
        name: String,
        #[serde(with = "serde_uuid")]
        uuid: Uuid,
        guest_nonce: Nonce32,
        et_hostname: String,
    },
    Ping {
        seq: u32,
    },
    Leave,
}

mod serde_uuid {
    use serde::{Deserialize, Deserializer, Serializer, de};
    use uuid::Uuid;

    pub fn serialize<S: Serializer>(uuid: &Uuid, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&uuid.simple().to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Uuid, D::Error> {
        let s = String::deserialize(deserializer)?;
        Uuid::parse_str(&s).map_err(|_| de::Error::custom("UUID 格式无效"))
    }
}

/// 房主向访客发送的控制响应帧。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerFrame {
    Challenge {
        host_nonce: Nonce32,
    },
    Welcome {
        pass: GatePass,
        host_name: String,
        manifest: PackManifest,
        players: Vec<GatePlayerInfo>,
    },
    Reject {
        code: GateRejectCode,
        message: String,
        host_proto: Option<u32>,
    },
    Pong {
        seq: u32,
    },
    PlayersUpdate {
        players: Vec<GatePlayerInfo>,
        host_away: bool,
    },
    Kicked {
        reason: String,
    },
    RoomClosed,
}

/// 校验玩家名是否符合 Minecraft Java 版用户名格式。
pub fn is_valid_mc_name(name: &str) -> bool {
    (1..=16).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// 校验 EasyTier 随机节点名（必须 `lumi-` 开头且无空白与控制字符）。
pub fn is_valid_et_hostname(hostname: &str) -> bool {
    hostname.starts_with("lumi-")
        && hostname.len() > "lumi-".len()
        && hostname.len() <= MAX_ET_HOSTNAME_BYTES
        && !hostname
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
}

/// 校验客户端版本字符串。
pub fn is_valid_lumi_version(ver: &str) -> bool {
    !ver.is_empty() && ver.len() <= MAX_LUMI_VERSION_BYTES && !ver.chars().any(char::is_control)
}

/// 校验房主发来的玩家列表（条数不超过 16、字段合法且无重复 UUID）。
pub fn validate_gate_players(players: &[GatePlayerInfo]) -> bool {
    if players.len() > MAX_GATE_PLAYERS {
        return false;
    }
    let mut seen = HashSet::with_capacity(players.len());
    players.iter().all(|player| {
        !player.uuid.is_nil()
            && is_valid_mc_name(&player.name)
            && is_valid_et_hostname(&player.et_hostname)
            && seen.insert(player.uuid)
    })
}

/// 写入 8 字节门禁连接魔数 `LUMILNK1` 并刷新缓冲区。
pub async fn write_magic<W: AsyncWrite + Unpin>(writer: &mut W) -> Result<(), FrameError> {
    writer.write_all(GATE_MAGIC).await?;
    writer.flush().await?;
    Ok(())
}

/// 带总超时校验连接起始 8 字节魔数 `LUMILNK1`。
pub async fn read_magic<R: AsyncRead + Unpin>(
    reader: &mut R,
    timeout: Duration,
) -> Result<(), FrameError> {
    tokio::time::timeout(timeout, async {
        let mut buf = [0u8; 8];
        reader
            .read_exact(&mut buf)
            .await
            .map_err(map_exact_io_error)?;
        if &buf != GATE_MAGIC {
            return Err(FrameError::InvalidMagic);
        }
        Ok(())
    })
    .await
    .map_err(|_| FrameError::Timeout)?
}

/// 序列化并发送单个门禁 JSON 帧（带长度上限防发包超标）。
pub async fn write_frame<W: AsyncWrite + Unpin, T: Serialize>(
    writer: &mut W,
    value: &T,
    max_bytes: usize,
) -> Result<(), FrameError> {
    let payload = serde_json::to_vec(value)?;
    if payload.is_empty() {
        return Err(FrameError::EmptyFrame);
    }
    if payload.len() > max_bytes {
        return Err(FrameError::FrameTooLarge {
            len: payload.len(),
            max: max_bytes,
        });
    }
    let len_u32 = u32::try_from(payload.len()).map_err(|_| FrameError::FrameTooLarge {
        len: payload.len(),
        max: max_bytes,
    })?;
    writer.write_all(&len_u32.to_be_bytes()).await?;
    writer.write_all(&payload).await?;
    writer.flush().await?;
    Ok(())
}

/// 带总超时读取单个门禁 JSON 帧（先校验 4 字节大端长度再分配缓冲）。
pub async fn read_frame<R: AsyncRead + Unpin, T: serde::de::DeserializeOwned>(
    reader: &mut R,
    max_bytes: usize,
    timeout: Duration,
) -> Result<T, FrameError> {
    tokio::time::timeout(timeout, async {
        let mut len_buf = [0u8; 4];
        reader
            .read_exact(&mut len_buf)
            .await
            .map_err(map_exact_io_error)?;
        let len = usize::try_from(u32::from_be_bytes(len_buf)).map_err(|_| {
            FrameError::FrameTooLarge {
                len: usize::MAX,
                max: max_bytes,
            }
        })?;
        if len == 0 {
            return Err(FrameError::EmptyFrame);
        }
        if len > max_bytes {
            return Err(FrameError::FrameTooLarge {
                len,
                max: max_bytes,
            });
        }
        let mut payload = vec![0u8; len];
        reader
            .read_exact(&mut payload)
            .await
            .map_err(map_exact_io_error)?;
        let decoded = serde_json::from_slice(&payload)?;
        Ok(decoded)
    })
    .await
    .map_err(|_| FrameError::Timeout)?
}

fn map_exact_io_error(err: std::io::Error) -> FrameError {
    if err.kind() == ErrorKind::UnexpectedEof {
        FrameError::UnexpectedEof
    } else {
        FrameError::Io(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::ModEntry;
    use lumi_instance::{LoaderKind, LoaderRef};
    use tokio::io::{AsyncWriteExt, duplex};

    #[tokio::test]
    async fn round_trips_magic_and_rejects_bad_truncated_or_slow_magic() {
        let (mut client, mut server) = duplex(64);
        write_magic(&mut client).await.unwrap();
        drop(client);
        read_magic(&mut server, MAGIC_READ_TIMEOUT).await.unwrap();

        let (mut bad_w, mut bad_r) = duplex(64);
        bad_w.write_all(b"HTTP/1.1").await.unwrap();
        assert!(matches!(
            read_magic(&mut bad_r, Duration::from_secs(1)).await,
            Err(FrameError::InvalidMagic)
        ));

        let (mut short_w, mut short_r) = duplex(64);
        short_w.write_all(b"LUMI").await.unwrap();
        drop(short_w);
        assert!(matches!(
            read_magic(&mut short_r, Duration::from_secs(1)).await,
            Err(FrameError::UnexpectedEof)
        ));

        let (mut slow_w, mut slow_r) = duplex(64);
        slow_w.write_all(b"LUM").await.unwrap();
        let err = read_magic(&mut slow_r, Duration::from_millis(50))
            .await
            .unwrap_err();
        assert!(matches!(err, FrameError::Timeout));
    }

    #[tokio::test]
    async fn enforces_control_and_manifest_frame_limits_and_timeouts() {
        let (mut w, mut r) = duplex(128 * 1024);
        let hello = ClientFrame::Hello {
            proto: GATE_PROTO_VERSION,
            lumi: "0.9.4".to_owned(),
        };
        write_frame(&mut w, &hello, MAX_CONTROL_FRAME_BYTES)
            .await
            .unwrap();
        let decoded: ClientFrame =
            read_frame(&mut r, MAX_CONTROL_FRAME_BYTES, Duration::from_secs(1))
                .await
                .unwrap();
        assert_eq!(decoded, hello);

        // 恰好 64 KiB 控制帧通过，64 KiB + 1 拒绝
        let empty_kicked_len = serde_json::to_vec(&ServerFrame::Kicked {
            reason: String::new(),
        })
        .unwrap()
        .len();
        let exact_kicked = ServerFrame::Kicked {
            reason: "a".repeat(MAX_CONTROL_FRAME_BYTES - empty_kicked_len),
        };
        assert_eq!(
            serde_json::to_vec(&exact_kicked).unwrap().len(),
            MAX_CONTROL_FRAME_BYTES
        );
        write_frame(&mut w, &exact_kicked, MAX_CONTROL_FRAME_BYTES)
            .await
            .unwrap();
        let parsed: ServerFrame =
            read_frame(&mut r, MAX_CONTROL_FRAME_BYTES, Duration::from_secs(1))
                .await
                .unwrap();
        assert!(matches!(parsed, ServerFrame::Kicked { .. }));

        let over_by_one = ServerFrame::Kicked {
            reason: "a".repeat(MAX_CONTROL_FRAME_BYTES - empty_kicked_len + 1),
        };
        assert!(matches!(
            write_frame(&mut w, &over_by_one, MAX_CONTROL_FRAME_BYTES).await,
            Err(FrameError::FrameTooLarge {
                len: 65537,
                max: MAX_CONTROL_FRAME_BYTES,
            })
        ));

        // 100 MiB 伪造长度头立即报错不 OOM
        let (mut spoof_w, mut spoof_r) = duplex(64);
        spoof_w
            .write_all(&(100 * 1024 * 1024u32).to_be_bytes())
            .await
            .unwrap();
        assert!(matches!(
            read_frame::<_, ClientFrame>(
                &mut spoof_r,
                MAX_CONTROL_FRAME_BYTES,
                Duration::from_secs(1)
            )
            .await,
            Err(FrameError::FrameTooLarge {
                len: 104_857_600,
                max: MAX_CONTROL_FRAME_BYTES,
            })
        ));

        // 0 长度帧拒绝
        let (mut zero_w, mut zero_r) = duplex(64);
        zero_w.write_all(&0u32.to_be_bytes()).await.unwrap();
        assert!(matches!(
            read_frame::<_, ClientFrame>(
                &mut zero_r,
                MAX_CONTROL_FRAME_BYTES,
                Duration::from_secs(1)
            )
            .await,
            Err(FrameError::EmptyFrame)
        ));

        // 2 MiB 清单帧通过、超限拒绝
        let (mut man_w, mut man_r) = duplex(2 * MAX_MANIFEST_FRAME_BYTES);
        let pass = GatePass::random().unwrap();
        let big_welcome = ServerFrame::Welcome {
            pass: pass.clone(),
            host_name: "Steve".to_owned(),
            manifest: PackManifest {
                game_version: "1.20.1".to_owned(),
                protocol_version: Some(763),
                loader: Some(LoaderRef {
                    kind: LoaderKind::Fabric,
                    version: "0.15.11".to_owned(),
                }),
                mods: (0..1000)
                    .map(|i| ModEntry {
                        file_name: format!("mod-{i:04}.jar"),
                        sha1: "0123456789abcdef0123456789abcdef01234567".to_owned(),
                        size: 12345.0,
                        modrinth_project_id: Some("AANobbMI".to_owned()),
                        curseforge_project_id: None,
                        version_number: Some("1.0.0".to_owned()),
                    })
                    .collect(),
            },
            players: vec![],
        };
        let writer_task = tokio::spawn(async move {
            write_frame(&mut man_w, &big_welcome, MAX_MANIFEST_FRAME_BYTES).await
        });
        let received: ServerFrame =
            read_frame(&mut man_r, MAX_MANIFEST_FRAME_BYTES, Duration::from_secs(2))
                .await
                .unwrap();
        writer_task.await.unwrap().unwrap();
        assert!(matches!(received, ServerFrame::Welcome { .. }));

        // 2 MiB + 1 清单超限头拒接 + 非法 JSON 拒接 + 慢速未完成帧超时
        let (mut over_man_w, mut over_man_r) = duplex(64);
        over_man_w
            .write_all(&((MAX_MANIFEST_FRAME_BYTES as u32) + 1).to_be_bytes())
            .await
            .unwrap();
        assert!(matches!(
            read_frame::<_, ServerFrame>(
                &mut over_man_r,
                MAX_MANIFEST_FRAME_BYTES,
                Duration::from_secs(1)
            )
            .await,
            Err(FrameError::FrameTooLarge {
                len: 2_097_153,
                max: MAX_MANIFEST_FRAME_BYTES,
            })
        ));

        let (mut bad_json_w, mut bad_json_r) = duplex(64);
        bad_json_w.write_all(&4u32.to_be_bytes()).await.unwrap();
        bad_json_w.write_all(b"{not").await.unwrap();
        assert!(matches!(
            read_frame::<_, ClientFrame>(
                &mut bad_json_r,
                MAX_CONTROL_FRAME_BYTES,
                Duration::from_secs(1)
            )
            .await,
            Err(FrameError::Json(_))
        ));

        // 慢速未完成帧超时
        let (mut trickle_w, mut trickle_r) = duplex(64);
        trickle_w.write_all(&100u32.to_be_bytes()).await.unwrap();
        trickle_w.write_all(b"{\"type\":").await.unwrap();
        assert!(matches!(
            read_frame::<_, ClientFrame>(
                &mut trickle_r,
                MAX_CONTROL_FRAME_BYTES,
                Duration::from_millis(50)
            )
            .await,
            Err(FrameError::Timeout)
        ));
    }

    #[test]
    fn redacts_pass_and_nonce_in_debug_and_rejects_malformed_hex() {
        let pass = GatePass::from_bytes([0xABu8; 32]);
        let nonce = Nonce32::from_bytes([0xCDu8; 32]);
        let pass_hex = to_hex(pass.as_bytes());
        let nonce_hex = to_hex(nonce.as_bytes());

        assert_eq!(format!("{pass:?}"), "GatePass(<redacted>)");
        assert_eq!(format!("{nonce:?}"), "Nonce32(<redacted>)");

        let game = ClientFrame::Game { pass: pass.clone() };
        assert!(!format!("{game:?}").contains(&pass_hex));

        let challenge = ServerFrame::Challenge { host_nonce: nonce };
        assert!(!format!("{challenge:?}").contains(&nonce_hex));

        let welcome = ServerFrame::Welcome {
            pass,
            host_name: "Steve".to_owned(),
            manifest: PackManifest {
                game_version: "1.20.1".to_owned(),
                protocol_version: Some(763),
                loader: None,
                mods: vec![],
            },
            players: vec![],
        };
        assert!(!format!("{welcome:?}").contains(&pass_hex));

        // 非法 hex 长度/字符拒绝
        assert!(serde_json::from_str::<GatePass>("\"abcd\"").is_err());
        assert!(serde_json::from_str::<Nonce32>(&format!("\"{}\"", "z".repeat(64))).is_err());

        // 字段校验辅助
        assert!(is_valid_mc_name("Steve_01"));
        assert!(!is_valid_mc_name(""));
        assert!(!is_valid_mc_name("too_long_player_name_17"));
        assert!(!is_valid_mc_name("bad name"));
        assert!(is_valid_et_hostname("lumi-ab12cd34"));
        assert!(!is_valid_et_hostname("Steve"));
        assert!(!is_valid_et_hostname("lumi-"));
        assert!(is_valid_lumi_version("0.9.4"));
        assert!(!is_valid_lumi_version(""));

        let u1 = Uuid::from_u128(1);
        let u2 = Uuid::from_u128(2);
        let valid_player = |uuid: Uuid, name: &str, host: &str| GatePlayerInfo {
            uuid,
            name: name.to_owned(),
            et_hostname: host.to_owned(),
            online: true,
        };
        assert!(validate_gate_players(&[]));
        assert!(validate_gate_players(&[
            valid_player(u1, "Alice", "lumi-alice"),
            valid_player(u2, "Bob", "lumi-bob"),
        ]));
        assert!(!validate_gate_players(&[
            valid_player(u1, "Alice", "lumi-alice"),
            valid_player(u1, "Alice2", "lumi-alice2"),
        ]));
        assert!(!validate_gate_players(&[valid_player(
            Uuid::nil(),
            "Alice",
            "lumi-alice"
        )]));
        assert!(!validate_gate_players(&[valid_player(
            u1,
            "非法名字",
            "lumi-alice"
        )]));
        assert!(!validate_gate_players(&[valid_player(
            u1, "Alice", "not-lumi"
        )]));
        let too_many: Vec<GatePlayerInfo> = (1..=17u128)
            .map(|i| valid_player(Uuid::from_u128(i), &format!("P{i}"), &format!("lumi-p{i}")))
            .collect();
        assert!(!validate_gate_players(&too_many));
    }
}
