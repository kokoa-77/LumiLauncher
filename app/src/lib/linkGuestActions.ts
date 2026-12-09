import { toast } from "sonner";
import { CommandError, unwrap } from "@/lib/api";
import { commands } from "@/lib/bindings";
import { logError, reportError } from "@/lib/report";
import { showLaunchAuthIssue } from "@/stores/game";
import { useLinkStore } from "@/stores/link";

/** 切号后脱离当前房间组件执行「离开并重新加入」，避免组件卸载中断异步流程或闪回空闲双卡。 */
export async function rejoinGuestRoom(reenterCodeHint: string): Promise<void> {
  const store = useLinkStore.getState();
  if (store.guestRejoining) return;

  const savedCode = store.guestRoomCode;
  if (!savedCode) {
    store.setGuestRejoining(true);
    try {
      const left = unwrap(await commands.linkLeave());
      const latest = useLinkStore.getState();
      latest.clearGuestRoomCode();
      latest.applySnapshot(left);
      toast.info(reenterCodeHint);
    } catch (error: unknown) {
      reportError(error, "离开联机房间");
    } finally {
      useLinkStore.getState().setGuestRejoining(false);
    }
    return;
  }

  store.setGuestRejoining(true);
  try {
    const left = unwrap(await commands.linkLeave());
    useLinkStore.getState().applySnapshot(left);

    const joined = unwrap(await commands.linkJoin(savedCode));
    const latest = useLinkStore.getState();
    latest.applySnapshot(joined);
    if (joined.role !== "guest") {
      latest.clearGuestRoomCode();
    }
  } catch (error: unknown) {
    useLinkStore.getState().clearGuestRoomCode();
    if (error instanceof CommandError) {
      if (
        error.code.startsWith("auth.") &&
        showLaunchAuthIssue(error, () => {
          useLinkStore.getState().setGuestRoomCode(savedCode);
          void rejoinGuestRoom(reenterCodeHint);
        })
      ) {
        return;
      }
      if (error.code.startsWith("link.")) {
        logError(error, "用当前账号重新加入房间");
        void useLinkStore
          .getState()
          .refresh()
          .catch((refreshErr: unknown) => logError(refreshErr, "刷新联机状态"));
        return;
      }
    }
    reportError(error, "用当前账号重新加入房间");
  } finally {
    useLinkStore.getState().setGuestRejoining(false);
  }
}
