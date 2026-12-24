import { AlertTriangle, GitBranch, Layers, Link2, PackageOpen, Search } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import type { ModTitleInfo } from "@/components/instance/ModImpactDialog";
import { Button } from "@/components/ui/Button";
import { Dialog } from "@/components/ui/Dialog";
import { Truncated } from "@/components/ui/HoverCard";
import { IconTile } from "@/components/ui/IconTile";
import { LightSpinner } from "@/components/ui/LightSpinner";
import { Notice } from "@/components/ui/Notice";
import { Tag } from "@/components/ui/Tag";
import { unwrap } from "@/lib/api";
import {
  type ConstraintStatus,
  commands,
  type DepRef,
  type ModDepConstraint,
  type ModRelationsView,
} from "@/lib/bindings";
import { logError, userMessage } from "@/lib/report";

export interface ModRelationTarget {
  fileName: string;
  title: string;
}

function formatLoaderLabel(loader: string | null, libraryLabel: string): string | null {
  if (!loader) return null;
  const lower = loader.toLowerCase();
  if (lower === "fabric") return "Fabric";
  if (lower === "neoforge") return "NeoForge";
  if (lower === "forge") return "Forge";
  if (lower === "quilt") return "Quilt";
  if (lower === "liteloader") return "LiteLoader";
  if (lower === "library") return libraryLabel;
  return loader;
}

function depLabel(
  fileName: string,
  fallback: string,
  titles?: Record<string, ModTitleInfo>,
): { display: string; sub: string | null; search: string } {
  const hit = titles?.[fileName];
  if (!hit) {
    return {
      display: fallback,
      sub: null,
      search: `${fallback} ${fileName}`.toLowerCase(),
    };
  }
  const sub = hit.raw !== hit.display ? hit.raw : null;
  return {
    display: hit.display,
    sub,
    search: `${hit.display} ${hit.raw} ${fileName}`.toLowerCase(),
  };
}

function statusTagTone(
  status: ConstraintStatus,
  optional: boolean,
): "success" | "warning" | "accent" | "danger" | "neutral" {
  switch (status) {
    case "matchedEnabled":
      return "success";
    case "matchedDisabled":
      return "warning";
    case "builtin":
      return "accent";
    case "missing":
      return optional ? "neutral" : "danger";
  }
}

function isBreakTriggered(item: ModDepConstraint): boolean {
  return (
    item.status === "matchedEnabled" ||
    item.status === "matchedDisabled" ||
    item.matchedMods.length > 0
  );
}

