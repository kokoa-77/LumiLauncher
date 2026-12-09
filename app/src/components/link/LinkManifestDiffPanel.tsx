import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import type { ManifestDiff, ModEntry, ModVersionDiff, PackManifest } from "@/lib/bindings";
import { formatSize } from "@/lib/format";
import { LOADER_LABELS } from "@/lib/loaders";
import { Truncated } from "../ui/HoverCard";
import { Notice } from "../ui/Notice";
import { SectionTitle } from "../ui/SectionTitle";
import { Segmented, type SegmentedOption } from "../ui/Segmented";
import { Tag } from "../ui/Tag";
import { VirtualList } from "../VirtualList";

type DiffTab = "missing" | "versionDiff" | "extra";

type DiffRow =
  | { kind: "mod"; key: string; mod: ModEntry }
  | { kind: "version"; key: string; diff: ModVersionDiff };

function defaultDiffTab(diff: ManifestDiff): DiffTab {
  if (diff.missingCount > 0) return "missing";
  if (diff.versionDiffCount > 0) return "versionDiff";
  return "extra";
}

/** 展示房主与本地推荐实例的模组清单对比摘要与虚拟滚动明细列表（只读对比，不传输文件）。 */
export function LinkManifestDiffPanel({
  manifest,
  diff,
}: {
  manifest: PackManifest;
  diff: ManifestDiff;
}) {
  const { t } = useTranslation();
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
                render={(item) =>
                  item.kind === "mod" ? (
                    <div className="flex h-11 items-center justify-between gap-3 border-line/50 border-b px-3 text-xs last:border-b-0">
                      <Truncated
                        text={item.mod.fileName}
                        className="min-w-0 flex-1 truncate font-medium text-fg"
                      />
                      <div className="flex shrink-0 items-center gap-1.5">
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
                  ) : (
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
                  )
                }
              />
            </div>
          )}
        </div>
      )}

      <p className="text-fg-muted text-xs leading-relaxed">
        {t("link.guest.manifest.clientOnlyNote")}
      </p>
    </div>
  );
}
