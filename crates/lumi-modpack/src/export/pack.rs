//! 导出扫描执行、平台外链匹配与压缩包写入。

use super::*;

/// 第一步：本地快速扫描，立即产出可展示的 [`ExportPlan`]。
pub async fn scan_plan(game: &GameDir, instance: &Instance) -> Result<ExportPlan, ModpackError> {
    let scan_game = game.clone();
    let scan_instance = instance.clone();
    tokio::task::spawn_blocking(move || scan_sync(&scan_game, &scan_instance))
        .await
        .map_err(|e| ModpackError::Invalid(format!("读取实例文件的任务异常结束：{e}")))?
}

const EXPORT_MATCH_BATCH: usize = 50;

pub(super) async fn match_modrinth_batches<F, Fut>(
    missing: &[(usize, String)],
    batch_size: usize,
    mut fetch: F,
) -> (HashMap<String, modrinth::VersionFile>, Option<String>, u32)
where
    F: FnMut(Vec<String>) -> Fut,
    Fut: std::future::Future<
            Output = Result<HashMap<String, modrinth::VersionFile>, lumi_content::ContentError>,
        >,
{
    let mut found = HashMap::new();
    let mut first_error = None;
    let mut unmatched_on_error = 0u32;
    let step = batch_size.max(1);
    let mut processed = 0usize;

    for chunk in missing.chunks(step) {
        let hashes: Vec<String> = chunk.iter().map(|(_, h)| h.clone()).collect();
        match fetch(hashes).await {
            Ok(batch) => {
                found.extend(batch);
                processed += chunk.len();
            }
            Err(error) => {
                tracing::warn!(%error, processed, total = missing.len(), "导出整合包时分批查询 Modrinth 外链失败");
                first_error = Some(error.to_string());
                unmatched_on_error =
                    u32::try_from(missing.len().saturating_sub(processed)).unwrap_or(u32::MAX);
                break;
            }
        }
    }

    (found, first_error, unmatched_on_error)
}

pub(super) async fn match_curseforge_batches<F1, Fut1, F2, Fut2>(
    missing: &[(usize, u32)],
    batch_size: usize,
    mut fetch_identify: F1,
    mut fetch_mods: F2,
) -> (HashMap<usize, CurseForgeLink>, Option<String>, u32)
where
    F1: FnMut(Vec<u32>) -> Fut1,
    Fut1: std::future::Future<
            Output = Result<
                HashMap<u32, lumi_content::curseforge::File>,
                lumi_content::ContentError,
            >,
        >,
    F2: FnMut(Vec<u32>) -> Fut2,
    Fut2: std::future::Future<
            Output = Result<
                HashMap<u32, lumi_content::curseforge::Mod>,
                lumi_content::ContentError,
            >,
        >,
{
    let mut by_index = HashMap::new();
    let mut first_error = None;
    let mut unmatched_on_error = 0u32;
    let step = batch_size.max(1);
    let mut processed = 0usize;

    for chunk in missing.chunks(step) {
        let fps: Vec<u32> = chunk.iter().map(|(_, fp)| *fp).collect();
        let matched_files = match fetch_identify(fps).await {
            Ok(map) => map,
            Err(error) => {
                tracing::warn!(%error, processed, total = missing.len(), "导出整合包时分批查询 CurseForge 外链失败");
                first_error = Some(error.to_string());
                unmatched_on_error =
                    u32::try_from(missing.len().saturating_sub(processed)).unwrap_or(u32::MAX);
                break;
            }
        };
        let mut mod_ids: Vec<u32> = matched_files.values().map(|f| f.mod_id).collect();
        mod_ids.sort_unstable();
        mod_ids.dedup();
        let mods_meta = if mod_ids.is_empty() {
            HashMap::new()
        } else {
            match fetch_mods(mod_ids).await {
                Ok(meta) => meta,
                Err(error) => {
                    tracing::warn!(%error, "导出整合包时读取 CurseForge 项目信息失败，保留已匹配文件 ID");
                    HashMap::new()
                }
            }
        };
        for &(idx, fp) in chunk {
            if let Some(file) = matched_files.get(&fp) {
                let meta = mods_meta.get(&file.mod_id);
                let project_name = meta
                    .map(|m| m.name.clone())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| file.display_name.clone());
                let author = meta
                    .and_then(|m| m.authors.first())
                    .map(|a| a.name.clone())
                    .unwrap_or_default();
                let website_url = meta.and_then(|m| m.links.website_url.clone());
                by_index.insert(
                    idx,
                    CurseForgeLink {
                        project_id: file.mod_id,
                        file_id: file.id,
                        project_name,
                        author,
                        website_url,
                    },
                );
            }
        }
        processed += chunk.len();
    }

    (by_index, first_error, unmatched_on_error)
}

