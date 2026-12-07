//! 房间码编码、CRC-10 校验与会话密钥派生。
//!
//! 位布局（共 80 位，对应 16 个 Crockford Base32 字符，显示为 `LUMI-XXXX-XXXX-XXXX-XXXX`）：
//! - 高 60 位：随机数 `R`
//! - 中 10 位：门禁端口序号 `i = port - 41000`（范围 `41000..=42023`）
//! - 低 10 位：前 70 位的 CRC-10 校验和（多项式 `0x233`）

use std::fmt;

use lumi_foundation::hex::to_hex;
use lumi_foundation::redact::Secret;

/// 房间门禁端口起始值（避开 Windows 从 49152 起的临时端口段）。
pub const GATE_PORT_BASE: u16 = 41000;
/// 房间门禁可用端口数量（10 位序号）。
pub const GATE_PORT_COUNT: u16 = 1024;
/// 房间门禁端口最大值。
pub const GATE_PORT_MAX: u16 = GATE_PORT_BASE + GATE_PORT_COUNT - 1;

const RANDOM_BITS: u32 = 60;
const PORT_BITS: u32 = 10;
const CRC_BITS: u32 = 10;
const PAYLOAD_BITS: u32 = RANDOM_BITS + PORT_BITS;
const CODE_CHARS: usize = 16;
const RANDOM_MASK: u64 = (1u64 << RANDOM_BITS) - 1;
const PORT_MASK: u128 = (1u128 << PORT_BITS) - 1;
const CRC_MASK: u128 = (1u128 << CRC_BITS) - 1;
const CRC10_POLY: u16 = 0x233;
const CROCKFORD_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

const CTX_NETWORK_NAME: &str = "lumi-link v1 network-name";
const CTX_NETWORK_SECRET: &str = "lumi-link v1 network-secret";
const CTX_GATE_BINDING: &str = "lumi-link v1 gate-binding";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RoomCodeError {
    #[error("门禁端口 {0} 超出允许范围（41000..=42023）")]
    InvalidPort(u16),
    #[error("房间随机数超出 60 位上限")]
    RandomOutOfRange,
    #[error("获取系统随机数失败：{0}")]
    RandomSource(String),
    #[error("房间码格式不正确")]
    InvalidFormat,
    #[error("房间码校验位不匹配，请检查是否输错")]
    InvalidChecksum,
}

/// 仅供正版门禁绑定使用的 32 字节摘要；打印时脱敏。
#[derive(Clone, PartialEq, Eq)]
pub struct GateBinding([u8; 32]);

impl GateBinding {
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for GateBinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GateBinding(<redacted>)")
    }
}

/// 从房间码随机数派生出的三组隔离凭据。
#[derive(Debug, Clone)]
pub struct RoomSecrets {
    pub network_name: String,
    pub network_secret: Secret<String>,
    pub gate_binding: GateBinding,
}

/// 80 位房间码。
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RoomCode {
    random: u64,
    gate_port: u16,
}

impl fmt::Debug for RoomCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RoomCode")
            .field("random", &format_args!("<redacted>"))
            .field("gate_port", &self.gate_port)
            .finish()
    }
}

impl RoomCode {
    /// 按给定门禁端口随机生成一个新的房间码。
    pub fn generate(gate_port: u16) -> Result<Self, RoomCodeError> {
        validate_gate_port(gate_port)?;
        let mut raw = [0u8; 8];
        getrandom::fill(&mut raw).map_err(|err| RoomCodeError::RandomSource(err.to_string()))?;
        let random = u64::from_be_bytes(raw) & RANDOM_MASK;
        Self::from_parts(random, gate_port)
    }

    /// 由 60 位随机数与门禁端口构造房间码。
    pub fn from_parts(random: u64, gate_port: u16) -> Result<Self, RoomCodeError> {
        validate_gate_port(gate_port)?;
        if random > RANDOM_MASK {
            return Err(RoomCodeError::RandomOutOfRange);
        }
        Ok(Self { random, gate_port })
    }

