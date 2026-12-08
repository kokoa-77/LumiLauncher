//! 内容更新检查、批量更新提交、卸载与事务历史回滚。

use super::*;

impl InstanceContent {
    /// 按实例的游戏版本和加载器，同时在 Modrinth 与 CurseForge 批量查更新，跳过已锁定项。
    pub async fn check_updates(
        &self,
        client: &Client,
        curseforge: &curseforge::CurseForge,
        kind: ContentKind,
        game_version: &str,
        mod_loader: Option<&str>,
    ) -> Result<UpdateCheckResult, ContentError> {
        let loaders = modrinth::loaders_for(kind, mod_loader);
        let cf_loader = mod_loader.and_then(curseforge::loader_id);
        let locks = self.load_locks();
        let records = self.load_records();
        let mut cache = IdentityCache::load(self.store.root());
        let scanned = self.scan(kind)?;
        let mut result = UpdateCheckResult::default();
        let mut hashed = Vec::new();
        for file in scanned {
            if file.metadata.is_file() && locks.contains(&record_key(kind, &file.file_name)) {
                // 已锁定版本：用户明确跳过，不计入未检查也不报更新
                continue;
            }
            result.unchecked += 1;
            if file.metadata.is_file() {
                match self.hash_scanned_file(kind, &file, &mut cache).await {
                    Ok(sha1) => hashed.push((file, sha1)),
                    Err(error) => tracing::warn!(%error, "读取文件失败，跳过更新检查"),
                }
            }
        }
        if hashed.is_empty() {
            return Ok(result);
        }
        if let Err(error) = cache.save(self.store.root()) {
            tracing::warn!(%error, "保存更新检查的哈希缓存失败");
        }

        let items = self.list(kind)?;
        // 明确来自 CurseForge 的项优先走 CurseForge，其余走 Modrinth（Modrinth 未命中的再回退 CurseForge 指纹识别）
        let mut modrinth_targets: Vec<usize> = Vec::new();
        let mut cf_known: Vec<(usize, u32)> = Vec::new();
        let mut cf_unknown: Vec<usize> = Vec::new();
        for (idx, (scanned, sha1)) in hashed.iter().enumerate() {
            let record = records.get(&record_key(kind, &scanned.file_name));
            let identity = cache.identity(sha1);
            let is_cf_origin = record.is_some_and(|r| r.source == ContentSource::CurseForge)
                || (record.is_none()
                    && identity.is_some_and(|i| i.source == IdentitySource::CurseForge));
            if is_cf_origin && curseforge.usable() {
                if let Some(mod_id) = record
                    .filter(|r| r.source == ContentSource::CurseForge)
                    .and_then(|r| r.project_id.parse::<u32>().ok())
                    .or_else(|| cache.curseforge_project(sha1))
                {
                    cf_known.push((idx, mod_id));
                } else {
                    cf_unknown.push(idx);
                }
            } else {
                modrinth_targets.push(idx);
            }
        }

        let mut modrinth_failed = false;
        let mut cf_failed = false;

        // 1. Modrinth 批量查询
        if !modrinth_targets.is_empty() {
            let hashes: Vec<String> = modrinth_targets
                .iter()
                .map(|&idx| hashed[idx].1.clone())
                .collect();
            match modrinth::latest_versions(client, &hashes, &loaders, game_version).await {
                Ok(latest) => {
                    let mut cache_dirty = false;
                    for &idx in &modrinth_targets {
                        let (scanned, sha1) = &hashed[idx];
                        let Some(version) = latest.get(sha1) else {
                            if curseforge.usable() {
                                if let Some(mod_id) = cache.curseforge_project(sha1) {
                                    cf_known.push((idx, mod_id));
                                } else {
                                    cf_unknown.push(idx);
                                }
                            }
                            continue;
                        };
                        if let Some(matched) = version.files.iter().find(|file| {
                            file.hashes
                                .get("sha1")
                                .is_some_and(|hash| hash.eq_ignore_ascii_case(sha1))
                        }) {
                            cache.remember_upstream_file_name(sha1, &matched.filename);
                            cache_dirty = true;
                        }
                        let current = version
                            .files
                            .iter()
                            .filter_map(|file| file.hashes.get("sha1"))
                            .any(|hash| hash.eq_ignore_ascii_case(sha1));
                        let has_primary_hash = version
                            .primary_file()
                            .and_then(|file| file.hashes.get("sha1"))
                            .is_some_and(|hash| {
                                hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit())
                            });
                        if !current && !has_primary_hash {
                            tracing::warn!(version_id = %version.id, "更新结果缺少有效的文件哈希");
                            continue;
                        }
                        result.checked += 1;
                        result.unchecked = result.unchecked.saturating_sub(1);
                        if current {
                            result.compatible_files.push(scanned.file_name.clone());
                            continue;
                        }
                        let item = items.iter().find(|i| i.file_name == scanned.file_name);
                        result.updates.push(UpdateInfo {
                            kind,
                            file_name: scanned.file_name.clone(),
                            title: item.map_or_else(
                                || display_name(&scanned.file_name),
                                |i| i.title.clone(),
                            ),
                            current_version: item.and_then(|i| i.version_number.clone()),
                            version_id: version.id.clone(),
                            version_number: version.version_number.clone(),
                            source: ContentSource::Modrinth,
                            project_id: Some(version.project_id.clone()),
                            delivery: Delivery::Direct,
                            page_url: None,
                        });
                    }
                    if cache_dirty && let Err(error) = cache.save(self.store.root()) {
                        tracing::warn!(%error, "保存 Modrinth 原工件名缓存失败");
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "查询 Modrinth 更新失败");
                    modrinth_failed = true;
                }
            }
        }

