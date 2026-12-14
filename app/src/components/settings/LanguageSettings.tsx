import { RefreshCw } from "lucide-react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { unwrap } from "@/lib/api";
import {
  commands,
  type GameLanguage,
  type NamesTableStatus,
  type Settings,
  type TranslationProvider,
  type TranslationTarget,
} from "@/lib/bindings";
import { logError, reportError } from "@/lib/report";
import { Button } from "../ui/Button";
import { LightSpinner } from "../ui/LightSpinner";
import { Segmented } from "../ui/Segmented";
import { Select } from "../ui/Select";
import { Switch } from "../ui/Switch";
import { Tag } from "../ui/Tag";
import { LanguagePicker } from "./LanguagePicker";
import { Group, Row, type UpdateSettings } from "./parts";

const GAME_LANGUAGES: GameLanguage[] = [
  "followLauncher",
  "gameDefault",
  "zhCn",
  "zhTw",
  "enUs",
  "jaJp",
];

const TRANSLATION_TARGETS: TranslationTarget[] = ["followLauncher", "zhCn", "zhTw", "enUs"];

/**
 * 设置 →「语言与翻译」专栏：
 * - 界面与游戏默认语言；
 * - 资源详情页一键机翻开关、引擎（自动 / 微软必应 / Google）与目标语言；
 * - 中文资源词库热更新状态与手动刷新、资源命名规则。
 */
