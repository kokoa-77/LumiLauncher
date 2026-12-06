use super::*;

fn registry() -> JobRegistry {
    JobRegistry::with_throttle(Duration::ZERO)
}

#[test]
fn same_key_cannot_run_twice_but_can_restart_after_finishing() {
    let jobs = registry();
    let first = jobs
        .start("install:a", "安装 A", ProgressUnit::Bytes)
        .unwrap();

    let err = jobs
        .start("install:a", "再装一次", ProgressUnit::Bytes)
        .unwrap_err();
    assert_eq!(
        err,
        JobError::AlreadyRunning {
            key: "install:a".into(),
            id: first.id().into()
        }
    );

    first.succeed();
    assert!(
        jobs.start("install:a", "重新安装", ProgressUnit::Bytes)
            .is_ok()
    );
}

#[test]
fn cancel_flips_token_and_reports_running_jobs_only() {
    let jobs = registry();
    let job = jobs.start("k", "t", ProgressUnit::Items).unwrap();
    let id = job.id().to_owned();

    assert!(jobs.cancel(&id));
    assert!(job.is_cancelled());
    job.cancelled();

    assert!(!jobs.cancel(&id), "已结束的任务不能再取消");
    assert!(!jobs.cancel("no-such-job"));
    assert_eq!(jobs.list()[0].state, JobState::Cancelled);
}

#[test]
fn dropping_an_unfinished_handle_marks_it_failed_and_frees_the_key() {
    let jobs = registry();
    drop(jobs.start("k", "t", ProgressUnit::Items).unwrap());

    let snapshot = &jobs.list()[0];
    assert_eq!(snapshot.state, JobState::Failed);
    assert!(snapshot.error.is_some());
    assert!(jobs.start("k", "t", ProgressUnit::Items).is_ok());
}

#[test]
fn dropping_after_cancel_request_counts_as_cancelled() {
    let jobs = registry();
    let job = jobs.start("k", "t", ProgressUnit::Items).unwrap();
    jobs.cancel(job.id());
    drop(job);
    assert_eq!(jobs.list()[0].state, JobState::Cancelled);
}

#[tokio::test]
async fn emits_start_progress_and_finish_events() {
    let jobs = registry();
    let mut rx = jobs.subscribe();

    let job = jobs.start("k", "下载", ProgressUnit::Bytes).unwrap();
    job.set_progress(50.0, Some(100.0));
    job.set_message("正在校验");
    job.fail("网络断开");

    let states: Vec<_> = (0..4).map(|_| rx.try_recv().unwrap()).collect();
    assert_eq!(states[0].state, JobState::Running);
    assert_eq!(states[1].progress.done, 50.0);
    assert_eq!(states[2].progress.message.as_deref(), Some("正在校验"));
    assert_eq!(states[3].state, JobState::Failed);
    assert_eq!(states[3].error.as_deref(), Some("网络断开"));
}

#[test]
fn progress_is_throttled_but_completion_always_emits() {
    let jobs = JobRegistry::with_throttle(Duration::from_secs(60));
    let mut rx = jobs.subscribe();
    let job = jobs.start("k", "t", ProgressUnit::Bytes).unwrap();
    let _start = rx.try_recv().unwrap();

    job.set_progress(1.0, Some(10.0)); // 第一次进度：推送
    job.set_progress(2.0, Some(10.0)); // 节流期内：不推送
    job.set_progress(3.0, Some(10.0)); // 节流期内：不推送
    job.set_progress(10.0, Some(10.0)); // 达到总量：立即推送

    assert_eq!(rx.try_recv().unwrap().progress.done, 1.0);
    assert_eq!(rx.try_recv().unwrap().progress.done, 10.0);
    assert!(rx.try_recv().is_err());
    job.succeed();
}

