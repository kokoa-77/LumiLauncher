//! 远程内容安装计划、两阶段下载提交与本地文件导入。

use super::*;
use futures_util::stream::{self, StreamExt};

/// 单次批量预检与加入待装清单的最大项目数。
pub const MAX_BATCH_RESOLVE_ITEMS: usize = 50;

/// 批量预检的单个请求项目（来源平台、项目 ID、资源类型与展示名）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct BatchResolveItem {
    pub source: ContentSource,
    pub project_id: String,
    pub kind: ContentKind,
    pub title: String,
}

/// 批量预检中单条解析失败的条目摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct BatchResolveFailure {
    pub source: ContentSource,
    pub project_id: String,
    pub title: String,
    /// 对应 `error.backend.*` 错误码，便于前端按语言展示。
    pub code: String,
    pub reason: String,
}

/// 批量预检合并结果（全局去重后的待装计划 + 被跳过的失败项）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct BatchResolveResult {
    pub items: Vec<modrinth::PlanItem>,
    pub failed: Vec<BatchResolveFailure>,
}

fn reason_priority(reason: modrinth::PlanReason) -> u8 {
    match reason {
        modrinth::PlanReason::Requested => 2,
        modrinth::PlanReason::ShaderLoader => 1,
        modrinth::PlanReason::Dependency => 0,
    }
}

/// 合并多个独立解析计划：按 `(source, project_id)` 与 `(source, version_id)` 全局去重，
/// 当同一项目既被用户显式选择又作为前置出现时升级保留最高优先级原因，并按 `Requested -> ShaderLoader -> Dependency` 稳定排序。
pub fn merge_batch_plans(plans: Vec<Vec<modrinth::PlanItem>>) -> Vec<modrinth::PlanItem> {
    let mut by_project: HashMap<(ContentSource, String), usize> = HashMap::new();
    let mut merged: Vec<modrinth::PlanItem> = Vec::new();

    for plan in plans {
        for item in plan {
            let key = (item.source, item.project_id.clone());
            if let Some(&idx) = by_project.get(&key) {
                if reason_priority(item.reason) > reason_priority(merged[idx].reason) {
                    merged[idx] = item;
                }
            } else {
                let idx = merged.len();
                by_project.insert(key, idx);
                merged.push(item);
            }
        }
    }

    let mut seen_versions: HashSet<(ContentSource, String)> = HashSet::new();
    let mut requested = Vec::new();
    let mut shader_loaders = Vec::new();
    let mut dependencies = Vec::new();

    for item in merged {
        if !seen_versions.insert((item.source, item.version_id.clone())) {
            continue;
        }
        match item.reason {
            modrinth::PlanReason::Requested => requested.push(item),
            modrinth::PlanReason::ShaderLoader => shader_loaders.push(item),
            modrinth::PlanReason::Dependency => dependencies.push(item),
        }
    }

    requested.extend(shader_loaders);
    requested.extend(dependencies);
    requested
}

fn batch_failure_code(err: &ContentError) -> &'static str {
    match err {
        ContentError::NoCompatibleVersion { .. } => "content.no_version",
        ContentError::NeedsLoader => "content.needs_loader",
        ContentError::NoCurseForgeKey => "curseforge.no_key",
        ContentError::CurseForgeDenied { .. } => "curseforge.denied",
        ContentError::Http(_) => "network.failed",
        _ => "content.failed",
    }
}

