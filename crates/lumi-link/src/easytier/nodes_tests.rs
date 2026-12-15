use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use lumi_foundation::config::LinkNodeRegion;
use lumi_net::HttpClient;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::super::args::{MAX_PEERS_ARGS, validate_node_url};
use super::{
    COMMUNITY_HEARTBEAT_URL, COMMUNITY_STATUS_PAGE_URL, CommunityNodeCache, EffectiveNodeRegion,
    FALLBACK_COMMUNITY_NODES, GLOBAL_COMMUNITY_NODES, MAX_STATUS_PAGE_BYTES, NODE_CACHE_TTL,
    NODE_FETCH_TIMEOUT, NodeFetchError, NodeProtocol, fallback_community_node_urls,
    fetch_community_nodes_from, global_community_node_urls, is_public_community_url,
    parse_community_nodes,
};

const REAL_STATUS_PAGE_CORPUS: &str =
    include_str!("../../tests/corpus/easytier-nodes/status-page.json");
const REAL_HEARTBEAT_CORPUS: &str =
    include_str!("../../tests/corpus/easytier-nodes/heartbeat.json");

fn direct_test_client() -> HttpClient {
    reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("构建测试直连 HTTP 客户端不得失败")
}

#[derive(Clone)]
struct MockResponse {
    status_line: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    chunked: bool,
    delay: Duration,
}

impl MockResponse {
    fn json_ok(body: &str) -> Self {
        Self {
            status_line: "200 OK".to_owned(),
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: body.as_bytes().to_vec(),
            chunked: false,
            delay: Duration::ZERO,
        }
    }
}

async fn spawn_mock_server(
    routes: HashMap<String, MockResponse>,
) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("绑定本地假 HTTP 端口必须成功");
    let addr = listener.local_addr().expect("读取本地监听地址必须成功");
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&hits);
    let routes = Arc::new(routes);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let routes = Arc::clone(&routes);
            let hits = Arc::clone(&hits_clone);
            tokio::spawn(async move {
                let mut req_buf = Vec::new();
                let mut tmp = [0u8; 1024];
                loop {
                    let Ok(n) = stream.read(&mut tmp).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    req_buf.extend_from_slice(&tmp[..n]);
                    if req_buf.windows(4).any(|w| w == b"\r\n\r\n") || req_buf.len() >= 16 * 1024 {
                        break;
                    }
                }

                let req_text = String::from_utf8_lossy(&req_buf);
                let path = req_text
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                hits.fetch_add(1, Ordering::SeqCst);

                let Some(resp) = routes.get(path) else {
                    let _ = stream
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                    let _ = stream.shutdown().await;
                    return;
                };

                if !resp.delay.is_zero() {
                    tokio::time::sleep(resp.delay).await;
                }

                let mut head = format!("HTTP/1.1 {}\r\n", resp.status_line);
                for (k, v) in &resp.headers {
                    head.push_str(&format!("{k}: {v}\r\n"));
                }
                if resp.chunked {
                    head.push_str("Transfer-Encoding: chunked\r\n");
                } else if !resp
                    .headers
                    .iter()
                    .any(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                {
                    head.push_str(&format!("Content-Length: {}\r\n", resp.body.len()));
                }
                head.push_str("Connection: close\r\n\r\n");

                if stream.write_all(head.as_bytes()).await.is_err() {
                    return;
                }

                if resp.chunked {
                    for chunk in resp.body.chunks(1024) {
                        let header = format!("{:x}\r\n", chunk.len());
                        if stream.write_all(header.as_bytes()).await.is_err() {
                            return;
                        }
                        if stream.write_all(chunk).await.is_err() {
                            return;
                        }
                        if stream.write_all(b"\r\n").await.is_err() {
                            return;
                        }
                    }
                    let _ = stream.write_all(b"0\r\n\r\n").await;
                } else {
                    let _ = stream.write_all(&resp.body).await;
                }
                let _ = stream.shutdown().await;
            });
        }
    });

    (format!("http://{addr}"), hits, handle)
}

