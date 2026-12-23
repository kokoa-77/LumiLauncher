import { lazy, type ReactNode, Suspense, useEffect, useState } from "react";
import { useAccountStore } from "@/stores/accounts";
import { useAppStore } from "@/stores/app";
import { useClaimStore } from "@/stores/claims";
import { useDropStore } from "@/stores/drops";
import { useFolderStore } from "@/stores/folders";
import { useGameStore } from "@/stores/game";

const CommandPalette = lazy(async () => ({
  default: (await import("@/components/CommandPalette")).CommandPalette,
}));
const SettingsDialog = lazy(async () => ({
  default: (await import("@/components/SettingsDialog")).SettingsDialog,
}));
const DropDialog = lazy(async () => ({
  default: (await import("@/components/DropDialog")).DropDialog,
}));
const DropOverlay = lazy(async () => ({
  default: (await import("@/components/DropOverlay")).DropOverlay,
}));
const BackupAskDialog = lazy(async () => ({
  default: (await import("@/components/worlds/BackupAskDialog")).BackupAskDialog,
}));
const GroupDialog = lazy(async () => ({
  default: (await import("@/components/GroupDialog")).GroupDialog,
}));
const MemoryShortDialog = lazy(async () => ({
  default: (await import("@/components/MemoryShortDialog")).MemoryShortDialog,
}));
const PreflightDialog = lazy(async () => ({
  default: (await import("@/components/PreflightDialog")).PreflightDialog,
}));
const FolderDialogs = lazy(async () => ({
  default: (await import("@/components/FolderDialogs")).FolderDialogs,
}));
const AccountDialogs = lazy(async () => ({
  default: (await import("@/components/account/AccountDialogs")).AccountDialogs,
}));
const DownloadHistory = lazy(async () => ({
  default: (await import("@/components/downloads/DownloadHistory")).DownloadHistory,
}));
const ClaimDialog = lazy(async () => ({
  default: (await import("@/components/ClaimDialog")).ClaimDialog,
}));
const CrashRollbackDialog = lazy(async () => ({
  default: (await import("@/components/CrashRollbackDialog")).CrashRollbackDialog,
}));
const LogDrawer = lazy(async () => ({
  default: (await import("@/components/LogDrawer")).LogDrawer,
}));
const NewInstanceDialog = lazy(async () => ({
  default: (await import("@/components/NewInstanceDialog")).NewInstanceDialog,
}));
const StopGameDialog = lazy(async () => ({
  default: (await import("@/components/StopGameDialog")).StopGameDialog,
}));
const DeepLinkDialog = lazy(async () => ({
  default: (await import("@/components/DeepLinkDialog")).DeepLinkDialog,
}));
const WeeklyReportDialog = lazy(async () => ({
  default: (await import("@/components/worlds/WeeklyReportDialog")).WeeklyReportDialog,
}));
const WhatsNewDialog = lazy(async () => ({
  default: (await import("@/components/WhatsNewDialog")).WhatsNewDialog,
}));

/** 退场动画完成后彻底卸载弹窗组件，避免 17 个全局弹窗永久驻留内存与订阅 Store。 */
const EXIT_UNMOUNT_MS = 450;

function LazyModalMount({ open, children }: { open: boolean; children: ReactNode }) {
  const [mounted, setMounted] = useState(open);

  useEffect(() => {
    if (open) {
      setMounted(true);
      return;
    }
    if (!mounted) return;
    const timer = window.setTimeout(() => setMounted(false), EXIT_UNMOUNT_MS);
    return () => window.clearTimeout(timer);
  }, [open, mounted]);

  if (!mounted) return null;
  return <Suspense fallback={null}>{children}</Suspense>;
}

function StartNewSlot() {
  const startNew = useAccountStore((s) => s.startNew);
  const setStartNew = useAccountStore((s) => s.setStartNew);
  return (
    <LazyModalMount open={startNew}>
      <NewInstanceDialog open={startNew} onClose={() => setStartNew(false)} />
    </LazyModalMount>
  );
}

function LogDrawerSlot() {
  const open = useGameStore((s) => s.logInstance !== null);
  return (
    <LazyModalMount open={open}>
      <LogDrawer />
    </LazyModalMount>
  );
}

function ClaimSlot() {
  const open = useClaimStore((s) => s.shown !== null);
  return (
    <LazyModalMount open={open}>
      <ClaimDialog />
    </LazyModalMount>
  );
}

