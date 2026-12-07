//! Minecraft VarInt、字符串与数据包帧编解码。

/// VarInt 最大允许编码字节数。
pub const MAX_VARINT_BYTES: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PacketError {
    #[error("数据包不完整")]
    Incomplete,
    #[error("VarInt 超过 5 字节上限")]
    VarIntTooLong,
    #[error("长度字段为负数")]
    NegativeLength,
    #[error("数据包长度超过上限")]
    LengthExceeded,
    #[error("字符串不是合法 UTF-8")]
    InvalidUtf8,
    #[error("数据包格式错误：{0}")]
    Malformed(&'static str),
    #[error("意外的数据包编号：{0}")]
    UnexpectedPacketId(i32),
    #[error("不支持 1.6 及更早的老式服务器查询")]
    LegacyPing,
    #[error("不支持的游戏协议版本：{0}")]
    UnsupportedProtocol(i32),
    #[error("不支持的握手目标状态：{0}")]
    InvalidNextState(i32),
    #[error("联机门禁禁止 Transfer 跳转连接")]
    TransferRejected,
    #[error("数据包末尾存在多余字节")]
    TrailingBytes,
}

/// 按 Minecraft VarInt（32 位有符号整数的无符号 LEB128 编码）写入缓冲区。
pub fn encode_varint(out: &mut Vec<u8>, value: i32) {
    let mut raw = u32::from_ne_bytes(value.to_ne_bytes());
    loop {
        let byte = (raw & 0x7F) as u8;
        raw >>= 7;
        if raw == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// 解码一个 VarInt，返回 `(值, 消耗字节数)`。
pub fn decode_varint(bytes: &[u8]) -> Result<(i32, usize), PacketError> {
    let mut result = 0u32;
    for (idx, &byte) in bytes.iter().take(MAX_VARINT_BYTES).enumerate() {
        if idx == MAX_VARINT_BYTES - 1 && ((byte & 0x80) != 0 || (byte & 0xF0) != 0) {
            return Err(PacketError::VarIntTooLong);
        }
        result |= u32::from(byte & 0x7F) << (7 * idx);
        if (byte & 0x80) == 0 {
            return Ok((i32::from_ne_bytes(result.to_ne_bytes()), idx + 1));
        }
    }
    Err(PacketError::Incomplete)
}

/// 解码长度 VarInt，拒绝负数和超限值。
pub fn decode_varint_len(bytes: &[u8], max_len: usize) -> Result<(usize, usize), PacketError> {
    let (raw, used) = decode_varint(bytes)?;
    if raw < 0 {
        return Err(PacketError::NegativeLength);
    }
    let len = usize::try_from(raw).map_err(|_| PacketError::LengthExceeded)?;
    if len > max_len {
        return Err(PacketError::LengthExceeded);
    }
    Ok((len, used))
}

/// 写入带 VarInt 字节长度前缀的 UTF-8 字符串。
pub fn encode_mc_string(out: &mut Vec<u8>, text: &str) {
    let len = i32::try_from(text.len()).unwrap_or(i32::MAX);
    encode_varint(out, len);
    out.extend_from_slice(text.as_bytes());
}

/// 读取带 VarInt 字节长度前缀的 UTF-8 字符串（按原始字节保留 `\0FML\0` 等负载）。
pub fn decode_mc_string(bytes: &[u8], max_bytes: usize) -> Result<(String, usize), PacketError> {
    let (len, prefix_len) = decode_varint_len(bytes, max_bytes)?;
    let end = prefix_len
        .checked_add(len)
        .ok_or(PacketError::LengthExceeded)?;
    let Some(slice) = bytes.get(prefix_len..end) else {
        return Err(PacketError::Incomplete);
    };
    let text = std::str::from_utf8(slice)
        .map_err(|_| PacketError::InvalidUtf8)?
        .to_owned();
    Ok((text, end))
}

/// 把数据包编号与载荷按 `[总长度 VarInt][包号 VarInt][载荷]` 打包。
pub fn frame_packet(packet_id: i32, payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(payload.len() + MAX_VARINT_BYTES);
    encode_varint(&mut body, packet_id);
    body.extend_from_slice(payload);

    let body_len = i32::try_from(body.len()).unwrap_or(i32::MAX);
    let mut framed = Vec::with_capacity(body.len() + MAX_VARINT_BYTES);
    encode_varint(&mut framed, body_len);
    framed.extend_from_slice(&body);
    framed
}

/// 读取一个未压缩帧，返回 `(包号+载荷体切片, 总消耗字节数)`。
pub fn read_frame(bytes: &[u8], max_frame_bytes: usize) -> Result<(&[u8], usize), PacketError> {
    let (body_len, prefix_len) = decode_varint_len(bytes, max_frame_bytes)?;
    if body_len == 0 {
        return Err(PacketError::Malformed("数据包长度不能为 0"));
    }
    let total = prefix_len
        .checked_add(body_len)
        .ok_or(PacketError::LengthExceeded)?;
    let Some(body) = bytes.get(prefix_len..total) else {
        return Err(PacketError::Incomplete);
    };
    Ok((body, total))
}

/// 严格读取 1 字节布尔标记（仅允许 `0x00` 或 `0x01`）。
pub fn read_bool(bytes: &[u8]) -> Result<(bool, usize), PacketError> {
    let Some(&flag) = bytes.first() else {
        return Err(PacketError::Incomplete);
    };
    match flag {
        0x00 => Ok((false, 1)),
        0x01 => Ok((true, 1)),
        _ => Err(PacketError::Malformed("布尔标志只能为 0 或 1")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_varints_and_rejects_overflow() {
        for value in [
            0,
            1,
            2,
            127,
            128,
            255,
            25565,
            2_097_151,
            i32::MAX,
            -1,
            i32::MIN,
        ] {
            let mut buf = Vec::new();
            encode_varint(&mut buf, value);
            assert!((1..=5).contains(&buf.len()));
            let (decoded, used) = decode_varint(&buf).unwrap();
            assert_eq!(decoded, value);
            assert_eq!(used, buf.len());
        }

        // 第 5 字节带继续位
        assert_eq!(
            decode_varint(&[0x80, 0x80, 0x80, 0x80, 0x80]).unwrap_err(),
            PacketError::VarIntTooLong
        );
        // 第 5 字节高 4 位非零（超过 32 位）
        assert_eq!(
            decode_varint(&[0x80, 0x80, 0x80, 0x80, 0x10]).unwrap_err(),
            PacketError::VarIntTooLong
        );
        assert_eq!(decode_varint(&[0x80]).unwrap_err(), PacketError::Incomplete);
    }

    #[test]
    fn frames_packets_and_enforces_limits() {
        let mut payload = Vec::new();
        encode_mc_string(&mut payload, "127.0.0.1\0FML2\0");
        let framed = frame_packet(0x00, &payload);
        let (body, total) = read_frame(&framed, 4096).unwrap();
        assert_eq!(total, framed.len());
        let (pid, used_pid) = decode_varint(body).unwrap();
        assert_eq!(pid, 0);
        let (text, used_str) = decode_mc_string(&body[used_pid..], 1024).unwrap();
        assert_eq!(text, "127.0.0.1\0FML2\0");
        assert_eq!(used_pid + used_str, body.len());

        assert_eq!(
            read_frame(&[0x00], 4096).unwrap_err(),
            PacketError::Malformed("数据包长度不能为 0")
        );
        assert_eq!(
            read_frame(&framed, 4).unwrap_err(),
            PacketError::LengthExceeded
        );
    }
}
