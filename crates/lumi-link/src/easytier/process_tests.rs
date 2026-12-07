use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use lumi_foundation::fs::write_json_atomic;
use lumi_foundation::redact::Secret;
use lumi_platform::process::hidden_std_command;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use super::{
    CleanupOutcome, EasyTierProcess, LOG_RING_CAPACITY, RunningRecord, cleanup_stale_process,
    running_record_path,
};
use crate::easytier::args::{EasyTierCommandSpec, NETWORK_SECRET_ENV};

const FAKE_MODE_ENV: &str = "LUMI_LINK_TEST_FAKE_CORE_MODE";
const FAKE_EXPECTED_SECRET_ENV: &str = "LUMI_LINK_TEST_EXPECTED_SECRET";

fn prepare_fake_core_binary(dir: &Path, file_name: &str) -> PathBuf {
    fs::create_dir_all(dir).expect("创建假组件目录必须成功");
    let current = std::env::current_exe().expect("获取当前测试可执行文件路径必须成功");
    let target = dir.join(file_name);
    fs::copy(&current, &target).expect("复制测试可执行文件冒充 easytier-core 必须成功");
    target
}

fn fake_core_args() -> Vec<String> {
    vec![
        "--exact".to_owned(),
        "easytier::process::tests::fake_easytier_child_entrypoint".to_owned(),
        "--nocapture".to_owned(),
        "--test-threads=1".to_owned(),
    ]
}

fn is_pid_alive(pid: u32) -> bool {
    let target = Pid::from_u32(pid);
    let mut system = System::new().expect("初始化 sysinfo System 必须成功");
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[target]),
        true,
        ProcessRefreshKind::nothing(),
    );
    system.process(target).is_some()
}

fn read_process_start_time(pid: u32) -> Option<u64> {
    let target = Pid::from_u32(pid);
    let mut system = System::new().expect("初始化 sysinfo System 必须成功");
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[target]),
        true,
        ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
    );
    system.process(target).map(|p| p.start_time())
}

