import { Languages, RotateCcw } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/Button";
import { IconButton } from "@/components/ui/IconButton";
import { LightSpinner } from "@/components/ui/LightSpinner";
import { Segmented } from "@/components/ui/Segmented";
import { Tag } from "@/components/ui/Tag";
import type { TranslatedProjectContent } from "@/lib/bindings";

/**
 * 项目详情「介绍」页签右侧一键机翻控制条：
 * - 未翻译时提供单按钮触发直译（无首次确认弹窗）；
 * - 已翻译后显示引擎标记、译文/原文分段切换与强制重译按钮。
 */
export function ProjectTranslateBar({
  translated,
  showTranslated,
  translating,
  onTranslate,
  onToggleMode,
}: {
  translated: TranslatedProjectContent | null;
  showTranslated: boolean;
  translating: boolean;
  onTranslate: (force: boolean) => void;
  onToggleMode: (showTranslated: boolean) => void;
}) {
  const { t } = useTranslation();

  if (!translated) {
    return (
      <Button variant="outline" size="sm" disabled={translating} onClick={() => onTranslate(false)}>
        {translating ? (
          <LightSpinner className="size-4" />
        ) : (
          <Languages className="size-4" aria-hidden />
        )}
        {translating ? t("discover.project.translating") : t("discover.project.translateAction")}
      </Button>
    );
  }

  return (
    <div className="flex flex-wrap items-center gap-2">
      <Tag tone="neutral">
        {t(`discover.project.translateProvider.${translated.provider}`, {
          defaultValue: translated.provider,
        })}
      </Tag>
      <Segmented<"translated" | "original">
        label={t("discover.project.translateToggleLabel")}
        size="sm"
        value={showTranslated ? "translated" : "original"}
        options={[
          { value: "translated", label: t("discover.project.translatedView") },
          { value: "original", label: t("discover.project.originalView") },
        ]}
        onChange={(mode) => onToggleMode(mode === "translated")}
      />
      <IconButton
        size="sm"
        label={t("discover.project.retranslate")}
        disabled={translating}
        onClick={() => onTranslate(true)}
      >
        {translating ? (
          <LightSpinner className="size-4" />
        ) : (
          <RotateCcw className="size-4" aria-hidden />
        )}
      </IconButton>
    </div>
  );
}
