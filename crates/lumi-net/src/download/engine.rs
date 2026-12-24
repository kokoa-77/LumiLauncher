//! 共享下载引擎：HTTP 客户端分片、网络许可池、磁盘画像与代理热刷新。

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadPriority {
    Interactive,
    Batch,
}

/// 全局下载引擎单例：统一托管网络/磁盘/内存资源预算、令牌桶限速、遥测、指纹记忆、本地水合与三池 HTTP 客户端。
pub struct DownloadEngine {
    bundle: RwLock<ClientBundle>,
    user_proxy: RwLock<ProxySettings>,
    runtime_cfg: RwLock<DownloadSettings>,
    doh: Arc<Doh>,
    proxy_watcher: Arc<ProxyWatcher>,
    net_total: RwLock<Arc<Semaphore>>,
    net_batch: RwLock<Arc<Semaphore>>,
    disk_pool: RwLock<(Arc<Semaphore>, u32)>,
    max_net_permits: AtomicU32,
    disk_ewma_ms: Mutex<f64>,
    last_backpressure_event: Mutex<Option<Instant>>,
    pub(super) mem_budget: Arc<Semaphore>,
    path_locks: Mutex<HashMap<PathBuf, Weak<AsyncMutex<()>>>>,
    throttle: Arc<TokenBucket>,
    metrics: Arc<TransferMetricsHub>,
    disk_detector: Arc<DiskMediaDetector>,
    profiles: Arc<NetworkProfileStore>,
    hydrator: Arc<dyn Hydrator>,
    edge_optimizer: Arc<OfficialEdgeOptimizer>,
    game_root: RwLock<PathBuf>,
    metered: AtomicBool,
    h2_shard_rr: AtomicUsize,
    pub(super) tail_hedges_launched: AtomicU32,
    pub(super) tail_hedges_won: AtomicU32,
    #[cfg(test)]
    pub(super) tail_hedge_delay_override: Mutex<Option<Duration>>,
}

impl DownloadEngine {
    pub fn new(
        doh: Arc<Doh>,
        proxy_watcher: Arc<ProxyWatcher>,
        proxy: &ProxySettings,
    ) -> Result<Self, HttpError> {
        let snap = proxy_watcher.snapshot();
        let bundle = ClientBundle::build(doh.clone(), proxy, Some(&snap))?;
        let cfg = DownloadSettings {
            proxy: proxy.clone(),
            ..DownloadSettings::default()
        };
        Ok(Self {
            bundle: RwLock::new(bundle),
            user_proxy: RwLock::new(proxy.clone()),
            runtime_cfg: RwLock::new(cfg),
            doh,
            proxy_watcher,
            net_total: RwLock::new(Arc::new(Semaphore::new(DEFAULT_NET_SLOTS))),
            net_batch: RwLock::new(Arc::new(Semaphore::new(BATCH_NET_SLOTS))),
            disk_pool: RwLock::new((
                Arc::new(Semaphore::new(
                    usize::try_from(DISK_PERMIT_POOL).unwrap_or(12),
                )),
                DISK_PERMIT_POOL,
            )),
            max_net_permits: AtomicU32::new(DEFAULT_NET_SLOTS as u32),
            disk_ewma_ms: Mutex::new(5.0),
            last_backpressure_event: Mutex::new(None),
            mem_budget: Arc::new(Semaphore::new(MEM_BUDGET_MIB)),
            path_locks: Mutex::new(HashMap::new()),
            throttle: Arc::new(TokenBucket::new(0)),
            metrics: Arc::new(TransferMetricsHub::new()),
            disk_detector: Arc::new(DiskMediaDetector::new()),
            profiles: Arc::new(NetworkProfileStore::in_memory()),
            hydrator: Arc::new(NoopHydrator),
            edge_optimizer: Arc::new(OfficialEdgeOptimizer::new()),
            game_root: RwLock::new(std::env::temp_dir()),
            metered: AtomicBool::new(false),
            h2_shard_rr: AtomicUsize::new(0),
            tail_hedges_launched: AtomicU32::new(0),
            tail_hedges_won: AtomicU32::new(0),
            #[cfg(test)]
            tail_hedge_delay_override: Mutex::new(None),
        })
    }

