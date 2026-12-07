//! EasyTier 启动参数构造与自定义中转节点校验（纯函数，不启动进程）。

use std::collections::HashSet;
use std::net::{Ipv4Addr, Ipv6Addr};

use lumi_foundation::redact::Secret;

/// 房主固定隧道虚拟 IPv4 地址。
pub const HOST_VIRTUAL_IP: &str = "10.126.126.1";
/// 设置允许保存的最大自定义节点数。
pub const MAX_CUSTOM_NODES: usize = 8;
/// 每次传给 `easytier-core` 的最大 `-p` 节点参数数量。
pub const MAX_PEERS_ARGS: usize = 6;
/// 单条节点地址允许的最大字节长度。
pub const MAX_NODE_URL_LEN: usize = 256;
/// 传递房间密钥的环境变量名（密钥绝不进命令行）。
pub const NETWORK_SECRET_ENV: &str = "ET_NETWORK_SECRET";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NodeUrlError {
    #[error("节点地址不能为空")]
    Empty,
    #[error("节点地址超过 256 字符上限")]
    TooLong,
    #[error("节点地址不能以连字符开头")]
    StartsWithDash,
    #[error("节点地址不能包含空白或控制字符")]
    ContainsWhitespaceOrControl,
    #[error("节点地址必须以 tcp://、udp://、ws://、wss:// 或 quic:// 开头")]
    UnsupportedScheme,
    #[error("节点地址格式不正确：{0}")]
    InvalidFormat(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EasyTierArgsError {
    #[error("RPC 监听端口不能为 0")]
    ZeroRpcPort,
    #[error("端口转发或白名单端口不能为 0")]
    ZeroGameOrGatePort,
    #[error("网络名不能为空、含空白或以连字符开头")]
    InvalidNetworkName,
    #[error("网络密钥不能为空或含控制字符")]
    InvalidNetworkSecret,
    #[error("机器编号不能为空、含空白或以连字符开头")]
    InvalidMachineId,
    #[error("节点名必须以 lumi- 开头且不含空白")]
    InvalidHostname,
}

/// 隧道连接模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TunnelMode {
    /// 默认：优先打洞直连，失败自动走中转。
    Standard,
    /// 只直连，不走中转。
    DirectOnly,
    /// 隐私模式：不开启入站监听并禁用主动 P2P。
    Privacy,
}

impl TunnelMode {
    /// 由设置开关组合得到隧道模式；同时开启时以隐私模式优先。
    pub fn from_flags(privacy_mode: bool, direct_only: bool) -> Self {
        if privacy_mode {
            Self::Privacy
        } else if direct_only {
            Self::DirectOnly
        } else {
            Self::Standard
        }
    }
}

/// 本机在联机隧道中的角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EasyTierRole {
    Host {
        gate_port: u16,
    },
    Guest {
        local_forward_port: u16,
        host_gate_port: u16,
    },
}

/// `easytier-cli` 子命令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliSubcommand {
    Peer,
    Route,
}

/// 构造 `easytier-core` 所需的纯配置输入。
#[derive(Debug, Clone)]
pub struct EasyTierLaunchConfig {
    pub role: EasyTierRole,
    pub mode: TunnelMode,
    pub network_name: String,
    pub network_secret: Secret<String>,
    pub machine_id: String,
    pub hostname: String,
    pub rpc_port: u16,
    pub custom_nodes: Vec<String>,
    pub community_nodes: Vec<String>,
}

/// 准备交给子进程的命令行参数与敏感环境变量。
#[derive(Debug, Clone)]
pub struct EasyTierCommandSpec {
    pub args: Vec<String>,
    pub env: Vec<(String, Secret<String>)>,
}