#[test]
fn contract_constants_match_plan() {
    assert_eq!(
        COMMUNITY_STATUS_PAGE_URL,
        "https://info.qtet.cn/uptime/api/status-page/easytier"
    );
    assert_eq!(
        COMMUNITY_HEARTBEAT_URL,
        "https://info.qtet.cn/uptime/api/status-page/heartbeat/easytier"
    );
    assert_eq!(NODE_FETCH_TIMEOUT, Duration::from_secs(5));
    assert_eq!(MAX_STATUS_PAGE_BYTES, 256 * 1024);
    assert_eq!(NODE_CACHE_TTL, Duration::from_secs(3600));
}

#[test]
fn parse_real_corpus_extracts_exact_six_online_relay_nodes() {
    let nodes = parse_community_nodes(REAL_STATUS_PAGE_CORPUS, REAL_HEARTBEAT_CORPUS)
        .expect("解析真实社区节点样本不应失败");

    let urls: Vec<&str> = nodes.iter().map(|n| n.url.as_str()).collect();
    assert_eq!(
        urls,
        vec![
            "tcp://225284.xyz:11010",
            "tcp://easytier.weiai.org.cn:11010",
            "tcp://et1.fuis.top:11010",
            "tcp://183.230.36.171:11010",
            "udp://et.basd1.de:11010",
            "udp://us01.225284.xyz:11010",
        ]
    );

    assert_eq!(nodes[0].id, 1);
    assert_eq!(nodes[0].protocol, NodeProtocol::Tcp);
    assert_eq!(nodes[0].latency_ms, Some(147));
    assert_eq!(nodes[0].uptime_24h, Some(1.0));

    assert_eq!(nodes[4].id, 53);
    assert_eq!(nodes[4].protocol, NodeProtocol::Udp);
    assert_eq!(nodes[4].latency_ms, Some(1227));

    assert_eq!(nodes[5].id, 46);
    assert_eq!(nodes[5].protocol, NodeProtocol::Udp);
    assert_eq!(nodes[5].latency_ms, Some(45));
}

#[test]
fn parse_filters_offline_missing_heartbeat_restricted_and_invalid_urls() {
    let status_json = r#"{
        "publicGroupList": [
            {
                "id": 1,
                "name": "社区公共节点",
                "monitorList": [
                    { "id": 101, "name": "tcp://online.example.org:11010（测试 / 可中转）" },
                    { "id": 102, "name": "tcp://offline.example.org:11010（离线 / 可中转）" },
                    { "id": 103, "name": "tcp://nohb.example.org:11010（缺心跳 / 可中转）" },
                    { "id": 104, "name": "tcp://nolabel.example.org:11010（无中转字样）" },
                    { "id": 105, "name": "tcp://banned.example.org:11010（禁中转 / 可中转）" },
                    { "id": 106, "name": "tcp://limited.example.org:11010（可中转 / 限速中转）" },
                    { "id": 107, "name": "wss://ws.example.org:11010（协议不支持 / 可中转）" },
                    { "id": 108, "name": "tcp://badport.example.org:0（端口非法 / 可中转）" },
                    { "id": 109, "name": "tcp://127.0.0.1:11010（本地环回非法 / 可中转）" },
                    { "id": 110, "name": "udp://udp-ok.example.org:11010（可用 / 可中转）" },
                    { "id": 111, "name": "tcp://online.example.org:11010（重复项 / 可中转）" }
                ]
            },
            {
                "id": 2,
                "name": "社区公共web控制台",
                "monitorList": [
                    { "id": 201, "name": "[后端]tcp://web.example.org:22020（可中转）" }
                ]
            }
        ]
    }"#;

    let heartbeat_json = r#"{
        "heartbeatList": {
            "101": [ { "status": 0, "ping": 99 }, { "status": 1, "ping": 23.6 } ],
            "102": [ { "status": 1, "ping": 10 }, { "status": 0, "ping": 0 } ],
            "104": [ { "status": 1, "ping": 10 } ],
            "105": [ { "status": 1, "ping": 10 } ],
            "106": [ { "status": 1, "ping": 10 } ],
            "107": [ { "status": 1, "ping": 10 } ],
            "108": [ { "status": 1, "ping": 10 } ],
            "109": [ { "status": 1, "ping": 10 } ],
            "110": [ { "status": 1, "ping": -5 } ],
            "111": [ { "status": 1, "ping": 5 } ],
            "201": [ { "status": 1, "ping": 10 } ]
        },
        "uptimeList": {
            "101_24": 0.995
        }
    }"#;

    let nodes = parse_community_nodes(status_json, heartbeat_json).expect("解析合法 JSON 应成功");
    let urls: Vec<&str> = nodes.iter().map(|n| n.url.as_str()).collect();
    assert_eq!(
        urls,
        vec![
            "tcp://online.example.org:11010",
            "udp://udp-ok.example.org:11010",
        ]
    );
    assert_eq!(nodes[0].latency_ms, Some(24));
    assert_eq!(nodes[0].uptime_24h, Some(0.995));
    assert_eq!(nodes[1].latency_ms, None);
}