/// 实测：检查 3998 个文件时每个文件都报一次「x/3998」，不能每次都推送
#[test]
fn progress_details_are_throttled_with_the_progress() {
    let jobs = JobRegistry::with_throttle(Duration::from_secs(60));
    let mut rx = jobs.subscribe();
    let job = jobs.start("k", "t", ProgressUnit::Bytes).unwrap();
    let _start = rx.try_recv().unwrap();

    for i in 1..=500 {
        job.set_progress_detail(f64::from(i), Some(1000.0), format!("检查游戏文件 {i}/1000"));
    }
    assert_eq!(
        rx.try_recv().unwrap().progress.message.as_deref(),
        Some("检查游戏文件 1/1000")
    );
    assert!(rx.try_recv().is_err(), "节流期内的 499 次更新都不推送");
    let latest = jobs.list().into_iter().find(|j| j.key == "k").unwrap();
    assert_eq!(
        latest.progress.message.as_deref(),
        Some("检查游戏文件 500/1000"),
        "但最新值已记下"
    );
    job.succeed();
}

#[test]
fn running_jobs_are_listed_before_finished_ones_and_history_is_bounded() {
    let jobs = registry();
    for i in 0..(MAX_HISTORY + 5) {
        jobs.start(format!("done:{i}"), "t", ProgressUnit::Items)
            .unwrap()
            .succeed();
    }
    let _running = jobs.start("live", "进行中", ProgressUnit::Items).unwrap();

    let list = jobs.list();
    assert_eq!(list.len(), MAX_HISTORY + 1);
    assert_eq!(list[0].key, "live");

    jobs.clear_finished();
    assert_eq!(jobs.list().len(), 1);
}

#[test]
fn speed_and_eta_come_from_the_last_few_seconds() {
    let mut rate = Rate::default();
    let t0 = Instant::now();
    assert_eq!(rate.sample(t0, 0.0, Some(1000.0)), (None, None));
    assert_eq!(
        rate.sample(t0 + Duration::from_millis(200), 50.0, Some(950.0)),
        (None, None),
        "不到 0.3 秒先不报"
    );
    let (speed, eta) = rate.sample(t0 + Duration::from_secs(2), 200.0, Some(800.0));
    assert_eq!(speed, Some(100.0));
    assert_eq!(eta, Some(8.0));

    // 很久以后速度变快：只看最近 5 秒
    rate.sample(t0 + Duration::from_secs(10), 300.0, Some(700.0));
    let (speed, _) = rate.sample(t0 + Duration::from_secs(12), 700.0, Some(300.0));
    assert_eq!(speed, Some(200.0), "起点是 10 秒那次");

    // 进度往回走（重试退回已计的字节）：重新开始算
    assert_eq!(
        rate.sample(t0 + Duration::from_secs(13), 600.0, Some(400.0)),
        (None, None)
    );
    // 没在动：不报 0 B/s，也不报剩余时间
    rate.sample(t0 + Duration::from_secs(20), 600.0, Some(400.0));
    assert_eq!(
        rate.sample(t0 + Duration::from_secs(22), 600.0, Some(400.0)),
        (None, None)
    );
}

/// 实测：本地已经有的文件直接跳过，完成量一下涨很多，速度不能跟着算（跑出过 163 MB/s）；
/// 剩余时间反过来要按完成量算（只按网络速度算时，开头报过「还剩 9 小时」）
#[test]
fn download_speed_counts_only_network_bytes() {
    let jobs = registry();
    let job = jobs.start("k", "t", ProgressUnit::Bytes).unwrap();
    job.set_download_progress(0.0, Some(1000.0), 0.0, 0, "下载 0/10");
    std::thread::sleep(Duration::from_millis(900));
    // 一下跳过了 900 字节的已有文件，网络只收了 9 字节
    job.set_download_progress(909.0, Some(1000.0), 9.0, 0, "下载 9/10");
    let snapshot = &jobs.list()[0];
    let speed = snapshot.speed.unwrap();
    assert!(speed < 20.0, "速度只算网络收到的：{speed}");
    assert!(
        snapshot.eta.unwrap() < 1.0,
        "剩余时间按完成量算：一秒涨了 909，剩 91 很快就好"
    );
    job.succeed();
}

/// 备用地址重试次数：每一步的下载各自从 0 数，任务上记的是加起来的
#[test]
fn fallbacks_add_up_across_steps() {
    let jobs = registry();
    let job = jobs.start("k", "t", ProgressUnit::Bytes).unwrap();
    job.set_step("下载加载器依赖");
    job.set_download_progress(1.0, Some(9.0), 1.0, 2, "1/9");
    job.set_download_progress(2.0, Some(9.0), 2.0, 3, "2/9");
    job.set_step("补全游戏文件");
    job.set_download_progress(1.0, Some(9.0), 1.0, 4, "1/9");
    let snapshot = &jobs.list()[0];
    assert_eq!(snapshot.fallbacks, 7);
    job.succeed();
}