export function LanguageSettings({
  settings,
  update,
}: {
  settings: Settings;
  update: UpdateSettings;
}) {
  const { t, i18n } = useTranslation();
  const [tableStatus, setTableStatus] = useState<NamesTableStatus | null>(null);
  const [syncing, setSyncing] = useState(false);

  useEffect(() => {
    let cancelled = false;
    commands
      .namesTableStatus()
      .then((status) => {
        if (!cancelled) setTableStatus(status);
      })
      .catch((error: unknown) => logError(error, "读取中文词库状态"));
    return () => {
      cancelled = true;
    };
  }, []);

  const handleSyncNow = async () => {
    if (syncing) return;
    setSyncing(true);
    try {
      const next = unwrap(await commands.namesTableSync());
      setTableStatus(next);
      toast.success(t("settings.languagePage.zhNamesSyncDone", { count: next.entryCount }));
    } catch (error: unknown) {
      reportError(error, t("settings.languagePage.zhNamesSyncBtn"));
    } finally {
      setSyncing(false);
    }
  };

  const formattedCheckedAt = tableStatus?.lastCheckedMs
    ? new Intl.DateTimeFormat(i18n.language || "zh-CN", {
        month: "2-digit",
        day: "2-digit",
        hour: "2-digit",
        minute: "2-digit",
      }).format(new Date(tableStatus.lastCheckedMs))
    : null;

  const dictHint = tableStatus
    ? formattedCheckedAt
      ? t("settings.languagePage.zhNamesHintWithTime", {
          count: tableStatus.entryCount,
          time: formattedCheckedAt,
        })
      : t("settings.languagePage.zhNamesHint", { count: tableStatus.entryCount })
    : t("settings.languagePage.zhNamesLoading");

  return (
    <>
      <Group title={t("settings.languagePage.interfaceAndGameGroup")}>
        <div id="setting-row-lang">
          <Row
            label={t("language.title")}
            hint={t("settings.languagePage.uiLanguageHint")}
            control={<LanguagePicker />}
          />
        </div>
        <div id="setting-row-gamelang">
          <Row
            label={t("settings.defaultGameLanguage")}
            hint={t("settings.defaultGameLanguageHint")}
            control={
              <div className="w-56">
                <Select
                  label={t("settings.defaultGameLanguage")}
                  value={settings.game.defaultLanguage}
                  onChange={(value) =>
                    update((s) => ({
                      ...s,
                      game: { ...s.game, defaultLanguage: value as GameLanguage },
                    }))
                  }
                  options={GAME_LANGUAGES.map((value) => ({
                    value,
                    label: t(`settings.gameLang.${value}`),
                  }))}
                />
              </div>
            }
          />
        </div>
      </Group>

      <Group title={t("settings.languagePage.translateGroup")}>
        <div id="setting-row-machineTranslate">
          <Row
            label={t("settings.languagePage.machineTranslate")}
            hint={t("settings.languagePage.machineTranslateHint")}
            control={
              <Switch
                label={t("settings.languagePage.machineTranslate")}
                checked={settings.language.machineTranslateEnabled}
                onChange={(machineTranslateEnabled) =>
                  update((s) => ({
                    ...s,
                    language: { ...s.language, machineTranslateEnabled },
                  }))
                }
              />
            }
          />
        </div>
        <div id="setting-row-translationProvider">
          <Row
            label={t("settings.languagePage.provider")}
            hint={t("settings.languagePage.providerHint")}
            control={
              <Segmented<TranslationProvider>
                label={t("settings.languagePage.provider")}
                value={settings.language.translationProvider}
                options={[
                  { value: "auto", label: t("settings.languagePage.providerOption.auto") },
                  { value: "bing", label: t("settings.languagePage.providerOption.bing") },
                  { value: "google", label: t("settings.languagePage.providerOption.google") },
                ]}
                onChange={(translationProvider) =>
                  update((s) => ({
                    ...s,
                    language: { ...s.language, translationProvider },
                  }))
                }
              />
            }
          />
        </div>
        <div id="setting-row-translationTarget">
          <Row
            label={t("settings.languagePage.target")}
            hint={t("settings.languagePage.targetHint")}
            control={
              <div className="w-48">
                <Select
                  label={t("settings.languagePage.target")}
                  value={settings.language.translationTarget}
                  onChange={(value) =>
                    update((s) => ({
                      ...s,
                      language: {
                        ...s.language,
                        translationTarget: value as TranslationTarget,
                      },
                    }))
                  }
                  options={TRANSLATION_TARGETS.map((value) => ({
                    value,
                    label: t(`settings.languagePage.targetOption.${value}`),
                  }))}
                />
              </div>
            }
          />
        </div>
      </Group>

      <Group title={t("settings.languagePage.namingAndDictGroup")}>
        <div id="setting-row-zhNamesSync">
          <Row
            label={t("settings.languagePage.zhNamesTitle")}
            hint={dictHint}
            control={
              <div className="flex items-center gap-2">
                {tableStatus && (
                  <Tag tone={tableStatus.hasOverlay ? "accent" : "neutral"} className="lumi-num">
                    {tableStatus.hasOverlay
                      ? t("settings.languagePage.zhNamesOverlayTag")
                      : t("settings.languagePage.zhNamesBundledTag")}
                  </Tag>
                )}
                <Button
                  variant="outline"
                  size="sm"
                  disabled={syncing}
                  onClick={() => void handleSyncNow()}
                >
                  {syncing ? (
                    <LightSpinner className="size-4" />
                  ) : (
                    <RefreshCw className="size-4" aria-hidden />
                  )}
                  {syncing
                    ? t("settings.languagePage.zhNamesSyncing")
                    : t("settings.languagePage.zhNamesSyncBtn")}
                </Button>
              </div>
            }
          />
        </div>
        <div id="setting-row-appendChineseName">
          <Row
            label={t("settings.appendChineseNameOnDownload")}
            hint={t("settings.appendChineseNameOnDownloadHint")}
            control={
              <Switch
                label={t("settings.appendChineseNameOnDownload")}
                checked={settings.download.appendChineseNameOnDownload}
                onChange={(appendChineseNameOnDownload) =>
                  update((s) => ({
                    ...s,
                    download: { ...s.download, appendChineseNameOnDownload },
                  }))
                }
              />
            }
          />
        </div>
        <div id="setting-row-preserveLocalAffixes">
          <Row
            label={t("settings.preserveLocalAffixesOnUpdate")}
            hint={t("settings.preserveLocalAffixesOnUpdateHint")}
            control={
              <Switch
                label={t("settings.preserveLocalAffixesOnUpdate")}
                checked={settings.download.preserveLocalAffixesOnUpdate}
                onChange={(preserveLocalAffixesOnUpdate) =>
                  update((s) => ({
                    ...s,
                    download: { ...s.download, preserveLocalAffixesOnUpdate },
                  }))
                }
              />
            }
          />
        </div>
      </Group>
    </>
  );
}
