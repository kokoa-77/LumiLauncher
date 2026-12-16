// 截图矩阵（`scripts/visual/matrix.mjs`，命令 `pnpm visual`）用的开发版钩子。
// 只在开发版里挂到 window.__lumiVisual 上（main.tsx 里用 import.meta.env.DEV 包着，正式包没有这个文件）。
// 只改内存里的状态，不写设置文件：切主题、切画面档位、打开设置 / 皮肤工坊、收起所有浮层。
import { toast } from "sonner";
import type { Settings, SkinModel } from "@/lib/bindings";
import type { GpuTier } from "@/lib/effects";
import i18n, { setLanguagePreference } from "@/lib/i18n";
import { applyAccent } from "@/lib/themeEngine";
import { useAccountStore } from "@/stores/accounts";
import { type SettingsSection, useAppStore } from "@/stores/app";
import { useGameStore } from "@/stores/game";

type Appearance = Settings["appearance"];

function patchAppearance(patch: Partial<Appearance>): void {
  useAppStore.setState((state) =>
    state.settings
      ? { settings: { ...state.settings, appearance: { ...state.settings.appearance, ...patch } } }
      : {},
  );
}

/** 等 React 把状态改动提交、浏览器画完两帧 */
function settleFrames(): Promise<void> {
  return new Promise((resolve) => {
    requestAnimationFrame(() => requestAnimationFrame(() => resolve()));
  });
}

const api = {
  /** 设置、硬件信息、实例列表都读好了，可以开始截图（硬件信息晚到会让 App 重算一次 data-gpu-tier） */
  ready(): boolean {
    const app = useAppStore.getState();
    return app.settings !== null && app.info !== null && useGameStore.getState().instancesLoaded;
  },

  /**
   * 截图前准备：关闭减少动效以保证视觉回归基线稳定。
   * 截图期间不从后端重读设置：窗口回到前台时会和后端对账（`reconcileOnFocus`），
   * 重读会把这里只改在内存里的主题、档位冲回设置文件里的值，截出来的图就对不上标签
   */
  prepare(): void {
    patchAppearance({ reduceMotion: false });
    useAppStore.setState({ refreshSettings: async () => undefined });
  },

  async setTheme(theme: "light" | "dark"): Promise<void> {
    patchAppearance({ theme });
    await settleFrames();
  },

  async setLanguage(language: "zh-CN" | "en"): Promise<void> {
    await setLanguagePreference(language);
    await settleFrames();
  },

  /**
   * 画面档位：lite 走「流畅」；high / balanced 都是「精美」，档位本身由硬件派生，
   * 这里在 React 提交后直接改根元素的 data-gpu-tier（App 只在画面效果或硬件信息变化时才重算它）。
   */
  async setTier(tier: GpuTier): Promise<void> {
    patchAppearance({ effects: tier === "lite" ? "lite" : "rich" });
    await settleFrames();
    const root = document.documentElement.dataset;
    root.fx = tier === "lite" ? "lite" : "rich";
    root.gpuTier = tier;
    await settleFrames();
  },

  instances(): { id: string; name: string; lastPlayed: number | null }[] {
    return useGameStore
      .getState()
      .instances.map((item) => ({ id: item.id, name: item.name, lastPlayed: item.lastPlayed }));
  },

  openSettings(section: SettingsSection = "appearance"): void {
    useAppStore.getState().openSettings(section);
  },

  openPalette(): void {
    useAppStore.getState().setPaletteOpen(true);
  },

  async setAccent(hue: number, chroma: number): Promise<void> {
    patchAppearance({ accentFollowWorld: false, accentHue: hue, accentChroma: chroma });
    applyAccent(hue, chroma);
    await settleFrames();
  },

  /** 注入预览账号皮肤与臂宽模型（仅开发预览截图用，不写入磁盘） */
  async setSkin(dataUrl: string, model: SkinModel = "slim"): Promise<void> {
    useAccountStore.setState((state) => {
      const targetId = state.selected ?? state.accounts[0]?.id ?? null;
      if (!targetId) return {};
      const hash = `visual-override-${Date.now()}`;
      return {
        accounts: state.accounts.map((a) =>
          a.id === targetId ? { ...a, hasSkin: true, skinModel: model, skinHash: hash } : a,
        ),
        skins: { ...state.skins, [hash]: dataUrl },
      };
    });
    await settleFrames();
  },

  /** 打开当前账号的皮肤工坊；没有账号时返回 false */
  openSkin(): boolean {
    const accounts = useAccountStore.getState();
    const id = accounts.selected ?? accounts.accounts[0]?.id ?? null;
    if (!id) return false;
    accounts.openSkin(id);
    return true;
  },

  /** 收起设置、皮肤工坊、账号菜单、命令面板和提示条（菜单这类本地状态的浮层由脚本按 Esc 关） */
  closeAll(): void {
    useAppStore.getState().closeSettings();
    useAppStore.getState().setPaletteOpen(false);
    useAccountStore.getState().openSkin(null);
    useAccountStore.getState().setMenuOpen(false);
    toast.dismiss();
  },

  /** 现在的状态，写进截图清单 */
  state() {
    const root = document.documentElement.dataset;
    return {
      theme: root.theme ?? null,
      fx: root.fx ?? null,
      gpuTier: root.gpuTier ?? null,
      dpr: window.devicePixelRatio,
      language: i18n.language,
      uiScalePercent: useAppStore.getState().settings?.appearance.uiScalePercent ?? null,
      hash: window.location.hash,
    };
  },
};

declare global {
  interface Window {
    __lumiVisual?: typeof api;
  }
}

window.__lumiVisual = api;