#[test]
fn steps_are_recorded_once_and_reset_the_speed() {
    let jobs = registry();
    let job = jobs.start("k", "t", ProgressUnit::Bytes).unwrap();
    job.set_step("下载整合包");
    job.set_step("下载整合包");
    job.set_message("检查整合包");
    job.set_step("下载整合包文件");
    let steps: Vec<String> = jobs.list()[0]
        .steps
        .iter()
        .map(|s| s.label.clone())
        .collect();
    assert_eq!(steps, ["下载整合包", "检查整合包", "下载整合包文件"]);

    for i in 0..(MAX_STEPS + 10) {
        job.set_message(format!("安装加载器 {i}"));
    }
    let steps = &jobs.list()[0].steps;
    assert_eq!(steps.len(), MAX_STEPS, "只留最后这些步");
    assert_eq!(
        steps.last().map(|s| s.label.as_str()),
        Some(format!("安装加载器 {}", MAX_STEPS + 9).as_str())
    );
    job.succeed();
}

fn history_registry(path: &std::path::Path) -> JobRegistry {
    JobRegistry::with_history_sync(path.to_path_buf())
}

/// 真的开后台线程写：过一会儿文件里就有
#[test]
fn background_writer_saves_the_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("jobs-history.json");
    let jobs = JobRegistry::with_history(path.clone());
    jobs.start("k", "安装", ProgressUnit::Items)
        .unwrap()
        .succeed();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let saved = read_json::<RawHistory>(&path).ok().flatten();
        if saved.is_some_and(|f| {
            f.jobs
                .first()
                .is_some_and(|s| s["job"]["state"] == "succeeded")
        }) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("5 秒内后台线程没写历史");
}

#[test]
fn history_survives_a_restart_with_retry_recipes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("jobs-history.json");
    let failed_id = {
        let jobs = history_registry(&path);
        let job = jobs
            .start_with(
                "content:a:x",
                "安装 X",
                ProgressUnit::Bytes,
                JobMeta {
                    source: JobSource::Modrinth,
                    instance_id: Some("a".to_owned()),
                    retry: Some(serde_json::json!({ "kind": "content" })),
                    ..JobMeta::default()
                },
            )
            .unwrap();
        job.set_step("下载文件");
        let id = job.id().to_owned();
        job.fail("网络断开");
        jobs.start_with(
            "launch:a",
            "准备启动",
            ProgressUnit::Bytes,
            JobMeta {
                transient: true,
                ..JobMeta::default()
            },
        )
        .unwrap()
        .succeed();
        jobs.save_now();
        id
    };

    let jobs = history_registry(&path);
    assert!(jobs.list().is_empty(), "以前的不算这次的任务");
    let history = jobs.history();
    assert_eq!(history.len(), 1, "启动前的准备不进历史");
    let job = &history[0];
    assert_eq!(job.id, failed_id);
    assert_eq!(job.source, JobSource::Modrinth);
    assert_eq!(job.instance_id.as_deref(), Some("a"));
    assert_eq!(job.steps[0].label, "下载文件");
    assert!(job.retryable);
    let (_, retry) = jobs.find(&failed_id).unwrap();
    assert_eq!(retry, Some(serde_json::json!({ "kind": "content" })));

    assert!(jobs.remove(&failed_id));
    assert!(jobs.history().is_empty());
}

#[test]
fn jobs_still_running_at_exit_come_back_as_interrupted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("jobs-history.json");
    {
        let jobs = history_registry(&path);
        let job = jobs.start("k", "新建实例", ProgressUnit::Bytes).unwrap();
        job.set_progress(10.0, Some(100.0));
        jobs.save_now();
        // 启动器被关掉：任务没机会收尾
        std::mem::forget(job);
    }
    let jobs = history_registry(&path);
    let job = &jobs.history()[0];
    assert_eq!(job.state, JobState::Interrupted);
    assert!(job.finished_at.is_some());
}

