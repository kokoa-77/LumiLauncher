//! 联机房间玩家正版头像按需拉取命令与有界内存缓存（优先命中本机账号，未命中再查官方 Mojang）。

use std::collections::HashMap;
use std::future::Future;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use launcher_core::auth::skin;
use tauri::State;
use tokio::sync::watch;
use uuid::Uuid;

use crate::error::AppError;
use crate::state::AppState;

const MAX_AVATAR_CACHE_ENTRIES: usize = 64;
const AVATAR_HIT_TTL: Duration = Duration::from_secs(30 * 60);
const AVATAR_MISS_TTL: Duration = Duration::from_secs(5 * 60);

type AvatarReplySlot = Option<Option<String>>;

struct CachedAvatar {
    data_url: Option<String>,
    expires_at: Instant,
    touched_at: Instant,
}

struct InflightGuard<'a> {
    inflight: &'a Mutex<HashMap<Uuid, watch::Receiver<AvatarReplySlot>>>,
    uuid: Uuid,
    tx: Option<watch::Sender<AvatarReplySlot>>,
}

impl InflightGuard<'_> {
    fn complete(mut self, value: Option<String>) {
        self.inflight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.uuid);
        if let Some(tx) = self.tx.take()
            && tx.send(Some(value)).is_err()
        {
            tracing::trace!(uuid = %self.uuid, "并发等待联机头像的协程已退出");
        }
    }
}

impl Drop for InflightGuard<'_> {
    fn drop(&mut self) {
        if self.tx.is_some() {
            self.inflight
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.uuid);
        }
    }
}

/// 联机房间好友头像有界内存缓存（支持正负缓存、LRU 容量淘汰与同 UUID 并发合并请求）。
pub(crate) struct LinkAvatarCache {
    entries: Mutex<HashMap<Uuid, CachedAvatar>>,
    inflight: Mutex<HashMap<Uuid, watch::Receiver<AvatarReplySlot>>>,
    max_entries: usize,
    hit_ttl: Duration,
    miss_ttl: Duration,
}

impl Default for LinkAvatarCache {
    fn default() -> Self {
        Self::new()
    }
}

impl LinkAvatarCache {
    pub(crate) fn new() -> Self {
        Self::with_config(MAX_AVATAR_CACHE_ENTRIES, AVATAR_HIT_TTL, AVATAR_MISS_TTL)
    }

    pub(crate) fn with_config(max_entries: usize, hit_ttl: Duration, miss_ttl: Duration) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            inflight: Mutex::new(HashMap::new()),
            max_entries: max_entries.max(1),
            hit_ttl,
            miss_ttl,
        }
    }

    pub(crate) async fn get_or_fetch<F, Fut>(&self, uuid: Uuid, mut fetcher: F) -> Option<String>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Option<String>>,
    {
        if uuid.is_nil() {
            return None;
        }
        loop {
            if let Some(cached) = self.lookup_fresh(uuid, Instant::now()) {
                return cached;
            }
            enum Claimed<'a> {
                Leader(InflightGuard<'a>),
                Follower(watch::Receiver<AvatarReplySlot>),
            }
            let claimed = {
                let mut inflight = self.inflight.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(rx) = inflight.get(&uuid) {
                    Claimed::Follower(rx.clone())
                } else {
                    let (tx, rx) = watch::channel(None);
                    inflight.insert(uuid, rx);
                    Claimed::Leader(InflightGuard {
                        inflight: &self.inflight,
                        uuid,
                        tx: Some(tx),
                    })
                }
            };

            match claimed {
                Claimed::Leader(guard) => {
                    let fetched = fetcher().await;
                    self.store_result(uuid, fetched.clone(), Instant::now());
                    guard.complete(fetched.clone());
                    return fetched;
                }
                Claimed::Follower(mut rx) => {
                    if let Ok(slot) = rx.wait_for(|value| value.is_some()).await
                        && let Some(result) = slot.clone()
                    {
                        return result;
                    }
                    // 若领跑协程因被取消而未提交结果，继续下一轮由剩余协程接替查询。
                }
            }
        }
    }

    fn lookup_fresh(&self, uuid: Uuid, now: Instant) -> Option<Option<String>> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = entries.get_mut(&uuid)?;
        if now >= entry.expires_at {
            entries.remove(&uuid);
            return None;
        }
        entry.touched_at = now;
        Some(entry.data_url.clone())
    }

    fn store_result(&self, uuid: Uuid, data_url: Option<String>, now: Instant) {
        let ttl = if data_url.is_some() {
            self.hit_ttl
        } else {
            self.miss_ttl
        };
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|_, item| now < item.expires_at);
        if !entries.contains_key(&uuid)
            && entries.len() >= self.max_entries
            && let Some(oldest_key) = entries
                .iter()
                .min_by_key(|(_, item)| item.touched_at)
                .map(|(&key, _)| key)
        {
            entries.remove(&oldest_key);
        }
        entries.insert(
            uuid,
            CachedAvatar {
                data_url,
                expires_at: now + ttl,
                touched_at: now,
            },
        );
    }
}

