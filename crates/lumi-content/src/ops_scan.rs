//! 实例内容扫描、列表汇总、指纹识别刷新与启停状态。

use super::*;

/// 整合包基线清单文件名（由 `lumi-modpack` 写入 `Lumi/pack-origin.json`）。
const PACK_ORIGIN_FILE: &str = "pack-origin.json";

/// 只提取 `files` 键集合以标记「整合包自带」，避免 `lumi-content` 反向依赖 `lumi-modpack`。
#[derive(Deserialize)]
struct PackOriginFiles {
    #[serde(default)]
    files: BTreeMap<String, String>,
}

fn normalize_origin_key(path: &str) -> String {
    path.replace('\\', "/").to_lowercase()
}

impl InstanceContent {
    /// `store_root` 是内容仓库的位置（通常是 `<游戏目录>/.mcl-store`）
    pub fn new(dir: impl Into<PathBuf>, store_root: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            store: ContentStore::new(store_root),
            mod_scope: None,
            #[cfg(test)]
            fault: std::sync::Mutex::new(None),
        }
    }

    /// 实例在这个游戏目录里，仓库用游戏目录下的 `.mcl-store`
    pub fn for_game(game: &GameDir, instance_dir: impl Into<PathBuf>) -> Self {
        Self::new(instance_dir, game.root().join(STORE_DIR))
    }

    /// 连接全局 SQLite + CAS v2 存储后端的内容仓库构造方法（桌面端首选）。
    pub fn for_game_with_cas(
        game: &GameDir,
        instance_dir: impl Into<PathBuf>,
        cas: std::sync::Arc<lumi_storage::CasStore>,
    ) -> Self {
        Self {
            dir: instance_dir.into(),
            store: ContentStore::with_cas(game.root().join(STORE_DIR), cas),
            mod_scope: None,
            #[cfg(test)]
            fault: std::sync::Mutex::new(None),
        }
    }

    /// 限定模组扫描的作用域（按实例版本与加载器决定是否扫描 `mods/<游戏版本>/` 子目录）。
    pub fn with_mod_scope(
        mut self,
        game_version: impl Into<String>,
        loader: Option<lumi_instance::LoaderKind>,
    ) -> Self {
        let scope = super::mod_scan::ModScanScope::for_loader(None, loader);
        self.mod_scope = Some((game_version.into(), scope.include_version_subdir));
        self
    }

    pub(super) fn meta_path(&self, file: &str) -> PathBuf {
        self.dir.join(META_DIR).join(file)
    }

    pub(super) fn load_records(&self) -> Records {
        match read_json(&self.meta_path(RECORDS_FILE)) {
            Ok(Some(records)) => records,
            Ok(None) => Records::new(),
            Err(error) => {
                tracing::warn!(%error, "内容记录读不了，按空记录处理");
                Records::new()
            }
        }
    }

    pub(super) fn load_locks(&self) -> BTreeSet<String> {
        match read_json(&self.meta_path(LOCKS_FILE)) {
            Ok(Some(locks)) => locks,
            Ok(None) => BTreeSet::new(),
            Err(error) => {
                tracing::warn!(%error, "锁定记录读不了，按未锁定处理");
                BTreeSet::new()
            }
        }
    }

    pub(super) fn load_pack_origin_paths(&self) -> HashSet<String> {
        let origin: Option<PackOriginFiles> = match read_json(&self.meta_path(PACK_ORIGIN_FILE)) {
            Ok(origin) => origin,
            Err(error) => {
                tracing::warn!(%error, "整合包基线清单读不了，按无自带标记处理");
                None
            }
        };
        origin
            .map(|manifest| {
                manifest
                    .files
                    .into_keys()
                    .map(|path| normalize_origin_key(&path))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn save_locks(&self, locks: &BTreeSet<String>) -> Result<(), ContentError> {
        write_json_atomic(&self.meta_path(LOCKS_FILE), locks)?;
        Ok(())
    }

    /// 锁定或取消锁定某项内容的版本。只影响自动/批量检查与更新，不影响启用/停用开关。
    pub fn set_locked(
        &self,
        kind: ContentKind,
        file_name: &str,
        locked: bool,
    ) -> Result<bool, ContentError> {
        safe_content_name(kind, file_name)?;
        let (path, _) = self.existing(kind, file_name)?;
        if path.is_dir() {
            return Err(ContentError::Message(
                "文件夹形式的内容不支持锁定版本".to_owned(),
            ));
        }
        let key = record_key(kind, file_name);
        let mut locks = self.load_locks();
        let changed = if locked {
            locks.insert(key)
        } else {
            locks.remove(&key)
        };
        if changed {
            self.save_locks(&locks)?;
        }
        Ok(locked)
    }

    pub(super) fn draft(&self) -> Draft {
        let records = self.load_records();
        Draft {
            plan: Plan::default(),
            records_were: records.clone(),
            records,
            active: Active::load(&self.dir),
        }
    }

    /// 草稿收尾：改过的来源记录、光影 / 材质包设置、改动历史（`history` 是写进去的完整历史）排进计划，
    /// 写改动日志、执行（[`Self::apply`]），成功后自动在时间线记下一个节点。
    pub(super) async fn commit(
        &self,
        draft: Draft,
        summary: &str,
        history: Option<Vec<HistoryEntry>>,
    ) -> Result<(), ContentError> {
        self.commit_inner(draft, summary, history, true).await
    }

    pub(super) async fn commit_inner(
        &self,
        draft: Draft,
        summary: &str,
        history: Option<Vec<HistoryEntry>>,
        record_timeline: bool,
    ) -> Result<(), ContentError> {
        let before_snap = if record_timeline {
            self.capture(false).await.ok()
        } else {
            None
        };
        let Draft {
            mut plan,
            records,
            records_were,
            active,
        } = draft;
        if records != records_were {
            plan.write(meta_rel(RECORDS_FILE), json_bytes(&records)?);
        }
        active.plan(&mut plan, &self.dir)?;
        if let Some(history) = history {
            plan.write(meta_rel(HISTORY_FILE), json_bytes(&history)?);
        }
        self.apply(plan, summary).await?;
        if record_timeline {
            if let Some(before) = &before_snap {
                self.ensure_timeline_baseline(before);
            }
            self.record_timeline_change(summary.to_owned()).await;
        }
        Ok(())
    }

    pub(super) fn folder(&self, kind: ContentKind) -> PathBuf {
        self.dir.join(kind.folder())
    }

    pub(super) fn disk_path(
        &self,
        kind: ContentKind,
        file_name: &str,
        disabled: bool,
    ) -> Result<PathBuf, ContentError> {
        let disk = if disabled {
            format!("{file_name}{DISABLED_SUFFIX}")
        } else {
            file_name.to_owned()
        };
        Ok(safe_join(&self.folder(kind), &disk)?)
    }

    /// 文件现在在磁盘上的位置（启用或停用）
    pub(super) fn existing(
        &self,
        kind: ContentKind,
        file_name: &str,
    ) -> Result<(PathBuf, bool), ContentError> {
        for disabled in [false, true] {
            let path = self.disk_path(kind, file_name, disabled)?;
            if path.exists() {
                return Ok((path, disabled));
            }
        }
        Err(ContentError::NotFound(file_name.to_owned()))
    }

    pub(super) fn scan(&self, kind: ContentKind) -> Result<Vec<Scanned>, ContentError> {
        if kind == ContentKind::Mod {
            let scope = match &self.mod_scope {
                Some((gv, include_sub)) => super::mod_scan::ModScanScope {
                    game_version: Some(gv.as_str()),
                    include_version_subdir: *include_sub,
                },
                None => super::mod_scan::ModScanScope {
                    game_version: None,
                    include_version_subdir: true,
                },
            };
            let mut found = Vec::new();
            for item in super::mod_scan::scan_mod_files_scoped(&self.dir, scope) {
                let Ok(metadata) = std::fs::metadata(&item.path) else {
                    continue;
                };
                let disabled = !item.enabled;
                let (base_rel, _) = super::mod_scan::strip_disabled_suffix(&item.rel_path);
                found.push(Scanned {
                    file_name: base_rel.to_owned(),
                    disk_name: item.rel_path,
                    metadata,
                    disabled,
                    mod_dir: item.game_version_subdir,
                });
            }
            return Ok(found);
        }

        let folder = self.folder(kind);
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(source) => return Err(io_error(&folder, source)),
        };
        let mut found = Vec::new();
        for entry in entries.flatten() {
            let Ok(disk_name) = entry.file_name().into_string() else {
                continue;
            };
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            // 光影和材质包也可以是解压开的文件夹
            let is_folder_pack = metadata.is_dir();
            if !is_folder_pack && !(metadata.is_file() && kind.accepts(&disk_name)) {
                continue;
            }
            found.push(Scanned {
                file_name: disk_name.clone(),
                disk_name,
                metadata,
                disabled: false,
                mod_dir: None,
            });
        }
        Ok(found)
    }

    /// 列出某类内容（按标题排序）。只用缓存，不联网、不算哈希，很快。
    pub fn list(&self, kind: ContentKind) -> Result<Vec<ContentItem>, ContentError> {
        self.list_inner(kind, true)
    }

    /// 轻量列出内容摘要（跳过本地图标 PNG 读盘与 Base64 编码，供启动记录等非 UI 路径使用，避免几十 MB 瞬时堆尖峰）。
    pub fn list_summary(&self, kind: ContentKind) -> Result<Vec<ContentItem>, ContentError> {
        self.list_inner(kind, false)
    }

    pub(super) fn list_inner(
        &self,
        kind: ContentKind,
        include_local_icons: bool,
    ) -> Result<Vec<ContentItem>, ContentError> {
        let records = self.load_records();
        let locks = self.load_locks();
        let pack_origin = self.load_pack_origin_paths();
        let cache = IdentityCache::load(self.store.root());
        let learned = names::Learned::from_cache(&cache);
        let active_shader = current_shader(&self.dir);
        let active_packs = enabled_resource_packs(&self.dir);
        let mut items: Vec<ContentItem> = self
            .scan(kind)?
            .into_iter()
            .map(|s| {
                let record = records.get(&record_key(kind, &s.file_name));
                let sha1 = cache.hash_of(&file_key(kind.folder(), &s.disk_name, &s.metadata));
                let identity = sha1.and_then(|sha1| cache.identity(sha1));
                let platform = platform_of(record, identity, sha1.map(String::as_str), &cache);
                let author = platform
                    .as_ref()
                    .and_then(|(src, id)| cache.author(&IdentityCache::author_key(*src, id)))
                    .cloned();
                let author_url = match (&platform, &author) {
                    (Some((ContentSource::Modrinth, _)), Some(name)) => {
                        modrinth::modrinth_user(name)
                    }
                    _ => None,
                };
                let page_url = platform
                    .as_ref()
                    .and_then(|(src, id)| project_page(*src, id));
                let modified = s
                    .metadata
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0.0, |d| d.as_millis() as f64);
                let enabled = match kind {
                    ContentKind::Mod => !s.disabled,
                    ContentKind::Shader => active_shader.as_deref() == Some(s.file_name.as_str()),
                    ContentKind::ResourcePack => {
                        active_packs.contains(&format!("file/{}", s.file_name))
                    }
                };
                let icon_url = record
                    .and_then(|r| r.icon_url.clone())
                    .or_else(|| identity.and_then(|i| i.icon_url.clone()))
                    .or_else(|| {
                        if !include_local_icons {
                            return None;
                        }
                        identity
                            .and_then(|i| i.icon_file.as_deref())
                            .and_then(|name| icon_data_url(self.store.root(), name))
                    });
                ContentItem {
                    kind,
                    title: record
                        .map(|r| r.title.clone())
                        .or_else(|| identity.map(|i| i.title.clone()))
                        .unwrap_or_else(|| display_name(&s.file_name)),
                    enabled,
                    size: if s.metadata.is_file() {
                        s.metadata.len() as f64
                    } else {
                        0.0
                    },
                    // 平台上的编号：Modrinth 的或者 CurseForge 的（看 `source`）
                    project_id: platform.as_ref().map(|(_, id)| id.clone()),
                    version_id: record
                        .map(|r| r.version_id.clone())
                        .or_else(|| identity.and_then(|i| i.version_id.clone())),
                    version_number: record
                        .map(|r| r.version_number.clone())
                        .or_else(|| identity.and_then(|i| i.version.clone())),
                    locked: !s.metadata.is_dir() && locks.contains(&record_key(kind, &s.file_name)),
                    from_pack: pack_origin.contains(&normalize_origin_key(&format!(
                        "{}/{}",
                        kind.folder(),
                        s.file_name
                    ))),
                    icon_url,
                    source: if let Some(record) = record {
                        Some(match record.source {
                            ContentSource::Modrinth => IdentitySource::Modrinth,
                            ContentSource::CurseForge => IdentitySource::CurseForge,
                        })
                    } else {
                        identity.map(|i| i.source)
                    },
                    is_folder: s.metadata.is_dir(),
                    file_name: s.file_name,
                    author,
                    author_url,
                    page_url,
                    modified,
                    title_zh: platform
                        .as_ref()
                        .and_then(|(src, id)| learned.zh(*src, id))
                        .or_else(|| sha1.and_then(|h| cache.zh_name(h)).map(str::to_owned)),
                    twin_id: platform
                        .as_ref()
                        .and_then(|(src, id)| learned.twin(*src, id)),
                    mod_dir: s.mod_dir,
                }
            })
            .collect();
        items.sort_by_key(|item| item.title.to_lowercase());
        Ok(items)
    }

    /// 算哈希（没改过的文件用缓存），返回 (扫描结果, 哈希)。文件夹形式的包跳过。
    pub(super) async fn hash_files(
        &self,
        kind: ContentKind,
        cache: &mut IdentityCache,
    ) -> Result<Vec<(Scanned, String)>, ContentError> {
        let mut hashed = Vec::new();
        for scanned in self.scan(kind)? {
            if !scanned.metadata.is_file() {
                continue;
            }
            let sha1 = self.hash_scanned_file(kind, &scanned, cache).await?;
            hashed.push((scanned, sha1));
        }
        Ok(hashed)
    }

    pub(super) async fn hash_scanned_file(
        &self,
        kind: ContentKind,
        scanned: &Scanned,
        cache: &mut IdentityCache,
    ) -> Result<String, ContentError> {
        let key = file_key(kind.folder(), &scanned.disk_name, &scanned.metadata);
        if let Some(sha1) = cache.hash_of(&key) {
            return Ok(sha1.clone());
        }
        // 启用/停用仅重命名 `.disabled` 后缀，文件内容、大小与修改时间不变，直接复用另一状态的哈希
        let alt_name = if scanned.disabled {
            scanned.file_name.clone()
        } else {
            format!("{}{DISABLED_SUFFIX}", scanned.file_name)
        };
        let alt_key = file_key(kind.folder(), &alt_name, &scanned.metadata);
        if let Some(sha1) = cache.hash_of(&alt_key).cloned() {
            cache.remember_hash(key, sha1.clone());
            return Ok(sha1);
        }
        let path = self.folder(kind).join(&scanned.disk_name);
        let sha1 = sha1_file(&path)
            .await
            .map_err(|source| io_error(&path, source))?;
        cache.remember_hash(key, sha1.clone());
        Ok(sha1)
    }

    /// 认出还不认识的文件（先问 Modrinth，再按指纹问 CurseForge，都没有就读文件自带的说明），再列出来。
    /// 断网时联网的步骤跳过，下次再问。
    pub async fn refresh(
        &self,
        client: &Client,
        curseforge: &curseforge::CurseForge,
        kind: ContentKind,
    ) -> Result<Vec<ContentItem>, ContentError> {
        self.refresh_with_force(client, curseforge, kind, false)
            .await
    }

    /// 按需带 `force` 标记刷新识别缓存：`force = true` 时跳过否定缓存并重查仅有本地说明的条目。
    pub async fn refresh_with_force(
        &self,
        client: &Client,
        curseforge: &curseforge::CurseForge,
        kind: ContentKind,
        force: bool,
    ) -> Result<Vec<ContentItem>, ContentError> {
        let records = self.load_records();
        let mut cache = IdentityCache::load(self.store.root());
        let hashed = self.hash_files(kind, &mut cache).await?;
        let unknown: Vec<&(Scanned, String)> = hashed
            .iter()
            .filter(|(s, sha1)| {
                !records.contains_key(&record_key(kind, &s.file_name))
                    && cache.should_query_modrinth(sha1, force)
            })
            .collect();

        if !unknown.is_empty() {
            let hashes: Vec<String> = unknown.iter().map(|(_, sha1)| sha1.clone()).collect();
            match modrinth::identify_detailed(client, &hashes).await {
                Ok(found) => {
                    for sha1 in &hashes {
                        match found.get(sha1) {
                            Some(remote) => {
                                if let Some(name) = remote.file_name.as_deref() {
                                    cache.remember_upstream_file_name(sha1, name);
                                }
                                cache.remember(
                                    sha1.clone(),
                                    Identity {
                                        title: remote.title.clone(),
                                        version: Some(remote.version_number.clone()),
                                        icon_url: remote.icon_url.clone(),
                                        icon_file: None,
                                        project_id: Some(remote.project_id.clone()),
                                        version_id: Some(remote.version_id.clone()),
                                        source: IdentitySource::Modrinth,
                                    },
                                );
                            }
                            None => cache.mark_not_on_modrinth(sha1),
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "联网识别失败（可能断网），先用文件自带的说明")
                }
            }
        }

        // Modrinth 上没有的，按指纹问 CurseForge（以前只从文件里读到说明的也再问一次）
        if curseforge.usable() {
            let ask: Vec<&(Scanned, String)> = hashed
                .iter()
                .filter(|(s, sha1)| {
                    !records.contains_key(&record_key(kind, &s.file_name))
                        && (force || cache.asked_modrinth(sha1))
                        && cache.should_query_curseforge(sha1, force)
                })
                .collect();
            self.identify_on_curseforge(curseforge, kind, &ask, &mut cache)
                .await;
        }

        // 两个平台上都没有（或者没联网）的，读文件自带的说明（保留已命中的远端身份不被覆盖）
        for (scanned, sha1) in &unknown {
            if cache
                .identity(sha1)
                .is_some_and(|id| !force || id.source != IdentitySource::File)
            {
                continue;
            }
            let path = self.folder(kind).join(&scanned.disk_name);
            let meta = tokio::task::spawn_blocking(move || read_local_meta(&path))
                .await
                .unwrap_or_default();
            let icon_file = meta
                .icon
                .as_deref()
                .and_then(|bytes| save_icon(self.store.root(), bytes));
            cache.remember(
                sha1.clone(),
                Identity {
                    title: meta
                        .title
                        .unwrap_or_else(|| display_name(&scanned.file_name)),
                    version: meta.version,
                    icon_url: None,
                    icon_file,
                    project_id: None,
                    version_id: None,
                    source: IdentitySource::File,
                },
            );
        }
        if kind == ContentKind::Mod {
            self.fill_zh_names(&hashed, &records, &mut cache).await;
        }
        self.fill_authors(client, curseforge, kind, &records, &mut cache)
            .await;
        cache.save(self.store.root())?;
        self.list(kind)
    }

    /// 读模组自带的简体中文语言文件认中文名（每个文件只认一次，结果按哈希记在识别缓存里）
    pub(super) async fn fill_zh_names(
        &self,
        hashed: &[(Scanned, String)],
        records: &Records,
        cache: &mut IdentityCache,
    ) {
        let todo: Vec<(PathBuf, String, Vec<String>)> = hashed
            .iter()
            .filter(|(_, sha1)| !cache.knows_zh(sha1))
            .map(|(scanned, sha1)| {
                let known = records
                    .get(&record_key(ContentKind::Mod, &scanned.file_name))
                    .map(|r| r.title.clone())
                    .into_iter()
                    .chain(cache.identity(sha1).map(|i| i.title.clone()))
                    .collect();
                (
                    self.folder(ContentKind::Mod).join(&scanned.disk_name),
                    sha1.clone(),
                    known,
                )
            })
            .collect();
        if todo.is_empty() {
            return;
        }
        let found = tokio::task::spawn_blocking(move || {
            todo.into_iter()
                .map(|(path, sha1, known)| {
                    let known: Vec<&str> = known.iter().map(String::as_str).collect();
                    (sha1, names::zh_name_in_file(&path, &known))
                })
                .collect::<Vec<_>>()
        })
        .await;
        match found {
            Ok(found) => {
                let named = found.iter().filter(|(_, n)| n.is_some()).count();
                tracing::info!(files = found.len(), named, "读模组自带的中文名");
                for (sha1, name) in found {
                    cache.remember_zh(&sha1, name);
                }
            }
            Err(error) => tracing::warn!(%error, "读模组中文名的线程出错，下次刷新再认"),
        }
    }

    /// 补作者：这一类里已经认出来、但还没问过作者的项目，两个平台各一次批量查。
    /// 失败（断网、CurseForge 没有 Key）只记日志，下次刷新再试。
    pub(super) async fn fill_authors(
        &self,
        client: &Client,
        curseforge: &curseforge::CurseForge,
        kind: ContentKind,
        records: &Records,
        cache: &mut IdentityCache,
    ) {
        let Ok(scanned) = self.scan(kind) else {
            return;
        };
        let mut modrinth_ids: Vec<String> = Vec::new();
        let mut curseforge_ids: Vec<u32> = Vec::new();
        for s in &scanned {
            let record = records.get(&record_key(kind, &s.file_name));
            let sha1 = cache
                .hash_of(&file_key(kind.folder(), &s.disk_name, &s.metadata))
                .cloned();
            let identity = sha1.as_deref().and_then(|h| cache.identity(h));
            let Some((source, id)) = platform_of(record, identity, sha1.as_deref(), cache) else {
                continue;
            };
            if cache.knows_author(&IdentityCache::author_key(source, &id)) {
                continue;
            }
            match source {
                ContentSource::Modrinth => {
                    if !modrinth_ids.contains(&id) {
                        modrinth_ids.push(id);
                    }
                }
                ContentSource::CurseForge => {
                    if let Ok(n) = id.parse::<u32>()
                        && !curseforge_ids.contains(&n)
                    {
                        curseforge_ids.push(n);
                    }
                }
            }
        }
        if !modrinth_ids.is_empty() {
            match modrinth::project_owners(client, &modrinth_ids).await {
                Ok(owners) => {
                    for id in &modrinth_ids {
                        let author = owners.get(id).cloned().unwrap_or_default();
                        cache.remember_author(
                            IdentityCache::author_key(ContentSource::Modrinth, id),
                            author,
                        );
                    }
                }
                Err(error) => tracing::warn!(%error, "从 Modrinth 补作者失败，下次刷新再试"),
            }
        }
        if !curseforge_ids.is_empty() && curseforge.usable() {
            match curseforge.mods(&curseforge_ids).await {
                Ok(mods) => {
                    for id in &curseforge_ids {
                        let author = mods
                            .get(id)
                            .and_then(|m| m.authors.first())
                            .map(|a| a.name.clone())
                            .unwrap_or_default();
                        cache.remember_author(
                            IdentityCache::author_key(ContentSource::CurseForge, &id.to_string()),
                            author,
                        );
                    }
                }
                Err(error) => tracing::warn!(%error, "从 CurseForge 补作者失败，下次刷新再试"),
            }
        }
    }

    /// 按 CurseForge 指纹识别一批文件，结果写进识别缓存。失败（断网、没权限）只记日志。
    pub(super) async fn identify_on_curseforge(
        &self,
        curseforge: &curseforge::CurseForge,
        kind: ContentKind,
        files: &[&(Scanned, String)],
        cache: &mut IdentityCache,
    ) {
        if files.is_empty() {
            return;
        }
        let mut fingerprints = Vec::with_capacity(files.len());
        for (scanned, sha1) in files {
            let path = self.folder(kind).join(&scanned.disk_name);
            match fingerprint::fingerprint_file_async(&path).await {
                Ok(fp) => fingerprints.push((fp, sha1.clone())),
                Err(error) => tracing::warn!(%error, file = %path.display(), "算指纹失败"),
            }
        }
        let wanted: Vec<u32> = fingerprints.iter().map(|(fp, _)| *fp).collect();
        let found = match curseforge.identify(&wanted).await {
            Ok(found) => found,
            Err(error) => {
                tracing::warn!(%error, "按指纹问 CurseForge 失败，下次再问");
                return;
            }
        };
        let mod_ids: Vec<u32> = found.values().map(|f| f.mod_id).collect();
        let mods = match curseforge.mods(&mod_ids).await {
            Ok(mods) => mods,
            Err(error) => {
                tracing::warn!(%error, "查 CurseForge 项目名失败，下次再问");
                return;
            }
        };
        for (fp, sha1) in fingerprints {
            match found.get(&fp) {
                Some(file) => {
                    let project = mods.get(&file.mod_id);
                    cache.remember_curseforge_project(&sha1, file.mod_id);
                    cache.remember_upstream_file_name(&sha1, &file.file_name);
                    cache.remember(
                        sha1,
                        Identity {
                            title: project
                                .map_or_else(|| file.display_name.clone(), |m| m.name.clone()),
                            version: Some(file.display_name.clone()),
                            icon_url: project.and_then(curseforge::Mod::icon_url),
                            icon_file: None,
                            // 项目编号只记 Modrinth 的（检查更新、判断前置都按 Modrinth 算）
                            project_id: None,
                            version_id: None,
                            source: IdentitySource::CurseForge,
                        },
                    );
                }
                None => cache.mark_not_on_curseforge(&sha1),
            }
        }
    }

    /// 启用或停用。模组：改名；光影：设为当前 / 关闭光影；材质包：加入 / 移出 `options.txt` 的列表。
    pub fn set_enabled(
        &self,
        kind: ContentKind,
        file_name: &str,
        enabled: bool,
    ) -> Result<(), ContentError> {
        safe_content_name(kind, file_name)?;
        match kind {
            ContentKind::Mod => {
                let on = self.disk_path(kind, file_name, false)?;
                let off = self.disk_path(kind, file_name, true)?;
                let (from, to) = if enabled { (&off, &on) } else { (&on, &off) };
                if to.exists() {
                    return Ok(());
                }
                if !from.exists() {
                    return Err(ContentError::NotFound(file_name.to_owned()));
                }
                std::fs::rename(from, to).map_err(|source| io_error(from, source))
            }
            ContentKind::Shader => set_shader(&self.dir, enabled.then_some(file_name)),
            ContentKind::ResourcePack => set_resource_pack(&self.dir, file_name, enabled),
        }
    }

    /// 实例里已经装了哪些 Modrinth 项目（记录 + 识别缓存 + 按哈希联网识别）。
    pub async fn installed_projects(
        &self,
        client: &Client,
    ) -> Result<HashSet<String>, ContentError> {
        let mut installed: HashSet<String> = self
            .load_records()
            .values()
            .filter(|r| r.source == ContentSource::Modrinth)
            .map(|r| r.project_id.clone())
            .collect();
        let mut cache = IdentityCache::load(self.store.root());
        let mut hashes = Vec::new();
        for kind in ContentKind::ALL {
            for (_, sha1) in self.hash_files(kind, &mut cache).await? {
                match cache.identity(&sha1).and_then(|i| i.project_id.clone()) {
                    Some(project) => {
                        installed.insert(project);
                    }
                    None => hashes.push(sha1),
                }
            }
        }
        if let Err(error) = cache.save(self.store.root()) {
            tracing::warn!(%error, "保存识别缓存失败");
        }
        match modrinth::identify(client, &hashes).await {
            Ok(found) => installed.extend(found.into_values()),
            // 识别失败不挡安装，只是可能装重复的前置；记日志
            Err(error) => tracing::warn!(%error, "按哈希识别已装内容失败"),
        }
        Ok(installed)
    }
}

#[cfg(test)]
mod from_pack_tests {
    use super::*;

    fn write_file(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, content).unwrap();
    }

    #[test]
    fn marks_pack_origin_items_including_disabled_and_normalizes_paths() {
        let dir = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        let content = InstanceContent::new(dir.path(), store.path());

        write_file(&dir.path().join("mods/Sodium.jar"), "a");
        write_file(&dir.path().join("mods/Lithium.jar.disabled"), "b");
        write_file(&dir.path().join("mods/UserMod.jar"), "c");
        write_file(
            &dir.path().join(META_DIR).join(PACK_ORIGIN_FILE),
            r#"{"formatVersion":1,"kind":"mrpack","name":"Pack","version":"1.0","files":{"mods/sodium.jar":"00","mods\\Lithium.jar":"11"}}"#,
        );

        let items = content.list_summary(ContentKind::Mod).unwrap();
        let by_name: HashMap<_, _> = items
            .into_iter()
            .map(|item| (item.file_name, item.from_pack))
            .collect();
        assert_eq!(by_name.get("Sodium.jar"), Some(&true));
        assert_eq!(by_name.get("Lithium.jar"), Some(&true));
        assert_eq!(by_name.get("UserMod.jar"), Some(&false));
    }

    #[test]
    fn missing_or_corrupt_pack_origin_defaults_to_false() {
        let dir = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        let content = InstanceContent::new(dir.path(), store.path());
        write_file(&dir.path().join("mods/Alpha.jar"), "a");

        let items = content.list_summary(ContentKind::Mod).unwrap();
        assert_eq!(items.len(), 1);
        assert!(!items[0].from_pack);

        write_file(
            &dir.path().join(META_DIR).join(PACK_ORIGIN_FILE),
            "{not-json",
        );
        let items = content.list_summary(ContentKind::Mod).unwrap();
        assert_eq!(items.len(), 1);
        assert!(!items[0].from_pack);
    }
}
