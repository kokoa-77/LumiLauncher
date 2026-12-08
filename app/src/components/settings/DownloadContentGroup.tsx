import { useTranslation } from "react-i18next";
import type { Platform, Settings } from "@/lib/bindings";
import { Segmented } from "../ui/Segmented";
import { Switch } from "../ui/Switch";
import { Group, Row } from "./parts";

/**
 * 设置 →「内容与下载」→「内容」分组：
 * 首选平台、自动安装前置、下载时附加已知中文名、更新时保留本地前后缀。
 */
export function DownloadContentGroup({
  download,
  onChange,
}: {
  download: Settings["download"];
  onChange: (patch: Partial<Settings["download"]>) => void;
}) {
  const { t } = useTranslation();

  return (
    <Group title={t("settings.contentGroup")}>
      <div id="setting-row-platform">
        <Row
          label={t("settings.preferredPlatform")}
          hint={t("settings.preferredPlatformHint")}
          control={
            <Segmented<Platform>
              label={t("settings.preferredPlatform")}
              value={download.preferredPlatform}
              options={[
                { value: "modrinth", label: "Modrinth" },
                { value: "curseForge", label: "CurseForge" },
              ]}
              onChange={(preferredPlatform) => onChange({ preferredPlatform })}
            />
          }
        />
      </div>
      <div id="setting-row-autoDeps">
        <Row
          label={t("settings.autoDependencies")}
          hint={t("settings.autoDependenciesHint")}
          control={
            <Switch
              label={t("settings.autoDependencies")}
              checked={download.autoDependencies}
              onChange={(autoDependencies) => onChange({ autoDependencies })}
            />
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
              checked={download.appendChineseNameOnDownload}
              onChange={(appendChineseNameOnDownload) => onChange({ appendChineseNameOnDownload })}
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
              checked={download.preserveLocalAffixesOnUpdate}
              onChange={(preserveLocalAffixesOnUpdate) =>
                onChange({ preserveLocalAffixesOnUpdate })
              }
            />
          }
        />
      </div>
    </Group>
  );
}