/// 校验并规范化单条中转节点地址；允许内网与回环地址。
pub fn validate_node_url(raw: &str) -> Result<String, NodeUrlError> {
    if raw.is_empty() {
        return Err(NodeUrlError::Empty);
    }
    if raw.len() > MAX_NODE_URL_LEN {
        return Err(NodeUrlError::TooLong);
    }
    if raw.starts_with('-') {
        return Err(NodeUrlError::StartsWithDash);
    }
    if raw.chars().any(|ch| ch.is_whitespace() || ch.is_control()) {
        return Err(NodeUrlError::ContainsWhitespaceOrControl);
    }

    let Some((scheme_raw, rest)) = raw.split_once("://") else {
        return Err(NodeUrlError::UnsupportedScheme);
    };
    let scheme = scheme_raw.to_ascii_lowercase();
    let allows_path = match scheme.as_str() {
        "tcp" | "udp" | "quic" => false,
        "ws" | "wss" => true,
        _ => return Err(NodeUrlError::UnsupportedScheme),
    };

    if rest.contains('@') || rest.contains('?') || rest.contains('#') {
        return Err(NodeUrlError::InvalidFormat(
            "不允许包含用户信息、查询串或锚点",
        ));
    }

    let (authority, path) = match rest.split_once('/') {
        Some((auth, tail)) => {
            if !allows_path {
                return Err(NodeUrlError::InvalidFormat("该传输协议不支持路径"));
            }
            if !tail
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~/".contains(&b))
            {
                return Err(NodeUrlError::InvalidFormat("WebSocket 路径包含非法字符"));
            }
            (auth, format!("/{tail}"))
        }
        None => (rest, String::new()),
    };

    let (host, port) = parse_host_and_port(authority)?;
    Ok(format!("{scheme}://{host}:{port}{path}"))
}

fn parse_host_and_port(authority: &str) -> Result<(String, u16), NodeUrlError> {
    if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ip_raw, after_close)) = after_open.split_once(']') else {
            return Err(NodeUrlError::InvalidFormat("IPv6 地址缺少右括号"));
        };
        let ip: Ipv6Addr = ip_raw
            .parse()
            .map_err(|_| NodeUrlError::InvalidFormat("IPv6 地址无效"))?;
        let Some(port_raw) = after_close.strip_prefix(':') else {
            return Err(NodeUrlError::InvalidFormat("缺少端口号"));
        };
        let port = parse_nonzero_port(port_raw)?;
        return Ok((format!("[{ip}]"), port));
    }

    let Some((host_raw, port_raw)) = authority.rsplit_once(':') else {
        return Err(NodeUrlError::InvalidFormat("缺少端口号"));
    };
    if host_raw.is_empty() || host_raw.contains([':', '[', ']']) {
        return Err(NodeUrlError::InvalidFormat("主机名格式无效"));
    }
    let port = parse_nonzero_port(port_raw)?;
    let norm_host = validate_host(host_raw)?;
    Ok((norm_host, port))
}

fn parse_nonzero_port(port_raw: &str) -> Result<u16, NodeUrlError> {
    if port_raw.is_empty() || !port_raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(NodeUrlError::InvalidFormat("端口号必须为数字"));
    }
    let port: u16 = port_raw
        .parse()
        .map_err(|_| NodeUrlError::InvalidFormat("端口号超出范围"))?;
    if port == 0 {
        return Err(NodeUrlError::InvalidFormat("端口号不能为 0"));
    }
    Ok(port)
}

fn validate_host(host: &str) -> Result<String, NodeUrlError> {
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return Ok(ip.to_string());
    }
    if host.len() > 253 {
        return Err(NodeUrlError::InvalidFormat("域名过长"));
    }
    let valid_labels = host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    });
    if !valid_labels {
        return Err(NodeUrlError::InvalidFormat("主机名不合法"));
    }
    Ok(host.to_ascii_lowercase())
}

/// 过滤并去重用户自定义节点列表，最多保留 8 条。
pub fn sanitize_custom_nodes(nodes: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in nodes {
        let Ok(clean) = validate_node_url(raw) else {
            continue;
        };
        if seen.insert(clean.clone()) {
            out.push(clean);
            if out.len() >= MAX_CUSTOM_NODES {
                break;
            }
        }
    }
    out
}

/// 构造 `easytier-cli` 查询状态的命令行参数。
pub fn build_cli_args(
    rpc_port: u16,
    subcommand: CliSubcommand,
) -> Result<Vec<String>, EasyTierArgsError> {
    if rpc_port == 0 {
        return Err(EasyTierArgsError::ZeroRpcPort);
    }
    let cmd = match subcommand {
        CliSubcommand::Peer => "peer",
        CliSubcommand::Route => "route",
    };
    Ok(vec![
        "--rpc-portal".to_owned(),
        format!("127.0.0.1:{rpc_port}"),
        "-o".to_owned(),
        "json".to_owned(),
        cmd.to_owned(),
    ])
}