/// 第二步：后台异步并行匹配 Modrinth（SHA-1）与 CurseForge（MurmurHash2）外链。
/// 先复用 `IdentityCache` 中已缓存的导出外链，仅分批请求未命中项；单批失败保留前面已命中结果并回写缓存。
pub async fn match_platforms(
    client: &Client,
    curseforge: &CurseForge,
    plan: &mut ExportPlan,
) -> ExportMatchReport {
    let content_indices: Vec<usize> = plan
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.is_content_file && !n.disabled && n.files.len() == 1)
        .map(|(i, _)| i)
        .collect();

    let content_total = u32::try_from(content_indices.len()).unwrap_or(u32::MAX);
    if content_indices.is_empty() {
        return ExportMatchReport {
            modrinth_linked: Vec::new(),
            curseforge_linked: Vec::new(),
            modrinth_error: None,
            curseforge_error: None,
            content_total: 0,
            modrinth_from_cache: 0,
            curseforge_from_cache: 0,
            modrinth_unmatched_on_error: 0,
            curseforge_unmatched_on_error: 0,
        };
    }

    let modrinth_from_cache = u32::try_from(
        content_indices
            .iter()
            .filter(|&&i| plan.nodes[i].modrinth.is_some())
            .count(),
    )
    .unwrap_or(u32::MAX);
    let curseforge_from_cache = u32::try_from(
        content_indices
            .iter()
            .filter(|&&i| plan.nodes[i].curseforge.is_some())
            .count(),
    )
    .unwrap_or(u32::MAX);

    // 1. 仅收集未命中缓存的 Modrinth SHA-1 项
    let mr_missing: Vec<(usize, String)> = content_indices
        .iter()
        .filter(|&&i| plan.nodes[i].modrinth.is_none())
        .filter_map(|&i| plan.nodes[i].sha1.clone().map(|h| (i, h)))
        .collect();
    let mr_fut = match_modrinth_batches(&mr_missing, EXPORT_MATCH_BATCH, |hashes| async move {
        modrinth::files_by_sha1(client, &hashes).await
    });

    // 2. 仅收集未命中缓存且已配置 Key 的 CurseForge MurmurHash2 项
    let cf_paths: Vec<(usize, PathBuf)> = if curseforge.usable() {
        content_indices
            .iter()
            .filter(|&&i| plan.nodes[i].curseforge.is_none())
            .filter_map(|&i| plan.nodes[i].files.first().map(|f| (i, f.path.clone())))
            .collect()
    } else {
        Vec::new()
    };
    let cf_fut = async {
        if cf_paths.is_empty() {
            return (HashMap::new(), None, 0u32);
        }
        let computed = tokio::task::spawn_blocking(move || {
            let mut list = Vec::with_capacity(cf_paths.len());
            for (idx, path) in cf_paths {
                if let Ok(fp) = fingerprint_file(&path) {
                    list.push((idx, fp));
                }
            }
            list
        })
        .await
        .unwrap_or_default();
        if computed.is_empty() {
            return (HashMap::new(), None, 0u32);
        }
        match_curseforge_batches(
            &computed,
            EXPORT_MATCH_BATCH,
            |fps| async move { curseforge.identify(&fps).await },
            |ids| async move { curseforge.mods(&ids).await },
        )
        .await
    };

    let (
        (mr_found, modrinth_error, modrinth_unmatched_on_error),
        (cf_found, curseforge_error, curseforge_unmatched_on_error),
    ) = tokio::join!(mr_fut, cf_fut);

    let mut new_mr_cache: Vec<(String, CachedModrinthExportLink)> = Vec::new();
    for &(idx, _) in &mr_missing {
        let node = &mut plan.nodes[idx];
        let Some(sha1) = node.sha1.as_deref() else {
            continue;
        };
        let lookup_key = sha1.to_ascii_lowercase();
        let Some(file) = mr_found.get(&lookup_key).or_else(|| mr_found.get(sha1)) else {
            continue;
        };
        let sha512 = file.hashes.get("sha512").map(|h| h.to_ascii_lowercase());
        let expected_size = node.files.first().map_or(0, |f| f.size);
        if let Some(sha512) = sha512
            && file.size == expected_size
        {
            node.modrinth = Some(ModrinthLink {
                url: file.url.clone(),
                sha512: sha512.clone(),
            });
            new_mr_cache.push((
                lookup_key,
                CachedModrinthExportLink {
                    url: file.url.clone(),
                    sha512,
                    size: expected_size,
                },
            ));
        }
    }

    let mut new_cf_cache: Vec<(String, CachedCurseForgeExportLink)> = Vec::new();
    for (idx, link) in cf_found {
        if let Some(node) = plan.nodes.get_mut(idx) {
            if let (Some(sha1), Some(file)) = (node.sha1.as_deref(), node.files.first()) {
                new_cf_cache.push((
                    sha1.to_ascii_lowercase(),
                    CachedCurseForgeExportLink {
                        project_id: link.project_id,
                        file_id: link.file_id,
                        project_name: link.project_name.clone(),
                        author: link.author.clone(),
                        website_url: link.website_url.clone(),
                        size: file.size,
                    },
                ));
            }
            node.curseforge = Some(link);
        }
    }

    if !new_mr_cache.is_empty() || !new_cf_cache.is_empty() {
        let store_root = plan.store_root.clone();
        if let Err(error) = tokio::task::spawn_blocking(move || {
            let mut cache = IdentityCache::load(&store_root);
            for (sha1, link) in new_mr_cache {
                cache.remember_modrinth_export_link(&sha1, link);
            }
            for (sha1, link) in new_cf_cache {
                cache.remember_curseforge_export_link(&sha1, link);
            }
            if let Err(save_err) = cache.save(&store_root) {
                tracing::warn!(error = %save_err, "持久化导出外链缓存失败");
            }
        })
        .await
        {
            tracing::warn!(%error, "持久化导出外链缓存任务异常结束");
        }
    }

    let modrinth_linked: Vec<String> = content_indices
        .iter()
        .filter(|&&i| plan.nodes[i].modrinth.is_some())
        .map(|&i| plan.nodes[i].key.clone())
        .collect();
    let curseforge_linked: Vec<String> = content_indices
        .iter()
        .filter(|&&i| plan.nodes[i].curseforge.is_some())
        .map(|&i| plan.nodes[i].key.clone())
        .collect();

    ExportMatchReport {
        modrinth_linked,
        curseforge_linked,
        modrinth_error,
        curseforge_error,
        content_total,
        modrinth_from_cache,
        curseforge_from_cache,
        modrinth_unmatched_on_error,
        curseforge_unmatched_on_error,
    }
}