#[tokio::test]
async fn fetch_from_mock_server_and_reuse_one_hour_cache() {
    let mut routes = HashMap::new();
    routes.insert(
        "/status".to_owned(),
        MockResponse::json_ok(REAL_STATUS_PAGE_CORPUS),
    );
    routes.insert(
        "/heartbeat".to_owned(),
        MockResponse::json_ok(REAL_HEARTBEAT_CORPUS),
    );

    let (base, hits, server) = spawn_mock_server(routes).await;
    let client = direct_test_client();
    let mut cache = CommunityNodeCache::default();
    let t0 = Instant::now();

    let first = cache
        .fetch_or_cached_at(
            &client,
            &format!("{base}/status"),
            &format!("{base}/heartbeat"),
            NODE_FETCH_TIMEOUT,
            MAX_STATUS_PAGE_BYTES,
            t0,
        )
        .await
        .expect("首次拉取应成功");
    assert_eq!(first.len(), 6);
    assert_eq!(hits.load(Ordering::SeqCst), 2);

    let second = cache
        .fetch_or_cached_at(
            &client,
            &format!("{base}/status"),
            &format!("{base}/heartbeat"),
            NODE_FETCH_TIMEOUT,
            MAX_STATUS_PAGE_BYTES,
            t0 + Duration::from_secs(3599),
        )
        .await
        .expect("缓存有效期内应直接命中");
    assert_eq!(second, first);
    assert_eq!(hits.load(Ordering::SeqCst), 2);

    let third = cache
        .fetch_or_cached_at(
            &client,
            &format!("{base}/status"),
            &format!("{base}/heartbeat"),
            NODE_FETCH_TIMEOUT,
            MAX_STATUS_PAGE_BYTES,
            t0 + NODE_CACHE_TTL,
        )
        .await
        .expect("超过 1 小时 TTL 后应重新拉取");
    assert_eq!(third.len(), 6);
    assert_eq!(hits.load(Ordering::SeqCst), 4);

    server.abort();
}

