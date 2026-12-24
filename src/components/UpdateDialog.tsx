import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { exit } from "@tauri-apps/plugin-process";
import { Loader2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { useUpdate } from "@/contexts/UpdateContext";
import { useTauriEvent } from "@/hooks/useTauriEvent";
import { settingsApi } from "@/lib/api";
import { toast } from "@/lib/toast";
import { extractErrorMessage } from "@/utils/errorUtils";

// 弹窗开着时多久重取一次路由状态（本机 IPC，开销可忽略）
const ROUTING_REFRESH_MS = 5000;

/** 有新版本时的更新弹窗；强制更新时关不掉，只能更新或退出应用。 */
export function UpdateDialog() {
  const { t } = useTranslation();
  const {
    updateInfo,
    dialogOpen,
    snoozeUpdate,
    routingInUse,
    refreshAutoUpdate,
    checkUpdate,
  } = useUpdate();
  const [installing, setInstalling] = useState(false);
  const [percent, setPercent] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [browserOpened, setBrowserOpened] = useState(false);
  const force = !!updateInfo?.force;

  useTauriEvent<{ downloaded: number; total: number | null }>(
    "update-download-progress",
    ({ downloaded, total }) =>
      setPercent(total ? Math.floor((downloaded / total) * 100) : null),
  );

  // 用户可能在弹窗开着时才开路由，「请求会中断」的提醒要跟上
  useEffect(() => {
    if (!dialogOpen) return;
    void refreshAutoUpdate();
    const timer = window.setInterval(
      () => void refreshAutoUpdate(),
      ROUTING_REFRESH_MS,
    );
    return () => window.clearInterval(timer);
  }, [dialogOpen, refreshAutoUpdate]);

  const close = () => {
    if (force || installing) return;
    setError(null);
    setBrowserOpened(false);
    snoozeUpdate();
  };

  const install = async () => {
    setInstalling(true);
    setPercent(null);
    setError(null);
    try {
      const outcome = await settingsApi.installAppUpdate();
      // 安装包已启动，应用马上退出：保持「更新中」
      if (outcome === "installing") return;
      if (outcome === "browser") {
        setBrowserOpened(true);
      } else {
        // 版本刚被撤回：重新检查后弹窗随之收起
        toast.success(t("settings.upToDate"), { closeButton: true });
        await refreshAutoUpdate();
        await checkUpdate();
      }
    } catch (err) {
      console.error("[UpdateDialog] Install failed", err);
      setError(extractErrorMessage(err) || t("autoUpdate.installFailed"));
    }
    setInstalling(false);
  };

  const openInBrowser = async () => {
    try {
      if (await settingsApi.openAppUpdateDownload()) {
        setError(null);
        setBrowserOpened(true);
      }
    } catch (err) {
      setError(extractErrorMessage(err) || t("autoUpdate.installFailed"));
    }
  };

  const version = updateInfo?.version ?? "";
  return (
    <Dialog open={dialogOpen} onOpenChange={(open) => !open && close()}>
      <DialogContent className="max-w-md" zIndex="top">
        <DialogHeader>
          <DialogTitle>
            {t(force ? "autoUpdate.forceTitle" : "autoUpdate.title", {
              version,
            })}
          </DialogTitle>
          <DialogDescription>
            {force && `${t("autoUpdate.forceBody")} `}
            {t(routingInUse ? "autoUpdate.bodyRouting" : "autoUpdate.body")}
          </DialogDescription>
        </DialogHeader>
        {updateInfo?.notes && (
          <div className="selectable mx-6 max-h-60 min-h-0 flex-auto overflow-y-auto whitespace-pre-wrap break-words rounded-panel border border-border bg-subtle px-3 py-2 text-body text-fg-1">
            {updateInfo.notes}
          </div>
        )}
        {error && (
          <p
            role="alert"
            className="break-words px-6 pt-3 text-caption text-danger-text"
          >
            {error}
          </p>
        )}
        {browserOpened && (
          <p role="status" className="px-6 pt-3 text-caption text-fg-2">
            {t("autoUpdate.browserOpened")}
          </p>
        )}
        <DialogFooter>
          {error && (
            <Button
              type="button"
              variant="quiet"
              onClick={() => void openInBrowser()}
              className="me-auto"
            >
              {t("autoUpdate.browserDownload")}
            </Button>
          )}
          <Button
            type="button"
            variant="neutral"
            disabled={installing}
            onClick={() => (force ? void exit(0) : close())}
          >
            {t(force ? "autoUpdate.quit" : "autoUpdate.later")}
          </Button>
          <Button
            type="button"
            variant="solid"
            disabled={installing}
            onClick={() => void install()}
          >
            {installing ? (
              <>
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
                {t("settings.updating")}
                {percent !== null && (
                  <span className="tabular-nums">{percent}%</span>
                )}
              </>
            ) : (
              t("autoUpdate.updateNow")
            )}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