impl ExportPlan {
    pub fn preview(&self, curseforge_available: bool) -> ExportPreview {
        let patch_count = self
            .patches
            .as_ref()
            .map_or(0, |b| u32::try_from(b.patches.len()).unwrap_or(u32::MAX));
        ExportPreview {
            name: self.name.clone(),
            game_version: self.game_version.clone(),
            loader: self
                .loader
                .as_ref()
                .map(|l| format!("{} {}", l.kind.label(), l.version)),
            recommended_memory_mb: self.recommended_memory_mb,
            patch_count,
            has_notes: self.notes.is_some(),
            curseforge_available,
            items: self
                .nodes
                .iter()
                .map(|n| ExportItemView {
                    key: n.key.clone(),
                    label: n.label.clone(),
                    group: n.group,
                    folder: n.folder,
                    size: n.size() as f64,
                    default_on: n.default_on,
                    disabled: n.disabled,
                    is_content_file: n.is_content_file,
                    modrinth_linked: n.modrinth.is_some(),
                    curseforge_linked: n.curseforge.is_some(),
                })
                .collect(),
        }
    }

    /// 按选定格式写出整合包（在后台阻塞线程调用），中途取消或失败原子清理 `.part` 文件。
    pub fn write(
        &self,
        options: &ExportOptions,
        dest: &Path,
        cancel: &CancellationToken,
        on_progress: impl Fn(ExportProgress),
    ) -> Result<ExportSummary, ModpackError> {
        let name = options.name.trim();
        let name = if name.is_empty() {
            self.name.as_str()
        } else {
            name
        };
        let version = options.version.trim();
        let version = if version.is_empty() { "1.0.0" } else { version };
        let author = options
            .author
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Lumi Player");
        let summary = options
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let selected: HashSet<&str> = options.selected_keys.iter().map(String::as_str).collect();

        let selected_nodes: Vec<&ExportNode> = self
            .nodes
            .iter()
            .filter(|n| selected.contains(n.key.as_str()))
            .collect();

        let mut extra_entries: Vec<(String, Vec<u8>)> = Vec::new();
        let mut packed: Vec<(String, &PackedFile)> = Vec::new();
        let mut linked_count = 0usize;

        match options.format {
            ExportFormat::Modrinth => {
                let mut index_files = Vec::new();
                for node in &selected_nodes {
                    if !node.disabled
                        && let (Some(link), Some(sha1), Some(file)) =
                            (&node.modrinth, node.sha1.as_deref(), node.files.first())
                    {
                        linked_count += 1;
                        let server_env = if matches!(
                            node.group,
                            ExportGroup::ResourcePacks | ExportGroup::ShaderPacks
                        ) {
                            "unsupported"
                        } else {
                            "required"
                        };
                        index_files.push(MrIndexFile {
                            path: &file.rel,
                            hashes: BTreeMap::from([
                                ("sha1", sha1),
                                ("sha512", link.sha512.as_str()),
                            ]),
                            env: MrFileEnv {
                                client: "required",
                                server: server_env,
                            },
                            downloads: [link.url.as_str()],
                            file_size: file.size,
                        });
                    } else {
                        for f in &node.files {
                            packed.push((format!("{OVERRIDES}/{}", f.rel), f));
                        }
                    }
                }
                let index_json = build_mr_index(
                    name,
                    version,
                    summary,
                    &self.game_version,
                    self.loader.as_ref(),
                    index_files,
                )?;
                extra_entries.push((INDEX_FILE.to_owned(), index_json));
            }

            ExportFormat::CurseForge => {
                let mut cf_files = Vec::new();
                let mut modlist_items: Vec<&CurseForgeLink> = Vec::new();
                for node in &selected_nodes {
                    if !node.disabled
                        && let Some(link) = &node.curseforge
                    {
                        linked_count += 1;
                        cf_files.push(CfManifestFile {
                            project_id: link.project_id,
                            file_id: link.file_id,
                            required: true,
                        });
                        modlist_items.push(link);
                    } else {
                        for f in &node.files {
                            packed.push((format!("{OVERRIDES}/{}", f.rel), f));
                        }
                    }
                }
                let mod_loaders = self
                    .loader
                    .as_ref()
                    .map(|l| {
                        let clean_ver = canonical_loader_version(&self.game_version, l);
                        vec![CfModLoader {
                            id: format!("{}-{clean_ver}", l.kind.slug()),
                            primary: true,
                        }]
                    })
                    .unwrap_or_default();
                let manifest = CfManifest {
                    minecraft: CfMinecraft {
                        version: &self.game_version,
                        mod_loaders,
                        recommended_ram: options
                            .recommended_memory_mb
                            .or(self.recommended_memory_mb),
                    },
                    manifest_type: "minecraftModpack",
                    manifest_version: 1,
                    name,
                    version,
                    author,
                    files: cf_files,
                    overrides: OVERRIDES,
                };
                let mut manifest_json = serde_json::to_vec_pretty(&manifest)
                    .map_err(|e| ModpackError::Invalid(format!("生成 manifest.json 失败：{e}")))?;
                manifest_json.push(b'\n');
                extra_entries.push((MANIFEST_FILE.to_owned(), manifest_json));
                extra_entries.push((
                    MODLIST_FILE.to_owned(),
                    build_modlist_html(&modlist_items).into_bytes(),
                ));
            }

            ExportFormat::MultiMc => {
                let (mmc_pack_json, patch_files) = build_mmc_pack(
                    &self.game_version,
                    self.loader.as_ref(),
                    self.patches.as_ref(),
                )?;
                extra_entries.push((MMC_PACK_FILE.to_owned(), mmc_pack_json));
                let cfg_text = build_instance_cfg(
                    name,
                    &self.overrides_config,
                    options.recommended_memory_mb.or(self.recommended_memory_mb),
                    self.notes.as_deref().or(summary),
                );
                extra_entries.push(("instance.cfg".to_owned(), cfg_text.into_bytes()));
                extra_entries.extend(patch_files);

                for lib in &self.local_libraries {
                    packed.push((format!("libraries/{}", lib.rel), lib));
                }
                for node in &selected_nodes {
                    for f in &node.files {
                        packed.push((format!(".minecraft/{}", f.rel), f));
                    }
                }
            }

            ExportFormat::FullOffline => {
                for node in &selected_nodes {
                    for f in &node.files {
                        packed.push((format!("{OVERRIDES}/{}", f.rel), f));
                    }
                }
                let index_json = build_mr_index(
                    name,
                    version,
                    summary,
                    &self.game_version,
                    self.loader.as_ref(),
                    Vec::new(),
                )?;
                extra_entries.push((INDEX_FILE.to_owned(), index_json));
            }
        }

        if let Some((_, big)) = packed.iter().find(|(_, f)| f.size > MAX_FILE_BYTES) {
            return Err(ModpackError::Invalid(format!(
                "{} 超过 4 GB，整合包里放不下",
                big.rel
            )));
        }

        let total_bytes = packed.iter().map(|(_, f)| f.size).sum::<u64>()
            + extra_entries
                .iter()
                .map(|(_, b)| b.len() as u64)
                .sum::<u64>();
        let mut progress = ExportProgress {
            done_bytes: 0,
            total_bytes,
        };
        on_progress(progress);

        let part = part_path(dest);
        let result = write_archive(&part, &extra_entries, &packed, cancel, |n| {
            progress.done_bytes += n;
            on_progress(progress);
        })
        .and_then(|()| std::fs::rename(&part, dest).map_err(io_error(dest)));
        if let Err(error) = result {
            if let Err(cleanup) = std::fs::remove_file(&part)
                && cleanup.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(error = %cleanup, file = %part.display(), "删除导出到一半的文件失败");
            }
            return Err(error);
        }
        let bytes = std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
        tracing::info!(
            format = ?options.format,
            file = %dest.display(),
            bytes,
            linked = linked_count,
            packed = packed.len(),
            "整合包已导出"
        );
        Ok(ExportSummary {
            path: dest.to_path_buf(),
            bytes,
            linked: linked_count,
            bundled: packed.len(),
        })
    }
}

