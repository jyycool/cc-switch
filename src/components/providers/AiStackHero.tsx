import { useTranslation } from "react-i18next";
import { ShieldCheck, Sparkles, Terminal, Wand2 } from "lucide-react";
import type { AppId } from "@/lib/api";
import type { Provider } from "@/types";
import { AISTACK_CATEGORY } from "@/lib/api/aistack";
import { useAiStackConfigureApp } from "@/lib/query/aistack";
import { isOfficialAccount } from "@/utils/providerCapabilities";
import { BRAND_BUTTON } from "@/components/shell/AiStackAccountCard";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";

interface AiStackHeroProps {
  app: AppId;
  currentProvider?: Provider;
  /** 支持打开终端的应用才传 */
  onOpenTerminal?: (provider: Provider) => void;
}

/**
 * 供应商页顶部：当前用的是哪类配置（官方登录 / AI-Stack / 其他），以及「一键配置 AI-Stack」。
 * 一键配置会在没登录时先走浏览器登录，再给当前应用加上（或切到）AI-Stack 那张卡。
 */
export function AiStackHero({
  app,
  currentProvider,
  onOpenTerminal,
}: AiStackHeroProps) {
  const { t } = useTranslation();
  const configure = useAiStackConfigureApp();

  const usingAiStack = currentProvider?.category === AISTACK_CATEGORY;
  const usingOfficial =
    currentProvider !== undefined && isOfficialAccount(app, currentProvider);
  const status = !currentProvider
    ? t("aistack.hero.none")
    : usingAiStack
      ? t("aistack.hero.usingAiStack")
      : usingOfficial
        ? t("aistack.hero.usingOfficial")
        : t("aistack.hero.usingOther");
  const StatusIcon = usingAiStack ? Sparkles : ShieldCheck;

  return (
    <section
      aria-label={status}
      className="mx-6 mt-3 flex shrink-0 flex-wrap items-center gap-4 rounded-panel border border-border bg-surface px-5 py-4 shadow-v7-sm"
    >
      <span
        aria-hidden="true"
        className={cn(
          "flex h-10 w-10 shrink-0 items-center justify-center rounded-full",
          usingAiStack ? "bg-brand-soft text-brand" : "bg-subtle text-fg-2",
        )}
      >
        <StatusIcon className="h-5 w-5" strokeWidth={1.75} />
      </span>
      <div className="min-w-0 flex-1">
        <p className="m-0 text-caption text-fg-3">{status}</p>
        {currentProvider && (
          <p className="m-0 truncate text-[17px] font-semibold text-fg-1">
            {currentProvider.name}
          </p>
        )}
        <p className="m-0 text-caption text-fg-2">
          {usingAiStack
            ? t("aistack.hero.pitchActive")
            : t("aistack.hero.pitch")}
        </p>
      </div>
      <div className="flex shrink-0 items-center gap-2">
        {onOpenTerminal && currentProvider && (
          <Button
            variant="outline"
            size="regular"
            onClick={() => onOpenTerminal(currentProvider)}
          >
            <Terminal className="h-4 w-4" />
            {t("aistack.hero.openTerminal")}
          </Button>
        )}
        {!usingAiStack && (
          <button
            type="button"
            data-tour="add-provider"
            className={cn(BRAND_BUTTON, "h-9 px-4 text-body")}
            disabled={configure.isPending}
            onClick={() => configure.mutate(app)}
          >
            <Wand2 className="h-4 w-4" aria-hidden="true" />
            {t("aistack.configureButton")}
          </button>
        )}
      </div>
    </section>
  );
}
