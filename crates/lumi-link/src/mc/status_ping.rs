//! Minecraft 局域网 Status 请求编解码与本机回环探活。

use std::net::{Ipv4Addr, SocketAddrV4};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::varint::{
    PacketError, decode_mc_string, decode_varint, encode_mc_string, encode_varint, frame_packet,
    read_frame,
};

const MAX_STATUS_PACKET_BYTES: usize = 256 * 1024;
const PROBE_PROTOCOL_VERSION: i32 = 767;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanServerStatus {
    pub protocol_version: i32,
    pub version_name: String,
    pub players_online: u32,
    pub players_max: u32,
    pub description: String,
}

#[derive(Debug, thiserror::Error)]
pub enum StatusPingError {
    #[error("局域网端口号不能为 0")]
    InvalidPort,
    #[error("连接局域网服务器失败：{0}")]
    Io(#[from] std::io::Error),
    #[error("局域网服务器探活超时")]
    Timeout,
    #[error(transparent)]
    Packet(#[from] PacketError),
}

/// 构造 `Handshake(next_state = 1)` + `Status Request(0x00)` 请求字节。
pub fn build_status_request_bytes(host: &str, port: u16, protocol_version: i32) -> Vec<u8> {
    let mut handshake_body = Vec::new();
    encode_varint(&mut handshake_body, protocol_version);
    encode_mc_string(&mut handshake_body, host);
    handshake_body.extend_from_slice(&port.to_be_bytes());
    encode_varint(&mut handshake_body, 1);

    let mut out = frame_packet(0x00, &handshake_body);
    out.extend_from_slice(&frame_packet(0x00, &[]));
    out
}

/// 解析服务器返回的状态响应帧（Packet `0x00`）。
pub fn parse_status_response(bytes: &[u8]) -> Result<(LanServerStatus, usize), PacketError> {
    let (body, consumed) = read_frame(bytes, MAX_STATUS_PACKET_BYTES)?;
    let (packet_id, pid_used) = decode_varint(body)?;
    if packet_id != 0x00 {
        return Err(PacketError::UnexpectedPacketId(packet_id));
    }
    let rest = &body[pid_used..];
    let (json_text, str_used) = decode_mc_string(rest, MAX_STATUS_PACKET_BYTES)?;
    if str_used != rest.len() {
        return Err(PacketError::TrailingBytes);
    }

    let root: Value = serde_json::from_str(&json_text)
        .map_err(|_| PacketError::Malformed("状态响应不是合法 JSON"))?;
    let protocol_i64 = root
        .pointer("/version/protocol")
        .and_then(Value::as_i64)
        .ok_or(PacketError::Malformed("状态响应缺少 version.protocol"))?;
    let protocol_version = i32::try_from(protocol_i64)
        .map_err(|_| PacketError::Malformed("version.protocol 超出范围"))?;

    let version_name = root
        .pointer("/version/name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let players_online = root
        .pointer("/players/online")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0);
    let players_max = root
        .pointer("/players/max")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0);
    let description = root
        .get("description")
        .map(extract_plain_text)
        .unwrap_or_default();

    Ok((
        LanServerStatus {
            protocol_version,
            version_name,
            players_online,
            players_max,
            description,
        },
        consumed,
    ))
}

fn extract_plain_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items.iter().map(extract_plain_text).collect(),
        Value::Object(map) => {
            let mut out = map
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if let Some(extra) = map.get("extra").and_then(Value::as_array) {
                for item in extra {
                    out.push_str(&extract_plain_text(item));
                }
            }
            out
        }
        _ => String::new(),
    }
}

/// 仅对本机回环 `127.0.0.1:<port>` 做一次 Status 请求，核实局域网服务端活着并拿到协议号。
pub async fn probe_lan_server(
    port: u16,
    timeout: Duration,
) -> Result<LanServerStatus, StatusPingError> {
    if port == 0 {
        return Err(StatusPingError::InvalidPort);
    }
    tokio::time::timeout(timeout, probe_lan_server_inner(port))
        .await
        .map_err(|_| StatusPingError::Timeout)?
}