#[tokio::test]
async fn fetch_rejects_oversized_content_length_and_chunked_bodies() {
    let oversized_body = vec![b'a'; MAX_STATUS_PAGE_BYTES + 1];

    let mut routes_len = HashMap::new();
    routes_len.insert(
        "/status".to_owned(),
        MockResponse {
            status_line: "200 OK".to_owned(),
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: oversized_body.clone(),
            chunked: false,
            delay: Duration::ZERO,
        },
    );
    routes_len.insert(
        "/heartbeat".to_owned(),
        MockResponse::json_ok(REAL_HEARTBEAT_CORPUS),
    );

    let (base1, _, server1) = spawn_mock_server(routes_len).await;
    let client = direct_test_client();
    let err_len = fetch_community_nodes_from(
        &client,
        &format!("{base1}/status"),
        &format!("{base1}/heartbeat"),
        NODE_FETCH_TIMEOUT,
        MAX_STATUS_PAGE_BYTES,
    )
    .await
    .expect_err("超过 256 KiB Content-Length 必须失败");
    assert!(matches!(err_len, NodeFetchError::ResponseTooLarge { .. }));
    server1.abort();

    let mut routes_chunked = HashMap::new();
    routes_chunked.insert(
        "/status".to_owned(),
        MockResponse::json_ok(REAL_STATUS_PAGE_CORPUS),
    );
    routes_chunked.insert(
        "/heartbeat".to_owned(),
        MockResponse {
            status_line: "200 OK".to_owned(),
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: oversized_body,
            chunked: true,
            delay: Duration::ZERO,
        },
    );

    let (base2, _, server2) = spawn_mock_server(routes_chunked).await;
    let err_chunked = fetch_community_nodes_from(
        &client,
        &format!("{base2}/status"),
        &format!("{base2}/heartbeat"),
        NODE_FETCH_TIMEOUT,
        MAX_STATUS_PAGE_BYTES,
    )
    .await
    .expect_err("超过 256 KiB 分块响应也必须中止失败");
    assert!(matches!(
        err_chunked,
        NodeFetchError::ResponseTooLarge { .. }
    ));
    server2.abort();
}

#[tokio::test]
async fn fetch_enforces_timeout() {
    let mut routes = HashMap::new();
    routes.insert(
        "/status".to_owned(),
        MockResponse {
            status_line: "200 OK".to_owned(),
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: REAL_STATUS_PAGE_CORPUS.as_bytes().to_vec(),
            chunked: false,
            delay: Duration::from_millis(400),
        },
    );
    routes.insert(
        "/heartbeat".to_owned(),
        MockResponse::json_ok(REAL_HEARTBEAT_CORPUS),
    );

    let (base, _, server) = spawn_mock_server(routes).await;
    let client = direct_test_client();
    let err = fetch_community_nodes_from(
        &client,
        &format!("{base}/status"),
        &format!("{base}/heartbeat"),
        Duration::from_millis(80),
        MAX_STATUS_PAGE_BYTES,
    )
    .await
    .expect_err("超时后必须返回 Timeout 错误");
    assert!(matches!(err, NodeFetchError::Timeout));
    server.abort();
}

#[tokio::test]
async fn fetch_reports_http_status_error() {
    let mut routes = HashMap::new();
    routes.insert(
        "/status".to_owned(),
        MockResponse {
            status_line: "503 Service Unavailable".to_owned(),
            headers: Vec::new(),
            body: Vec::new(),
            chunked: false,
            delay: Duration::ZERO,
        },
    );
    routes.insert(
        "/heartbeat".to_owned(),
        MockResponse::json_ok(REAL_HEARTBEAT_CORPUS),
    );

    let (base, _, server) = spawn_mock_server(routes).await;
    let client = direct_test_client();
    let err = fetch_community_nodes_from(
        &client,
        &format!("{base}/status"),
        &format!("{base}/heartbeat"),
        NODE_FETCH_TIMEOUT,
        MAX_STATUS_PAGE_BYTES,
    )
    .await
    .expect_err("HTTP 503 必须返回状态码错误");
    assert!(matches!(err, NodeFetchError::HttpStatus(503)));
    server.abort();
}

#[test]
fn fallback_community_nodes_are_valid_unique_public_and_within_cap() {
    assert!(!FALLBACK_COMMUNITY_NODES.is_empty());
    assert!(FALLBACK_COMMUNITY_NODES.len() <= MAX_PEERS_ARGS);

    let list = fallback_community_node_urls();
    assert_eq!(list.len(), FALLBACK_COMMUNITY_NODES.len());

    let mut seen = HashSet::new();
    for (raw, owned) in FALLBACK_COMMUNITY_NODES.iter().zip(list.iter()) {
        assert_eq!(raw, &owned.as_str());
        assert!(
            raw.starts_with("tcp://") || raw.starts_with("udp://"),
            "兜底节点仅允许 tcp:// 或 udp://：{raw}"
        );
        let validated = validate_node_url(raw).expect("兜底节点必须通过地址校验");
        assert_eq!(&validated, raw, "兜底节点应为规范化小写形式：{raw}");
        assert!(
            is_public_community_url(&validated),
            "兜底节点必须是公网社区地址：{raw}"
        );
        assert!(seen.insert(validated), "兜底节点存在重复项：{raw}");
    }
}

