import { ArrowUpCircle, Lock, LockOpen, Trash2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { unwrap } from "@/lib/api";
import { type ContentItem, type ContentKind, commands, type UpdateInfo } from "@/lib/bindings";
import { reportError } from "@/lib/report";
import { Button } from "../../ui/Button";
import { Checkbox } from "../../ui/Checkbox";

/** 顺序写入多项内容的版本锁定状态（避免并行覆盖 locks.json），返回实际更新成功的文件名集合 */
export async function applyManyContentLocked(
  instanceId: string,
  kind: ContentKind,
  targets: ContentItem[],
  nextLocked: boolean,
): Promise<Set<string>> {
  const updated = new Set<string>();
  for (const item of targets) {
    try {
      unwrap(await commands.contentSetLocked(instanceId, kind, item.fileName, nextLocked));
      updated.add(item.fileName);
    } catch (error) {
      reportError(error, nextLocked ? "批量锁定版本" : "批量解除版本锁定");
    }
  }
  return updated;
}

/** 实例内容列表顶部勾选栏与批量操作工具条 */
export function ContentListHeader({
  kind,
  running,
  allVisibleChosen,
  selecting,
  selectedCount,
  batchBusy,
  chosen,
  chosenUpdates,
  removableCount,
  updating,
  narrowed,
  visibleCount,
  totalCount,
  onToggleSelectAll,
  onBatchEnable,
  onBatchDisable,
  onBatchSetLocked,
  onBatchUpdate,
  onBatchRemove,
  onClearSelection,
}: {
  kind: ContentKind;
  running: boolean;
  allVisibleChosen: boolean;
  selecting: boolean;
  selectedCount: number;
  batchBusy: boolean;
  chosen: ContentItem[];
  chosenUpdates: UpdateInfo[];
  removableCount: number;
  updating: boolean;
  narrowed: boolean;
  visibleCount: number;
  totalCount: number;
  onToggleSelectAll: () => void;
  onBatchEnable: () => void;
  onBatchDisable: () => void;
  onBatchSetLocked: (locked: boolean) => void;
  onBatchUpdate: () => void;
  onBatchRemove: () => void;
  onClearSelection: () => void;
}) {
  const { t } = useTranslation();
  const lockable = chosen.filter((i) => !i.isFolder);
  const unlockedCount = lockable.filter((i) => !i.locked).length;
  const shouldLock = unlockedCount > 0;

  return (
    <div className="flex h-12 shrink-0 items-center gap-2 border-line border-b px-3.5">
      <Checkbox
        checked={allVisibleChosen}
        mixed={selecting && !allVisibleChosen}
        disabled={running}
        onChange={onToggleSelectAll}
        label={t("content.selectAll")}
      />
      {selecting ? (
        <>
          <span className="mr-1 ml-1 font-medium text-sm tabular-nums">
            {t("content.selected", { n: selectedCount })}
          </span>
          {kind !== "shader" && (
            <Button
              variant="secondary"
              size="sm"
              disabled={batchBusy || chosen.every((i) => i.enabled)}
              onClick={onBatchEnable}
            >
              {t("content.batch.enable")}
            </Button>
          )}
          <Button
            variant="secondary"
            size="sm"
            disabled={batchBusy || chosen.every((i) => !i.enabled)}
            onClick={onBatchDisable}
          >
            {t("content.batch.disable")}
          </Button>
          {lockable.length > 0 && (
            <Button
              variant="secondary"
              size="sm"
              disabled={batchBusy}
              onClick={() => onBatchSetLocked(shouldLock)}
            >
              {shouldLock ? (
                <Lock className="size-4" aria-hidden />
              ) : (
                <LockOpen className="size-4" aria-hidden />
              )}
              {shouldLock
                ? t("content.batch.lock", { n: unlockedCount })
                : t("content.batch.unlock")}
            </Button>
          )}
          {chosenUpdates.length > 0 && (
            <Button
              variant="outline"
              size="sm"
              disabled={batchBusy || updating}
              onClick={onBatchUpdate}
            >
              <ArrowUpCircle className="size-4" aria-hidden />
              {t("content.batch.update", { n: chosenUpdates.length })}
            </Button>
          )}
          <Button
            variant="danger"
            size="sm"
            disabled={batchBusy || removableCount === 0}
            onClick={onBatchRemove}
          >
            <Trash2 className="size-4" aria-hidden />
            {t("content.batch.remove", { n: removableCount })}
          </Button>
          <Button variant="ghost" size="sm" className="ml-auto" onClick={onClearSelection}>
            {t("content.batch.cancel")}
          </Button>
        </>
      ) : (
        <span className="ml-1 text-fg-muted text-sm tabular-nums">
          {narrowed
            ? t("content.shown", { shown: visibleCount, total: totalCount })
            : t("content.total", { n: totalCount })}
        </span>
      )}
    </div>
  );
}