impl InstanceContent {
    /// 安装前把要装的文件都查清楚：下载地址、哈希、放哪个文件夹。
    /// CurseForge 上作者禁止第三方下载的文件，先找 Modrinth 上一模一样的文件（同一个 SHA-1），
    /// 找不到的列进 `manual`：调用方要开始补件，让用户在浏览器里下载。
    pub async fn prepare_install(
        &self,
        client: &Client,
        curseforge: &curseforge::CurseForge,
        plan: &[modrinth::PlanItem],
    ) -> Result<PreparedInstall, ContentError> {
        let mut entries = Vec::new();
        let plan_dep_projects: Vec<String> = plan
            .iter()
            .filter(|p| p.kind == ContentKind::Mod && p.reason == modrinth::PlanReason::Dependency)
            .map(|p| p.project_id.clone())
            .collect();
        let mut seen_mr_versions = HashSet::new();
        let modrinth_ids: Vec<String> = plan
            .iter()
            .filter(|p| p.source == ContentSource::Modrinth)
            .filter(|p| seen_mr_versions.insert(p.version_id.clone()))
            .map(|p| p.version_id.clone())
            .collect();
        for version in modrinth::fetch_versions(client, &modrinth_ids).await? {
            let file = version.primary_file().ok_or_else(|| {
                ContentError::Api(format!("版本 {} 没有文件", version.version_number))
            })?;
            let planned = plan
                .iter()
                .find(|p| p.source == ContentSource::Modrinth && p.version_id == version.id);
            let file_name = safe_file_name(&file.filename)?.to_owned();
            let sha1 =
                file.hashes.get("sha1").cloned().ok_or_else(|| {
                    ContentError::Api(format!("{file_name} 没有 SHA-1，无法校验"))
                })?;
            let auto_dependency =
                planned.is_some_and(|p| p.reason == modrinth::PlanReason::Dependency);
            let dep_projects =
                if !auto_dependency && planned.is_some_and(|p| p.kind == ContentKind::Mod) {
                    plan_dep_projects
                        .iter()
                        .filter(|pid| **pid != version.project_id)
                        .cloned()
                        .collect()
                } else {
                    Vec::new()
                };
            entries.push(Prepared {
                kind: planned.map_or(ContentKind::Mod, |p| p.kind),
                record: Record {
                    project_id: version.project_id.clone(),
                    version_id: version.id.clone(),
                    title: planned.map_or_else(|| file_name.clone(), |p| p.title.clone()),
                    version_number: version.version_number.clone(),
                    icon_url: planned.and_then(|p| p.icon_url.clone()),
                    source: ContentSource::Modrinth,
                    auto_dependency,
                    dep_projects,
                    upstream_file_name: Some(file_name.clone()),
                },
                file_name,
                sha1,
                size: file.size,
                urls: Some(vec![file.url.clone()]),
            });
        }

        let mut manual = Vec::new();
        let mut seen_cf_versions = HashSet::new();
        let cf_items: Vec<&modrinth::PlanItem> = plan
            .iter()
            .filter(|p| p.source == ContentSource::CurseForge)
            .filter(|p| seen_cf_versions.insert(p.version_id.as_str()))
            .collect();
        if !cf_items.is_empty() {
            let ids = cf_items
                .iter()
                .map(|p| {
                    p.version_id.parse::<u32>().map_err(|_| {
                        ContentError::CurseForge(format!("文件编号不对：{}", p.version_id))
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            let files = curseforge.files(&ids).await?;
            let mut blocked = Vec::new();
            for item in cf_items {
                let file = files
                    .iter()
                    .find(|f| {
                        f.id.to_string() == item.version_id
                            && f.mod_id.to_string() == item.project_id
                    })
                    .ok_or_else(|| {
                        ContentError::CurseForge(format!("找不到 {} 的这个版本", item.title))
                    })?;
                let file_name = safe_file_name(&file.file_name)?.to_owned();
                let sha1 = file.sha1().ok_or_else(|| {
                    ContentError::CurseForge(format!("{file_name} 没有 SHA-1，无法校验"))
                })?;
                let auto_dependency = item.reason == modrinth::PlanReason::Dependency;
                let dep_projects = if !auto_dependency && item.kind == ContentKind::Mod {
                    plan_dep_projects
                        .iter()
                        .filter(|pid| **pid != item.project_id)
                        .cloned()
                        .collect()
                } else {
                    Vec::new()
                };
                let entry = Prepared {
                    kind: item.kind,
                    file_name: file_name.clone(),
                    sha1,
                    size: file.file_length,
                    urls: file.usable_download_url().map(|url| vec![url.to_owned()]),
                    record: Record {
                        project_id: item.project_id.clone(),
                        version_id: item.version_id.clone(),
                        title: item.title.clone(),
                        version_number: item.version_number.clone(),
                        icon_url: item.icon_url.clone(),
                        source: ContentSource::CurseForge,
                        auto_dependency,
                        dep_projects,
                        upstream_file_name: Some(file_name.clone()),
                    },
                };
                if entry.urls.is_some() {
                    entries.push(entry);
                } else {
                    blocked.push((entry, item, file.id));
                }
            }
            if !blocked.is_empty() {
                let hashes: Vec<String> = blocked.iter().map(|(e, ..)| e.sha1.clone()).collect();
                let found = modrinth::files_by_sha1(client, &hashes)
                    .await
                    .unwrap_or_else(|error| {
                        tracing::warn!(%error, "问 Modrinth 有没有同样的文件失败，全部走补件");
                        Default::default()
                    });
                for (mut entry, item, file_id) in blocked {
                    match found.get(&entry.sha1) {
                        Some(on_modrinth) => entry.urls = Some(vec![on_modrinth.url.clone()]),
                        None => manual.push(ManualFile {
                            project_id: item.project_id.parse().unwrap_or_default(),
                            file_id,
                            project_name: item.title.clone(),
                            display_name: item.version_number.clone(),
                            file_name: entry.file_name.clone(),
                            size: entry.size as f64,
                            required: true,
                            kind: entry.kind,
                            page_url: item.page_url.clone(),
                            icon_url: item.icon_url.clone(),
                            sha1: entry.sha1.clone(),
                            path: format!("{}/{}", entry.kind.folder(), entry.file_name),
                        }),
                    }
                    entries.push(entry);
                }
            }
        }
        Ok(PreparedInstall { entries, manual })
    }

    /// 安装准备好的文件：[`Self::download_install`] + [`Self::finish_install`]。
    pub async fn install<F>(
        &self,
        downloader: &Downloader,
        prepared: PreparedInstall,
        claim: Option<&ClaimSession>,
        cancel: &CancellationToken,
        on_progress: F,
    ) -> Result<(), ContentError>
    where
        F: Fn(DownloadProgress) + Send + Sync,
    {
        let staged = self
            .download_install(downloader, prepared, claim, cancel, on_progress)
            .await?;
        self.finish_install(staged).await
    }

    /// 安装的第一步：把文件下到这次安装自己的临时文件夹（不碰实例，几个安装可以同时下）。
    /// 有要用户补的文件（`prepared.manual` 不为空）时必须给 `claim`：先把能下的下完，再等用户补齐。
    pub async fn download_install<F>(
        &self,
        downloader: &Downloader,
        prepared: PreparedInstall,
        claim: Option<&ClaimSession>,
        cancel: &CancellationToken,
        on_progress: F,
    ) -> Result<StagedInstall, ContentError>
    where
        F: Fn(DownloadProgress) + Send + Sync,
    {
        let staged = StagedInstall {
            prepared,
            dir: self
                .store
                .root()
                .join(STAGING_DIR)
                .join(uuid::Uuid::new_v4().simple().to_string()),
        };
        let mut items = Vec::new();
        for entry in &staged.prepared.entries {
            if let Some(urls) = &entry.urls {
                items.push(DownloadItem {
                    urls: urls.clone(),
                    path: staged.path_of(entry)?,
                    sha1: Some(entry.sha1.clone()),
                    size: (entry.size > 0).then_some(entry.size),
                    ..Default::default()
                });
            }
        }
        downloader.download_all(&items, cancel, on_progress).await?;
        if staged.prepared.entries.iter().any(|e| e.urls.is_none()) {
            let session = claim.ok_or_else(|| {
                ContentError::Message("有要手动下载的文件，但没有开始补件".to_owned())
            })?;
            // 补齐的文件进了内容仓库，放进实例时从仓库拿
            session.wait(cancel).await?;
        }
        Ok(staged)
    }

    /// 安装的第二步：把下好的文件放进实例。装完自动启用：光影设为当前，材质包加到列表最上面。
    /// 记一条可撤销的历史。同一个实例同一时间只能有一个在做（调用方排队）。
    /// 实例里已经有一模一样的文件（另一个安装刚装了同一个前置）就不动它，也不记进这次的历史，
    /// 免得撤销这次时把别人要的前置删掉。同名但内容不一样的旧文件先收进仓库，撤销时放回来。
    /// 整批要么都放进去，要么一个都不放（改动日志）。
    pub async fn finish_install(&self, mut staged: StagedInstall) -> Result<(), ContentError> {
        self.settle().await?;
        self.snapshot_before_change().await;
        let mut draft = self.draft();
        let mut cache = IdentityCache::load(self.store.root());
        let mut scanned_by_kind: HashMap<ContentKind, Vec<(Scanned, String)>> = HashMap::new();
        let mut batch_hashes: HashSet<(ContentKind, String)> = HashSet::new();
        let mut installed_upstreams: Vec<(String, String)> = Vec::new();
        let mut changes = Vec::new();
        for entry in std::mem::take(&mut staged.prepared.entries) {
            let rel = rel_path(entry.kind, &entry.file_name, false)?;
            if draft.plan.is_placed(&rel) {
                continue;
            }
            let sha1_lower = entry.sha1.to_ascii_lowercase();
            if batch_hashes.contains(&(entry.kind, sha1_lower.clone())) {
                continue;
            }
            let mut removed = None;
            if let Ok((path, disabled)) = self.existing(entry.kind, &entry.file_name) {
                if path.is_dir() {
                    return Err(ContentError::Message(format!(
                        "实例里已经有一个叫「{}」的文件夹",
                        entry.file_name
                    )));
                }
                let old = sha1_file(&path)
                    .await
                    .map_err(|source| io_error(&path, source))?;
                if old.eq_ignore_ascii_case(&entry.sha1) {
                    clear_auto_dependency_if_explicit(
                        &mut draft.records,
                        entry.kind,
                        &entry.file_name,
                        entry.record.auto_dependency,
                    );
                    tracing::info!(file = %entry.file_name, "实例里已经有一模一样的文件，不重复装");
                    batch_hashes.insert((entry.kind, sha1_lower));
                    continue;
                }
                // 同名但内容不一样：旧的先收进仓库（以前直接盖掉，撤销不回来）
                removed = Some(draft.take(entry.kind, &entry.file_name, disabled, old)?);
            }
            if let std::collections::hash_map::Entry::Vacant(slot) =
                scanned_by_kind.entry(entry.kind)
            {
                slot.insert(self.hash_files(entry.kind, &mut cache).await?);
            }
            if removed.is_none()
                && let Some((same_file, _)) = scanned_by_kind.get(&entry.kind).and_then(|list| {
                    list.iter().find(|(s, old_sha1)| {
                        old_sha1.eq_ignore_ascii_case(&entry.sha1)
                            && rel_path(entry.kind, &s.file_name, s.disabled)
                                .is_ok_and(|r| !draft.plan.is_taken(&r))
                    })
                })
            {
                clear_auto_dependency_if_explicit(
                    &mut draft.records,
                    entry.kind,
                    &same_file.file_name,
                    entry.record.auto_dependency,
                );
                tracing::info!(
                    existing = %same_file.file_name,
                    new = %entry.file_name,
                    "实例里已存在同哈希资源文件，跳过重复安装"
                );
                batch_hashes.insert((entry.kind, sha1_lower));
                continue;
            }
            if removed.is_none() && !entry.file_name.contains('/') {
                let target_base = crate::filename::strip_chinese_prefix(&entry.file_name);
                if let Some((old_file, old_sha1)) =
                    scanned_by_kind.get(&entry.kind).and_then(|list| {
                        list.iter().find(|(s, _)| {
                            s.mod_dir.is_none()
                                && crate::filename::strip_chinese_prefix(&s.file_name)
                                    .eq_ignore_ascii_case(target_base)
                                && rel_path(entry.kind, &s.file_name, s.disabled)
                                    .is_ok_and(|r| !draft.plan.is_taken(&r))
                        })
                    })
                {
                    tracing::info!(
                        existing = %old_file.file_name,
                        new = %entry.file_name,
                        "发现剥前缀后同名的旧版本资源，先收进仓库再安装新版本"
                    );
                    removed = Some(draft.take(
                        entry.kind,
                        &old_file.file_name,
                        old_file.disabled,
                        old_sha1.clone(),
                    )?);
                }
            }
            match &entry.urls {
                Some(_) => {
                    draft
                        .plan
                        .place_staged(rel, entry.sha1.clone(), staged.path_of(&entry)?)
                }
                None => draft.plan.place_stored(rel, entry.sha1.clone()),
            }
            if let Some(upstream) = &entry.record.upstream_file_name {
                installed_upstreams.push((entry.sha1.clone(), upstream.clone()));
            }
            draft.records.insert(
                record_key(entry.kind, &entry.file_name),
                entry.record.clone(),
            );
            draft.active.set(entry.kind, &entry.file_name, true);
            batch_hashes.insert((entry.kind, sha1_lower));
            changes.push(Change {
                kind: entry.kind,
                removed,
                added: Some(FileRef {
                    file_name: entry.file_name,
                    sha1: entry.sha1,
                    disabled: false,
                    enabled: true,
                    record: Some(entry.record),
                }),
            });
        }
        if changes.is_empty() {
            if draft.records != draft.records_were {
                self.commit_inner(draft, "更新内容标记", None, false)
                    .await?;
            }
            return Ok(());
        }
        let summary = summarize("安装", &changes);
        let history = self.pushed_history(HistoryAction::Install, summary.clone(), changes);
        self.commit(draft, &summary, Some(history)).await?;
        if !installed_upstreams.is_empty() {
            for (sha1, upstream) in installed_upstreams {
                cache.remember_upstream_file_name(&sha1, &upstream);
            }
            if let Err(error) = cache.save(self.store.root()) {
                tracing::warn!(%error, "保存安装原工件名缓存失败");
            }
        }
        Ok(())
    }

    /// 把本地文件（拖进窗口的）装进实例：复制进内容仓库（原文件不动），再放进实例的文件夹，
    /// 整批记成一条改动历史（能撤销），要么都装上、要么都不装。资源包、光影包装好就启用。
    /// - 实例里有一模一样的文件：不动，结果是 [`LocalOutcome::Same`]
    /// - 同名但内容不同、或者 `replace` 指定了要换掉的旧版本：旧文件收进仓库，撤销时放回来
    /// - 同一批里有两个同名的：只装第一个，后面的算 [`LocalOutcome::Same`]
    pub async fn add_local(&self, files: &[LocalAdd]) -> Result<Vec<LocalOutcome>, ContentError> {
        if files.is_empty() {
            return Ok(Vec::new());
        }
        self.settle().await?;
        self.snapshot_before_change().await;
        let mut draft = self.draft();
        let mut changes = Vec::new();
        let mut outcomes = Vec::new();
        for file in files {
            let raw = file
                .source
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| ContentError::Message("文件名里有认不出的字符".to_owned()))?;
            // 拖进来的是停用的模组（xxx.jar.disabled）也按正常文件名装
            let raw = raw.strip_suffix(DISABLED_SUFFIX).unwrap_or(raw);
            let file_name = safe_file_name(raw)?.to_owned();
            let rel = rel_path(file.kind, &file_name, false)?;
            if draft.plan.is_placed(&rel) {
                tracing::info!(file = %file_name, "同一批里有两个同名的文件，只装第一个");
                outcomes.push(LocalOutcome::Same);
                continue;
            }
            let sha1 = sha1_file(&file.source)
                .await
                .map_err(|source| io_error(&file.source, source))?;

            let mut removed = Vec::new();
            if let Ok((path, disabled)) = self.existing(file.kind, &file_name)
                && !draft
                    .plan
                    .is_taken(&rel_path(file.kind, &file_name, disabled)?)
            {
                if path.is_dir() {
                    return Err(ContentError::Message(format!(
                        "实例里已经有一个叫「{file_name}」的文件夹"
                    )));
                }
                let old = sha1_file(&path)
                    .await
                    .map_err(|source| io_error(&path, source))?;
                if old.eq_ignore_ascii_case(&sha1) {
                    outcomes.push(LocalOutcome::Same);
                    continue;
                }
                removed.push(draft.take(file.kind, &file_name, disabled, old)?);
            }
            if let Some(old_name) = file.replace.as_deref().filter(|n| *n != file_name) {
                safe_content_name(file.kind, old_name)?;
                if let Ok((path, disabled)) = self.existing(file.kind, old_name)
                    && path.is_file()
                    && !draft
                        .plan
                        .is_taken(&rel_path(file.kind, old_name, disabled)?)
                {
                    let old = sha1_file(&path)
                        .await
                        .map_err(|source| io_error(&path, source))?;
                    removed.push(draft.take(file.kind, old_name, disabled, old)?);
                }
            }

            // 先复制进仓库（改动日志里「放进来」就是从仓库拿）
            self.store
                .add_copy(&file.source, &sha1)
                .await
                .map_err(|source| io_error(&file.source, source))?;
            draft.plan.place_stored(rel, sha1.clone());
            draft.active.set(file.kind, &file_name, true);
            let added = FileRef {
                file_name,
                sha1,
                disabled: false,
                enabled: true,
                record: None,
            };
            let mut removed = removed.into_iter();
            changes.push(Change {
                kind: file.kind,
                removed: removed.next(),
                added: Some(added),
            });
            // 同时换掉了两个旧文件（同名的 + 指定的旧版本）：第二个单独记一条「删除」
            for extra in removed {
                changes.push(Change {
                    kind: file.kind,
                    removed: Some(extra),
                    added: None,
                });
            }
            outcomes.push(LocalOutcome::Added);
        }
        if changes.is_empty() {
            return Ok(outcomes);
        }
        let summary = summarize("安装", &changes);
        let history = self.pushed_history(HistoryAction::Install, summary.clone(), changes);
        self.commit(draft, &summary, Some(history)).await?;
        Ok(outcomes)
    }

    /// 实例里已经装了哪些 CurseForge 项目：本启动器从 CurseForge 装的，加上按指纹认出来的
    /// （从 Modrinth 装的同一个文件也认得出，解析 CurseForge 前置时就不会重复装）。结果进识别缓存。
    pub async fn installed_curseforge(
        &self,
        curseforge: &curseforge::CurseForge,
    ) -> Result<HashSet<u32>, ContentError> {
        let mut installed: HashSet<u32> = self
            .load_records()
            .values()
            .filter(|r| r.source == ContentSource::CurseForge)
            .filter_map(|r| r.project_id.parse().ok())
            .collect();
        if !curseforge.usable() {
            return Ok(installed);
        }
        let mut cache = IdentityCache::load(self.store.root());
        let mut ask = Vec::new();
        for kind in ContentKind::ALL {
            for (scanned, sha1) in self.hash_files(kind, &mut cache).await? {
                if let Some(id) = cache.curseforge_project(&sha1) {
                    installed.insert(id);
                } else if !cache.knows_curseforge(&sha1) {
                    ask.push((self.folder(kind).join(&scanned.disk_name), sha1));
                }
            }
        }
        if !ask.is_empty() {
            let mut fingerprints = Vec::with_capacity(ask.len());
            for (path, sha1) in ask {
                match fingerprint::fingerprint_file_async(&path).await {
                    Ok(fp) => fingerprints.push((fp, sha1)),
                    Err(error) => tracing::warn!(%error, file = %path.display(), "算指纹失败"),
                }
            }
            let wanted: Vec<u32> = fingerprints.iter().map(|(fp, _)| *fp).collect();
            match curseforge.identify(&wanted).await {
                Ok(found) => {
                    for (fp, sha1) in fingerprints {
                        match found.get(&fp) {
                            Some(file) => {
                                installed.insert(file.mod_id);
                                cache.remember_curseforge_project(&sha1, file.mod_id);
                            }
                            None => cache.mark_not_on_curseforge(&sha1),
                        }
                    }
                }
                // 识别失败不挡安装，只是可能装重复的前置；记日志
                Err(error) => tracing::warn!(%error, "按指纹识别已装内容失败"),
            }
        }
        if let Err(error) = cache.save(self.store.root()) {
            tracing::warn!(%error, "保存识别缓存失败");
        }
        Ok(installed)
    }

    /// 批量并发预检待装内容：按 `(source, project_id)` 去重并限制上限，单条失败收集到 `failed` 而非整批中止，
    /// 成功项通过 [`merge_batch_plans`] 全局合并去重公共前置。
    pub async fn resolve_batch(
        &self,
        client: &Client,
        curseforge: &curseforge::CurseForge,
        game_version: &str,
        loader_slug: Option<&str>,
        cf_loader_id: Option<u32>,
        items: &[BatchResolveItem],
    ) -> Result<BatchResolveResult, ContentError> {
        let mut seen = HashSet::new();
        let unique: Vec<BatchResolveItem> = items
            .iter()
            .filter(|item| seen.insert((item.source, item.project_id.clone())))
            .take(MAX_BATCH_RESOLVE_ITEMS)
            .cloned()
            .collect();
        if unique.is_empty() {
            return Ok(BatchResolveResult {
                items: Vec::new(),
                failed: Vec::new(),
            });
        }

        let has_modrinth = unique
            .iter()
            .any(|item| item.source == ContentSource::Modrinth);
        let has_cf = unique
            .iter()
            .any(|item| item.source == ContentSource::CurseForge);

        let mr_installed = if has_modrinth {
            self.installed_projects(client).await?
        } else {
            HashSet::new()
        };
        let cf_installed = if has_cf {
            self.installed_curseforge(curseforge).await?
        } else {
            HashSet::new()
        };

        let mr_target = modrinth::Target {
            game_version,
            loader: loader_slug,
            installed: &mr_installed,
        };
        let cf_target = curseforge::Target {
            game_version,
            loader: cf_loader_id,
            installed: &cf_installed,
        };

        let mr_target_ref = &mr_target;
        let cf_target_ref = &cf_target;

        let mut outcomes: Vec<(
            usize,
            BatchResolveItem,
            Result<Vec<modrinth::PlanItem>, ContentError>,
        )> = stream::iter(unique.into_iter().enumerate())
            .map(|(idx, item)| async move {
                let res = match item.source {
                    ContentSource::Modrinth => {
                        modrinth::resolve(client, mr_target_ref, &item.project_id, item.kind).await
                    }
                    ContentSource::CurseForge => match item.project_id.parse::<u32>() {
                        Ok(mod_id) => {
                            curseforge
                                .resolve(client, cf_target_ref, mod_id, item.kind)
                                .await
                        }
                        Err(_) => Err(ContentError::CurseForge(format!(
                            "CurseForge 项目编号不对：{}",
                            item.project_id
                        ))),
                    },
                };
                (idx, item, res)
            })
            .buffer_unordered(4)
            .collect()
            .await;

        outcomes.sort_by_key(|(idx, _, _)| *idx);

        let mut ok_plans = Vec::new();
        let mut failed = Vec::new();
        for (_, item, res) in outcomes {
            match res {
                Ok(plan) => ok_plans.push(plan),
                Err(err) => failed.push(BatchResolveFailure {
                    source: item.source,
                    project_id: item.project_id,
                    title: item.title,
                    code: batch_failure_code(&err).to_owned(),
                    reason: err.to_string(),
                }),
            }
        }

        Ok(BatchResolveResult {
            items: merge_batch_plans(ok_plans),
            failed,
        })
    }
}

/// 若该文件此前只是自动前置，而本次用户显式安装它，则解除自动前置标记
fn clear_auto_dependency_if_explicit(
    records: &mut Records,
    kind: ContentKind,
    file_name: &str,
    auto_dep: bool,
) {
    if !auto_dep
        && let Some(existing_rec) = records.get_mut(&record_key(kind, file_name))
        && existing_rec.auto_dependency
    {
        existing_rec.auto_dependency = false;
    }
}
