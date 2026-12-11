import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { unwrap } from "@/lib/api";
import {
  commands,
  type GameVersionCategory,
  type GameVersionEntry,
  type LoaderKind,
  type LoaderRef,
  type LoaderVersion,
} from "@/lib/bindings";
import { getGameVersionEntries } from "@/lib/catalogCache";
import { fallbackLoaderChoice } from "@/lib/loaders";
import { reportError } from "@/lib/report";

export type LoaderChoice = "vanilla" | LoaderKind;

interface CatalogResult {
  key: string;
  versions: LoaderVersion[] | "unsupported" | "error";
}

/**
 * 共享 Minecraft 游戏版本分类 + 加载器版本目录选择 Hook。
 * 统一封装版本条目拉取、分类过滤、不兼容加载器回退与重试逻辑。
 */
export function useVersionLoaderPicker({
  open,
  initialGameVersion,
  initialLoader,
}: {
  open: boolean;
  initialGameVersion: string;
  initialLoader: LoaderChoice;
}) {
  const [versionEntries, setVersionEntries] = useState<GameVersionEntry[]>([]);
  const [category, setCategory] = useState<GameVersionCategory>("release");
  const [gameVersion, setGameVersion] = useState(initialGameVersion);
  const [loader, setLoader] = useState<LoaderChoice>(initialLoader);
  const [catalog, setCatalog] = useState<CatalogResult | null>(null);
  const [picked, setPicked] = useState<{ key: string; version: string } | null>(null);
  const [attempt, setAttempt] = useState(0);

  const versionEntriesRef = useRef<GameVersionEntry[]>([]);
  versionEntriesRef.current = versionEntries;

  const resetPicker = useCallback((nextGameVersion: string, nextLoader: LoaderChoice) => {
    const matched = versionEntriesRef.current.find((e) => e.id === nextGameVersion);
    setCategory(matched?.category ?? "release");
    setGameVersion(nextGameVersion);
    setLoader(nextLoader);
    setPicked(null);
    setCatalog(null);
  }, []);

  useEffect(() => {
    if (!open) return;
    let active = true;
    getGameVersionEntries()
      .then((list) => {
        if (!active) return;
        setVersionEntries(list);
        const currentEntry = list.find((e) => e.id === initialGameVersion);
        if (currentEntry) setCategory(currentEntry.category);
      })
      .catch((error: unknown) => {
        if (active) reportError(error, "读取游戏版本列表");
      });
    return () => {
      active = false;
    };
  }, [open, initialGameVersion]);

  const versions = useMemo(
    () => versionEntries.filter((e) => e.category === category).map((e) => e.id),
    [versionEntries, category],
  );

  const effectiveLoader: LoaderChoice = gameVersion
    ? fallbackLoaderChoice(loader, gameVersion)
    : loader;

  const catalogKey = `${gameVersion}:${effectiveLoader}:${attempt}`;

  useEffect(() => {
    if (!open || !gameVersion || effectiveLoader === "vanilla") return;
    let active = true;
    commands
      .catalogLoaderVersions(gameVersion, effectiveLoader)
      .then(unwrap)
      .then((list) => {
        if (active) setCatalog({ key: catalogKey, versions: list ?? "unsupported" });
      })
      .catch((error: unknown) => {
        if (!active) return;
        setCatalog({ key: catalogKey, versions: "error" });
        reportError(error, "读取加载器版本列表");
      });
    return () => {
      active = false;
    };
  }, [open, gameVersion, effectiveLoader, catalogKey]);

  const catalogVersions = catalog?.key === catalogKey ? catalog.versions : undefined;
  const loaderVersions = Array.isArray(catalogVersions) ? catalogVersions : undefined;
  const pickedVersion = picked?.key === catalogKey ? picked.version : undefined;
  const loaderVersion = loaderVersions?.some((v) => v.version === pickedVersion)
    ? (pickedVersion ?? "")
    : ((loaderVersions?.find((v) => v.stable) ?? loaderVersions?.[0])?.version ?? "");

  const isVanilla = effectiveLoader === "vanilla";
  const targetLoader: LoaderRef | null = isVanilla
    ? null
    : loaderVersion
      ? { kind: effectiveLoader, version: loaderVersion }
      : null;

  const selectCategory = useCallback((nextCategory: GameVersionCategory) => {
    setCategory(nextCategory);
    const first = versionEntriesRef.current.find((e) => e.category === nextCategory)?.id;
    if (first) {
      setPicked(null);
      setCatalog(null);
      setGameVersion(first);
      setLoader((prev) => fallbackLoaderChoice(prev, first));
    }
  }, []);

  const selectGameVersion = useCallback((version: string) => {
    setPicked(null);
    setCatalog(null);
    setGameVersion(version);
    setLoader((prev) => fallbackLoaderChoice(prev, version));
  }, []);

  const selectLoader = useCallback((nextLoader: LoaderChoice) => {
    setPicked(null);
    setCatalog(null);
    setLoader(nextLoader);
  }, []);

  const pickLoaderVersion = useCallback(
    (version: string) => setPicked({ key: catalogKey, version }),
    [catalogKey],
  );
  const retryCatalog = useCallback(() => setAttempt((a) => a + 1), []);

  return {
    versionEntries,
    category,
    versions,
    gameVersion,
    effectiveLoader,
    catalogVersions,
    loaderVersions,
    loaderVersion,
    selectCategory,
    selectGameVersion,
    selectLoader,
    pickLoaderVersion,
    retryCatalog,
    isVanilla,
    targetLoader,
    resetPicker,
  };
}