#[test]
fn clearing_forgets_old_history_but_keeps_running_jobs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("jobs-history.json");
    {
        let jobs = history_registry(&path);
        jobs.start("old", "以前的", ProgressUnit::Items)
            .unwrap()
            .succeed();
        jobs.save_now();
    }
    let jobs = history_registry(&path);
    let _running = jobs.start("live", "进行中", ProgressUnit::Items).unwrap();
    jobs.clear_finished();
    jobs.save_now();
    let history = jobs.history();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].key, "live");
    drop(_running);

    let reopened = history_registry(&path);
    assert_eq!(reopened.history().len(), 1, "清掉的不会再从文件里回来");
}

#[test]
fn one_bad_entry_does_not_lose_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("jobs-history.json");
    {
        let jobs = history_registry(&path);
        jobs.start("ok", "好的那条", ProgressUnit::Items)
            .unwrap()
            .succeed();
        jobs.save_now();
    }
    let mut raw: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    raw["jobs"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({ "job": { "id": "坏的", "title": "少字段" } }));
    std::fs::write(&path, raw.to_string()).unwrap();
    let history = history_registry(&path).history();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].title, "好的那条");
}

#[test]
fn broken_history_file_starts_empty() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("jobs-history.json");
    std::fs::write(&path, "{ 坏了").unwrap();
    assert!(history_registry(&path).history().is_empty());
}

#[tokio::test]
async fn pause_resume_and_cancel_while_paused_work_cleanly() {
    let jobs = registry();
    let job = jobs
        .start("k-pause", "测试暂停", ProgressUnit::Bytes)
        .unwrap();
    let id = job.id().to_owned();
    let ctrl = job.pause_control();

    assert!(jobs.pause(&id));
    assert!(ctrl.is_paused());
    assert_eq!(jobs.list()[0].state, JobState::Paused);
    assert!(jobs.has_active_jobs());

    assert!(jobs.resume(&id));
    assert!(!ctrl.is_paused());
    assert_eq!(jobs.list()[0].state, JobState::Running);

    assert!(jobs.pause(&id));
    let token = job.cancel_token();
    let waiter = tokio::spawn(async move { ctrl.wait_resumed(&token).await });
    assert!(jobs.cancel(&id));
    assert!(!waiter.await.unwrap());
    job.cancelled();
}

#[test]
fn shutdown_marks_a_hung_job_interrupted_and_writes_the_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("jobs-history.json");
    let jobs = history_registry(&path);
    let hung = jobs
        .start("modpack-import:file:x", "导入整合包", ProgressUnit::Bytes)
        .unwrap();
    hung.set_step("补全游戏文件");
    std::thread::sleep(Duration::from_millis(30));

    let before = now_millis() as f64;
    jobs.shutdown(Duration::from_millis(100));

    assert!(hung.is_cancelled(), "关闭时先取消进行中的任务");
    let saved = read_json::<RawHistory>(&path).unwrap().unwrap();
    let job = &saved.jobs[0]["job"];
    assert_eq!(job["state"], "interrupted");
    assert!(
        job["finishedAt"].as_f64().unwrap() >= before,
        "结束时间记关闭的时刻，不是最后一步的开始时间"
    );
    // 下次启动读出来也是「已中断」，耗时是真的耗时
    let reopened = history_registry(&path);
    let restored = &reopened.history()[0];
    assert_eq!(restored.state, JobState::Interrupted);
    assert!(restored.finished_at.unwrap() - restored.started_at >= 30.0);
    drop(hung);
}

#[test]
fn handle_dropped_while_closing_is_interrupted_not_failed() {
    let jobs = registry();
    let job = jobs.start("k", "t", ProgressUnit::Items).unwrap();
    let token = job.cancel_token();
    // 模拟任务被取消后 future 被丢弃：句柄没结束就析构
    let worker = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(token.cancelled());
        drop(job);
    });

    let started = Instant::now();
    jobs.shutdown(Duration::from_secs(5));
    worker.join().unwrap();

    assert!(
        started.elapsed() < Duration::from_secs(2),
        "任务自己结束就不用等满超时"
    );
    let snapshot = &jobs.list()[0];
    assert_eq!(snapshot.state, JobState::Interrupted);
    assert!(snapshot.error.is_none(), "不记「任务意外中断」那条失败");
}