/// 构造 `easytier-core` 启动参数与环境变量（密钥仅通过 `ET_NETWORK_SECRET` 传递）。
pub fn build_core_args(
    cfg: &EasyTierLaunchConfig,
) -> Result<EasyTierCommandSpec, EasyTierArgsError> {
    validate_launch_config(cfg)?;

    let mut args = vec![
        "--no-tun".to_owned(),
        "--network-name".to_owned(),
        cfg.network_name.clone(),
        "--private-mode".to_owned(),
        "true".to_owned(),
        "--relay-network-whitelist".to_owned(),
        cfg.network_name.clone(),
        "--encryption-algorithm".to_owned(),
        "chacha20".to_owned(),
        "--machine-id".to_owned(),
        cfg.machine_id.clone(),
        "--hostname".to_owned(),
        cfg.hostname.clone(),
        "--rpc-portal".to_owned(),
        format!("127.0.0.1:{}", cfg.rpc_port),
        "--rpc-portal-whitelist".to_owned(),
        "127.0.0.1/32".to_owned(),
    ];

    match cfg.mode {
        TunnelMode::Standard => {
            args.extend([
                "-l".to_owned(),
                "tcp://0.0.0.0:0".to_owned(),
                "-l".to_owned(),
                "udp://0.0.0.0:0".to_owned(),
            ]);
        }
        TunnelMode::DirectOnly => {
            args.extend([
                "-l".to_owned(),
                "tcp://0.0.0.0:0".to_owned(),
                "-l".to_owned(),
                "udp://0.0.0.0:0".to_owned(),
                "--p2p-only".to_owned(),
            ]);
        }
        TunnelMode::Privacy => {
            args.extend(["--disable-p2p".to_owned(), "--no-listener".to_owned()]);
        }
    }

    match cfg.role {
        EasyTierRole::Host { gate_port } => {
            args.extend([
                "-i".to_owned(),
                HOST_VIRTUAL_IP.to_owned(),
                "--tcp-whitelist".to_owned(),
                gate_port.to_string(),
                "--udp-whitelist".to_owned(),
                "0".to_owned(),
            ]);
        }
        EasyTierRole::Guest {
            local_forward_port,
            host_gate_port,
        } => {
            args.extend([
                "-d".to_owned(),
                "--tcp-whitelist".to_owned(),
                "0".to_owned(),
                "--udp-whitelist".to_owned(),
                "0".to_owned(),
                "--port-forward".to_owned(),
                format!("tcp://127.0.0.1:{local_forward_port}/{HOST_VIRTUAL_IP}:{host_gate_port}"),
            ]);
        }
    }

    let mut seen_nodes = HashSet::new();
    let mut added_nodes = 0usize;
    for raw in cfg.custom_nodes.iter().chain(cfg.community_nodes.iter()) {
        if added_nodes >= MAX_PEERS_ARGS {
            break;
        }
        let Ok(clean) = validate_node_url(raw) else {
            continue;
        };
        if seen_nodes.insert(clean.clone()) {
            args.push("-p".to_owned());
            args.push(clean);
            added_nodes += 1;
        }
    }

    Ok(EasyTierCommandSpec {
        args,
        env: vec![(NETWORK_SECRET_ENV.to_owned(), cfg.network_secret.clone())],
    })
}

fn is_safe_arg_token(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && !value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
}

