//! Mojang 会话服务器辅助（联机正版门禁）。
//!
//! 安全边界：`serverId` 由房主与访客双方随机数、房间绑定摘要及固定域标签在内部计算，
//! 对外不公开任何接受现成 `serverId` 字符串的接口，从接口层杜绝跨服中继攻击。

use lumi_foundation::hex::to_hex;
use sha1::{Digest, Sha1};

#[allow(dead_code)] // 阶段 3 由 join_link / has_joined_link 调用
const LINK_JOIN_DOMAIN: &[u8] = b"lumi-link/v1/join";

/// 把 20 字节 SHA-1 摘要按 Java 有符号大整数补码格式转为十六进制字符串（负数带 `-`，去前导 `0`）。
#[allow(dead_code)] // 阶段 3 由 join_link / has_joined_link 调用
fn mc_hex(mut digest: [u8; 20]) -> String {
    let negative = (digest[0] & 0x80) != 0;
    if negative {
        let mut carry = 1u16;
        for byte in digest.iter_mut().rev() {
            let sum = u16::from(!*byte) + carry;
            *byte = sum as u8;
            carry = sum >> 8;
        }
    }
    let hex = to_hex(&digest);
    let trimmed = hex.trim_start_matches('0');
    if trimmed.is_empty() {
        "0".to_owned()
    } else if negative {
        format!("-{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

#[allow(dead_code)] // 阶段 3 由 join_link / has_joined_link 调用
fn link_server_id_with_domain(
    domain: &[u8],
    room_binding: &[u8; 32],
    host_nonce: &[u8; 32],
    guest_nonce: &[u8; 32],
) -> String {
    let mut hasher = Sha1::new();
    hasher.update(domain);
    hasher.update(room_binding);
    hasher.update(host_nonce);
    hasher.update(guest_nonce);
    mc_hex(hasher.finalize().into())
}

/// 在模块内部计算联机认证使用的 Mojang `serverId`，禁止对外暴露自定义 `serverId` 入口。
#[allow(dead_code)] // 阶段 3 由 join_link / has_joined_link 调用
fn link_server_id(
    room_binding: &[u8; 32],
    host_nonce: &[u8; 32],
    guest_nonce: &[u8; 32],
) -> String {
    link_server_id_with_domain(LINK_JOIN_DOMAIN, room_binding, host_nonce, guest_nonce)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha1_of(text: &[u8]) -> [u8; 20] {
        Sha1::digest(text).into()
    }

    #[test]
    fn matches_known_mojang_sha1_hex_vectors() {
        assert_eq!(
            mc_hex(sha1_of(b"Notch")),
            "4ed1f46bbe04bc756bcb17c0c7ce3e4632f06a48"
        );
        assert_eq!(
            mc_hex(sha1_of(b"jeb_")),
            "-7c9d5b0044c130109a5d7b5fb5c317c02b4e28c1"
        );
        assert_eq!(
            mc_hex(sha1_of(b"simon")),
            "88e16a1019277b15d58faf0541e11910eb756f6"
        );
    }

    #[test]
    fn handles_signed_twos_complement_boundaries() {
        assert_eq!(mc_hex([0u8; 20]), "0");

        let mut one = [0u8; 20];
        one[19] = 1;
        assert_eq!(mc_hex(one), "1");

        assert_eq!(mc_hex([0xFFu8; 20]), "-1");

        let mut min_neg = [0u8; 20];
        min_neg[0] = 0x80;
        assert_eq!(mc_hex(min_neg), "-8000000000000000000000000000000000000000");
    }

    #[test]
    fn link_server_id_changes_with_domain_binding_or_either_nonce() {
        let binding = [0x11u8; 32];
        let host = [0x22u8; 32];
        let guest = [0x33u8; 32];

        let base = link_server_id(&binding, &host, &guest);
        assert!(!base.is_empty());

        let hex_body = base.strip_prefix('-').unwrap_or(&base);
        assert!((1..=40).contains(&hex_body.len()));
        assert!(
            hex_body
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );

        assert_ne!(
            link_server_id_with_domain(b"other-domain/v1/join", &binding, &host, &guest),
            base
        );

        let mut binding2 = binding;
        binding2[0] ^= 0x01;
        assert_ne!(link_server_id(&binding2, &host, &guest), base);

        let mut host2 = host;
        host2[15] ^= 0x80;
        assert_ne!(link_server_id(&binding, &host2, &guest), base);

        let mut guest2 = guest;
        guest2[31] ^= 0x01;
        assert_ne!(link_server_id(&binding, &host, &guest2), base);

        assert_eq!(link_server_id(&binding, &host, &guest), base);
    }
}
