import { ArrowUpRight, Download } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";
import { toast } from "sonner";
import type {
  ContentSource,
  ManifestDiff,
  ModEntry,
  ModVersionDiff,
  PackManifest,
} from "@/lib/bindings";
import { formatSize } from "@/lib/format";
import { LOADER_LABELS } from "@/lib/loaders";
import { useAppStore } from "@/stores/app";
import {
  type CartEntry,
  cartEntryKey,
  EMPTY_CART,
  MAX_CART_ITEMS,
  useInstallCart,
} from "@/stores/installCart";
import { useInstall } from "../discover/useInstall";
import { Button } from "../ui/Button";
import { HoverHint, Truncated } from "../ui/HoverCard";
import { LightSpinner } from "../ui/LightSpinner";
import { Notice } from "../ui/Notice";
import { SectionTitle } from "../ui/SectionTitle";
import { Segmented, type SegmentedOption } from "../ui/Segmented";
import { Tag } from "../ui/Tag";
import { VirtualList } from "../VirtualList";

type DiffTab = "missing" | "versionDiff" | "extra";

type DiffRow =
  | { kind: "mod"; key: string; mod: ModEntry; missing: boolean }
  | { kind: "version"; key: string; diff: ModVersionDiff };

function defaultDiffTab(diff: ManifestDiff): DiffTab {
  if (diff.missingCount > 0) return "missing";
  if (diff.versionDiffCount > 0) return "versionDiff";
  return "extra";
}

/** 仅按房主清单里已携带的官方平台项目 ID 选择安装来源（不猜测、不伪造下载链接）。 */
function resolveOfficialSource(
  mod: ModEntry,
  preferred: ContentSource,
): { source: ContentSource; projectId: string } | null {
  const modrinthId = mod.modrinthProjectId?.trim() || "";
  const curseforgeId = mod.curseforgeProjectId?.trim() || "";
  if (modrinthId && curseforgeId) {
    return preferred === "curseForge"
      ? { source: "curseForge", projectId: curseforgeId }
      : { source: "modrinth", projectId: modrinthId };
  }
  if (modrinthId) return { source: "modrinth", projectId: modrinthId };
  if (curseforgeId) return { source: "curseForge", projectId: curseforgeId };
  return null;
}

function displayModTitle(mod: ModEntry): string {
  const stripped = mod.fileName.replace(/\.jar(?:\.disabled)?$/i, "").trim();
  return stripped || mod.fileName;
}

