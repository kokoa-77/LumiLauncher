//! Minecraft 握手（Handshake）与五段式 Login Start 解析。

use uuid::Uuid;

use super::varint::{
    PacketError, decode_mc_string, decode_varint, decode_varint_len, read_bool, read_frame,
};

/// 门禁允许读取的握手 + 登录起始包总字节上限（超过直接断开）。
pub const MAX_INTRO_BYTES: usize = 4096;
/// 握手地址字段允许上限（放行 Forge / NeoForge 携带的 `\0FML...\0` 后缀）。
pub const MAX_SERVER_ADDRESS_BYTES: usize = 1024;
/// 玩家名最大字节数。
pub const MAX_PLAYER_NAME_BYTES: usize = 64;
/// 门禁支持的最低正式协议号（1.7.2）。
pub const MIN_PROTOCOL_VERSION: i32 = 4;
/// 1.6 及更早版本老式列表查询首字节。
pub const LEGACY_PING_MAGIC: u8 = 0xFE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NextState {
    Status = 1,
    Login = 2,
    Transfer = 3,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handshake {
    pub protocol_version: i32,
    pub server_address: String,
    pub server_port: u16,
    pub next_state: NextState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginStart {
    pub name: String,
    pub uuid: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientIntro {
    Status {
        handshake: Handshake,
        consumed: usize,
    },
    Login {
        handshake: Handshake,
        login: LoginStart,
        consumed: usize,
    },
}

/// 解析客户端发来的第一个 Handshake 包（不截断 Forge 地址中的空字节后缀）。
pub fn parse_handshake(bytes: &[u8]) -> Result<(Handshake, usize), PacketError> {
    let Some(&first) = bytes.first() else {
        return Err(PacketError::Incomplete);
    };
    if first == LEGACY_PING_MAGIC {
        return Err(PacketError::LegacyPing);
    }

    let (body, consumed) = read_frame(bytes, MAX_INTRO_BYTES)?;
    if consumed > MAX_INTRO_BYTES {
        return Err(PacketError::LengthExceeded);
    }

    let (packet_id, pid_used) = decode_varint(body)?;
    if packet_id != 0x00 {
        return Err(PacketError::UnexpectedPacketId(packet_id));
    }
    let mut cursor = &body[pid_used..];

    let (protocol_version, proto_used) = decode_varint(cursor)?;
    if protocol_version < MIN_PROTOCOL_VERSION {
        return Err(PacketError::UnsupportedProtocol(protocol_version));
    }
    cursor = &cursor[proto_used..];

    let (server_address, addr_used) = decode_mc_string(cursor, MAX_SERVER_ADDRESS_BYTES)?;
    cursor = &cursor[addr_used..];

    if cursor.len() < 2 {
        return Err(PacketError::Incomplete);
    }
    let server_port = u16::from_be_bytes([cursor[0], cursor[1]]);
    cursor = &cursor[2..];

    let (next_state_raw, state_used) = decode_varint(cursor)?;
    cursor = &cursor[state_used..];
    if !cursor.is_empty() {
        return Err(PacketError::TrailingBytes);
    }

    let next_state = match next_state_raw {
        1 => NextState::Status,
        2 => NextState::Login,
        3 => NextState::Transfer,
        other => return Err(PacketError::InvalidNextState(other)),
    };

    Ok((
        Handshake {
            protocol_version,
            server_address,
            server_port,
            next_state,
        },
        consumed,
    ))
}

/// 按协议号分五段解析 Login Start（Packet `0x00`）。
pub fn parse_login_start(
    protocol_version: i32,
    bytes: &[u8],
) -> Result<(LoginStart, usize), PacketError> {
    let (body, consumed) = read_frame(bytes, MAX_INTRO_BYTES)?;
    if consumed > MAX_INTRO_BYTES {
        return Err(PacketError::LengthExceeded);
    }

    let (packet_id, pid_used) = decode_varint(body)?;
    if packet_id != 0x00 {
        return Err(PacketError::UnexpectedPacketId(packet_id));
    }
    let mut cursor = &body[pid_used..];

    let (name, name_used) = decode_mc_string(cursor, MAX_PLAYER_NAME_BYTES)?;
    if name.is_empty() {
        return Err(PacketError::Malformed("登录玩家名不能为空"));
    }
    cursor = &cursor[name_used..];

    let uuid = match protocol_version {
        ..759 => None,
        759 => {
            skip_signature_data(&mut cursor)?;
            None
        }
        760 => {
            skip_signature_data(&mut cursor)?;
            read_optional_uuid(&mut cursor)?
        }
        761..=763 => read_optional_uuid(&mut cursor)?,
        764.. => Some(read_required_uuid(&mut cursor)?),
    };

    if !cursor.is_empty() {
        return Err(PacketError::TrailingBytes);
    }

    Ok((LoginStart { name, uuid }, consumed))
}

/// 门禁入口统一解析：先解 Handshake，若是列表查询立即放行、Transfer 拒绝、登录则继续解 Login Start。
pub fn parse_client_intro(bytes: &[u8]) -> Result<ClientIntro, PacketError> {
    let (handshake, hs_consumed) = parse_handshake(bytes)?;
    match handshake.next_state {
        NextState::Status => Ok(ClientIntro::Status {
            handshake,
            consumed: hs_consumed,
        }),
        NextState::Transfer => Err(PacketError::TransferRejected),
        NextState::Login => {
            let (login, login_consumed) =
                parse_login_start(handshake.protocol_version, &bytes[hs_consumed..])?;
            let total = hs_consumed
                .checked_add(login_consumed)
                .ok_or(PacketError::LengthExceeded)?;
            if total > MAX_INTRO_BYTES {
                return Err(PacketError::LengthExceeded);
            }
            Ok(ClientIntro::Login {
                handshake,
                login,
                consumed: total,
            })
        }
    }
}

fn skip_signature_data(cursor: &mut &[u8]) -> Result<(), PacketError> {
    let (has_sig, used) = read_bool(cursor)?;
    *cursor = &cursor[used..];
    if !has_sig {
        return Ok(());
    }
    // 跳过 8 字节 i64 时间戳
    if cursor.len() < 8 {
        return Err(PacketError::Incomplete);
    }
    *cursor = &cursor[8..];

    // 跳过 VarInt 长度公钥
    let (pub_len, used) = decode_varint_len(cursor, MAX_INTRO_BYTES)?;
    *cursor = &cursor[used..];
    if cursor.len() < pub_len {
        return Err(PacketError::Incomplete);
    }
    *cursor = &cursor[pub_len..];

    // 跳过 VarInt 长度签名
    let (sig_len, used) = decode_varint_len(cursor, MAX_INTRO_BYTES)?;
    *cursor = &cursor[used..];
    if cursor.len() < sig_len {
        return Err(PacketError::Incomplete);
    }
    *cursor = &cursor[sig_len..];
    Ok(())
}

fn read_optional_uuid(cursor: &mut &[u8]) -> Result<Option<Uuid>, PacketError> {
    let (has_uuid, used) = read_bool(cursor)?;
    *cursor = &cursor[used..];
    if has_uuid {
        Ok(Some(read_required_uuid(cursor)?))
    } else {
        Ok(None)
    }
}

fn read_required_uuid(cursor: &mut &[u8]) -> Result<Uuid, PacketError> {
    if cursor.len() < 16 {
        return Err(PacketError::Incomplete);
    }
    let uuid = Uuid::from_slice(&cursor[..16]).map_err(|_| PacketError::Malformed("UUID 无效"))?;
    *cursor = &cursor[16..];
    Ok(uuid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mc::varint::{encode_mc_string, encode_varint, frame_packet};
    use serde::Deserialize;
    use std::path::PathBuf;

    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct SampleFile {
        login: LoginSample,
        status: Option<StatusSample>,
        legacy_ping: Option<LegacyPingSample>,
    }

    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct LoginSample {
        raw_hex: String,
        protocol_version: i32,
        server_address_hex: String,
        server_port: u16,
        next_state: i32,
        login_name: String,
        uuid_hex: Option<String>,
    }

    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct StatusSample {
        raw_hex: String,
        protocol_version: i32,
        next_state: i32,
    }

    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct LegacyPingSample {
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

    fn build_handshake_bytes(proto: i32, addr: &str, port: u16, next_state: i32) -> Vec<u8> {
        let mut body = Vec::new();
        encode_varint(&mut body, proto);
        encode_mc_string(&mut body, addr);
        body.extend_from_slice(&port.to_be_bytes());
        encode_varint(&mut body, next_state);
        frame_packet(0x00, &body)
    }

    #[test]
    fn parses_all_eight_real_handshake_samples() {
        let files = [
            "1.8.9-forge-p47.json",
            "1.12.2-forge-p340.json",
            "1.16.5-fabric-p754.json",
            "1.19.2-vanilla-p760.json",
            "1.19.4-vanilla-p762.json",
            "1.20.1-fabric-p763.json",
            "1.21.11-neoforge-p774.json",
            "26.3-vanilla-p777.json",
        ];

        for file in files {
            let raw = std::fs::read_to_string(corpus_dir().join(file)).unwrap();
            let sample: SampleFile = serde_json::from_str(&raw).unwrap();

            let login_bytes = decode_hex(&sample.login.raw_hex);
            let intro = parse_client_intro(&login_bytes).unwrap();
            match intro {
                ClientIntro::Login {
                    handshake,
                    login,
                    consumed,
                } => {
                    assert_eq!(consumed, login_bytes.len(), "{file}");
                    assert_eq!(
                        handshake.protocol_version, sample.login.protocol_version,
                        "{file}"
                    );
                    assert_eq!(
                        handshake.server_address.as_bytes(),
                        decode_hex(&sample.login.server_address_hex).as_slice(),
                        "{file}"
                    );
                    assert_eq!(handshake.server_port, sample.login.server_port, "{file}");
                    assert_eq!(sample.login.next_state, 2, "{file}");
                    assert_eq!(handshake.next_state, NextState::Login, "{file}");
                    assert_eq!(login.name, sample.login.login_name, "{file}");
                    let expected_uuid = sample
                        .login
                        .uuid_hex
                        .as_deref()
                        .map(|h| Uuid::parse_str(h).unwrap());
                    assert_eq!(login.uuid, expected_uuid, "{file}");
                }
                other => panic!("expected Login for {file}, got {other:?}"),
            }

            if let Some(status) = sample.status {
                let status_bytes = decode_hex(&status.raw_hex);
                let intro = parse_client_intro(&status_bytes).unwrap();
                match intro {
                    ClientIntro::Status {
                        handshake,
                        consumed,
                    } => {
                        assert_eq!(
                            handshake.protocol_version, status.protocol_version,
                            "{file}"
                        );
                        assert_eq!(status.next_state, 1, "{file}");
                        assert_eq!(handshake.next_state, NextState::Status, "{file}");
                        assert_eq!(&status_bytes[consumed..], &[0x01, 0x00], "{file}");
                    }
                    other => panic!("expected Status for {file}, got {other:?}"),
                }
            }

            if let Some(legacy) = sample.legacy_ping {
                let bytes = decode_hex(&legacy.raw_hex);
                assert_eq!(
                    parse_client_intro(&bytes).unwrap_err(),
                    PacketError::LegacyPing
                );
            }
        }
    }

    #[test]
    fn parses_five_protocol_tiers_of_login_start() {
        let uuid = Uuid::from_bytes([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]);

        // 段 1: < 759（仅名字）
        let mut p758 = Vec::new();
        encode_mc_string(&mut p758, "Alice");
        let pkt758 = frame_packet(0x00, &p758);
        let (ls, used) = parse_login_start(758, &pkt758).unwrap();
        assert_eq!(used, pkt758.len());
        assert_eq!(ls.name, "Alice");
        assert_eq!(ls.uuid, None);

        // 段 2: 759（1.19 名字 + 签名数据，无 UUID）
        let mut p759_nosig = Vec::new();
        encode_mc_string(&mut p759_nosig, "Alice");
        p759_nosig.push(0x00);
        let (ls, _) = parse_login_start(759, &frame_packet(0x00, &p759_nosig)).unwrap();
        assert_eq!(ls.uuid, None);

        let mut p759_sig = Vec::new();
        encode_mc_string(&mut p759_sig, "Alice");
        p759_sig.push(0x01);
        p759_sig.extend_from_slice(&1_700_000_000_000i64.to_be_bytes());
        encode_varint(&mut p759_sig, 4);
        p759_sig.extend_from_slice(&[0xAA, 0xBB, 0xCC, 0xDD]);
        encode_varint(&mut p759_sig, 3);
        p759_sig.extend_from_slice(&[0x11, 0x22, 0x33]);
        let (ls, _) = parse_login_start(759, &frame_packet(0x00, &p759_sig)).unwrap();
        assert_eq!(ls.name, "Alice");
        assert_eq!(ls.uuid, None);

        // 段 3: 760（1.19.1-1.19.2 名字 + 签名数据 + 可选 UUID）
        let mut p760_with_uuid = p759_sig.clone();
        p760_with_uuid.push(0x01);
        p760_with_uuid.extend_from_slice(uuid.as_bytes());
        let (ls, _) = parse_login_start(760, &frame_packet(0x00, &p760_with_uuid)).unwrap();
        assert_eq!(ls.name, "Alice");
        assert_eq!(ls.uuid, Some(uuid));

        let mut p760_no_uuid = p759_nosig;
        p760_no_uuid.push(0x00);
        let (ls, _) = parse_login_start(760, &frame_packet(0x00, &p760_no_uuid)).unwrap();
        assert_eq!(ls.uuid, None);

        // 760 非法布尔值与尾部多余字节拒绝
        let mut bad_bool = Vec::new();
        encode_mc_string(&mut bad_bool, "Alice");
        bad_bool.push(0x02);
        assert!(matches!(
            parse_login_start(760, &frame_packet(0x00, &bad_bool)),
            Err(PacketError::Malformed(_))
        ));

        let mut trailing = p760_with_uuid;
        trailing.push(0x99);
        assert_eq!(
            parse_login_start(760, &frame_packet(0x00, &trailing)).unwrap_err(),
            PacketError::TrailingBytes
        );

        // 段 4: 761..=763（名字 + 可选 UUID）
        let mut p761_no_uuid = Vec::new();
        encode_mc_string(&mut p761_no_uuid, "Alice");
        p761_no_uuid.push(0x00);
        let (ls, _) = parse_login_start(761, &frame_packet(0x00, &p761_no_uuid)).unwrap();
        assert_eq!(ls.uuid, None);

        // 段 5: >= 764（名字 + 必带 16 字节 UUID）
        let mut p764_missing = Vec::new();
        encode_mc_string(&mut p764_missing, "Alice");
        assert_eq!(
            parse_login_start(764, &frame_packet(0x00, &p764_missing)).unwrap_err(),
            PacketError::Incomplete
        );
    }

    #[test]
    fn allows_long_forge_addresses_and_rejects_dangerous_packets() {
        // Forge \0FML3\0 长于 255 且达 1024 字节时必须放行
        let suffix = "\0FML3\0";
        let long_addr = format!("{}{}", "a".repeat(1024 - suffix.len()), suffix);
        let hs = build_handshake_bytes(763, &long_addr, 25565, 2);
        let mut login_body = Vec::new();
        encode_mc_string(&mut login_body, "Steve");
        login_body.push(0x00);
        let mut combined = hs;
        combined.extend_from_slice(&frame_packet(0x00, &login_body));
        let ClientIntro::Login {
            handshake, login, ..
        } = parse_client_intro(&combined).unwrap()
        else {
            panic!("expected login");
        };
        assert_eq!(handshake.server_address, long_addr);
        assert_eq!(login.name, "Steve");

        // 超过 1024 字节的地址拒绝
        let too_long_addr = "a".repeat(1025);
        let bad_hs = build_handshake_bytes(763, &too_long_addr, 25565, 2);
        assert_eq!(
            parse_handshake(&bad_hs).unwrap_err(),
            PacketError::LengthExceeded
        );

        // Transfer (next_state=3) 拒绝
        let transfer = build_handshake_bytes(766, "127.0.0.1", 25565, 3);
        assert_eq!(
            parse_client_intro(&transfer).unwrap_err(),
            PacketError::TransferRejected
        );

        // 协议号 < 4 拒绝
        let ancient = build_handshake_bytes(3, "127.0.0.1", 25565, 2);
        assert_eq!(
            parse_client_intro(&ancient).unwrap_err(),
            PacketError::UnsupportedProtocol(3)
        );

        // 非法 next_state 拒绝
        let bad_state = build_handshake_bytes(766, "127.0.0.1", 25565, 9);
        assert_eq!(
            parse_client_intro(&bad_state).unwrap_err(),
            PacketError::InvalidNextState(9)
        );

        // 头两个包累计超过 4096 字节拒绝
        let addr_big = format!("{}{}", "b".repeat(1000), suffix);
        let hs_big = build_handshake_bytes(760, &addr_big, 25565, 2);
        let mut sig_big = Vec::new();
        encode_mc_string(&mut sig_big, "Steve");
        sig_big.push(0x01);
        sig_big.extend_from_slice(&0i64.to_be_bytes());
        encode_varint(&mut sig_big, 3200);
        sig_big.resize(sig_big.len() + 3200, 0x55);
        encode_varint(&mut sig_big, 10);
        sig_big.resize(sig_big.len() + 10, 0x66);
        sig_big.push(0x00);
        let mut over = hs_big;
        over.extend_from_slice(&frame_packet(0x00, &sig_big));
        assert_eq!(
            parse_client_intro(&over).unwrap_err(),
            PacketError::LengthExceeded
        );
    }
}