#[test]
fn fake_easytier_child_entrypoint() {
    let Ok(mode) = std::env::var(FAKE_MODE_ENV) else {
        return;
    };

    if let Ok(expected_secret) = std::env::var(FAKE_EXPECTED_SECRET_ENV) {
        let cli_args: Vec<String> = std::env::args().collect();
        if cli_args.iter().any(|arg| arg.contains(&expected_secret)) {
            eprintln!("ERR_SECRET_IN_CLI_ARGS");
            std::process::exit(11);
        }
        let actual_secret = std::env::var(NETWORK_SECRET_ENV).unwrap_or_default();
        if actual_secret != expected_secret {
            eprintln!("ERR_SECRET_ENV_MISMATCH");
            std::process::exit(12);
        }
    }

    if mode == "spam_and_wait" {
        let secret = std::env::var(NETWORK_SECRET_ENV).unwrap_or_default();
        for idx in 0..249u32 {
            println!(
                "FAKE_LINE_{idx:03} --network-secret {secret} peer 203.0.113.42:11010 connected"
            );
        }
        println!("FAKE_LINE_249 FAKE_CORE_READY ET_NETWORK_SECRET={secret}");
        let _ = std::io::stdout().flush();
        for _ in 0..30u32 {
            eprintln!("STDERR_LINE_READY ET_NETWORK_SECRET={secret} peer=203.0.113.42:11010");
            let _ = std::io::stderr().flush();
            std::thread::sleep(Duration::from_millis(100));
        }
    } else if mode == "wait_only" {
        println!("FAKE_WAIT_READY");
        let _ = std::io::stdout().flush();
    }

    for _ in 0..150 {
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[tokio::test]
async fn spawn_passes_secret_via_env_redacts_200_line_ring_and_stops_cleanly() {
    let tmp = tempfile::tempdir().expect("创建临时目录必须成功");
    let component_dir = tmp.path().join("component");
    let state_dir = tmp.path().join("state");
    let exe_name = if cfg!(windows) {
        "easytier-core.exe"
    } else {
        "easytier-core"
    };
    let core_path = prepare_fake_core_binary(&component_dir, exe_name);

    let secret = "SuperSecretRoomToken9981".to_owned();
    let spec = EasyTierCommandSpec {
        args: fake_core_args(),
        env: vec![
            (NETWORK_SECRET_ENV.to_owned(), Secret::new(secret.clone())),
            (
                FAKE_MODE_ENV.to_owned(),
                Secret::new("spam_and_wait".to_owned()),
            ),
            (
                FAKE_EXPECTED_SECRET_ENV.to_owned(),
                Secret::new(secret.clone()),
            ),
        ],
    };

    let mut proc_handle = EasyTierProcess::spawn_easytier(&core_path, &spec, &state_dir)
        .await
        .expect("启动假 easytier-core 进程必须成功");
    let pid = proc_handle.pid();
    assert!(pid > 0);
    assert!(running_record_path(&state_dir).exists());

    let mut logs = Vec::new();
    for _ in 0..300 {
        logs = proc_handle.recent_logs();
        if logs
            .iter()
            .any(|line| line.contains("FAKE_CORE_READY") && line.contains("FAKE_LINE_249"))
            && logs.iter().any(|line| line.contains("STDERR_LINE_READY"))
        {
            break;
        }
        assert!(
            proc_handle
                .try_wait()
                .expect("查询子进程状态不应报错")
                .is_none(),
            "假进程意外提前退出，可能环境变量/命令行密文校验未通过"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    assert_eq!(logs.len(), LOG_RING_CAPACITY);
    assert!(
        logs.iter().any(|l| l.contains("FAKE_LINE_249")),
        "最新一行必须在缓冲中"
    );
    assert!(
        !logs.iter().any(|l| l.contains("FAKE_LINE_000")),
        "最早的第 0 行应已被 200 行环形缓冲挤出"
    );
    assert!(
        logs.iter().any(|l| l.contains("STDERR_LINE_READY")),
        "stderr 输出也必须进入缓冲"
    );
    for line in &logs {
        assert!(!line.contains(&secret), "日志不得包含明文房间密钥: {line}");
        assert!(
            !line.contains("203.0.113.42"),
            "日志不得包含公网节点 IP: {line}"
        );
    }

    proc_handle.stop().await.expect("停止进程必须成功");
    assert!(!running_record_path(&state_dir).exists());
    assert!(!is_pid_alive(pid), "stop() 返回后进程必须已经退出");
}

#[tokio::test]
async fn cleanup_kills_stale_process_inside_component_dir_only() {
    let tmp = tempfile::tempdir().expect("创建临时目录必须成功");
    let component_dir = tmp.path().join("component");
    let state_dir = tmp.path().join("state");
    let exe_name = if cfg!(windows) {
        "easytier-core.exe"
    } else {
        "easytier-core"
    };
    let core_path = prepare_fake_core_binary(&component_dir, exe_name);

    let mut cmd = hidden_std_command(&core_path);
    cmd.args(fake_core_args())
        .env(FAKE_MODE_ENV, "wait_only")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().expect("直接拉起残留假进程必须成功");
    let pid = child.id();
    tokio::time::sleep(Duration::from_millis(120)).await;

    let started_at_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0);
    let record = RunningRecord {
        pid,
        started_at_ms,
        process_start_time_secs: read_process_start_time(pid),
        program_path: core_path.clone(),
    };
    write_json_atomic(&running_record_path(&state_dir), &record)
        .expect("写入 running.json 测试记录必须成功");

    let outcome = cleanup_stale_process(&state_dir, &component_dir).await;
    let alive_after = is_pid_alive(pid);
    let _ = child.kill();
    let _ = child.wait();

    assert_eq!(
        outcome.expect("清理组件目录内残留进程不得失败"),
        CleanupOutcome::Killed { pid }
    );
    assert!(!alive_after);
    assert!(!running_record_path(&state_dir).exists());
}

#[tokio::test]
async fn cleanup_handles_missing_and_corrupt_running_records() {
    let tmp = tempfile::tempdir().expect("创建临时目录必须成功");
    let component_dir = tmp.path().join("component");
    let state_dir = tmp.path().join("state");
    fs::create_dir_all(&component_dir).expect("创建组件目录必须成功");
    fs::create_dir_all(&state_dir).expect("创建状态目录必须成功");

    let missing = cleanup_stale_process(&state_dir, &component_dir)
        .await
        .expect("无 running.json 时不应失败");
    assert_eq!(missing, CleanupOutcome::NoRecord);

    fs::write(running_record_path(&state_dir), b"{ invalid json")
        .expect("写入损坏 running.json 测试样本必须成功");
    let corrupt = cleanup_stale_process(&state_dir, &component_dir)
        .await
        .expect("损坏 running.json 应安全降级清理");
    assert_eq!(corrupt, CleanupOutcome::RemovedStaleRecord);
    assert!(!running_record_path(&state_dir).exists());
}

#[tokio::test]
async fn cleanup_never_kills_process_outside_component_dir() {
    let tmp = tempfile::tempdir().expect("创建临时目录必须成功");
    let component_dir = tmp.path().join("component");
    let outside_dir = tmp.path().join("component-evil");
    let state_dir = tmp.path().join("state");
    fs::create_dir_all(&component_dir).expect("创建组件目录必须成功");

    let exe_name = if cfg!(windows) {
        "easytier-core.exe"
    } else {
        "easytier-core"
    };
    let outside_exe = prepare_fake_core_binary(&outside_dir, exe_name);

    let mut cmd = hidden_std_command(&outside_exe);
    cmd.args(fake_core_args())
        .env(FAKE_MODE_ENV, "wait_only")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut outside_child = cmd.spawn().expect("拉起目录外假进程必须成功");
    let pid = outside_child.id();
    tokio::time::sleep(Duration::from_millis(120)).await;

    let started_at_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0);
    let record = RunningRecord {
        pid,
        started_at_ms,
        process_start_time_secs: read_process_start_time(pid),
        program_path: outside_exe.clone(),
    };
    write_json_atomic(&running_record_path(&state_dir), &record)
        .expect("写入目录外 running.json 测试记录必须成功");

    let outcome = cleanup_stale_process(&state_dir, &component_dir).await;
    let alive_after = is_pid_alive(pid);
    let _ = outside_child.kill();
    let _ = outside_child.wait();

    let outcome = outcome.expect("跳过目录外进程时清理函数应正常返回");
    assert!(
        matches!(outcome, CleanupOutcome::SkippedOutsideComponentDir { .. }),
        "必须识别并跳过组件目录外进程（包括前缀相近的 component-evil），实际结果: {outcome:?}"
    );
    assert!(alive_after, "组件目录外的进程绝不能被杀死");
    assert!(!running_record_path(&state_dir).exists());
}
