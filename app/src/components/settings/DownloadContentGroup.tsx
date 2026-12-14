import { useTranslation } from "react-i18next";
import type { Platform, Settings } from "@/lib/bindings";
import { Segmented } from "../ui/Segmented";
import { Switch } from "../ui/Switch";
import { Group, Row } from "./parts";

/**
 * 设置 →「内容与下载」→「内容」分组：
 * 首选平台与自动安装前置（中文资源命名开关已归口至「语言与翻译」专栏）。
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
    </Group>
  );
}
