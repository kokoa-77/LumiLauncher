//! Minecraft 登录阶段断开包（Packet `0x00`）编解码。

use super::varint::{
    PacketError, decode_mc_string, decode_varint, encode_mc_string, frame_packet, read_frame,
};

const MAX_DISCONNECT_BYTES: usize = 64 * 1024;

/// 构造 Minecraft 登录阶段断开包（1.7 以来均使用包号 `0x00` + `{"text": "..."}`）。
pub fn encode_login_disconnect(reason: &str) -> Vec<u8> {
    let json = serde_json::json!({ "text": reason }).to_string();
    let mut payload = Vec::with_capacity(json.len() + 5);
    encode_mc_string(&mut payload, &json);
    frame_packet(0x00, &payload)
}

/// 解码登录阶段断开包里的文本内容。
pub fn decode_login_disconnect(bytes: &[u8]) -> Result<String, PacketError> {
    let (body, _) = read_frame(bytes, MAX_DISCONNECT_BYTES)?;
    let (packet_id, pid_used) = decode_varint(body)?;
    if packet_id != 0x00 {
        return Err(PacketError::UnexpectedPacketId(packet_id));
    }
    let rest = &body[pid_used..];
    let (json_text, str_used) = decode_mc_string(rest, MAX_DISCONNECT_BYTES)?;
    if str_used != rest.len() {
        return Err(PacketError::TrailingBytes);
    }
    let val: serde_json::Value = serde_json::from_str(&json_text)
        .map_err(|_| PacketError::Malformed("断开原因不是合法 JSON"))?;
    match val {
        serde_json::Value::String(text) => Ok(text),
        serde_json::Value::Object(map) => map
            .get("text")
            .and_then(|v| v.as_str())
            .map(str::to_owned)
            .ok_or(PacketError::Malformed("断开包缺少 text 字段")),
        _ => Err(PacketError::Malformed("断开包 JSON 结构无效")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_chinese_and_special_characters() {
        let msg = "这个房间只允许正版账号进入\n\"引号\"与\\反斜杠";
        let encoded = encode_login_disconnect(msg);
        assert!(!encoded.is_empty());
        let decoded = decode_login_disconnect(&encoded).unwrap();
        assert_eq!(decoded, msg);
    }
}
