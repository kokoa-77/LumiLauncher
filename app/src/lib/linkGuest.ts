import type {
  AccountView,
  InstanceSummary,
  LinkSnapshot,
  LoaderKind,
  ManifestDiff,
  PackManifest,
  SessionSnapshot,
} from "@/lib/bindings";
import { LOADER_LABELS } from "@/lib/loaders";
import { isActive } from "@/stores/game";

const LOADER_LABEL_ENTRIES: [LoaderKind, string][] = (
  Object.entries(LOADER_LABELS) as [LoaderKind, string][]
).sort((a, b) => b[1].length - a[1].length);

/** 去除连字符并小写化 UUID，消除带短横线与纯 32 位十六进制两种表示的比较误差。 */
export function normalizeUuid(raw: string): string {
  return raw.replaceAll("-", "").trim().toLowerCase();
}

/** 从实例摘要的 `loader` 展示文本反解加载器种类（先匹配长前缀以区分 Legacy Fabric 与 Fabric）。 */
export function parseInstanceLoaderKind(loader: string | null | undefined): LoaderKind | null {
  if (!loader) return null;
  const trimmed = loader.trim();
  if (!trimmed) return null;
  const lower = trimmed.toLowerCase();
  for (const [kind, label] of LOADER_LABEL_ENTRIES) {
    const labelLower = label.toLowerCase();
    if (
      lower === labelLower ||
      lower.startsWith(`${labelLower} `) ||
      lower === kind ||
      lower.startsWith(`${kind} `)
    ) {
      return kind;
    }
  }
  return null;
}

/** 判定本机实例是否满足房主世界版本与加载器种类要求（加载器版本号不阻断）。 */
export function isInstanceCompatibleWithManifest(
  instance: InstanceSummary,
  manifest: PackManifest,
): boolean {
  if (instance.gameVersion !== manifest.gameVersion) return false;
  const hostLoader = manifest.loader?.kind ?? null;
  return parseInstanceLoaderKind(instance.loader) === hostLoader;
}

/** 筛选兼容房主的本地实例，并按「自动推荐 → 正在运行 → 最近游玩时间降序」排序。 */
export function getCompatibleInstances(
  instances: InstanceSummary[],
  manifest: PackManifest | null,
  matchedInstanceId: string | null,
  sessions: Record<string, SessionSnapshot>,
): InstanceSummary[] {
  if (!manifest) return [];
  return instances
    .filter((item) => isInstanceCompatibleWithManifest(item, manifest))
    .sort((a, b) => {
      const aMatched = a.id === matchedInstanceId ? 0 : 1;
      const bMatched = b.id === matchedInstanceId ? 0 : 1;
      if (aMatched !== bMatched) return aMatched - bMatched;
      const aRun = sessions[a.id] && isActive(sessions[a.id] as SessionSnapshot) ? 0 : 1;
      const bRun = sessions[b.id] && isActive(sessions[b.id] as SessionSnapshot) ? 0 : 1;
      if (aRun !== bRun) return aRun - bRun;
      return (b.lastPlayed ?? 0) - (a.lastPlayed ?? 0);
    });
}

/** 在兼容实例清单中挑选默认选中的实例 ID（优先后端推荐的匹配实例）。 */
export function pickDefaultGuestInstanceId(
  compatibleInstances: InstanceSummary[],
  matchedInstanceId: string | null,
): string {
  if (matchedInstanceId && compatibleInstances.some((item) => item.id === matchedInstanceId)) {
    return matchedInstanceId;
  }
  return compatibleInstances[0]?.id ?? "";
}

/** 格式化房主清单对应的游戏版本与加载器概要。 */
export function formatManifestEnvSummary(manifest: PackManifest, vanillaLabel: string): string {
  if (!manifest.loader) {
    return `Minecraft ${manifest.gameVersion} · ${vanillaLabel}`;
  }
  const label = LOADER_LABELS[manifest.loader.kind] ?? manifest.loader.kind;
  return `Minecraft ${manifest.gameVersion} · ${label} ${manifest.loader.version}`.trim();
}

/** 拼接访客本地游戏代理直连地址。 */
export function buildProxyAddress(port: number): string {
  return `127.0.0.1:${port}`;
}

/** 判断清单是否存在可能需要处理的缺失或版本差异模组（多出模组不触发「仍然进入」）。 */
export function hasActionableModDiff(diff: ManifestDiff): boolean {
  return diff.missingCount > 0 || diff.versionDiffCount > 0;
}

/** 判断当前选中账号是否已偏离加入房间时绑定的正版账号。 */
export function isGuestAccountMismatched(
  snapshot: LinkSnapshot,
  currentAccount: AccountView | null,
): boolean {
  if (snapshot.role !== "guest" || !snapshot.boundAccountUuid) return false;
  if (!currentAccount) return true;
  return normalizeUuid(currentAccount.uuid) !== normalizeUuid(snapshot.boundAccountUuid);
}