    pub fn new_with_hydrator(
        doh: Arc<Doh>,
        proxy_watcher: Arc<ProxyWatcher>,
        proxy: &ProxySettings,
        data_dir: PathBuf,
        game_root: PathBuf,
        hydrator: Arc<dyn Hydrator>,
    ) -> Result<Self, HttpError> {
        let snap = proxy_watcher.snapshot();
        let bundle = ClientBundle::build(doh.clone(), proxy, Some(&snap))?;
        let cfg = DownloadSettings {
            proxy: proxy.clone(),
            ..DownloadSettings::default()
        };
        Ok(Self {
            bundle: RwLock::new(bundle),
            user_proxy: RwLock::new(proxy.clone()),
            runtime_cfg: RwLock::new(cfg),
            doh,
            proxy_watcher,
            net_total: RwLock::new(Arc::new(Semaphore::new(DEFAULT_NET_SLOTS))),
            net_batch: RwLock::new(Arc::new(Semaphore::new(BATCH_NET_SLOTS))),
            disk_pool: RwLock::new((
                Arc::new(Semaphore::new(
                    usize::try_from(DISK_PERMIT_POOL).unwrap_or(12),
                )),
                DISK_PERMIT_POOL,
            )),
            max_net_permits: AtomicU32::new(DEFAULT_NET_SLOTS as u32),
            disk_ewma_ms: Mutex::new(5.0),
            last_backpressure_event: Mutex::new(None),
            mem_budget: Arc::new(Semaphore::new(MEM_BUDGET_MIB)),
            path_locks: Mutex::new(HashMap::new()),
            throttle: Arc::new(TokenBucket::new(0)),
            metrics: Arc::new(TransferMetricsHub::new()),
            disk_detector: Arc::new(DiskMediaDetector::new()),
            profiles: Arc::new(NetworkProfileStore::open(
                data_dir.join("network-profiles.json"),
            )),
            hydrator,
            edge_optimizer: Arc::new(OfficialEdgeOptimizer::new()),
            game_root: RwLock::new(game_root),
            metered: AtomicBool::new(false),
            h2_shard_rr: AtomicUsize::new(0),
            tail_hedges_launched: AtomicU32::new(0),
            tail_hedges_won: AtomicU32::new(0),
            #[cfg(test)]
            tail_hedge_delay_override: Mutex::new(None),
        })
    }

    /// 热应用设置页更改的下载/限速/并发/分段/写入/DoH 参数。
    pub fn apply_settings(&self, cfg: &DownloadSettings) {
        self.doh.set_enabled(cfg.doh_enabled);
        self.doh.set_custom_url(cfg.custom_doh_url.clone());

        let new_net = match cfg.concurrency_mode {
            ConcurrencyMode::Auto => DEFAULT_NET_SLOTS as u32,
            ConcurrencyMode::Manual => cfg.max_concurrency.clamp(1, 128),
        };
        if self.max_net_permits.swap(new_net, Ordering::AcqRel) != new_net {
            let total = usize::try_from(new_net).unwrap_or(DEFAULT_NET_SLOTS).max(1);
            let reserved = total.min(4).max(total / 4);
            let batch = total.saturating_sub(reserved).max(1);
            *self.net_total.write().unwrap_or_else(|e| e.into_inner()) =
                Arc::new(Semaphore::new(total));
            *self.net_batch.write().unwrap_or_else(|e| e.into_inner()) =
                Arc::new(Semaphore::new(batch));
        }

        let disk_kind = self.disk_kind_for_game_root();
        let new_disk = match cfg.disk_write_mode {
            DiskWriteMode::Auto => match disk_kind {
                DiskMediaKind::Ssd => 12,
                DiskMediaKind::Hdd => 4,
                DiskMediaKind::Unknown => 10,
            },
            DiskWriteMode::Manual => u32::from(cfg.max_disk_writers.clamp(1, 32)),
        };
        {
            let mut pool = self.disk_pool.write().unwrap_or_else(|e| e.into_inner());
            if pool.1 != new_disk {
                *pool = (
                    Arc::new(Semaphore::new(
                        usize::try_from(new_disk).unwrap_or(12).max(1),
                    )),
                    new_disk,
                );
            }
        }

        *self.runtime_cfg.write().unwrap_or_else(|e| e.into_inner()) = cfg.clone();
        self.sync_effective_speed_limit();
    }