/// 去掉可能冗余的 `<游戏版本>-` 前缀（例如 Forge `1.20.1-47.3.0` → `47.3.0`），
/// 保证 Modrinth / CurseForge / MultiMC 清单都能被各类启动器正确解析。
pub(super) fn canonical_loader_version<'a>(game_version: &str, loader: &'a LoaderRef) -> &'a str {
    match loader.kind {
        LoaderKind::Forge => loader
            .version
            .strip_prefix(game_version)
            .and_then(|rest| rest.strip_prefix('-'))
            .filter(|v| !v.is_empty())
            .unwrap_or(&loader.version),
        LoaderKind::NeoForge => loader
            .version
            .strip_prefix("1.20.1-")
            .filter(|v| v.starts_with("47.1."))
            .unwrap_or(&loader.version),
        LoaderKind::Fabric | LoaderKind::Quilt | LoaderKind::LegacyFabric | LoaderKind::Babric => {
            &loader.version
        }
    }
}

pub(super) fn build_mr_index<'a>(
    name: &'a str,
    version: &'a str,
    summary: Option<&'a str>,
    game_version: &'a str,
    loader: Option<&'a LoaderRef>,
    files: Vec<MrIndexFile<'a>>,
) -> Result<Vec<u8>, ModpackError> {
    let mut dependencies = BTreeMap::from([("minecraft", game_version)]);
    if let Some(loader) = loader {
        let key = match loader.kind {
            LoaderKind::NeoForge => "neoforge",
            LoaderKind::Fabric => "fabric-loader",
            LoaderKind::Forge => "forge",
            LoaderKind::Quilt => "quilt-loader",
            LoaderKind::LegacyFabric => "legacy-fabric-loader",
            LoaderKind::Babric => "babric-loader",
        };
        dependencies.insert(key, canonical_loader_version(game_version, loader));
    }
    let index = MrIndex {
        format_version: 1,
        game: "minecraft",
        version_id: version,
        name,
        summary,
        files,
        dependencies,
    };
    let mut out = serde_json::to_vec_pretty(&index)
        .map_err(|e| ModpackError::Invalid(format!("生成 modrinth.index.json 失败：{e}")))?;
    out.push(b'\n');
    Ok(out)
}