        // 2. CurseForge 批量指纹识别 + 最新兼容文件查询
        if curseforge.usable() && (!cf_known.is_empty() || !cf_unknown.is_empty()) {
            let mut cf_pairs: Vec<(usize, u32)> = cf_known;
            if !cf_unknown.is_empty() {
                let mut fps: Vec<(u32, usize)> = Vec::new();
                for &idx in &cf_unknown {
                    let path = self.folder(kind).join(&hashed[idx].0.disk_name);
                    if let Ok(fp) = fingerprint::fingerprint_file_async(&path).await {
                        fps.push((fp, idx));
                    }
                }
                if !fps.is_empty() {
                    let wanted: Vec<u32> = fps.iter().map(|(fp, _)| *fp).collect();
                    match curseforge.identify(&wanted).await {
                        Ok(found) => {
                            let mut cache_dirty = false;
                            for (fp, idx) in fps {
                                if let Some(file) = found.get(&fp) {
                                    cf_pairs.push((idx, file.mod_id));
                                    cache.remember_curseforge_project(&hashed[idx].1, file.mod_id);
                                    cache.remember_upstream_file_name(
                                        &hashed[idx].1,
                                        &file.file_name,
                                    );
                                    cache_dirty = true;
                                }
                            }
                            if cache_dirty && let Err(error) = cache.save(self.store.root()) {
                                tracing::warn!(%error, "保存 CurseForge 项目缓存失败");
                            }
                        }
                        Err(error) => {
                            tracing::warn!(%error, "按指纹查询 CurseForge 失败");
                            cf_failed = true;
                        }
                    }
                }
            }
            if !cf_pairs.is_empty() {
                let mut mod_ids: Vec<u32> = cf_pairs.iter().map(|(_, id)| *id).collect();
                mod_ids.sort_unstable();
                mod_ids.dedup();
                match curseforge
                    .latest_compatible_files(&mod_ids, game_version, cf_loader, kind)
                    .await
                {
                    Ok(latest_cf) => {
                        let cf_candidates: Vec<(&Scanned, &str, u32)> = cf_pairs
                            .iter()
                            .map(|&(idx, mod_id)| (&hashed[idx].0, hashed[idx].1.as_str(), mod_id))
                            .collect();
                        // 作者禁止第三方下载的 CurseForge 更新：先问 Modrinth 是否有同 SHA-1 文件
                        let blocked_hashes: Vec<String> = cf_candidates
                            .iter()
                            .filter_map(|(_, cur_sha1, mod_id)| {
                                let (file, _) = latest_cf.get(mod_id)?;
                                let new_sha1 = file.sha1()?;
                                if new_sha1.eq_ignore_ascii_case(cur_sha1) {
                                    return None;
                                }
                                file.usable_download_url().is_none().then_some(new_sha1)
                            })
                            .collect();
                        let on_modrinth = if blocked_hashes.is_empty() {
                            HashMap::new()
                        } else {
                            modrinth::files_by_sha1(client, &blocked_hashes)
                                .await
                                .unwrap_or_default()
                        };
                        let on_modrinth_set: HashSet<String> = on_modrinth.into_keys().collect();
                        apply_curseforge_updates(
                            kind,
                            &cf_candidates,
                            &records,
                            &items,
                            &latest_cf,
                            &on_modrinth_set,
                            &mut result,
                        );
                    }
                    Err(error) => {
                        tracing::warn!(%error, "查询 CurseForge 更新失败");
                        cf_failed = true;
                    }
                }
            }
        }

