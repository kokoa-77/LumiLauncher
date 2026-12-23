import { Clapperboard, Plus, Sparkles, Zap } from "lucide-react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { Button } from "@/components/ui/Button";
import { IconTile } from "@/components/ui/IconTile";
import { Tag } from "@/components/ui/Tag";
import {
  CURATED_BUNDLES,
  type CuratedBundle,
  evaluateBundleCompatibility,
} from "@/data/curatedBundles";
import type { ContentItem, ContentKind, InstanceSummary } from "@/lib/bindings";
import { LOADER_LABELS } from "@/lib/loaders";
import { cartEntryKey, MAX_CART_ITEMS, useInstallCart } from "@/stores/installCart";

const BUNDLE_ICON: Record<CuratedBundle["icon"], typeof Zap> = {
  fps: Zap,
  shader: Sparkles,
  creator: Clapperboard,
};

/**
 * 「官方策展开源配方」一键装包条（懒加载）：
 * 仅展示官方 Modrinth 纯开源项目组合，按当前实例加载器校验兼容性；
 * 点击后把未安装且未入队项批量灌入 `installCart`，统一走单次 `journal` 事务安装。
 */
export function CuratedBundlesBar({
  instance,
  installed,
}: {
  instance: InstanceSummary | null | undefined;
  installed: Partial<Record<ContentKind, ContentItem[]>>;
}) {
  const { t } = useTranslation();

  const enqueueBundle = (bundle: CuratedBundle) => {
    if (!instance) return;
    const cart = useInstallCart.getState();
    const existingKeys = new Set(
      (cart.itemsByInstance[instance.id] ?? []).map((entry) =>
        cartEntryKey(entry.source, entry.projectId),
      ),
    );
    let added = 0;
    let skipped = 0;
    let hitLimit = false;

    for (const item of bundle.items) {
      const alreadyInstalled = installed[item.kind]?.some(
        (row) => row.projectId === item.projectId,
      );
      if (alreadyInstalled) {
        skipped += 1;
        continue;
      }
      const key = cartEntryKey(item.source, item.projectId);
      if (existingKeys.has(key)) {
        skipped += 1;
        continue;
      }
      const ok = cart.add(instance.id, {
        source: item.source,
        projectId: item.projectId,
        kind: item.kind,
        title: item.title,
        iconUrl: null,
      });
      if (!ok) {
        hitLimit = true;
        break;
      }
      existingKeys.add(key);
      added += 1;
    }

    if (added > 0) {
      toast.success(t("discover.bundles.added", { n: added }));
    } else if (hitLimit) {
      toast.info(t("discover.cart.full", { max: MAX_CART_ITEMS }));
    } else if (skipped > 0) {
      toast.info(t("discover.bundles.allPresent"));
    }
  };

  return (
    <section aria-label={t("discover.bundles.title")} className="flex flex-col gap-2">
      <div className="flex items-center justify-between px-0.5">
        <span className="font-medium text-fg-muted text-xs">{t("discover.bundles.title")}</span>
        <span className="text-2xs text-fg-muted">{t("discover.bundles.subtitle")}</span>
      </div>
      <div className="grid grid-cols-1 gap-2.5 md:grid-cols-3">
        {CURATED_BUNDLES.map((bundle) => {
          const Icon = BUNDLE_ICON[bundle.icon];
          const compat = evaluateBundleCompatibility(bundle, instance);
          const supportedLabel = bundle.supportedLoaders.map((l) => LOADER_LABELS[l]).join(" / ");
          let disabledHint: string | null = null;
          if (compat.kind === "noInstance") {
            disabledHint = t("discover.bundles.needInstance");
          } else if (compat.kind === "vanilla") {
            disabledHint = t("discover.bundles.needLoader", { loaders: supportedLabel });
          } else if (compat.kind === "unsupportedLoader") {
            disabledHint = t("discover.bundles.unsupportedLoader", {
              loader: LOADER_LABELS[compat.loader],
              loaders: supportedLabel,
            });
          }

          return (
            <div key={bundle.id} className="flex flex-col gap-2 rounded-panel lumi-mat-card p-3">
              <div className="flex items-start gap-2.5">
                <IconTile icon={Icon} size={32} />
                <div className="min-w-0 flex-1">
                  <h3 className="truncate font-medium text-fg text-sm">
                    {t(`discover.bundles.items.${bundle.id}.title`)}
                  </h3>
                  <p className="mt-0.5 line-clamp-1 text-2xs text-fg-muted">
                    {t(`discover.bundles.items.${bundle.id}.desc`)}
                  </p>
                </div>
              </div>
              <div className="flex flex-wrap gap-1">
                {bundle.items.map((item) => (
                  <Tag key={item.projectId}>{item.title}</Tag>
                ))}
              </div>
              <div className="mt-auto flex items-center justify-between gap-2 pt-1">
                {disabledHint ? (
                  <span className="min-w-0 truncate text-2xs text-fg-muted">{disabledHint}</span>
                ) : (
                  <span className="text-2xs text-fg-muted">
                    {t("discover.bundles.count", { n: bundle.items.length })}
                  </span>
                )}
                <Button
                  size="sm"
                  variant={compat.kind === "compatible" ? "secondary" : "ghost"}
                  disabled={compat.kind !== "compatible"}
                  onClick={() => enqueueBundle(bundle)}
                >
                  <Plus className="size-4" aria-hidden />
                  {t("discover.bundles.add")}
                </Button>
              </div>
            </div>
          );
        })}
      </div>
    </section>
  );
}

export default CuratedBundlesBar;