pub(super) fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

pub(super) fn build_modlist_html(links: &[&CurseForgeLink]) -> String {
    let mut sorted: Vec<&CurseForgeLink> = links.to_vec();
    sorted.sort_by(|a, b| {
        a.project_name
            .to_lowercase()
            .cmp(&b.project_name.to_lowercase())
    });
    let mut html = String::from("<ul>\n");
    for item in sorted {
        let name = escape_html(&item.project_name);
        let author = escape_html(&item.author);
        let label = if author.is_empty() {
            name
        } else {
            format!("{name} (by {author})")
        };
        if let Some(url) = item
            .website_url
            .as_deref()
            .filter(|u| u.starts_with("https://"))
        {
            html.push_str(&format!(
                "<li><a href=\"{}\">{label}</a></li>\n",
                escape_html(url)
            ));
        } else {
            html.push_str(&format!("<li>{label}</li>\n"));
        }
    }
    html.push_str("</ul>\n");
    html
}

pub(super) type MmcPackOutput = (Vec<u8>, Vec<(String, Vec<u8>)>);

pub(super) fn build_mmc_pack(
    game_version: &str,
    loader: Option<&LoaderRef>,
    patches_bundle: Option<&InstancePatches>,
) -> Result<MmcPackOutput, ModpackError> {
    let mut components = vec![MmcComponentOut {
        uid: "net.minecraft".to_owned(),
        version: Some(game_version.to_owned()),
        cached_name: Some("Minecraft".to_owned()),
        important: true,
    }];
    if let Some(loader) = loader {
        let (uid, cached_name) = match loader.kind {
            LoaderKind::NeoForge => ("net.neoforged", "NeoForge"),
            LoaderKind::Fabric => ("net.fabricmc.fabric-loader", "Fabric Loader"),
            LoaderKind::Forge => ("net.minecraftforge", "Forge"),
            LoaderKind::Quilt => ("org.quiltmc.quilt-loader", "Quilt Loader"),
            LoaderKind::LegacyFabric => ("net.fabricmc.fabric-loader", "Legacy Fabric"),
            LoaderKind::Babric => ("net.fabricmc.fabric-loader", "Babric Loader"),
        };
        if loader.kind == LoaderKind::LegacyFabric {
            components.push(MmcComponentOut {
                uid: "net.legacyfabric.intermediary".to_owned(),
                version: Some(game_version.to_owned()),
                cached_name: Some("Legacy Fabric Intermediary".to_owned()),
                important: false,
            });
        }
        components.push(MmcComponentOut {
            uid: uid.to_owned(),
            version: Some(canonical_loader_version(game_version, loader).to_owned()),
            cached_name: Some(cached_name.to_owned()),
            important: false,
        });
    }

    let mut patch_files = Vec::new();
    if let Some(bundle) = patches_bundle {
        if bundle.replace_lwjgl2
            && !bundle
                .patches
                .iter()
                .any(|p| p.uid.eq_ignore_ascii_case("org.lwjgl3"))
        {
            components.push(MmcComponentOut {
                uid: "org.lwjgl3".to_owned(),
                version: None,
                cached_name: Some("LWJGL 3".to_owned()),
                important: false,
            });
        }
        for patch in &bundle.patches {
            if !components
                .iter()
                .any(|c| c.uid.eq_ignore_ascii_case(&patch.uid))
            {
                components.push(MmcComponentOut {
                    uid: patch.uid.clone(),
                    version: patch.version.clone(),
                    cached_name: patch.name.clone(),
                    important: false,
                });
            }
            let mut bytes = serde_json::to_vec_pretty(patch).map_err(|e| {
                ModpackError::Invalid(format!("生成补丁 patches/{}.json 失败：{e}", patch.uid))
            })?;
            bytes.push(b'\n');
            patch_files.push((format!("patches/{}.json", patch.uid), bytes));
        }
    }

    let pack = MmcPackOut {
        format_version: 1,
        components,
    };
    let mut pack_json = serde_json::to_vec_pretty(&pack)
        .map_err(|e| ModpackError::Invalid(format!("生成 mmc-pack.json 失败：{e}")))?;
    pack_json.push(b'\n');
    Ok((pack_json, patch_files))
}