    /// 解析并校验用户输入（支持大小写、缺省前缀、空格或连字符、`O/0` 与 `I/L/1` 归一）。
    pub fn parse(input: &str) -> Result<Self, RoomCodeError> {
        let compact: String = input
            .chars()
            .filter(|ch| !ch.is_whitespace() && *ch != '-')
            .map(|ch| ch.to_ascii_uppercase())
            .collect();
        let body = compact.strip_prefix("LUMI").unwrap_or(&compact);
        if !body.is_ascii() || body.len() != CODE_CHARS {
            return Err(RoomCodeError::InvalidFormat);
        }

        let mut bits: u128 = 0;
        for byte in body.bytes() {
            let symbol = decode_crockford_symbol(byte).ok_or(RoomCodeError::InvalidFormat)?;
            bits = (bits << 5) | u128::from(symbol);
        }

        let checksum = (bits & CRC_MASK) as u16;
        let payload70 = bits >> CRC_BITS;
        if crc10(payload70) != checksum {
            return Err(RoomCodeError::InvalidChecksum);
        }

        let port_offset = (payload70 & PORT_MASK) as u16;
        let gate_port = GATE_PORT_BASE
            .checked_add(port_offset)
            .ok_or(RoomCodeError::InvalidChecksum)?;
        let random = (payload70 >> PORT_BITS) as u64;
        Self::from_parts(random, gate_port)
    }

    /// 格式化为标准展示串 `LUMI-XXXX-XXXX-XXXX-XXXX`。
    pub fn format(&self) -> String {
        let encoded = encode_crockford_80(self.encode_80(), false);
        format!(
            "LUMI-{}-{}-{}-{}",
            &encoded[0..4],
            &encoded[4..8],
            &encoded[8..12],
            &encoded[12..16]
        )
    }

    pub fn random(&self) -> u64 {
        self.random
    }

    pub fn gate_port(&self) -> u16 {
        self.gate_port
    }

    /// 按独立域标签派生隧道网络名、网络密钥与正版门禁绑定摘要。
    pub fn derive_secrets(&self) -> RoomSecrets {
        let r_bytes = self.random.to_be_bytes();

        let name_digest = blake3::derive_key(CTX_NETWORK_NAME, &r_bytes);
        let mut name_bits: u128 = 0;
        for &byte in &name_digest[..10] {
            name_bits = (name_bits << 8) | u128::from(byte);
        }
        let network_name = format!("lumi-{}", encode_crockford_80(name_bits, true));

        let secret_digest = blake3::derive_key(CTX_NETWORK_SECRET, &r_bytes);
        let network_secret = Secret::new(to_hex(&secret_digest));

        let gate_binding = GateBinding(blake3::derive_key(CTX_GATE_BINDING, &r_bytes));

        RoomSecrets {
            network_name,
            network_secret,
            gate_binding,
        }
    }

    fn encode_80(&self) -> u128 {
        let port_offset = u128::from(self.gate_port - GATE_PORT_BASE);
        let payload70 = (u128::from(self.random) << PORT_BITS) | port_offset;
        let checksum = u128::from(crc10(payload70));
        (payload70 << CRC_BITS) | checksum
    }
}

fn validate_gate_port(gate_port: u16) -> Result<(), RoomCodeError> {
    if !(GATE_PORT_BASE..=GATE_PORT_MAX).contains(&gate_port) {
        return Err(RoomCodeError::InvalidPort(gate_port));
    }
    Ok(())
}

fn crc10(payload70: u128) -> u16 {
    let mut reg: u16 = 0;
    for shift in (0..PAYLOAD_BITS).rev() {
        let bit = ((payload70 >> shift) & 1) as u16;
        let msb = (reg >> 9) & 1;
        reg = (reg << 1) & 0x3FF;
        if (msb ^ bit) != 0 {
            reg ^= CRC10_POLY;
        }
    }
    reg
}

fn decode_crockford_symbol(upper_ascii: u8) -> Option<u8> {
    let normalized = match upper_ascii {
        b'O' => b'0',
        b'I' | b'L' => b'1',
        other => other,
    };
    CROCKFORD_ALPHABET
        .iter()
        .position(|&ch| ch == normalized)
        .and_then(|idx| u8::try_from(idx).ok())
}