/** 展示房主与本地推荐实例的模组清单对比摘要、官方源批量待装补齐与虚拟滚动明细列表（绝不经 P2P 传输文件）。 */
export function LinkManifestDiffPanel({
  manifest,
  diff,
  instanceId,
  instanceName,
}: {
  manifest: PackManifest;
  diff: ManifestDiff;
  instanceId?: string;
  instanceName?: string;
}) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const preferredPlatform = useAppStore(
    (s) => s.settings?.download.preferredPlatform ?? "modrinth",
  );
  const cartItems = useInstallCart((s) =>
    instanceId ? (s.itemsByInstance[instanceId] ?? EMPTY_CART) : EMPTY_CART,
  );
  const addManyToCart = useInstallCart((s) => s.addMany);
  const installer = useInstall(instanceId ?? "", instanceName ?? "");
  const [tab, setTab] = useState<DiffTab>(() => defaultDiffTab(diff));

  useEffect(() => {
    const countForTab =
      tab === "missing"
        ? diff.missingCount
        : tab === "versionDiff"
          ? diff.versionDiffCount
          : diff.extraCount;
    if (countForTab === 0) {
      setTab(defaultDiffTab(diff));
    }
  }, [diff, tab]);

  const { resolvableEntries, unidentifiedCount } = useMemo(() => {
    const seen = new Set<string>();
    const resolvable: CartEntry[] = [];
    let unidentified = 0;
    for (const mod of diff.missing) {
      const official = resolveOfficialSource(mod, preferredPlatform);
      if (!official) {
        unidentified += 1;
        continue;
      }
      const key = cartEntryKey(official.source, official.projectId);
      if (seen.has(key)) continue;
      seen.add(key);
      resolvable.push({
        source: official.source,
        projectId: official.projectId,
        kind: "mod",
        title: displayModTitle(mod),
        iconUrl: null,
      });
    }
    return { resolvableEntries: resolvable, unidentifiedCount: unidentified };
  }, [diff.missing, preferredPlatform]);

  const cartKeySet = useMemo(
    () => new Set(cartItems.map((item) => cartEntryKey(item.source, item.projectId))),
    [cartItems],
  );

  const enqueueMissingMods = (resolvingNow: boolean) => {
    if (!instanceId || resolvableEntries.length === 0) return null;
    const result = addManyToCart(instanceId, resolvableEntries);
    if (result.entries.length === 0) {
      if (result.skippedLimit > 0) {
        toast.warning(t("discover.cart.full", { max: MAX_CART_ITEMS }));
      }
      return result;
    }
    if (result.skippedLimit > 0) {
      toast.warning(
        t("link.guest.manifest.queueLimitToast", {
          added: result.added,
          skipped: result.skippedLimit,
          max: MAX_CART_ITEMS,
        }),
      );
    } else if (result.added > 0) {
      toast.success(t("link.guest.manifest.queuedToast", { count: result.added }));
    } else if (resolvingNow) {
      toast.info(t("link.guest.manifest.alreadyQueuedToast", { count: result.entries.length }));
    }
    return result;
  };

  const handleQueueAndInstall = () => {
    if (installer.batchResolving) return;
    const result = enqueueMissingMods(true);
    if (result && result.entries.length > 0) {
      void installer.startBatch(result.entries);
    }
  };

  const handleQueueAndOpenDiscover = () => {
    if (!instanceId) return;
    enqueueMissingMods(false);
    navigate(`/discover?kind=mod&from=instance&instance=${encodeURIComponent(instanceId)}`);
  };

  const tabOptions = useMemo<SegmentedOption<DiffTab>[]>(
    () => [
      {
        value: "missing",
        label: t("link.guest.manifest.tabMissing", { count: diff.missingCount }),
        disabled: diff.missingCount === 0,
      },
      {
        value: "versionDiff",
        label: t("link.guest.manifest.tabVersionDiff", { count: diff.versionDiffCount }),
        disabled: diff.versionDiffCount === 0,
      },
      {
        value: "extra",
        label: t("link.guest.manifest.tabExtra", { count: diff.extraCount }),
        disabled: diff.extraCount === 0,
      },
    ],
    [diff.extraCount, diff.missingCount, diff.versionDiffCount, t],
  );

  const rows = useMemo<DiffRow[]>(() => {
    if (tab === "missing") {
      return diff.missing.map((mod, idx) => ({
        kind: "mod",
        key: `missing:${mod.sha1}:${mod.fileName}:${idx}`,
        mod,
        missing: true,
      }));
    }
    if (tab === "versionDiff") {
      return diff.versionDiff.map((item, idx) => ({
        kind: "version",
        key: `ver:${item.key}:${idx}`,
        diff: item,
      }));
    }
    return diff.extra.map((mod, idx) => ({
      kind: "mod",
      key: `extra:${mod.sha1}:${mod.fileName}:${idx}`,
      mod,
      missing: false,
    }));
  }, [diff.extra, diff.missing, diff.versionDiff, tab]);

  const hasAnyDiff = diff.missingCount + diff.extraCount + diff.versionDiffCount > 0;
  const hostLoaderLabel = manifest.loader
    ? `${LOADER_LABELS[manifest.loader.kind] ?? manifest.loader.kind} ${manifest.loader.version}`.trim()
    : null;

  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <SectionTitle title={t("link.guest.manifest.title")} />
        <div className="flex flex-wrap items-center gap-1.5">
          <Tag tone="success">
            {t("link.guest.manifest.matchedTag", { count: diff.matchedCount })}
          </Tag>
          <Tag tone={diff.missingCount > 0 ? "warning" : "neutral"}>
            {t("link.guest.manifest.missingTag", { count: diff.missingCount })}
          </Tag>
          <Tag tone={diff.versionDiffCount > 0 ? "warning" : "neutral"}>
            {t("link.guest.manifest.versionDiffTag", { count: diff.versionDiffCount })}
          </Tag>
          <Tag tone="neutral">{t("link.guest.manifest.extraTag", { count: diff.extraCount })}</Tag>
        </div>
      </div>

      {!diff.loaderVersionMatch && hostLoaderLabel && (
        <Notice tone="info">
          {t("link.guest.manifest.loaderVersionHint", { loader: hostLoaderLabel })}
        </Notice>
      )}

      {diff.missingCount > 0 && resolvableEntries.length > 0 && instanceId && (
        <Notice
          tone="info"
          title={t("link.guest.manifest.queueReadyTitle", { count: resolvableEntries.length })}
          footer={
            <>
              <Button
                variant="outline"
                size="sm"
                disabled={installer.batchResolving}
                onClick={handleQueueAndInstall}
              >
                {installer.batchResolving ? (
                  <LightSpinner className="size-4" />
                ) : (
                  <Download className="size-4" aria-hidden />
                )}
                {installer.batchResolving
                  ? t("discover.tray.resolving")
                  : t("link.guest.manifest.queueInstallBtn", { count: resolvableEntries.length })}
              </Button>
              <Button variant="ghost" size="sm" onClick={handleQueueAndOpenDiscover}>
                <ArrowUpRight className="size-4" aria-hidden />
                {t("link.guest.manifest.openDiscoverQueueBtn")}
              </Button>
            </>
          }
        >
          {unidentifiedCount > 0
            ? t("link.guest.manifest.queueMixedBody", {
                resolvable: resolvableEntries.length,
                manual: unidentifiedCount,
              })
            : t("link.guest.manifest.queueReadyBody")}
        </Notice>
      )}

      {diff.missingCount > 0 && resolvableEntries.length === 0 && unidentifiedCount > 0 && (
        <Notice tone="warning" title={t("link.guest.manifest.manualOnlyTitle")}>
          {t("link.guest.manifest.manualOnlyBody", { count: unidentifiedCount })}
        </Notice>
      )}

      {!hasAnyDiff ? (
        <Notice tone="success">{t("link.guest.manifest.allMatchedNotice")}</Notice>
      ) : (
        <div className="flex flex-col gap-2.5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <Segmented
              value={tab}
              options={tabOptions}
              onChange={setTab}
              label={t("link.guest.manifest.title")}
              size="sm"
            />
          </div>

          {rows.length > 0 && (
            <div className="lumi-mat-well overflow-hidden rounded-panel">
              <VirtualList
                items={rows}
                estimate={44}
                getKey={(item) => item.key}
                style={{ height: Math.min(rows.length * 44, 224) }}
                render={(item) => {
                  if (item.kind === "mod") {
                    const official = item.missing
                      ? resolveOfficialSource(item.mod, preferredPlatform)
                      : null;
                    const queued = Boolean(
                      official && cartKeySet.has(cartEntryKey(official.source, official.projectId)),
                    );
                    return (
                      <div className="flex h-11 items-center justify-between gap-3 border-line/50 border-b px-3 text-xs last:border-b-0">
                        <Truncated
                          text={item.mod.fileName}
                          className="min-w-0 flex-1 truncate font-medium text-fg"
                        />
                        <div className="flex shrink-0 items-center gap-1.5">
                          {item.missing &&
                            (official ? (
                              queued ? (
                                <Tag tone="accent">{t("link.guest.manifest.inCartTag")}</Tag>
                              ) : (
                                <Tag tone="neutral">
                                  {official.source === "modrinth" ? "Modrinth" : "CurseForge"}
                                </Tag>
                              )
                            ) : (
                              <HoverHint hint={t("link.guest.manifest.manualSourceHint")}>
                                <Tag tone="warning">{t("link.guest.manifest.manualSourceTag")}</Tag>
                              </HoverHint>
                            ))}
                          {item.mod.versionNumber && (
                            <Tag tone="neutral">{item.mod.versionNumber}</Tag>
                          )}
                          {item.mod.size !== null && (
                            <span className="font-mono text-fg-muted text-xs lumi-num">
                              {formatSize(item.mod.size)}
                            </span>
                          )}
                        </div>
                      </div>
                    );
                  }
                  return (
                    <div className="flex h-11 items-center justify-between gap-3 border-line/50 border-b px-3 text-xs last:border-b-0">
                      <Truncated
                        text={`${item.diff.key} (${item.diff.hostFile} / ${item.diff.guestFile})`}
                        className="min-w-0 flex-1 truncate font-medium text-fg"
                      >
                        {item.diff.key}
                      </Truncated>
                      <div className="flex shrink-0 items-center gap-1.5 text-xs">
                        <Tag tone="warning">
                          {t("link.guest.manifest.hostVersionTag", {
                            ver: item.diff.hostVersion ?? item.diff.hostFile,
                          })}
                        </Tag>
                        <Tag tone="neutral">
                          {t("link.guest.manifest.guestVersionTag", {
                            ver: item.diff.guestVersion ?? item.diff.guestFile,
                          })}
                        </Tag>
                      </div>
                    </div>
                  );
                }}
              />
            </div>
          )}
        </div>
      )}

      <p className="text-fg-muted text-xs leading-relaxed">
        {t("link.guest.manifest.clientOnlyNote")}
      </p>
      {installer.dialogs}
    </div>
  );
}