function RollbackSlot() {
  const open = useGameStore((s) =>
    Object.values(s.sessions).some((session) => session.state.kind === "crashed"),
  );
  return (
    <LazyModalMount open={open}>
      <CrashRollbackDialog />
    </LazyModalMount>
  );
}

function DropSlot() {
  const open = useDropStore((s) => s.items !== null || s.pack !== null);
  return (
    <LazyModalMount open={open}>
      <DropDialog />
    </LazyModalMount>
  );
}

function DropOverlaySlot() {
  const open = useDropStore((s) => s.hovering || s.reading);
  return (
    <LazyModalMount open={open}>
      <DropOverlay />
    </LazyModalMount>
  );
}

function StopGameSlot() {
  const open = useGameStore((s) => s.stopAsk !== null);
  return (
    <LazyModalMount open={open}>
      <StopGameDialog />
    </LazyModalMount>
  );
}

function MemoryShortSlot() {
  const open = useGameStore((s) => s.memoryShort !== null);
  return (
    <LazyModalMount open={open}>
      <MemoryShortDialog />
    </LazyModalMount>
  );
}

function PreflightSlot() {
  const open = useGameStore((s) => s.preflightAsk !== null);
  return (
    <LazyModalMount open={open}>
      <PreflightDialog />
    </LazyModalMount>
  );
}

function GroupSlot() {
  const open = useGameStore((s) => s.groupAsk !== null);
  return (
    <LazyModalMount open={open}>
      <GroupDialog />
    </LazyModalMount>
  );
}

function BackupAskSlot() {
  const open = useGameStore((s) => s.backupAsk !== null);
  return (
    <LazyModalMount open={open}>
      <BackupAskDialog />
    </LazyModalMount>
  );
}

function SettingsSlot() {
  const open = useAppStore((s) => s.settingsSection !== null);
  return (
    <LazyModalMount open={open}>
      <SettingsDialog />
    </LazyModalMount>
  );
}

function FolderSlot() {
  const open = useFolderStore(
    (s) => s.gameRoot !== null || s.foreign !== null || s.looseFolder !== null,
  );
  return (
    <LazyModalMount open={open}>
      <FolderDialogs />
    </LazyModalMount>
  );
}

function AccountSlot() {
  const open = useAccountStore((s) => s.addOpen || s.skinFor !== null || s.securityOpen);
  return (
    <LazyModalMount open={open}>
      <AccountDialogs />
    </LazyModalMount>
  );
}

function HistorySlot() {
  const open = useGameStore((s) => s.historyOpen);
  return (
    <LazyModalMount open={open}>
      <DownloadHistory />
    </LazyModalMount>
  );
}

function PaletteSlot() {
  const open = useAppStore((s) => s.paletteOpen);
  return (
    <LazyModalMount open={open}>
      <CommandPalette />
    </LazyModalMount>
  );
}

function DeepLinkSlot() {
  const open = useAppStore((s) => s.deepLink !== null);
  return (
    <LazyModalMount open={open}>
      <DeepLinkDialog />
    </LazyModalMount>
  );
}

function WeeklyReportSlot() {
  const open = useAppStore((s) => s.weeklyReportOpen);
  return (
    <LazyModalMount open={open}>
      <WeeklyReportDialog />
    </LazyModalMount>
  );
}

function WhatsNewSlot() {
  const open = useAppStore((s) => s.whatsNewOpen);
  return (
    <LazyModalMount open={open}>
      <WhatsNewDialog />
    </LazyModalMount>
  );
}

/**
 * 全局弹层独立宿主：每个弹窗持有独立 Store 订阅，开关任一弹窗对 AppShell 零重渲染，
 * 且退场动画结束后自动卸载释放内存。
 */
export function GlobalModalHost() {
  return (
    <>
      <StartNewSlot />
      <LogDrawerSlot />
      <ClaimSlot />
      <RollbackSlot />
      <DropSlot />
      <DropOverlaySlot />
      <StopGameSlot />
      <MemoryShortSlot />
      <PreflightSlot />
      <GroupSlot />
      <BackupAskSlot />
      <SettingsSlot />
      <FolderSlot />
      <AccountSlot />
      <HistorySlot />
      <PaletteSlot />
      <DeepLinkSlot />
      <WeeklyReportSlot />
      <WhatsNewSlot />
    </>
  );
}