        result.modrinth_failed = modrinth_failed;
        result.curseforge_failed = cf_failed;
        // 两个平台都失败、或唯一需要查询的平台失败时标为查询失败
        let only_modrinth =
            cf_known_or_unknown_empty(modrinth_targets.len(), result.checked, cf_failed);
        if (modrinth_failed && cf_failed)
            || (modrinth_failed && only_modrinth)
            || (cf_failed && modrinth_targets.is_empty())
        {
            result.lookup_failed = true;
        }
        Ok(result)
    }

    #[cfg(test)]
    pub(super) async fn check_updates_with<Fut>(
        &self,
        kind: ContentKind,
        lookup: impl FnOnce(Vec<String>) -> Fut + Send,
    ) -> Result<UpdateCheckResult, ContentError>
    where
        Fut: Future<Output = Result<BTreeMap<String, modrinth::Version>, ContentError>> + Send,
    {
        let locks = self.load_locks();
        let mut cache = IdentityCache::load(self.store.root());
        let scanned = self.scan(kind)?;
        let mut result = UpdateCheckResult::default();
        let mut hashed = Vec::new();
        for file in scanned {
            if file.metadata.is_file() && locks.contains(&record_key(kind, &file.file_name)) {
                continue;
            }
            result.unchecked += 1;
            if file.metadata.is_file() {
                match self.hash_scanned_file(kind, &file, &mut cache).await {
                    Ok(sha1) => hashed.push((file, sha1)),
                    Err(error) => tracing::warn!(%error, "读取文件失败，跳过更新检查"),
                }
            }
        }
        if hashed.is_empty() {
            return Ok(result);
        }
        if let Err(error) = cache.save(self.store.root()) {
            tracing::warn!(%error, "保存更新检查的哈希缓存失败");
        }
        let hashes: Vec<String> = hashed.iter().map(|(_, sha1)| sha1.clone()).collect();
        let latest = match lookup(hashes).await {
            Ok(latest) => latest,
            Err(error) => {
                tracing::warn!(%error, "查询 Modrinth 更新失败");
                result.lookup_failed = true;
                return Ok(result);
            }
        };
        let items = self.list(kind)?;
        for (scanned, sha1) in &hashed {
            let Some(version) = latest.get(sha1) else {
                continue;
            };
            // 同一版本可以有多个文件，已装的是其中一个时也已经是最新版本。
            let current = version
                .files
                .iter()
                .filter_map(|file| file.hashes.get("sha1"))
                .any(|hash| hash.eq_ignore_ascii_case(sha1));
            let has_primary_hash = version
                .primary_file()
                .and_then(|file| file.hashes.get("sha1"))
                .is_some_and(|hash| {
                    hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit())
                });
            if !current && !has_primary_hash {
                tracing::warn!(version_id = %version.id, "更新结果缺少有效的文件哈希");
                continue;
            }
            result.checked += 1;
            result.unchecked = result.unchecked.saturating_sub(1);
            if current {
                continue;
            }
            let item = items.iter().find(|i| i.file_name == scanned.file_name);
            result.updates.push(UpdateInfo {
                kind,
                file_name: scanned.file_name.clone(),
                title: item.map_or_else(|| display_name(&scanned.file_name), |i| i.title.clone()),
                current_version: item.and_then(|i| i.version_number.clone()),
                version_id: version.id.clone(),
                version_number: version.version_number.clone(),
                source: ContentSource::Modrinth,
                project_id: Some(version.project_id.clone()),
                delivery: Delivery::Direct,
                page_url: None,
            });
        }
        Ok(result)
    }

    /// 准备更新（支持 Modrinth 与 CurseForge；CurseForge 受限文件自动尝试 Modrinth 同哈希替补或进入补件）。
    pub async fn prepare_update(
        &self,
        client: &Client,
        curseforge: &curseforge::CurseForge,
        updates: &[UpdateInfo],
    ) -> Result<PreparedUpdate, ContentError> {
        let mut entries = Vec::with_capacity(updates.len());
        let mut manual = Vec::new();
        let modrinth_ids: Vec<String> = updates
            .iter()
            .filter(|u| u.source == ContentSource::Modrinth)
            .map(|u| u.version_id.clone())
            .collect();
        let modrinth_versions = if modrinth_ids.is_empty() {
            Vec::new()
        } else {
            modrinth::fetch_versions(client, &modrinth_ids).await?
        };
        let cf_ids: Vec<u32> = updates
            .iter()
            .filter(|u| u.source == ContentSource::CurseForge)
            .map(|u| {
                u.version_id.parse::<u32>().map_err(|_| {
                    ContentError::CurseForge(format!("文件编号不对：{}", u.version_id))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let cf_files = if cf_ids.is_empty() {
            Vec::new()
        } else {
            curseforge.files(&cf_ids).await?
        };

        let mut blocked_cf = Vec::new();
        for update in updates {
            match update.source {
                ContentSource::Modrinth => {
                    let version = modrinth_versions
                        .iter()
                        .find(|v| v.id == update.version_id)
                        .ok_or_else(|| {
                            ContentError::Api(format!("找不到版本 {}", update.version_number))
                        })?;
                    let file = version.primary_file().ok_or_else(|| {
                        ContentError::Api(format!("版本 {} 没有文件", version.version_number))
                    })?;
                    let new_name = safe_file_name(&file.filename)?.to_owned();
                    let sha1 = file.hashes.get("sha1").cloned().ok_or_else(|| {
                        ContentError::Api(format!("{new_name} 没有 SHA-1，无法校验"))
                    })?;
                    entries.push(PreparedUpdateEntry {
                        update: UpdateInfo {
                            version_number: version.version_number.clone(),
                            ..update.clone()
                        },
                        project_id: version.project_id.clone(),
                        new_name: new_name.clone(),
                        upstream_file_name: new_name,
                        sha1,
                        size: file.size,
                        urls: Some(vec![file.url.clone()]),
                        source: ContentSource::Modrinth,
                    });
                }
                ContentSource::CurseForge => {
                    let fid = update.version_id.parse::<u32>().map_err(|_| {
                        ContentError::CurseForge(format!("文件编号不对：{}", update.version_id))
                    })?;
                    let file = cf_files.iter().find(|f| f.id == fid).ok_or_else(|| {
                        ContentError::CurseForge(format!("找不到版本 {}", update.version_number))
                    })?;
                    let new_name = safe_file_name(&file.file_name)?.to_owned();
                    let sha1 = file.sha1().ok_or_else(|| {
                        ContentError::CurseForge(format!("{new_name} 没有 SHA-1，无法校验"))
                    })?;
                    let entry = PreparedUpdateEntry {
                        update: UpdateInfo {
                            version_number: if file.display_name.trim().is_empty() {
                                update.version_number.clone()
                            } else {
                                file.display_name.clone()
                            },
                            ..update.clone()
                        },
                        project_id: file.mod_id.to_string(),
                        new_name: new_name.clone(),
                        upstream_file_name: new_name,
                        sha1,
                        size: file.file_length,
                        urls: file.usable_download_url().map(|u| vec![u.to_owned()]),
                        source: ContentSource::CurseForge,
                    };
                    if entry.urls.is_some() {
                        entries.push(entry);
                    } else {
                        blocked_cf.push((entry, file.mod_id, file.id));
                    }
                }
            }
        }
        if !blocked_cf.is_empty() {
            let hashes: Vec<String> = blocked_cf.iter().map(|(e, ..)| e.sha1.clone()).collect();
            let found = modrinth::files_by_sha1(client, &hashes)
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, "问 Modrinth 有没有同样的更新文件失败，走补件");
                    Default::default()
                });
            let missing_mod_ids: Vec<u32> = blocked_cf
                .iter()
                .filter(|(e, ..)| !found.contains_key(&e.sha1) && e.update.page_url.is_none())
                .map(|(_, mod_id, _)| *mod_id)
                .collect();
            let mods = if missing_mod_ids.is_empty() {
                HashMap::new()
            } else {
                curseforge.mods(&missing_mod_ids).await.unwrap_or_default()
            };
            for (mut entry, mod_id, file_id) in blocked_cf {
                match found.get(&entry.sha1) {
                    Some(on_modrinth) => entry.urls = Some(vec![on_modrinth.url.clone()]),
                    None => {
                        let page_url = entry.update.page_url.clone().or_else(|| {
                            curseforge::download_page(
                                mods.get(&mod_id)
                                    .and_then(|m| m.links.website_url.as_deref()),
                                file_id,
                            )
                        });
                        manual.push(ManualFile {
                            project_id: mod_id,
                            file_id,
                            project_name: entry.update.title.clone(),
                            display_name: entry.update.version_number.clone(),
                            file_name: entry.new_name.clone(),
                            size: entry.size as f64,
                            required: true,
                            kind: entry.update.kind,
                            page_url,
                            icon_url: None,
                            sha1: entry.sha1.clone(),
                            path: format!("{}/{}", entry.update.kind.folder(), entry.new_name),
                        });
                    }
                }
                entries.push(entry);
            }
        }
        Ok(PreparedUpdate { entries, manual })
    }

    /// 按命名策略为待更新或切换版本的资源计算目标文件名（保留本地前后缀并同步更新补件清单）。
    pub async fn apply_update_naming<F>(
        &self,
        prepared: &mut PreparedUpdate,
        options: FileNamingOptions,
        mut zh_lookup: F,
    ) where
        F: FnMut(ContentSource, &str) -> Option<String>,
    {
        let records = self.load_records();
        let mut cache = IdentityCache::load(self.store.root());
        for entry in &mut prepared.entries {
            let kind = entry.update.kind;
            let cur_file = &entry.update.file_name;
            let known_upstream = self
                .resolve_known_upstream(
                    kind,
                    cur_file,
                    entry.source,
                    &entry.project_id,
                    &records,
                    &mut cache,
                )
                .await;
            let zh = if options.append_chinese_name_on_download {
                zh_lookup(entry.source, &entry.project_id)
            } else {
                None
            };
            let target = crate::filename::resolve_updated_filename(
                cur_file,
                known_upstream.as_deref(),
                &entry.upstream_file_name,
                options.preserve_local_affixes_on_update,
                options.append_chinese_name_on_download,
                zh.as_deref(),
            );
            if target != entry.new_name {
                if entry.urls.is_none() {
                    sync_manual_entry_filename(
                        &mut prepared.manual,
                        kind,
                        &entry.sha1,
                        &entry.new_name,
                        &target,
                    );
                }
                entry.new_name = target;
            }
        }
    }

    /// 三级回溯已知旧原工件名：直接安装记录 → 当前文件 SHA-1 识别缓存 → 同目录同项目唯一孤儿记录
    async fn resolve_known_upstream(
        &self,
        kind: ContentKind,
        cur_file: &str,
        source: ContentSource,
        project_id: &str,
        records: &Records,
        cache: &mut IdentityCache,
    ) -> Option<String> {
        if let Some(upstream) = records
            .get(&record_key(kind, cur_file))
            .and_then(|r| r.upstream_file_name.as_ref())
            .filter(|s| !s.trim().is_empty())
        {
            return Some(upstream.clone());
        }

        if let Ok((old_path, disabled)) = self.existing(kind, cur_file)
            && let Ok(meta) = std::fs::metadata(&old_path)
            && meta.is_file()
        {
            let disk_name = if disabled {
                format!("{cur_file}{DISABLED_SUFFIX}")
            } else {
                cur_file.to_owned()
            };
            let key = file_key(kind.folder(), &disk_name, &meta);
            let sha1 = if let Some(cached) = cache.hash_of(&key) {
                Some(cached.clone())
            } else {
                sha1_file(&old_path).await.ok().inspect(|h| {
                    cache.remember_hash(key, h.clone());
                })
            };
            if let Some(sha1) = sha1
                && let Some(upstream) = cache.upstream_file_name(&sha1)
            {
                return Some(upstream.to_owned());
            }
        }

        let prefix = format!("{}/", kind.folder());
        let mut orphans: Vec<String> = records
            .iter()
            .filter_map(|(k, rec)| {
                let rel = k.strip_prefix(&prefix)?;
                let upstream = rec.upstream_file_name.as_deref()?.trim();
                if upstream.is_empty() || rec.source != source || rec.project_id != project_id {
                    return None;
                }
                self.existing(kind, rel)
                    .is_err()
                    .then(|| upstream.to_owned())
            })
            .collect();
        orphans.sort();
        orphans.dedup();
        if orphans.len() == 1 {
            return orphans.into_iter().next();
        }
        let cur_leaf = cur_file.rsplit('/').next().unwrap_or(cur_file);
        let mut matched: Vec<String> = orphans
            .into_iter()
            .filter(|up| {
                let stem = up
                    .strip_suffix(".jar")
                    .or_else(|| up.strip_suffix(".litemod"))
                    .or_else(|| up.strip_suffix(".zip"))
                    .unwrap_or(up);
                !stem.is_empty() && cur_leaf.matches(stem).count() == 1
            })
            .collect();
        (matched.len() == 1).then(|| matched.remove(0))
    }

    /// 更新第一步：把新文件全部下载到临时目录并校验；若有受限补件文件则等待补件完成。
    pub async fn download_update<F>(
        &self,
        downloader: &Downloader,
        prepared: PreparedUpdate,
        claim: Option<&ClaimSession>,
        cancel: &CancellationToken,
        on_progress: F,
    ) -> Result<StagedUpdate, ContentError>
    where
        F: Fn(DownloadProgress) + Send + Sync,
    {
        let staged = StagedUpdate {
            prepared,
            dir: new_staging_dir(self.store.root()),
        };
        let mut items = Vec::new();
        for (index, entry) in staged.prepared.entries.iter().enumerate() {
            if let Some(urls) = &entry.urls {
                items.push(DownloadItem {
                    urls: urls.clone(),
                    path: staged.path_of(index, &entry.new_name)?,
                    sha1: Some(entry.sha1.clone()),
                    size: (entry.size > 0).then_some(entry.size),
                    ..Default::default()
                });
            }
        }
        downloader.download_all(&items, cancel, on_progress).await?;
        if staged.prepared.entries.iter().any(|e| e.urls.is_none()) {
            let session = claim.ok_or_else(|| {
                ContentError::Message("有要手动下载的更新文件，但没有开始补件".to_owned())
            })?;
            session.wait(cancel).await?;
        }
        Ok(staged)
    }

    /// 更新第二步：整批事务替换（要么全换、要么全退），旧文件进仓库，记入可撤销的改动历史；
    /// 若旧文件锁定了版本（如手动切换版本），将锁迁移到新文件名。
    pub async fn finish_update(
        &self,
        mut staged: StagedUpdate,
        verb: &str,
    ) -> Result<(), ContentError> {
        self.settle().await?;
        self.snapshot_before_change().await;
        let mut draft = self.draft();
        let cache = IdentityCache::load(self.store.root());
        let mut locks = self.load_locks();
        let mut locks_changed = false;
        let mut changes = Vec::new();
        let mut updated_upstreams: Vec<(String, String)> = Vec::new();
        let entries = std::mem::take(&mut staged.prepared.entries);
        for (index, entry) in entries.into_iter().enumerate() {
            let update = &entry.update;
            let kind = update.kind;
            let (old_path, disabled) = self.existing(kind, &update.file_name)?;
            let old_sha1 = sha1_file(&old_path)
                .await
                .map_err(|source| io_error(&old_path, source))?;
            let was_enabled = draft.active.is_enabled(kind, &update.file_name, disabled);
            // 正在用的光影 / 材质包：换成新文件名，位置不变
            draft
                .active
                .replace(kind, &update.file_name, &entry.new_name);
            draft.plan.take(
                rel_path(kind, &update.file_name, disabled)?,
                old_sha1.clone(),
            );
            let old_key = record_key(kind, &update.file_name);
            let new_key = record_key(kind, &entry.new_name);
            if old_key != new_key && locks.remove(&old_key) {
                locks.insert(new_key.clone());
                locks_changed = true;
            }
            let old_record = draft.records.remove(&old_key);
            if old_record.is_none() {
                let prefix = format!("{}/", kind.folder());
                let stale_keys: Vec<String> = draft
                    .records
                    .iter()
                    .filter_map(|(k, rec)| {
                        let rel = k.strip_prefix(&prefix)?;
                        (rec.source == entry.source
                            && rec.project_id == entry.project_id
                            && self.existing(kind, rel).is_err())
                        .then(|| k.clone())
                    })
                    .collect();
                for stale in stale_keys {
                    draft.records.remove(&stale);
                }
            }
            let removed = FileRef {
                file_name: update.file_name.clone(),
                sha1: old_sha1.clone(),
                disabled,
                enabled: was_enabled,
                record: old_record.clone(),
            };

            let new_rel = rel_path(kind, &entry.new_name, disabled)?;
            if self.occupied(&draft.plan, &new_rel) {
                let same = draft.plan.is_placed(&new_rel)
                    || sha1_file(&self.resolve(&new_rel)?)
                        .await
                        .is_ok_and(|h| h.eq_ignore_ascii_case(&entry.sha1));
                if !same {
                    return Err(ContentError::Message(format!(
                        "实例里已经有一个叫「{}」的文件，先删掉它再更新",
                        entry.new_name
                    )));
                }
                changes.push(Change {
                    kind,
                    removed: Some(removed),
                    added: None,
                });
                continue;
            }
            match &entry.urls {
                Some(_) => draft.plan.place_staged(
                    new_rel,
                    entry.sha1.clone(),
                    staged.path_of(index, &entry.new_name)?,
                ),
                None => draft.plan.place_stored(new_rel, entry.sha1.clone()),
            }
            let record = Record {
                project_id: entry.project_id.clone(),
                version_id: update.version_id.clone(),
                title: old_record
                    .as_ref()
                    .map_or_else(|| update.title.clone(), |r| r.title.clone()),
                version_number: update.version_number.clone(),
                icon_url: carried_icon(old_record.as_ref(), &cache, &old_sha1),
                source: entry.source,
                auto_dependency: old_record.as_ref().is_some_and(|r| r.auto_dependency),
                dep_projects: old_record
                    .as_ref()
                    .map_or_else(Vec::new, |r| r.dep_projects.clone()),
                upstream_file_name: Some(entry.upstream_file_name.clone()),
            };
            updated_upstreams.push((entry.sha1.clone(), entry.upstream_file_name));
            draft.records.insert(new_key, record.clone());
            changes.push(Change {
                kind,
                removed: Some(removed),
                added: Some(FileRef {
                    file_name: entry.new_name,
                    sha1: entry.sha1,
                    disabled,
                    enabled: was_enabled,
                    record: Some(record),
                }),
            });
        }
        let summary = summarize(verb, &changes);
        let history = self.pushed_history(HistoryAction::Update, summary.clone(), changes);
        self.commit(draft, &summary, Some(history)).await?;
        if !updated_upstreams.is_empty() {
            let mut cache = IdentityCache::load(self.store.root());
            for (sha1, upstream) in updated_upstreams {
                cache.remember_upstream_file_name(&sha1, &upstream);
            }
            if let Err(error) = cache.save(self.store.root()) {
                tracing::warn!(%error, "保存更新后的原工件名缓存失败");
            }
        }
        if locks_changed && let Err(error) = self.save_locks(&locks) {
            tracing::warn!(%error, "迁移版本锁定记录失败");
        }
        drop(staged);
        Ok(())
    }

    /// 更新（便捷入口：准备 + 下载 + 替换；若包含 CurseForge 受限补件文件请调用三段式接口）。
    pub async fn update<F>(
        &self,
        curseforge: &curseforge::CurseForge,
        downloader: &Downloader,
        updates: &[UpdateInfo],
        claim: Option<&ClaimSession>,
        cancel: &CancellationToken,
        on_progress: F,
    ) -> Result<(), ContentError>
    where
        F: Fn(DownloadProgress) + Send + Sync,
    {
        let prepared = self
            .prepare_update(&curseforge.http(), curseforge, updates)
            .await?;
        let staged = self
            .download_update(downloader, prepared, claim, cancel, on_progress)
            .await?;
        self.finish_update(staged, "更新").await
    }

    /// 文件在磁盘上的位置（「在文件夹中显示」用）。
    pub fn locate(&self, kind: ContentKind, file_name: &str) -> Result<PathBuf, ContentError> {
        safe_content_name(kind, file_name)?;
        Ok(self.existing(kind, file_name)?.0)
    }

    /// 一次删好几个（文件进仓库，可以撤销）：只记一条改动历史，一次撤销全部回来。
    /// 文件夹形式的光影、材质包跳过。要么全删、要么一个不删（中途出错就退回）。
    pub async fn remove_many(
        &self,
        kind: ContentKind,
        file_names: &[String],
    ) -> Result<usize, ContentError> {
        for name in file_names {
            safe_content_name(kind, name)?;
        }
        if file_names.is_empty() {
            return Ok(0);
        }
        self.settle().await?;
        self.snapshot_before_change().await;
        let titles: BTreeMap<String, String> = self
            .list(kind)?
            .into_iter()
            .map(|i| (i.file_name, i.title))
            .collect();
        let mut draft = self.draft();
        let mut changes = Vec::new();
        let mut names = Vec::new();
        let mut seen = HashSet::new();
        for file_name in file_names {
            if !seen.insert(file_name.to_lowercase()) {
                continue;
            }
            let (path, disabled) = self.existing(kind, file_name)?;
            if path.is_dir() {
                continue;
            }
            let sha1 = sha1_file(&path)
                .await
                .map_err(|source| io_error(&path, source))?;
            let removed = draft.take(kind, file_name, disabled, sha1)?;
            changes.push(Change {
                kind,
                removed: Some(removed),
                added: None,
            });
            names.push(
                titles
                    .get(file_name)
                    .cloned()
                    .unwrap_or_else(|| display_name(file_name)),
            );
        }
        if changes.is_empty() {
            return Ok(0);
        }
        let count = changes.len();
        let summary = match names.as_slice() {
            [one] => format!("删除 {one}"),
            many => {
                let shown: Vec<&str> = many.iter().take(3).map(String::as_str).collect();
                let more = if many.len() > 3 { "……" } else { "" };
                format!("删除 {} 项：{}{more}", many.len(), shown.join("、"))
            }
        };
        let history = self.pushed_history(HistoryAction::Remove, summary.clone(), changes);
        self.commit(draft, &summary, Some(history)).await?;
        let mut locks = self.load_locks();
        let mut locks_changed = false;
        for file_name in file_names {
            if locks.remove(&record_key(kind, file_name)) {
                locks_changed = true;
            }
        }
        if locks_changed && let Err(error) = self.save_locks(&locks) {
            tracing::warn!(%error, "清理已删除文件的版本锁定失败");
        }
        Ok(count)
    }

    /// 删除：文件进仓库（可以撤销），不是真删。
    pub async fn remove(&self, kind: ContentKind, file_name: &str) -> Result<(), ContentError> {
        safe_content_name(kind, file_name)?;
        let (path, _) = self.existing(kind, file_name)?;
        if path.is_dir() {
            return Err(ContentError::Message(
                "文件夹形式的光影或材质包请在文件夹里手动删除".to_owned(),
            ));
        }
        self.remove_many(kind, &[file_name.to_owned()])
            .await
            .map(|_| ())
    }

    /// 一次启用 / 停用好几个：模组改名，光影、材质包改设置。要么全改、要么一个不改。
    /// 返回真的改了的那些（已经是这个样子的不算）。不记改动历史（和单个开关一样），
    /// 界面上的「撤销」就是反过来再调一次。
    pub async fn set_many_enabled(
        &self,
        kind: ContentKind,
        file_names: &[String],
        enabled: bool,
    ) -> Result<Vec<String>, ContentError> {
        for name in file_names {
            safe_content_name(kind, name)?;
        }
        if file_names.is_empty() {
            return Ok(Vec::new());
        }
        self.settle().await?;
        self.snapshot_before_change().await;
        let mut draft = self.draft();
        let mut changed = Vec::new();
        let mut seen = HashSet::new();
        for name in file_names {
            if !seen.insert(name.to_lowercase()) {
                continue;
            }
            let (_, disabled) = self.existing(kind, name)?;
            if draft.active.is_enabled(kind, name, disabled) == enabled {
                continue;
            }
            if kind == ContentKind::Mod {
                draft.plan.rename(
                    rel_path(kind, name, disabled)?,
                    rel_path(kind, name, !disabled)?,
                );
            } else {
                draft.active.set(kind, name, enabled);
            }
            changed.push(name.clone());
        }
        if changed.is_empty() {
            return Ok(changed);
        }
        let verb = if enabled { "启用" } else { "停用" };
        let summary = match changed.as_slice() {
            [one] => format!("{verb} {}", display_name(one)),
            many => format!("{verb} {} 项", many.len()),
        };
        self.commit(draft, &summary, None).await?;
        Ok(changed)
    }

    pub(super) fn load_history(&self) -> Vec<HistoryEntry> {
        match read_json(&self.meta_path(HISTORY_FILE)) {
            Ok(Some(history)) => history,
            Ok(None) => Vec::new(),
            Err(error) => {
                tracing::warn!(%error, "改动历史读不了，按空处理");
                Vec::new()
            }
        }
    }

    /// 加上一条之后的完整改动历史（超过上限的旧条目丢掉），交给 [`Self::commit`] 写
    pub(super) fn pushed_history(
        &self,
        action: HistoryAction,
        summary: String,
        changes: Vec<Change>,
    ) -> Vec<HistoryEntry> {
        let mut history = self.load_history();
        history.push(HistoryEntry {
            id: uuid::Uuid::new_v4().simple().to_string(),
            at: lumi_foundation::now_millis() as f64,
            action,
            summary,
            changes,
            rolled_back: false,
        });
        let overflow = history.len().saturating_sub(MAX_HISTORY);
        history.drain(..overflow);
        history
    }

    /// 改动历史（新的在前）。
    pub fn history(&self) -> Vec<HistoryView> {
        self.load_history()
            .into_iter()
            .rev()
            .map(|e| HistoryView {
                count: u32::try_from(e.changes.len()).unwrap_or(u32::MAX),
                id: e.id,
                at: e.at,
                action: e.action,
                summary: e.summary,
                rolled_back: e.rolled_back,
            })
            .collect()
    }

    /// 撤销一次改动：这次加进来的文件进仓库，这次换掉 / 删掉的文件从仓库放回来。
    /// 要么撤销完整、要么一点不动。
    pub async fn rollback(&self, id: &str) -> Result<(), ContentError> {
        self.settle().await?;
        let mut history = self.load_history();
        let index = history
            .iter()
            .position(|e| e.id == id)
            .ok_or_else(|| ContentError::Message("找不到这条改动记录".to_owned()))?;
        let entry = &history[index];
        if entry.rolled_back {
            return Err(ContentError::Message("这次改动已经撤销过了".to_owned()));
        }
        // 先确认要放回的文件都还在仓库里，缺一个就整个不做
        // （这次加进来的文件撤销时会先进仓库，内容一样的不用另外有备份：比如只是启用 / 停用变了）
        let incoming: HashSet<&str> = entry
            .changes
            .iter()
            .filter_map(|c| c.added.as_ref())
            .map(|a| a.sha1.as_str())
            .collect();
        if let Some(missing) = entry
            .changes
            .iter()
            .filter_map(|c| c.removed.as_ref())
            .find(|r| !self.store.contains(&r.sha1) && !incoming.contains(r.sha1.as_str()))
        {
            return Err(ContentError::Message(format!(
                "仓库里找不到 {} 的备份，无法撤销",
                missing.file_name
            )));
        }
        self.snapshot_before_change().await;
        let mut draft = self.draft();
        // 这次加进来的先收走
        for change in entry.changes.iter().rev() {
            if let Some(added) = &change.added
                && let Ok((path, disabled)) = self.existing(change.kind, &added.file_name)
                && path.is_file()
            {
                let sha1 = sha1_file(&path)
                    .await
                    .map_err(|source| io_error(&path, source))?;
                draft.take(change.kind, &added.file_name, disabled, sha1)?;
            }
        }
        // 换掉 / 删掉的放回来
        for change in entry.changes.iter().rev() {
            let Some(removed) = &change.removed else {
                continue;
            };
            let rel = rel_path(change.kind, &removed.file_name, removed.disabled)?;
            if self.occupied(&draft.plan, &rel) {
                // 那个位置上已经有文件、而且不是这次要收走的：内容一样就不用放，不一样不敢盖
                let same = !draft.plan.is_placed(&rel)
                    && sha1_file(&self.resolve(&rel)?)
                        .await
                        .is_ok_and(|h| h.eq_ignore_ascii_case(&removed.sha1));
                if !same {
                    return Err(ContentError::Message(format!(
                        "实例里已经有「{}」（可能是后来放进去的），先把它移走再撤销",
                        removed.file_name
                    )));
                }
            } else {
                draft.plan.place_stored(rel, removed.sha1.clone());
            }
            if let Some(record) = &removed.record {
                draft
                    .records
                    .insert(record_key(change.kind, &removed.file_name), record.clone());
            }
            if removed.enabled {
                draft.active.set(change.kind, &removed.file_name, true);
            }
        }
        let summary = format!("撤销「{}」", entry.summary);
        history[index].rolled_back = true;
        self.commit(draft, &summary, Some(history)).await
    }
}
