import type { InstanceSummary, LoaderKind } from "@/lib/bindings";
import { parseLoaderLabel } from "@/lib/loaders";

export interface CuratedBundleItem {
  source: "modrinth";
  projectId: string;
  kind: "mod" | "shader";
  title: string;
  license: string;
}

export interface CuratedBundle {
  id: "fps-boost" | "shader-visuals" | "creator-replay";
  icon: "fps" | "shader" | "creator";
  supportedLoaders: readonly LoaderKind[];
  items: readonly CuratedBundleItem[];
}

/**
 * 官方策展纯开源配方（仅保存官方 Modrinth 项目 ID，零硬编码下载直链；
 * 实际安装全程按目标实例的 MC 版本与加载器通过官方 API 动态解析兼容版本）。
 */
export const CURATED_BUNDLES: readonly CuratedBundle[] = [
  {
    id: "fps-boost",
    icon: "fps",
    supportedLoaders: ["fabric", "neoforge", "quilt"],
    items: [
      {
        source: "modrinth",
        projectId: "AANobbMI",
        kind: "mod",
        title: "Sodium",
        license: "LGPL-3.0",
      },
      {
        source: "modrinth",
        projectId: "gvQqBUqZ",
        kind: "mod",
        title: "Lithium",
        license: "LGPL-3.0",
      },
      {
        source: "modrinth",
        projectId: "5ZwdcRci",
        kind: "mod",
        title: "ImmediatelyFast",
        license: "LGPL-3.0",
      },
      {
        source: "modrinth",
        projectId: "uXXizFIs",
        kind: "mod",
        title: "FerriteCore",
        license: "MIT",
      },
    ],
  },
  {
    id: "shader-visuals",
    icon: "shader",
    supportedLoaders: ["fabric", "neoforge", "quilt"],
    items: [
      {
        source: "modrinth",
        projectId: "AANobbMI",
        kind: "mod",
        title: "Sodium",
        license: "LGPL-3.0",
      },
      {
        source: "modrinth",
        projectId: "YL57xq9U",
        kind: "mod",
        title: "Iris Shaders",
        license: "LGPL-3.0",
      },
      {
        source: "modrinth",
        projectId: "izsIPI7a",
        kind: "shader",
        title: "MakeUp - Ultra Fast",
        license: "Free",
      },
    ],
  },
  {
    id: "creator-replay",
    icon: "creator",
    supportedLoaders: ["fabric"],
    items: [
      {
        source: "modrinth",
        projectId: "AANobbMI",
        kind: "mod",
        title: "Sodium",
        license: "LGPL-3.0",
      },
      {
        source: "modrinth",
        projectId: "YL57xq9U",
        kind: "mod",
        title: "Iris Shaders",
        license: "LGPL-3.0",
      },
      {
        source: "modrinth",
        projectId: "4das1Fjq",
        kind: "mod",
        title: "Flashback",
        license: "Free",
      },
      { source: "modrinth", projectId: "w7ThoJFB", kind: "mod", title: "Zoomify", license: "MIT" },
    ],
  },
];

export type BundleCompatibility =
  | { kind: "compatible" }
  | { kind: "noInstance" }
  | { kind: "vanilla" }
  | { kind: "unsupportedLoader"; loader: LoaderKind };

export function evaluateBundleCompatibility(
  bundle: CuratedBundle,
  instance: InstanceSummary | null | undefined,
): BundleCompatibility {
  if (!instance) return { kind: "noInstance" };
  const parsed = parseLoaderLabel(instance.loader);
  if (!parsed) return { kind: "vanilla" };
  if (!bundle.supportedLoaders.includes(parsed.kind)) {
    return { kind: "unsupportedLoader", loader: parsed.kind };
  }
  return { kind: "compatible" };
}