    pub fn set_metered(&self, metered: bool) {
        let changed = self.metered.swap(metered, Ordering::AcqRel) != metered;
        self.doh.set_metered(metered);
        if changed {
            self.sync_effective_speed_limit();
        }
    }

    pub fn is_metered(&self) -> bool {
        self.metered.load(Ordering::Acquire)
    }

    pub fn set_game_root(&self, game_root: PathBuf, external_roots: Vec<PathBuf>) {
        *self.game_root.write().unwrap_or_else(|e| e.into_inner()) = game_root.clone();
        self.hydrator.set_roots(game_root, external_roots);
        let cfg = self.settings_snapshot();
        self.apply_settings(&cfg);
    }

    pub fn set_external_roots(&self, external_roots: Vec<PathBuf>) {
        self.hydrator.set_external_roots(external_roots);
    }

    pub fn settings_snapshot(&self) -> DownloadSettings {
        self.runtime_cfg
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn effective_speed_limit_kib(&self) -> u32 {
        let cfg = self.runtime_cfg.read().unwrap_or_else(|e| e.into_inner());
        let user = cfg.speed_limit_kib_per_sec;
        if self.is_metered() && cfg.metered_policy == MeteredPolicy::Throttle {
            let metered_lim = cfg.metered_speed_limit_kib_per_sec.max(128);
            if user == 0 {
                metered_lim
            } else {
                user.min(metered_lim)
            }
        } else {
            user
        }
    }

    pub(super) fn sync_effective_speed_limit(&self) {
        self.throttle
            .set_limit_kib(self.effective_speed_limit_kib());
    }

    pub fn local_reuse_enabled(&self) -> bool {
        self.runtime_cfg
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .local_reuse_enabled
    }

    pub fn throttle(&self) -> &Arc<TokenBucket> {
        &self.throttle
    }

    pub fn metrics(&self) -> &Arc<TransferMetricsHub> {
        &self.metrics
    }

    pub fn profiles(&self) -> &Arc<NetworkProfileStore> {
        &self.profiles
    }

    pub fn hydrator(&self) -> &Arc<dyn Hydrator> {
        &self.hydrator
    }

    pub fn edge_optimizer(&self) -> &Arc<OfficialEdgeOptimizer> {
        &self.edge_optimizer
    }

    pub fn tail_hedges_launched(&self) -> u32 {
        self.tail_hedges_launched.load(Ordering::Acquire)
    }

    pub fn tail_hedges_won(&self) -> u32 {
        self.tail_hedges_won.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub fn set_tail_hedge_delay_override(&self, delay: Option<Duration>) {
        *self
            .tail_hedge_delay_override
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = delay;
    }

    pub fn max_net_permits(&self) -> u32 {
        self.max_net_permits.load(Ordering::Acquire)
    }

    pub(crate) fn net_total_sem(&self) -> Arc<Semaphore> {
        self.net_total
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn net_batch_sem(&self) -> Arc<Semaphore> {
        self.net_batch
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn is_proxied_env(&self) -> bool {
        let proxy = self
            .user_proxy
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        self.proxy_watcher.is_proxied_env(&proxy, &self.doh)
    }

    pub fn disk_kind_for_path(&self, path: &Path) -> DiskMediaKind {
        self.disk_detector.detect(path)
    }

    pub fn disk_kind_for_game_root(&self) -> DiskMediaKind {
        let root = self
            .game_root
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        self.disk_detector.detect(&root)
    }

    pub fn disk_ewma_ms(&self) -> f64 {
        *self.disk_ewma_ms.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn runtime_metrics(&self) -> TransferMetrics {
        let proxy = self
            .user_proxy
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let snap = self.proxy_watcher.snapshot();
        let tun_active = self.doh.is_tun_active();
        let (route_kind, route_label) = match proxy.mode {
            ProxyMode::Direct => {
                if tun_active {
                    (ActiveRouteKind::TunFakeIp, "TUN 代理接管".to_owned())
                } else {
                    (ActiveRouteKind::Direct, "直连".to_owned())
                }
            }
            ProxyMode::Custom => (
                ActiveRouteKind::CustomProxy,
                format!("自定义代理 :{}", proxy.port),
            ),
            ProxyMode::System => {
                if snap.enabled {
                    (ActiveRouteKind::SystemProxy, "系统代理".to_owned())
                } else if tun_active {
                    (ActiveRouteKind::TunFakeIp, "TUN 代理接管".to_owned())
                } else if snap.has_pac_only() {
                    (
                        ActiveRouteKind::Direct,
                        "直连（检测到系统 PAC，暂不支持自动脚本）".to_owned(),
                    )
                } else {
                    (ActiveRouteKind::Direct, "直连".to_owned())
                }
            }
        };

        let metered = self.is_metered();
        let cfg = self.settings_snapshot();
        let metered_throttled = metered && cfg.metered_policy == MeteredPolicy::Throttle;
        let limit_kib = self.effective_speed_limit_kib();
        let disk_kind = self.disk_kind_for_game_root();
        let disk_limit = self.disk_pool.read().unwrap_or_else(|e| e.into_inner()).1;
        let disk_ewma = self.disk_ewma_ms();
        let epoch = u32::try_from(self.proxy_watcher.epoch()).unwrap_or(u32::MAX);

        self.metrics.snapshot(
            route_kind,
            route_label,
            epoch,
            self.max_net_permits(),
            disk_kind,
            disk_limit,
            disk_ewma,
            metered,
            metered_throttled,
            limit_kib,
            self.doh.best_provider_summary(),
        )
    }

    /// 代理设置或系统网络代际变化时热重建全部三池客户端，返回兼容主 `Client`。
    pub fn rebuild_clients(
        &self,
        proxy: &ProxySettings,
        sys_snap: Option<&SystemProxySnapshot>,
    ) -> Result<Client, HttpError> {
        let bundle = ClientBundle::build(self.doh.clone(), proxy, sys_snap)?;
        let h2 = bundle.h2_small.clone();
        *self.user_proxy.write().unwrap_or_else(|e| e.into_inner()) = proxy.clone();
        *self.bundle.write().unwrap_or_else(|e| e.into_inner()) = bundle;
        self.edge_optimizer.on_network_epoch_change();
        Ok(h2)
    }

    /// 沿用当前代理配置热重建三池 HTTP 客户端（丢弃卡死/半开连接，保留 DoH 主机避让冷却表）。
    pub fn reset_pools(&self) -> Result<Client, HttpError> {
        let proxy = self
            .user_proxy
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let snap = self.proxy_watcher.snapshot();
        self.rebuild_clients(&proxy, Some(&snap))
    }

    /// 这次请求实际有没有走代理（错误归因用）：跟随系统但系统没开代理时算直连。
    pub fn effective_proxy_mode(&self) -> lumi_foundation::config::ProxyMode {
        let mode = self
            .user_proxy
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .mode;
        crate::proxy_watch::effective_proxy_mode(mode, &self.proxy_watcher.snapshot())
    }

    /// 建连失败时 0ms 现场复查一次系统代理（不等后台轮询），若代理刚开/刚关立刻热重建三池。
    pub fn refresh_proxy_if_changed(&self) -> Option<Client> {
        let proxy = self
            .user_proxy
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let (epoch, snap, woke) = self.proxy_watcher.poll(&proxy)?;
        tracing::info!(
            epoch,
            woke,
            sys_enabled = snap.enabled,
            "建连失败触发即时代理复查：检测到网络变更，立即热重建连接池"
        );
        self.metrics.push_event(
            TransferMetricEventKind::RouteSwitched,
            "检测到系统代理/网络变化，已热切换连接池",
        );
        let _ = self.doh.sync_proxy_with_snapshot(&proxy, Some(&snap));
        self.doh.on_network_epoch_change();
        self.rebuild_clients(&proxy, Some(&snap)).ok()
    }

    pub fn h2_client(&self) -> Client {
        self.bundle
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .h2_small
            .clone()
    }

    pub fn next_h2_shard(&self) -> usize {
        self.h2_shard_rr.fetch_add(1, Ordering::Relaxed)
    }

    pub fn bundle(&self) -> ClientBundle {
        self.bundle
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn doh(&self) -> &Arc<Doh> {
        &self.doh
    }

    pub fn proxy_watcher(&self) -> &Arc<ProxyWatcher> {
        &self.proxy_watcher
    }

    pub(crate) async fn acquire_net(
        &self,
        priority: DownloadPriority,
        cancel: &CancellationToken,
    ) -> Option<NetPermit> {
        let batch_sem = self.net_batch_sem();
        let total_sem = self.net_total_sem();
        let batch_permit = if priority == DownloadPriority::Batch {
            tokio::select! {
                res = batch_sem.acquire_owned() => Some(res.ok()?),
                () = cancel.cancelled() => return None,
            }
        } else {
            None
        };
        let total_permit = tokio::select! {
            res = total_sem.acquire_owned() => res.ok()?,
            () = cancel.cancelled() => return None,
        };
        Some(NetPermit {
            _batch: batch_permit,
            _total: total_permit,
        })
    }

    pub(crate) fn try_acquire_net(&self, priority: DownloadPriority) -> Option<NetPermit> {
        let batch_permit = if priority == DownloadPriority::Batch {
            Some(self.net_batch_sem().try_acquire_owned().ok()?)
        } else {
            None
        };
        let total_permit = self.net_total_sem().try_acquire_owned().ok()?;
        Some(NetPermit {
            _batch: batch_permit,
            _total: total_permit,
        })
    }

    pub(crate) async fn acquire_disk(
        &self,
        cancel: &CancellationToken,
    ) -> Option<tokio::sync::OwnedSemaphorePermit> {
        let ewma = *self.disk_ewma_ms.lock().unwrap_or_else(|e| e.into_inner());
        let (disk_sem, limit) = {
            let pool = self.disk_pool.read().unwrap_or_else(|e| e.into_inner());
            (pool.0.clone(), pool.1.max(1))
        };
        let slow_target = 2u32.min(limit);
        let cost = if ewma >= 50.0 {
            (limit / slow_target).clamp(1, limit)
        } else {
            1
        };
        tokio::select! {
            res = disk_sem.acquire_many_owned(cost) => res.ok(),
            () = cancel.cancelled() => None,
        }
    }

    pub(crate) fn record_disk_write_ms(&self, elapsed_ms: f64, bytes: u64) {
        // 大文件合并/哈希按每 MiB 归一化，避免 SSD 150ms 合并 50 MiB 被误判为慢盘卡顿
        let effective_ms = if bytes > 1_048_576 {
            elapsed_ms / (bytes as f64 / 1_048_576.0)
        } else {
            elapsed_ms
        };
        let mut ewma = self.disk_ewma_ms.lock().unwrap_or_else(|e| e.into_inner());
        let next = 0.7 * *ewma + 0.3 * effective_ms.clamp(0.1, 2000.0);
        let crossed = *ewma < 50.0 && next >= 50.0;
        *ewma = next;
        drop(ewma);
        if crossed {
            let mut last = self
                .last_backpressure_event
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let should_emit = last.is_none_or(|t| t.elapsed() >= Duration::from_secs(10));
            if should_emit {
                *last = Some(Instant::now());
                drop(last);
                self.metrics.push_event(
                    TransferMetricEventKind::DiskBackpressure,
                    "磁盘写入延迟升高，自动降档并发保护流畅度",
                );
            }
        }
    }

    pub(crate) fn lock_for_path(&self, target: &Path) -> Arc<AsyncMutex<()>> {
        let normalized = canonical_or_normalized(target);
        let mut locks = self.path_locks.lock().unwrap_or_else(|e| e.into_inner());
        locks.retain(|_, weak| weak.strong_count() > 0);
        let slot = locks.entry(normalized).or_default();
        if let Some(existing) = slot.upgrade() {
            return existing;
        }
        let fresh = Arc::new(AsyncMutex::new(()));
        *slot = Arc::downgrade(&fresh);
        fresh
    }
}

pub(crate) struct NetPermit {
    _batch: Option<tokio::sync::OwnedSemaphorePermit>,
    _total: tokio::sync::OwnedSemaphorePermit,
}

impl NetPermit {
    pub(crate) fn new(
        batch: Option<tokio::sync::OwnedSemaphorePermit>,
        total: tokio::sync::OwnedSemaphorePermit,
    ) -> Self {
        Self {
            _batch: batch,
            _total: total,
        }
    }
}

pub(super) fn canonical_or_normalized(path: &Path) -> PathBuf {
    match path.parent() {
        Some(parent) => {
            let base = fs_canonicalize_sync(parent).unwrap_or_else(|| parent.to_path_buf());
            match path.file_name() {
                Some(name) => base.join(name),
                None => base,
            }
        }
        None => path.to_path_buf(),
    }
}

pub(super) fn fs_canonicalize_sync(path: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(path).ok()
}