pub(super) fn build_instance_cfg(
    name: &str,
    overrides: &InstanceOverrides,
    recommended_ram_mb: Option<u32>,
    notes: Option<&str>,
) -> String {
    let mut lines = vec![
        "InstanceType=OneSix".to_owned(),
        format!("name={}", name.replace(['\r', '\n'], " ")),
    ];
    let max_mem = match &overrides.memory {
        Some(mem) if !mem.auto => Some(mem.max_memory_mb),
        _ => recommended_ram_mb,
    };
    if let Some(max_mb) = max_mem {
        lines.push("OverrideMemory=true".to_owned());
        lines.push(format!("MinMemAlloc={}", (max_mb / 2).max(512)));
        lines.push(format!("MaxMemAlloc={max_mb}"));
    }
    if let Some(launch) = &overrides.launch
        && !launch.jvm_args.trim().is_empty()
    {
        lines.push("OverrideJavaArgs=true".to_owned());
        lines.push(format!("JvmArgs={}", launch.jvm_args.trim()));
    }
    if let Some(window) = &overrides.window {
        lines.push("OverrideWindow=true".to_owned());
        lines.push(format!("MinecraftWinWidth={}", window.width));
        lines.push(format!("MinecraftWinHeight={}", window.height));
    }
    if let Some(notes) = notes {
        let escaped = notes.replace('\\', "\\\\").replace('\n', "\\n");
        lines.push(format!("notes={escaped}"));
    }
    lines.push(String::new());
    lines.join("\n")
}