#[tokio::test]
async fn resolve_node_urls_uses_live_list_or_falls_back_without_polluting_cache() {
    let client = direct_test_client();
    let expected_fallback = fallback_community_node_urls();
    let t0 = Instant::now();

    // 1. 远端 503 失败：回退兜底列表，且失败不写入缓存
    let mut err_routes = HashMap::new();
    err_routes.insert(
        "/status".to_owned(),
        MockResponse {
            status_line: "503 Service Unavailable".to_owned(),
            headers: Vec::new(),
            body: Vec::new(),
            chunked: false,
            delay: Duration::ZERO,
        },
    );
    err_routes.insert(
        "/heartbeat".to_owned(),
        MockResponse::json_ok(REAL_HEARTBEAT_CORPUS),
    );
    let (err_base, _, err_server) = spawn_mock_server(err_routes).await;
    let mut cache = CommunityNodeCache::default();
    let fallback_on_err = cache
        .resolve_node_urls_at(
            &client,
            &format!("{err_base}/status"),
            &format!("{err_base}/heartbeat"),
            NODE_FETCH_TIMEOUT,
            MAX_STATUS_PAGE_BYTES,
            t0,
        )
        .await;
    assert_eq!(fallback_on_err, expected_fallback);
    assert!(cache.get_fresh_at(t0).is_none(), "拉取失败回退不得污染缓存");
    err_server.abort();

    // 2. 远端超时：同样回退兜底列表且不污染缓存
    let mut slow_routes = HashMap::new();
    slow_routes.insert(
        "/status".to_owned(),
        MockResponse {
            status_line: "200 OK".to_owned(),
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: REAL_STATUS_PAGE_CORPUS.as_bytes().to_vec(),
            chunked: false,
            delay: Duration::from_millis(300),
        },
    );
    slow_routes.insert(
        "/heartbeat".to_owned(),
        MockResponse::json_ok(REAL_HEARTBEAT_CORPUS),
    );
    let (slow_base, _, slow_server) = spawn_mock_server(slow_routes).await;
    let fallback_on_timeout = cache
        .resolve_node_urls_at(
            &client,
            &format!("{slow_base}/status"),
            &format!("{slow_base}/heartbeat"),
            Duration::from_millis(60),
            MAX_STATUS_PAGE_BYTES,
            t0 + Duration::from_secs(1),
        )
        .await;
    assert_eq!(fallback_on_timeout, expected_fallback);
    assert!(cache.get_fresh_at(t0 + Duration::from_secs(1)).is_none());
    slow_server.abort();

    // 3. 远端返回空在线列表：同样回退兜底列表
    let mut empty_routes = HashMap::new();
    empty_routes.insert(
        "/status".to_owned(),
        MockResponse::json_ok(r#"{"publicGroupList":[]}"#),
    );
    empty_routes.insert(
        "/heartbeat".to_owned(),
        MockResponse::json_ok(r#"{"heartbeatList":{},"uptimeList":{}}"#),
    );
    let (empty_base, _, empty_server) = spawn_mock_server(empty_routes).await;
    let mut empty_cache = CommunityNodeCache::default();
    let fallback_on_empty = empty_cache
        .resolve_node_urls_at(
            &client,
            &format!("{empty_base}/status"),
            &format!("{empty_base}/heartbeat"),
            NODE_FETCH_TIMEOUT,
            MAX_STATUS_PAGE_BYTES,
            t0,
        )
        .await;
    assert_eq!(fallback_on_empty, expected_fallback);
    empty_server.abort();

    // 4. 远端正常返回：优先采用实时拉取的社区列表并写入缓存
    let mut ok_routes = HashMap::new();
    ok_routes.insert(
        "/status".to_owned(),
        MockResponse::json_ok(REAL_STATUS_PAGE_CORPUS),
    );
    ok_routes.insert(
        "/heartbeat".to_owned(),
        MockResponse::json_ok(REAL_HEARTBEAT_CORPUS),
    );
    let (ok_base, ok_hits, ok_server) = spawn_mock_server(ok_routes).await;
    let t_live = t0 + Duration::from_secs(2);
    let live_urls = cache
        .resolve_node_urls_at(
            &client,
            &format!("{ok_base}/status"),
            &format!("{ok_base}/heartbeat"),
            NODE_FETCH_TIMEOUT,
            MAX_STATUS_PAGE_BYTES,
            t_live,
        )
        .await;
    assert_eq!(
        live_urls,
        vec![
            "tcp://225284.xyz:11010",
            "tcp://easytier.weiai.org.cn:11010",
            "tcp://et1.fuis.top:11010",
            "tcp://183.230.36.171:11010",
            "udp://et.basd1.de:11010",
            "udp://us01.225284.xyz:11010",
        ]
    );
    assert_eq!(ok_hits.load(Ordering::SeqCst), 2);
    let cached_again = cache
        .resolve_node_urls_at(
            &client,
            &format!("{ok_base}/status"),
            &format!("{ok_base}/heartbeat"),
            NODE_FETCH_TIMEOUT,
            MAX_STATUS_PAGE_BYTES,
            t_live + Duration::from_secs(60),
        )
        .await;
    assert_eq!(cached_again, live_urls);
    assert_eq!(ok_hits.load(Ordering::SeqCst), 2);
    ok_server.abort();
}

#[test]
fn global_nodes_are_valid_public_urls_without_cn_domains() {
    assert!(!GLOBAL_COMMUNITY_NODES.is_empty());
    assert!(GLOBAL_COMMUNITY_NODES.len() <= MAX_PEERS_ARGS);
    for raw in GLOBAL_COMMUNITY_NODES {
        let normalized = validate_node_url(raw).expect("国际节点格式必须合法");
        assert_eq!(normalized, *raw);
        assert!(
            is_public_community_url(&normalized),
            "国际节点必须是公网地址: {raw}"
        );
        assert!(
            !normalized.to_ascii_lowercase().contains(".cn:"),
            "国际节点池不得包含 .cn 域名: {raw}"
        );
    }
}

#[test]
fn effective_node_region_resolves_auto_and_explicit_overrides() {
    assert_eq!(
        EffectiveNodeRegion::resolve(LinkNodeRegion::Auto, "en"),
        EffectiveNodeRegion::Global
    );
    assert_eq!(
        EffectiveNodeRegion::resolve(LinkNodeRegion::Auto, "en-US"),
        EffectiveNodeRegion::Global
    );
    assert_eq!(
        EffectiveNodeRegion::resolve(LinkNodeRegion::Auto, ""),
        EffectiveNodeRegion::Global
    );
    assert_eq!(
        EffectiveNodeRegion::resolve(LinkNodeRegion::Auto, "zh-CN"),
        EffectiveNodeRegion::ChinaMainland
    );
    assert_eq!(
        EffectiveNodeRegion::resolve(LinkNodeRegion::Auto, "zh"),
        EffectiveNodeRegion::ChinaMainland
    );
    assert_eq!(
        EffectiveNodeRegion::resolve(LinkNodeRegion::Global, "zh-CN"),
        EffectiveNodeRegion::Global
    );
    assert_eq!(
        EffectiveNodeRegion::resolve(LinkNodeRegion::ChinaMainland, "en"),
        EffectiveNodeRegion::ChinaMainland
    );
}

#[tokio::test]
async fn resolve_node_urls_for_global_returns_global_list_without_network() {
    let client = direct_test_client();
    let mut cache = CommunityNodeCache::default();
    let urls = cache
        .resolve_node_urls_for_region(&client, EffectiveNodeRegion::Global)
        .await;
    assert_eq!(urls, global_community_node_urls());
    assert!(cache.get_fresh_at(Instant::now()).is_none());
}