function MatchedModsList({
  mods,
  titleByFile,
  onLocate,
  onClose,
}: {
  mods: DepRef[];
  titleByFile?: Record<string, ModTitleInfo>;
  onLocate: (query: string) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  if (mods.length === 0) return null;
  return (
    <div className="mt-1.5 flex flex-wrap items-center gap-1.5">
      {mods.map((mod) => {
        const label = depLabel(mod.fileName, mod.title, titleByFile);
        return (
          <button
            key={mod.fileName}
            type="button"
            onClick={() => {
              onLocate(label.display);
              onClose();
            }}
            className="inline-flex max-w-full items-center gap-1 rounded-badge bg-surface-chip px-2 py-0.5 text-2xs text-fg transition-colors duration-(--motion-press) hover:bg-surface-hover"
          >
            <span className="truncate">{label.display}</span>
            {!mod.enabled && (
              <span className="shrink-0 text-fg-muted">({t("content.deps.disabledTag")})</span>
            )}
          </button>
        );
      })}
    </div>
  );
}

/**
 * 模组 Jar-in-Jar 嵌套与依赖/冲突关系详情弹窗（按需懒加载）：
 * 调用 `contentModRelations` 按需探测单个 `.jar` / `.litemod` 文件的元信息、
 * 内嵌子模组、依赖约束、冲突声明与反向被依赖列表。
 */
export function ModRelationDialog({
  instanceId,
  target,
  titleByFile,
  onClose,
  onLocate,
}: {
  instanceId: string;
  target: ModRelationTarget | null;
  titleByFile?: Record<string, ModTitleInfo>;
  onClose: () => void;
  onLocate: (query: string) => void;
}) {
  const { t } = useTranslation();
  const [data, setData] = useState<ModRelationsView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [query, setQuery] = useState("");

  const fileName = target?.fileName ?? null;

  const load = useCallback(async () => {
    if (!fileName) return;
    setLoading(true);
    setError(null);
    setData(null);
    try {
      const view = unwrap(await commands.contentModRelations(instanceId, fileName));
      setData(view);
    } catch (err) {
      logError(err, "读取模组嵌套与依赖关系");
      setError(userMessage(err));
    } finally {
      setLoading(false);
    }
  }, [instanceId, fileName]);

  useEffect(() => {
    if (!fileName) {
      setData(null);
      setError(null);
      setQuery("");
      return;
    }
    setQuery("");
    let cancelled = false;
    setLoading(true);
    setError(null);
    setData(null);
    commands
      .contentModRelations(instanceId, fileName)
      .then(unwrap)
      .then((view) => {
        if (!cancelled) setData(view);
      })
      .catch((err: unknown) => {
        logError(err, "读取模组嵌套与依赖关系");
        if (!cancelled) setError(userMessage(err));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [instanceId, fileName]);

  const q = query.trim().toLowerCase();

  const filteredEmbedded = useMemo(() => {
    const list = data?.embedded ?? [];
    if (!q) return list;
    return list.filter((sub) =>
      `${sub.name} ${sub.modId ?? ""} ${sub.version ?? ""} ${sub.jarPath ?? ""}`
        .toLowerCase()
        .includes(q),
    );
  }, [data, q]);

  const filteredDepends = useMemo(() => {
    const list = data?.depends ?? [];
    if (!q) return list;
    return list.filter((dep) => {
      const matched = dep.matchedMods
        .map((m) => depLabel(m.fileName, m.title, titleByFile).search)
        .join(" ");
      return `${dep.id} ${dep.versionRange ?? ""} ${matched}`.toLowerCase().includes(q);
    });
  }, [data, titleByFile, q]);

  const filteredBreaks = useMemo(() => {
    const list = data?.breaks ?? [];
    if (!q) return list;
    return list.filter((item) => {
      const matched = item.matchedMods
        .map((m) => depLabel(m.fileName, m.title, titleByFile).search)
        .join(" ");
      return `${item.id} ${item.versionRange ?? ""} ${matched}`.toLowerCase().includes(q);
    });
  }, [data, titleByFile, q]);

  const filteredRequiredBy = useMemo(
    () =>
      (data?.requiredBy ?? [])
        .map((d) => ({ ...d, label: depLabel(d.fileName, d.title, titleByFile) }))
        .filter((d) => !q || d.label.search.includes(q)),
    [data, titleByFile, q],
  );

  const triggeredBreaks = useMemo(() => (data?.breaks ?? []).filter(isBreakTriggered), [data]);

  const totalEntries =
    (data?.embedded.length ?? 0) +
    (data?.depends.length ?? 0) +
    (data?.breaks.length ?? 0) +
    (data?.requiredBy.length ?? 0);

  const headerTitle =
    (data && titleByFile?.[data.fileName]?.display) ?? data?.name ?? target?.title ?? "";
  const headerSub =
    data?.name && data.name !== headerTitle
      ? data.name
      : data && titleByFile?.[data.fileName]?.raw && titleByFile[data.fileName]?.raw !== headerTitle
        ? titleByFile[data.fileName]?.raw
        : null;
  const loaderLabel = formatLoaderLabel(data?.loader ?? null, t("content.relations.loaderLibrary"));

  return (
    <Dialog
      open={target !== null}
      onClose={onClose}
      wide
      className="max-w-2xl!"
      title={t("content.relations.dialogTitle", { name: target?.title ?? "" })}
      footer={
        <Button variant="primary" onClick={onClose}>
          {t("common.close")}
        </Button>
      }
    >
      {loading ? (
        <div className="flex h-44 items-center justify-center">
          <LightSpinner className="size-6 text-accent" />
        </div>
      ) : error ? (
        <Notice
          tone="danger"
          role="alert"
          title={t("content.relations.loadFailed")}
          action={
            <Button variant="secondary" size="sm" onClick={() => void load()}>
              {t("content.relations.retry")}
            </Button>
          }
        >
          {error}
        </Notice>
      ) : data ? (
        <div className="flex select-text flex-col gap-4">
          {/* 头部元信息卡 */}
          <div className="flex items-start gap-3 rounded-panel lumi-mat-card p-3.5">
            <IconTile icon={PackageOpen} size={40} />
            <div className="min-w-0 flex-1">
              <div className="flex flex-wrap items-center gap-1.5">
                <span className="truncate font-semibold text-fg text-sm">{headerTitle}</span>
                {headerSub && <span className="truncate text-fg-muted text-xs">{headerSub}</span>}
                {loaderLabel && <Tag tone="neutral">{loaderLabel}</Tag>}
                {data.version && <Tag tone="neutral">{data.version}</Tag>}
                {!data.enabled && <Tag tone="warning">{t("content.deps.disabledTag")}</Tag>}
              </div>
              <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1 font-mono text-2xs text-fg-muted">
                {data.modId && <span>{`${t("content.relations.modId")}: ${data.modId}`}</span>}
                {data.modId && <span aria-hidden>·</span>}
                <Truncated text={data.fileName} className="max-w-full truncate" />
              </div>
              {data.provides.length > 0 && (
                <div className="mt-2 flex flex-wrap items-center gap-1.5">
                  <span className="text-2xs text-fg-muted">{t("content.relations.provides")}</span>
                  {data.provides.map((alias) => (
                    <Tag key={alias} tone="neutral" className="font-mono">
                      {alias}
                    </Tag>
                  ))}
                </div>
              )}
            </div>
          </div>

          {triggeredBreaks.length > 0 && (
            <Notice
              tone="danger"
              icon={AlertTriangle}
              title={t("content.relations.conflictAlertTitle", { n: triggeredBreaks.length })}
            >
              {t("content.relations.conflictAlertHint")}
            </Notice>
          )}

          {totalEntries >= 6 && (
            <div className="relative">
              <Search
                className="pointer-events-none absolute inset-y-0 left-3.5 my-auto size-4 text-fg-muted"
                aria-hidden
              />
              <input
                type="text"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder={t("content.relations.searchPlaceholder")}
                aria-label={t("content.relations.searchPlaceholder")}
                className="h-9 w-full rounded-pill lumi-mat-well pr-3.5 pl-10 text-fg text-sm outline-none placeholder:text-fg-muted focus:border-accent"
              />
            </div>
          )}

          {/* Jar-in-Jar 内嵌子模组 */}
          <section className="flex flex-col gap-2">
            <div className="flex items-center gap-2 px-0.5">
              <Layers className="size-4 text-accent" aria-hidden />
              <h3 className="font-medium text-fg text-xs">
                {t("content.relations.embeddedTitle", { n: data.embedded.length })}
              </h3>
              {q && data.embedded.length > 0 && (
                <span className="text-2xs text-fg-muted tabular-nums">
                  ({filteredEmbedded.length})
                </span>
              )}
            </div>
            {data.embedded.length === 0 ? (
              <p className="px-1 text-fg-muted text-xs">{t("content.relations.embeddedEmpty")}</p>
            ) : filteredEmbedded.length === 0 ? (
              <p className="px-1 text-fg-muted text-xs">{t("content.deps.detailEmpty")}</p>
            ) : (
              <ul className="max-h-52 divide-y divide-line overflow-y-auto rounded-panel lumi-mat-card">
                {filteredEmbedded.map((sub, idx) => {
                  const subLoader = formatLoaderLabel(
                    sub.loader,
                    t("content.relations.loaderLibrary"),
                  );
                  return (
                    <li
                      key={`${sub.jarPath ?? sub.modId ?? sub.name}-${idx}`}
                      className="flex flex-col gap-1 px-3.5 py-2.5 text-xs"
                    >
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="font-medium text-fg">{sub.name}</span>
                        {sub.modId && (
                          <span className="font-mono text-2xs text-fg-muted">{sub.modId}</span>
                        )}
                        {sub.version && <Tag tone="neutral">{sub.version}</Tag>}
                        {subLoader && <Tag tone="neutral">{subLoader}</Tag>}
                      </div>
                      {sub.jarPath && (
                        <Truncated
                          as="p"
                          text={sub.jarPath}
                          className="truncate font-mono text-2xs text-fg-muted"
                        />
                      )}
                    </li>
                  );
                })}
              </ul>
            )}
          </section>

          {/* 冲突声明（breaks） */}
          {data.breaks.length > 0 && (
            <section className="flex flex-col gap-2">
              <div className="flex items-center gap-2 px-0.5">
                <AlertTriangle className="size-4 text-danger" aria-hidden />
                <h3 className="font-medium text-fg text-xs">
                  {t("content.relations.breaksTitle", { n: data.breaks.length })}
                </h3>
                {q && (
                  <span className="text-2xs text-fg-muted tabular-nums">
                    ({filteredBreaks.length})
                  </span>
                )}
              </div>
              {filteredBreaks.length === 0 ? (
                <p className="px-1 text-fg-muted text-xs">{t("content.deps.detailEmpty")}</p>
              ) : (
                <ul className="max-h-48 divide-y divide-line overflow-y-auto rounded-panel lumi-mat-card">
                  {filteredBreaks.map((item, idx) => {
                    const active = isBreakTriggered(item);
                    const statusKey =
                      item.status === "matchedEnabled"
                        ? "conflictActive"
                        : item.status === "matchedDisabled"
                          ? "conflictDisabled"
                          : "conflictClear";
                    return (
                      <li
                        key={`${item.id}-${item.versionRange ?? ""}-${idx}`}
                        className="flex flex-col gap-1 px-3.5 py-2.5 text-xs"
                      >
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                            <span className="font-medium font-mono text-fg">{item.id}</span>
                            {item.versionRange && (
                              <span className="font-mono text-2xs text-fg-muted">
                                {item.versionRange}
                              </span>
                            )}
                          </div>
                          <Tag
                            tone={
                              item.status === "matchedEnabled"
                                ? "danger"
                                : active
                                  ? "warning"
                                  : "neutral"
                            }
                          >
                            {t(`content.relations.breaksStatus.${statusKey}`)}
                          </Tag>
                        </div>
                        <MatchedModsList
                          mods={item.matchedMods}
                          titleByFile={titleByFile}
                          onLocate={onLocate}
                          onClose={onClose}
                        />
                      </li>
                    );
                  })}
                </ul>
              )}
            </section>
          )}

          {/* 依赖要求（depends） */}
          <section className="flex flex-col gap-2">
            <div className="flex items-center gap-2 px-0.5">
              <GitBranch className="size-4 text-accent" aria-hidden />
              <h3 className="font-medium text-fg text-xs">
                {t("content.relations.dependsTitle", { n: data.depends.length })}
              </h3>
              {q && data.depends.length > 0 && (
                <span className="text-2xs text-fg-muted tabular-nums">
                  ({filteredDepends.length})
                </span>
              )}
            </div>
            {data.depends.length === 0 ? (
              <p className="px-1 text-fg-muted text-xs">{t("content.relations.dependsEmpty")}</p>
            ) : filteredDepends.length === 0 ? (
              <p className="px-1 text-fg-muted text-xs">{t("content.deps.detailEmpty")}</p>
            ) : (
              <ul className="max-h-56 divide-y divide-line overflow-y-auto rounded-panel lumi-mat-card">
                {filteredDepends.map((dep, idx) => {
                  const statusLabel =
                    dep.status === "missing" && dep.optional
                      ? t("content.relations.status.missingOptional")
                      : t(`content.relations.status.${dep.status}`);
                  return (
                    <li
                      key={`${dep.id}-${dep.versionRange ?? ""}-${dep.optional ? "opt" : "req"}-${idx}`}
                      className="flex flex-col gap-1 px-3.5 py-2.5 text-xs"
                    >
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                          <span className="font-medium font-mono text-fg">{dep.id}</span>
                          {dep.versionRange && (
                            <span className="font-mono text-2xs text-fg-muted">
                              {dep.versionRange}
                            </span>
                          )}
                          <Tag tone="neutral">
                            {t(
                              dep.optional
                                ? "content.relations.optional"
                                : "content.relations.required",
                            )}
                          </Tag>
                          {dep.side && (dep.side === "client" || dep.side === "server") && (
                            <Tag tone="neutral">{t(`discover.side.${dep.side}`)}</Tag>
                          )}
                        </div>
                        <Tag tone={statusTagTone(dep.status, dep.optional)}>{statusLabel}</Tag>
                      </div>
                      <MatchedModsList
                        mods={dep.matchedMods}
                        titleByFile={titleByFile}
                        onLocate={onLocate}
                        onClose={onClose}
                      />
                    </li>
                  );
                })}
              </ul>
            )}
          </section>

          {/* 被以下模组依赖（requiredBy） */}
          <section className="flex flex-col gap-2">
            <div className="flex items-center gap-2 px-0.5">
              <Link2 className="size-4 text-accent" aria-hidden />
              <h3 className="font-medium text-fg text-xs">
                {t("content.deps.detailRequiredBy", { n: data.requiredBy.length })}
              </h3>
              {q && data.requiredBy.length > 0 && (
                <span className="text-2xs text-fg-muted tabular-nums">
                  ({filteredRequiredBy.length})
                </span>
              )}
            </div>
            {data.requiredBy.length === 0 ? (
              <p className="px-1 text-fg-muted text-xs">{t("content.relations.requiredByEmpty")}</p>
            ) : filteredRequiredBy.length === 0 ? (
              <p className="px-1 text-fg-muted text-xs">{t("content.deps.detailEmpty")}</p>
            ) : (
              <ul className="max-h-56 divide-y divide-line overflow-y-auto rounded-panel lumi-mat-card">
                {filteredRequiredBy.map((dep) => (
                  <li
                    key={dep.fileName}
                    className="flex items-center justify-between gap-3 px-3.5 py-2 text-xs transition-colors duration-(--motion-press) hover:bg-surface-hover"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5">
                        <span className="truncate font-medium text-fg">{dep.label.display}</span>
                        {dep.label.sub && (
                          <span className="truncate text-fg-muted">{dep.label.sub}</span>
                        )}
                        {!dep.enabled && <Tag tone="neutral">{t("content.deps.disabledTag")}</Tag>}
                      </div>
                      <p className="truncate font-mono text-2xs text-fg-muted">{dep.fileName}</p>
                    </div>
                    <Button
                      variant="ghost"
                      size="sm"
                      onClick={() => {
                        onLocate(dep.label.display);
                        onClose();
                      }}
                    >
                      {t("content.deps.locateMod")}
                    </Button>
                  </li>
                ))}
              </ul>
            )}
          </section>
        </div>
      ) : null}
    </Dialog>
  );
}