pub(super) fn part_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    dest.with_file_name(name)
}

/// 已经压过的文件（模组、压缩包、图片）只存不压，省时间
pub(super) fn compressed_already(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    let lower = lower.strip_suffix(DISABLED_SUFFIX).unwrap_or(&lower);
    [
        ".jar", ".zip", ".png", ".jpg", ".jpeg", ".ogg", ".mca", ".dat", ".gz",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

pub(super) fn write_archive(
    part: &Path,
    extra_entries: &[(String, Vec<u8>)],
    packed: &[(String, &PackedFile)],
    cancel: &CancellationToken,
    mut advance: impl FnMut(u64),
) -> Result<(), ModpackError> {
    use zip::CompressionMethod;
    use zip::write::SimpleFileOptions;

    let zip_error = |e: zip::result::ZipError| ModpackError::Io {
        path: part.to_path_buf(),
        source: std::io::Error::other(e),
    };
    let file = std::fs::File::create(part).map_err(io_error(part))?;
    let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(file));
    let deflate = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let store = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);

    for (entry_name, bytes) in extra_entries {
        if cancel.is_cancelled() {
            return Err(ModpackError::Cancelled);
        }
        zip.start_file(entry_name, deflate).map_err(zip_error)?;
        zip.write_all(bytes).map_err(io_error(part))?;
        advance(bytes.len() as u64);
    }

    let mut buffer = vec![0u8; 256 * 1024];
    for (entry_name, file) in packed {
        if cancel.is_cancelled() {
            return Err(ModpackError::Cancelled);
        }
        let options = if compressed_already(&file.rel) {
            store
        } else {
            deflate
        };
        zip.start_file(entry_name, options).map_err(zip_error)?;
        let mut source = std::fs::File::open(&file.path).map_err(io_error(&file.path))?;
        loop {
            let n = source.read(&mut buffer).map_err(io_error(&file.path))?;
            if n == 0 {
                break;
            }
            zip.write_all(&buffer[..n]).map_err(io_error(part))?;
            advance(n as u64);
            if cancel.is_cancelled() {
                return Err(ModpackError::Cancelled);
            }
        }
    }
    let writer = zip.finish().map_err(zip_error)?;
    let file = writer.into_inner().map_err(|e| ModpackError::Io {
        path: part.to_path_buf(),
        source: e.into_error(),
    })?;
    file.sync_all().map_err(io_error(part))?;
    Ok(())
}