pub(crate) fn parse_avatar_uuid(raw: &str) -> Option<Uuid> {
    let parsed = Uuid::parse_str(raw.trim()).ok()?;
    if parsed.is_nil() {
        return None;
    }
    Some(parsed)
}

/// 按正版 UUID 返回玩家皮肤的 `data:image/png;base64,...`；优先命中本机已登录账号缓存，失败静默返回 `Ok(None)`。
#[tauri::command]
#[specta::specta]
pub async fn link_player_avatar(
    state: State<'_, AppState>,
    uuid: String,
) -> Result<Option<String>, AppError> {
    let Some(parsed) = parse_avatar_uuid(&uuid) else {
        return Ok(None);
    };

    let local_hash = state
        .accounts
        .store
        .snapshot()
        .accounts
        .into_iter()
        .find(|account| account.uuid() == parsed)
        .and_then(|account| account.skin.map(|skin| skin.hash));

    if let Some(hash) = local_hash {
        let skins_dir = state.accounts.store.skins_dir().to_path_buf();
        let read_res = tokio::task::spawn_blocking(move || {
            skin::read(&skins_dir, &hash).map(|bytes| skin::data_url(&bytes))
        })
        .await;
        if let Ok(Some(data_url)) = read_res {
            return Ok(Some(data_url));
        }
    }

    Ok(state.link.resolve_player_avatar(parsed).await)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::sync::Notify;

    use super::*;

    #[test]
    fn parse_avatar_uuid_rejects_blank_invalid_and_nil() {
        assert_eq!(parse_avatar_uuid(""), None);
        assert_eq!(parse_avatar_uuid("   "), None);
        assert_eq!(parse_avatar_uuid("not-a-uuid"), None);
        assert_eq!(parse_avatar_uuid(&Uuid::nil().to_string()), None);

        let id = Uuid::from_u128(0x1111_2222_3333_4444_8000_0000_0000_0001);
        assert_eq!(parse_avatar_uuid(&format!(" {id} ")), Some(id));
    }

    #[tokio::test]
    async fn caches_hits_and_misses_and_evicts_oldest_when_full() {
        let cache =
            LinkAvatarCache::with_config(2, Duration::from_secs(60), Duration::from_secs(30));
        let calls = Arc::new(AtomicUsize::new(0));

        let u1 = Uuid::from_u128(1);
        let u2 = Uuid::from_u128(2);
        let u3 = Uuid::from_u128(3);

        let first = cache
            .get_or_fetch(u1, || {
                let calls = Arc::clone(&calls);
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Some("data:image/png;base64,u1".to_owned())
                }
            })
            .await;
        assert_eq!(first.as_deref(), Some("data:image/png;base64,u1"));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // 命中正缓存
        let hit = cache
            .get_or_fetch(u1, || async {
                calls.fetch_add(1, Ordering::SeqCst);
                None
            })
            .await;
        assert_eq!(hit.as_deref(), Some("data:image/png;base64,u1"));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // 负缓存同样命中，避免对无皮肤玩家刷请求
        let miss1 = cache
            .get_or_fetch(u2, || async {
                calls.fetch_add(1, Ordering::SeqCst);
                None
            })
            .await;
        assert_eq!(miss1, None);
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        let miss2 = cache
            .get_or_fetch(u2, || async {
                calls.fetch_add(1, Ordering::SeqCst);
                Some("should-not-run".to_owned())
            })
            .await;
        assert_eq!(miss2, None);
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // 先触摸 u1 再插入 u3 -> 容量为 2 时淘汰最久未访问的 u2
        tokio::time::sleep(Duration::from_millis(5)).await;
        assert!(cache.lookup_fresh(u1, Instant::now()).is_some());
        tokio::time::sleep(Duration::from_millis(5)).await;

        let third = cache
            .get_or_fetch(u3, || async {
                calls.fetch_add(1, Ordering::SeqCst);
                Some("data:image/png;base64,u3".to_owned())
            })
            .await;
        assert_eq!(third.as_deref(), Some("data:image/png;base64,u3"));
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        // u1 仍在缓存内，u2 已被淘汰会触发第 4 次拉取
        let u1_cached = cache
            .get_or_fetch(u1, || async {
                calls.fetch_add(1, Ordering::SeqCst);
                None
            })
            .await;
        assert_eq!(u1_cached.as_deref(), Some("data:image/png;base64,u1"));
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        let u2_refetched = cache
            .get_or_fetch(u2, || async {
                calls.fetch_add(1, Ordering::SeqCst);
                Some("data:image/png;base64,u2-new".to_owned())
            })
            .await;
        assert_eq!(
            u2_refetched.as_deref(),
            Some("data:image/png;base64,u2-new")
        );
        assert_eq!(calls.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn deduplicates_concurrent_fetches_and_recovers_if_leader_cancelled() {
        let cache = Arc::new(LinkAvatarCache::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let target = Uuid::from_u128(0xABCD);

        let c1 = Arc::clone(&cache);
        let calls1 = Arc::clone(&calls);
        let entered1 = Arc::clone(&entered);
        let release1 = Arc::clone(&release);
        let t1 = tokio::spawn(async move {
            c1.get_or_fetch(target, || {
                let calls = Arc::clone(&calls1);
                let entered = Arc::clone(&entered1);
                let release = Arc::clone(&release1);
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    entered.notify_one();
                    release.notified().await;
                    Some("data:image/png;base64,shared".to_owned())
                }
            })
            .await
        });

        entered.notified().await;

        let c2 = Arc::clone(&cache);
        let calls2 = Arc::clone(&calls);
        let t2 = tokio::spawn(async move {
            c2.get_or_fetch(target, || {
                let calls = Arc::clone(&calls2);
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Some("unexpected-second-fetch".to_owned())
                }
            })
            .await
        });

        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        release.notify_waiters();
        let (r1, r2) = tokio::join!(t1, t2);
        assert_eq!(
            r1.expect("领跑协程成功").as_deref(),
            Some("data:image/png;base64,shared")
        );
        assert_eq!(
            r2.expect("并发跟跑协程成功").as_deref(),
            Some("data:image/png;base64,shared")
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // 若领跑协程中途被中止，跟跑协程能自动接管重新拉取而不卡死
        let target2 = Uuid::from_u128(0xDCBA);
        let entered2 = Arc::new(Notify::new());
        let c_abort = Arc::clone(&cache);
        let entered_abort = Arc::clone(&entered2);
        let aborted_task = tokio::spawn(async move {
            c_abort
                .get_or_fetch(target2, || {
                    let entered = Arc::clone(&entered_abort);
                    async move {
                        entered.notify_one();
                        std::future::pending::<Option<String>>().await
                    }
                })
                .await
        });
        entered2.notified().await;

        let c_waiter = Arc::clone(&cache);
        let waiter_task = tokio::spawn(async move {
            c_waiter
                .get_or_fetch(target2, || async {
                    Some("data:image/png;base64,recovered".to_owned())
                })
                .await
        });
        tokio::time::sleep(Duration::from_millis(15)).await;
        aborted_task.abort();
        let recovered = tokio::time::timeout(Duration::from_secs(2), waiter_task)
            .await
            .expect("领跑中止后跟跑不应永久挂起")
            .expect("任务不应 panic");
        assert_eq!(
            recovered.as_deref(),
            Some("data:image/png;base64,recovered")
        );
    }

    #[tokio::test]
    async fn refetches_after_ttl_expires() {
        let cache =
            LinkAvatarCache::with_config(4, Duration::from_millis(20), Duration::from_millis(20));
        let u = Uuid::from_u128(99);
        let first = cache
            .get_or_fetch(u, || async { Some("v1".to_owned()) })
            .await;
        assert_eq!(first.as_deref(), Some("v1"));

        tokio::time::sleep(Duration::from_millis(35)).await;
        let second = cache
            .get_or_fetch(u, || async { Some("v2".to_owned()) })
            .await;
        assert_eq!(second.as_deref(), Some("v2"));
    }
}