async fn probe_lan_server_inner(port: u16) -> Result<LanServerStatus, StatusPingError> {
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
    let mut stream = TcpStream::connect(addr).await?;
    if let Err(error) = stream.set_nodelay(true) {
        tracing::debug!(%error, "设置局域网探活连接 nodelay 失败");
    }

    let req = build_status_request_bytes("127.0.0.1", port, PROBE_PROTOCOL_VERSION);
    stream.write_all(&req).await?;

    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 2048];
    loop {
        match parse_status_response(&buf) {
            Ok((status, _)) => return Ok(status),
            Err(PacketError::Incomplete) => {
                if buf.len() >= MAX_STATUS_PACKET_BYTES {
                    return Err(StatusPingError::Packet(PacketError::LengthExceeded));
                }
                let read = stream.read(&mut chunk).await?;
                if read == 0 {
                    return Err(StatusPingError::Packet(PacketError::Incomplete));
                }
                buf.extend_from_slice(&chunk[..read]);
            }
            Err(err) => return Err(StatusPingError::Packet(err)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mc::handshake::{ClientIntro, parse_client_intro};
    use crate::mc::varint::{encode_mc_string, frame_packet};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn builds_valid_status_request_and_parses_response() {
        let req = build_status_request_bytes("127.0.0.1", 55432, 767);
        let ClientIntro::Status {
            handshake,
            consumed,
        } = parse_client_intro(&req).unwrap()
        else {
            panic!("expected status handshake");
        };
        assert_eq!(handshake.protocol_version, 767);
        assert_eq!(handshake.server_port, 55432);
        assert_eq!(&req[consumed..], &[0x01, 0x00]);

        let json = serde_json::json!({
            "version": { "name": "1.20.1", "protocol": 763 },
            "players": { "max": 8, "online": 2 },
            "description": { "text": "Steve 的世界" }
        })
        .to_string();
        let mut body = Vec::new();
        encode_mc_string(&mut body, &json);
        let resp = frame_packet(0x00, &body);
        let (parsed, total) = parse_status_response(&resp).unwrap();
        assert_eq!(total, resp.len());
        assert_eq!(parsed.protocol_version, 763);
        assert_eq!(parsed.version_name, "1.20.1");
        assert_eq!(parsed.players_online, 2);
        assert_eq!(parsed.players_max, 8);
        assert_eq!(parsed.description, "Steve 的世界");
    }

    #[tokio::test]
    async fn probes_loopback_mock_lan_server_and_handles_errors() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 512];
            let n = socket.read(&mut buf).await.unwrap();
            let ClientIntro::Status { .. } = parse_client_intro(&buf[..n]).unwrap() else {
                panic!("expected status request");
            };
            let json = serde_json::json!({
                "version": { "name": "26.3", "protocol": 777 },
                "players": { "max": 8, "online": 1 },
                "description": "LAN World"
            })
            .to_string();
            let mut body = Vec::new();
            encode_mc_string(&mut body, &json);
            socket.write_all(&frame_packet(0x00, &body)).await.unwrap();
        });

        let status = probe_lan_server(port, Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(status.protocol_version, 777);
        assert_eq!(status.version_name, "26.3");
        assert_eq!(status.description, "LAN World");
        server.await.unwrap();

        // 畸形与超时分支
        let malformed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let malformed_port = malformed_listener.local_addr().unwrap().port();
        let bad_srv = tokio::spawn(async move {
            let (mut s, _) = malformed_listener.accept().await.unwrap();
            let mut req_buf = [0u8; 512];
            let _ = s.read(&mut req_buf).await;
            let mut body = Vec::new();
            encode_mc_string(&mut body, "not-json");
            s.write_all(&frame_packet(0x00, &body)).await.unwrap();
            let _ = s.shutdown().await;
        });
        assert!(matches!(
            probe_lan_server(malformed_port, Duration::from_secs(2)).await,
            Err(StatusPingError::Packet(PacketError::Malformed(_)))
        ));
        bad_srv.await.unwrap();

        let slow_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let slow_port = slow_listener.local_addr().unwrap().port();
        let _hold = tokio::spawn(async move {
            let (_s, _) = slow_listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(2)).await;
        });
        assert!(matches!(
            probe_lan_server(slow_port, Duration::from_millis(80)).await,
            Err(StatusPingError::Timeout)
        ));
    }
}