fn validate_launch_config(cfg: &EasyTierLaunchConfig) -> Result<(), EasyTierArgsError> {
    if cfg.rpc_port == 0 {
        return Err(EasyTierArgsError::ZeroRpcPort);
    }
    match cfg.role {
        EasyTierRole::Host { gate_port } => {
            if gate_port == 0 {
                return Err(EasyTierArgsError::ZeroGameOrGatePort);
            }
        }
        EasyTierRole::Guest {
            local_forward_port,
            host_gate_port,
        } => {
            if local_forward_port == 0 || host_gate_port == 0 {
                return Err(EasyTierArgsError::ZeroGameOrGatePort);
            }
        }
    }
    if !is_safe_arg_token(&cfg.network_name) {
        return Err(EasyTierArgsError::InvalidNetworkName);
    }
    let secret = cfg.network_secret.expose();
    if secret.is_empty() || secret.chars().any(char::is_control) {
        return Err(EasyTierArgsError::InvalidNetworkSecret);
    }
    if !is_safe_arg_token(&cfg.machine_id) {
        return Err(EasyTierArgsError::InvalidMachineId);
    }
    if !cfg.hostname.starts_with("lumi-")
        || cfg.hostname.len() <= "lumi-".len()
        || !is_safe_arg_token(&cfg.hostname)
    {
        return Err(EasyTierArgsError::InvalidHostname);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_cfg(role: EasyTierRole, mode: TunnelMode) -> EasyTierLaunchConfig {
        EasyTierLaunchConfig {
            role,
            mode,
            network_name: "lumi-0123456789abcdef".to_owned(),
            network_secret: Secret::new("deadbeef_secret_token_never_in_args".to_owned()),
            machine_id: "11111111-2222-4333-8444-555555555555".to_owned(),
            hostname: "lumi-ab12cd34".to_owned(),
            rpc_port: 49201,
            custom_nodes: vec!["tcp://192.168.1.10:11010".to_owned()],
            community_nodes: vec![
                "tcp://10.0.0.2:11010".to_owned(),
                "udp://relay.example.net:11010".to_owned(),
            ],
        }
    }

    fn flag_values<'a>(args: &'a [String], flag: &str) -> Vec<&'a str> {
        args.windows(2)
            .filter(|w| w[0] == flag)
            .map(|w| w[1].as_str())
            .collect()
    }

    #[test]
    fn builds_host_and_guest_across_all_three_modes() {
        let host_game_port = 55432u16;
        let roles = [
            EasyTierRole::Host { gate_port: 41234 },
            EasyTierRole::Guest {
                local_forward_port: 43210,
                host_gate_port: 41234,
            },
        ];
        let modes = [
            TunnelMode::Standard,
            TunnelMode::DirectOnly,
            TunnelMode::Privacy,
        ];

        for role in roles {
            for mode in modes {
                let cfg = sample_cfg(role, mode);
                let spec = build_core_args(&cfg).unwrap();
                let args = &spec.args;

                // 密钥只走环境变量，绝不进参数
                assert!(!args.iter().any(|a| a.contains("network-secret")));
                assert!(!args.iter().any(|a| a.contains(cfg.network_secret.expose())));
                assert_eq!(spec.env.len(), 1);
                assert_eq!(spec.env[0].0, NETWORK_SECRET_ENV);
                assert_eq!(spec.env[0].1.expose(), cfg.network_secret.expose());
                assert!(!format!("{spec:?}").contains(cfg.network_secret.expose()));

                // 基础强制参数
                assert!(args.contains(&"--no-tun".to_owned()));
                assert_eq!(
                    flag_values(args, "--network-name"),
                    vec![cfg.network_name.as_str()]
                );
                assert_eq!(flag_values(args, "--private-mode"), vec!["true"]);
                assert_eq!(
                    flag_values(args, "--relay-network-whitelist"),
                    vec![cfg.network_name.as_str()]
                );
                assert_eq!(
                    flag_values(args, "--encryption-algorithm"),
                    vec!["chacha20"]
                );
                assert_eq!(
                    flag_values(args, "--machine-id"),
                    vec![cfg.machine_id.as_str()]
                );
                assert_eq!(flag_values(args, "--hostname"), vec![cfg.hostname.as_str()]);
                assert_eq!(flag_values(args, "--rpc-portal"), vec!["127.0.0.1:49201"]);
                assert_eq!(
                    flag_values(args, "--rpc-portal-whitelist"),
                    vec!["127.0.0.1/32"]
                );
                assert_eq!(flag_values(args, "--udp-whitelist"), vec!["0"]);

                // 0.0.0.0 只能出现在 -l 参数的值里
                for (idx, arg) in args.iter().enumerate() {
                    if arg.contains("0.0.0.0") {
                        assert!(
                            idx > 0 && args[idx - 1] == "-l",
                            "unexpected 0.0.0.0 in {arg}"
                        );
                    }
                }

                // 不加未开启的性能参数
                for forbidden in [
                    "--enable-kcp-proxy",
                    "--enable-quic-proxy",
                    "--multi-thread",
                    "--compression",
                    "--disable-udp-hole-punching",
                    "--disable-tcp-hole-punching",
                    "--disable-ipv6",
                ] {
                    assert!(!args.iter().any(|a| a == forbidden));
                }

                match mode {
                    TunnelMode::Standard => {
                        assert_eq!(
                            flag_values(args, "-l"),
                            vec!["tcp://0.0.0.0:0", "udp://0.0.0.0:0"]
                        );
                        assert!(!args.contains(&"--p2p-only".to_owned()));
                        assert!(!args.contains(&"--disable-p2p".to_owned()));
                        assert!(!args.contains(&"--no-listener".to_owned()));
                    }
                    TunnelMode::DirectOnly => {
                        assert_eq!(
                            flag_values(args, "-l"),
                            vec!["tcp://0.0.0.0:0", "udp://0.0.0.0:0"]
                        );
                        assert!(args.contains(&"--p2p-only".to_owned()));
                        assert!(!args.contains(&"--disable-p2p".to_owned()));
                    }
                    TunnelMode::Privacy => {
                        assert!(flag_values(args, "-l").is_empty());
                        assert!(!args.iter().any(|a| a.contains("0.0.0.0")));
                        assert!(args.contains(&"--disable-p2p".to_owned()));
                        assert!(args.contains(&"--no-listener".to_owned()));
                    }
                }

                match role {
                    EasyTierRole::Host { gate_port } => {
                        assert_eq!(flag_values(args, "-i"), vec![HOST_VIRTUAL_IP]);
                        assert_eq!(
                            flag_values(args, "--tcp-whitelist"),
                            vec![gate_port.to_string().as_str()]
                        );
                        assert!(!args.iter().any(|a| a == &host_game_port.to_string()));
                        assert!(flag_values(args, "--port-forward").is_empty());
                    }
                    EasyTierRole::Guest {
                        local_forward_port,
                        host_gate_port,
                    } => {
                        assert!(args.contains(&"-d".to_owned()));
                        assert_eq!(flag_values(args, "--tcp-whitelist"), vec!["0"]);
                        let expected_fwd = format!(
                            "tcp://127.0.0.1:{local_forward_port}/{HOST_VIRTUAL_IP}:{host_gate_port}"
                        );
                        assert_eq!(
                            flag_values(args, "--port-forward"),
                            vec![expected_fwd.as_str()]
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn builds_cli_args_and_mode_priority() {
        assert_eq!(TunnelMode::from_flags(false, false), TunnelMode::Standard);
        assert_eq!(TunnelMode::from_flags(false, true), TunnelMode::DirectOnly);
        assert_eq!(TunnelMode::from_flags(true, false), TunnelMode::Privacy);
        assert_eq!(TunnelMode::from_flags(true, true), TunnelMode::Privacy);

        assert_eq!(
            build_cli_args(51000, CliSubcommand::Peer).unwrap(),
            vec!["--rpc-portal", "127.0.0.1:51000", "-o", "json", "peer"]
        );
        assert_eq!(
            build_cli_args(51000, CliSubcommand::Route).unwrap(),
            vec!["--rpc-portal", "127.0.0.1:51000", "-o", "json", "route"]
        );
        assert_eq!(
            build_cli_args(0, CliSubcommand::Peer).unwrap_err(),
            EasyTierArgsError::ZeroRpcPort
        );
    }

    #[test]
    fn orders_custom_nodes_first_deduplicates_and_caps_at_six() {
        let mut cfg = sample_cfg(
            EasyTierRole::Host { gate_port: 41000 },
            TunnelMode::Standard,
        );
        cfg.custom_nodes = vec![
            "-bad".to_owned(),
            "tcp://192.168.1.10:11010".to_owned(),
            "ws://10.0.0.5:11011/ws".to_owned(),
            "tcp://192.168.1.10:11010".to_owned(),
            "wss://relay1.example.com:443".to_owned(),
        ];
        cfg.community_nodes = vec![
            "tcp://192.168.1.10:11010".to_owned(),
            "quic://n1.example.com:11012".to_owned(),
            "udp://n2.example.com:11010".to_owned(),
            "tcp://n3.example.com:11010".to_owned(),
            "tcp://n4.example.com:11010".to_owned(),
        ];
        let spec = build_core_args(&cfg).unwrap();
        assert_eq!(
            flag_values(&spec.args, "-p"),
            vec![
                "tcp://192.168.1.10:11010",
                "ws://10.0.0.5:11011/ws",
                "wss://relay1.example.com:443",
                "quic://n1.example.com:11012",
                "udp://n2.example.com:11010",
                "tcp://n3.example.com:11010",
            ]
        );
    }

    #[test]
    fn validates_custom_nodes_strictly_while_allowing_lan_addresses() {
        // 合法（含内网、回环、IPv6、全部 5 种允许协议）
        assert_eq!(
            validate_node_url("TCP://192.168.1.5:11010").unwrap(),
            "tcp://192.168.1.5:11010"
        );
        assert_eq!(
            validate_node_url("udp://10.0.0.1:11010").unwrap(),
            "udp://10.0.0.1:11010"
        );
        assert_eq!(
            validate_node_url("ws://127.0.0.1:11011").unwrap(),
            "ws://127.0.0.1:11011"
        );
        assert_eq!(
            validate_node_url("wss://node.example.com:443/et").unwrap(),
            "wss://node.example.com:443/et"
        );
        assert_eq!(
            validate_node_url("quic://[fd00::1]:11012").unwrap(),
            "quic://[fd00::1]:11012"
        );

        // 拒绝（注入、缺协议、不支持协议、含空白、超长、缺端口、零端口、凭证注入）
        assert!(validate_node_url("").is_err());
        assert!(validate_node_url("--private-mode").is_err());
        assert!(validate_node_url("-p").is_err());
        assert!(validate_node_url("1.2.3.4:11010").is_err());
        assert!(validate_node_url("http://example.com:80").is_err());
        assert!(validate_node_url("tcp://example.com:11010 --help").is_err());
        assert!(validate_node_url(" tcp://example.com:11010").is_err());
        assert!(validate_node_url("tcp://example.com").is_err());
        assert!(validate_node_url("tcp://example.com:0").is_err());
        assert!(validate_node_url("tcp://user@example.com:11010").is_err());
        assert!(validate_node_url("tcp://example.com:11010/path").is_err());
        let too_long = format!("tcp://{}.example.com:11010", "a".repeat(250));
        assert_eq!(
            validate_node_url(&too_long).unwrap_err(),
            NodeUrlError::TooLong
        );

        // sanitize_custom_nodes 最多保留 8 条且过滤非法与重复项
        let many: Vec<String> = (1..=12)
            .map(|i| format!("tcp://192.168.1.{i}:11010"))
            .chain(std::iter::once("bad-node".to_owned()))
            .chain(std::iter::once("tcp://192.168.1.1:11010".to_owned()))
            .collect();
        let cleaned = sanitize_custom_nodes(&many);
        assert_eq!(cleaned.len(), MAX_CUSTOM_NODES);
        assert_eq!(cleaned[0], "tcp://192.168.1.1:11010");
        assert_eq!(cleaned[7], "tcp://192.168.1.8:11010");
    }

    #[test]
    fn rejects_unsafe_launch_config_fields() {
        let base = sample_cfg(
            EasyTierRole::Host { gate_port: 41234 },
            TunnelMode::Standard,
        );

        let mut bad_rpc = base.clone();
        bad_rpc.rpc_port = 0;
        assert_eq!(
            build_core_args(&bad_rpc).unwrap_err(),
            EasyTierArgsError::ZeroRpcPort
        );

        let mut bad_port = base.clone();
        bad_port.role = EasyTierRole::Host { gate_port: 0 };
        assert_eq!(
            build_core_args(&bad_port).unwrap_err(),
            EasyTierArgsError::ZeroGameOrGatePort
        );

        let mut bad_name = base.clone();
        bad_name.network_name = "-injected".to_owned();
        assert_eq!(
            build_core_args(&bad_name).unwrap_err(),
            EasyTierArgsError::InvalidNetworkName
        );

        let mut bad_secret = base.clone();
        bad_secret.network_secret = Secret::new(String::new());
        assert_eq!(
            build_core_args(&bad_secret).unwrap_err(),
            EasyTierArgsError::InvalidNetworkSecret
        );

        let mut bad_hostname = base;
        bad_hostname.hostname = "Steve".to_owned();
        assert_eq!(
            build_core_args(&bad_hostname).unwrap_err(),
            EasyTierArgsError::InvalidHostname
        );
    }
}