fn encode_crockford_80(bits: u128, lowercase: bool) -> String {
    let mut out = String::with_capacity(CODE_CHARS);
    for idx in 0..CODE_CHARS {
        let shift = (CODE_CHARS - 1 - idx) * 5;
        let sym = ((bits >> shift) & 0x1F) as usize;
        let ch = char::from(CROCKFORD_ALPHABET[sym]);
        out.push(if lowercase {
            ch.to_ascii_lowercase()
        } else {
            ch
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn round_trips_1000_random_codes() {
        for idx in 0..1000u16 {
            let port = GATE_PORT_BASE + (idx % GATE_PORT_COUNT);
            let code = RoomCode::generate(port).unwrap();
            let formatted = code.format();
            assert_eq!(formatted.len(), 24);
            assert!(formatted.starts_with("LUMI-"));
            let parsed = RoomCode::parse(&formatted).unwrap();
            assert_eq!(parsed, code);
            assert_eq!(parsed.gate_port(), port);
            assert!(parsed.random() <= RANDOM_MASK);

            let s1 = code.derive_secrets();
            let s2 = parsed.derive_secrets();
            assert_eq!(s1.network_name, s2.network_name);
            assert_eq!(s1.network_secret.expose(), s2.network_secret.expose());
            assert_eq!(s1.gate_binding, s2.gate_binding);
        }
    }

    #[test]
    fn rejects_all_single_character_substitutions() {
        let code = RoomCode::from_parts(0x0A1B_2C3D_4E5F_1234, 41512).unwrap();
        let formatted = code.format();
        let body = formatted.strip_prefix("LUMI-").unwrap().replace('-', "");
        assert_eq!(body.len(), 16);

        let bytes: Vec<u8> = body.bytes().collect();
        for pos in 0..16 {
            for &alt in CROCKFORD_ALPHABET {
                if alt == bytes[pos] {
                    continue;
                }
                let mut mutated = bytes.clone();
                mutated[pos] = alt;
                let text = String::from_utf8(mutated).unwrap();
                let err = RoomCode::parse(&text).unwrap_err();
                assert_eq!(
                    err,
                    RoomCodeError::InvalidChecksum,
                    "pos {pos} alt {} should fail checksum",
                    char::from(alt)
                );
            }
        }
    }

    #[test]
    fn rejects_all_adjacent_distinct_transpositions() {
        // 搜索一个 16 个字符里任意相邻两位都不相同的合法房间码，测满全部 15 个对调位置
        let mut chosen = None;
        for seed in 0u64..1000 {
            let random =
                (0x0123_4567_89AB_CDEF ^ seed.wrapping_mul(0x9E37_79B9_7F4A_7C15)) & RANDOM_MASK;
            let candidate =
                RoomCode::from_parts(random, GATE_PORT_BASE + (seed as u16 % GATE_PORT_COUNT))
                    .unwrap();
            let body = candidate
                .format()
                .strip_prefix("LUMI-")
                .unwrap()
                .replace('-', "");
            let chars: Vec<u8> = body.bytes().collect();
            if chars.windows(2).all(|w| w[0] != w[1]) {
                chosen = Some(chars);
                break;
            }
        }
        let chars = chosen.expect("应能找到相邻字符均不同的房间码");
        for pos in 0..15 {
            let mut swapped = chars.clone();
            swapped.swap(pos, pos + 1);
            let text = String::from_utf8(swapped).unwrap();
            let err = RoomCode::parse(&text).unwrap_err();
            assert_eq!(
                err,
                RoomCodeError::InvalidChecksum,
                "swap at {pos} must fail"
            );
        }
    }

    #[test]
    fn normalizes_case_separators_and_confusable_letters() {
        let code = RoomCode::from_parts(0x0FFF_0000_1111_2222, 41001).unwrap();
        let canonical = code.format();
        let bare = canonical.strip_prefix("LUMI-").unwrap().replace('-', "");
        let lower = format!(
            "  lumi  {}  ",
            canonical
                .strip_prefix("LUMI-")
                .unwrap()
                .to_ascii_lowercase()
        );
        assert_eq!(RoomCode::parse(&lower).unwrap(), code);
        assert_eq!(RoomCode::parse(&bare.to_ascii_lowercase()).unwrap(), code);

        // 构造含 0 与 1 的真实编码，把 0 换成 O/o、把 1 换成 I/i/L/l 验证归一
        let mut with_zero_one = None;
        for seed in 0..500u64 {
            let c = RoomCode::from_parts(seed, GATE_PORT_BASE).unwrap();
            let b = c.format().strip_prefix("LUMI-").unwrap().replace('-', "");
            if b.contains('0') && b.contains('1') {
                with_zero_one = Some((c, b));
                break;
            }
        }
        let (expected, raw_body) = with_zero_one.expect("应存在同时包含 0 和 1 的样本");
        let confused: String = raw_body
            .chars()
            .enumerate()
            .map(|(i, ch)| match ch {
                '0' => {
                    if i % 2 == 0 {
                        'O'
                    } else {
                        'o'
                    }
                }
                '1' => match i % 4 {
                    0 => 'I',
                    1 => 'i',
                    2 => 'L',
                    _ => 'l',
                },
                other => other,
            })
            .collect();
        assert_eq!(
            RoomCode::parse(&format!("lumi-{confused}")).unwrap(),
            expected
        );
    }

    #[test]
    fn rejects_invalid_format_and_bounds() {
        assert_eq!(
            RoomCode::from_parts(0, 40999).unwrap_err(),
            RoomCodeError::InvalidPort(40999)
        );
        assert_eq!(
            RoomCode::from_parts(0, 42024).unwrap_err(),
            RoomCodeError::InvalidPort(42024)
        );
        assert_eq!(
            RoomCode::from_parts(1u64 << 60, 41000).unwrap_err(),
            RoomCodeError::RandomOutOfRange
        );

        let valid = RoomCode::from_parts(42, 41000).unwrap().format();
        let body = valid.strip_prefix("LUMI-").unwrap().replace('-', "");

        assert_eq!(
            RoomCode::parse("").unwrap_err(),
            RoomCodeError::InvalidFormat
        );
        assert_eq!(
            RoomCode::parse(&body[..15]).unwrap_err(),
            RoomCodeError::InvalidFormat
        );
        assert_eq!(
            RoomCode::parse(&format!("{body}0")).unwrap_err(),
            RoomCodeError::InvalidFormat
        );
        assert_eq!(
            RoomCode::parse(&format!("LUMI-LUMI-{body}")).unwrap_err(),
            RoomCodeError::InvalidFormat
        );
        assert_eq!(
            RoomCode::parse(&format!("U{}", &body[1..])).unwrap_err(),
            RoomCodeError::InvalidFormat
        );
        assert_eq!(
            RoomCode::parse(&format!("u{}", &body[1..])).unwrap_err(),
            RoomCodeError::InvalidFormat
        );
        assert_eq!(
            RoomCode::parse(&format!("@{}", &body[1..])).unwrap_err(),
            RoomCodeError::InvalidFormat
        );
    }

    #[test]
    fn derives_isolated_redacted_secrets() {
        let a = RoomCode::from_parts(0x0234_5678_9ABC_DEF0, 41000).unwrap();
        let b = RoomCode::from_parts(0x0234_5678_9ABC_DEF1, 41000).unwrap();
        let a_other_port = RoomCode::from_parts(0x0234_5678_9ABC_DEF0, 41001).unwrap();

        let sa = a.derive_secrets();
        let sb = b.derive_secrets();
        let sa2 = a_other_port.derive_secrets();

        assert!(sa.network_name.starts_with("lumi-"));
        assert_eq!(sa.network_name.len(), 21);
        assert_eq!(sa.network_secret.expose().len(), 64);
        assert_eq!(sa.network_name, sa2.network_name);
        assert_eq!(sa.network_secret.expose(), sa2.network_secret.expose());
        assert_eq!(sa.gate_binding, sa2.gate_binding);

        assert_ne!(sa.network_name, sb.network_name);
        assert_ne!(sa.network_secret.expose(), sb.network_secret.expose());
        assert_ne!(sa.gate_binding, sb.gate_binding);

        // 三个派生域之间绝不相同
        let set: HashSet<String> = [
            sa.network_name.strip_prefix("lumi-").unwrap().to_owned(),
            sa.network_secret.expose().to_owned(),
            to_hex(sa.gate_binding.as_bytes()),
        ]
        .into_iter()
        .collect();
        assert_eq!(set.len(), 3);

        let dbg = format!("{sa:?}");
        assert!(!dbg.contains(sa.network_secret.expose()));
        assert!(!dbg.contains(&to_hex(sa.gate_binding.as_bytes())));
        assert!(dbg.contains("<redacted>"));
    }

    #[test]
    fn room_code_debug_redacts_random_and_formatted_segments() {
        let code = RoomCode::from_parts(0x0A1B_2C3D_4E5F_1234, 41512).unwrap();
        let dbg = format!("{code:?}");
        assert_eq!(dbg, "RoomCode { random: <redacted>, gate_port: 41512 }");
        assert!(!dbg.contains(&code.random().to_string()));
        let formatted = code.format();
        for segment in formatted.strip_prefix("LUMI-").unwrap().split('-') {
            assert!(!dbg.contains(segment), "Debug 泄漏了房间码分段 {segment}");
        }
    }
}
