import { useTranslation } from "react-i18next";
import {
  ChevronDown,
  Layers,
  Plug,
  Route,
  Settings2,
  Shuffle,
} from "lucide-react";
import type { AppMode } from "@/types/proxy";
import { Switch } from "@/components/ui/switch";
import { Button } from "@/components/ui/button";
import { HelpTip } from "@/components/ui/help-tip";
import { HoverTip } from "@/components/ui/hover-tip";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { cn } from "@/lib/utils";

const MODE_ICON = { direct: Plug, route: Route, stack: Layers } as const;

/** 模式色用于页头状态、tab、侧栏标签、当前卡片和激活条的 CTA。 */
export const MODE_TONE: Record<
  AppMode,
  { soft: string; text: string; dot: string; border: string }
> = {
  direct: {
    soft: "bg-direct-soft",
    text: "text-direct-text",
    dot: "bg-direct",
    border: "border-direct",
  },
  route: {
    soft: "bg-route-soft",
    text: "text-route-text",
    dot: "bg-route",
    border: "border-route",
  },
  stack: {
    soft: "bg-stack-soft",
    text: "text-stack-text",
    dot: "bg-stack",
    border: "border-stack",
  },
};

interface ModeTabsProps {
  modes: AppMode[];
  active: AppMode;
  view: AppMode;
  onView: (mode: AppMode) => void;
  failover?: {
    enabled: boolean;
    disabled?: boolean;
    onChange: (enabled: boolean) => void;
  };
  onOpenRouteSettings?: () => void;
  /** Codex 聚合页签上的「聚合设置」（子代理模型、经典子代理） */
  onOpenStackSettings?: () => void;
  /** 供应商搜索框挂在状态行右侧（由列表通过 portal 渲染进来） */
  searchSlotRef?: (node: HTMLDivElement | null) => void;
}

/**
 * 模式行：左边是「连接方式」标题，右边「高级设置 · 当前查看的模式」下拉，菜单里切换查看
 * 直连 / 路由 / 聚合。生效的那个模式在菜单里带模式色圆点。右侧的故障转移、路由设置照旧是
 * 纯图标 + HoverTip。
 */
export function ModeTabs({
  modes,
  active,
  view,
  onView,
  failover,
  onOpenRouteSettings,
  onOpenStackSettings,
  searchSlotRef,
}: ModeTabsProps) {
  const { t } = useTranslation();
  const ViewIcon = MODE_ICON[view];

  return (
    <div className="flex min-h-12 shrink-0 items-center gap-4 px-6 pt-3">
      <h2 className="m-0 shrink-0 text-body font-semibold text-fg-1">
        {t("aistack.sections.connection")}
      </h2>

      <div className="flex-1" />
      {searchSlotRef && (
        <div
          ref={searchSlotRef}
          className="flex min-w-0 shrink items-center empty:hidden"
        />
      )}

      <div
        role="group"
        aria-label={t("mode.tabsLabel")}
        data-tour="mode-tabs"
        className="flex shrink-0 items-center gap-1"
      >
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <button
              type="button"
              className={cn(
                "inline-flex h-8 items-center gap-1.5 rounded-control border border-border bg-surface px-3 text-caption transition-colors duration-150 hover:bg-subtle",
                view === active ? MODE_TONE[view].text : "text-fg-2",
              )}
            >
              <ViewIcon
                className="h-3.5 w-3.5"
                strokeWidth={2}
                aria-hidden="true"
              />
              <span className="text-fg-2">
                {t("aistack.sections.advanced")}
              </span>
              <span aria-hidden="true" className="text-fg-3">
                ·
              </span>
              <span className="font-semibold">{t(`mode.names.${view}`)}</span>
              <ChevronDown
                className="h-3.5 w-3.5 text-fg-3"
                aria-hidden="true"
              />
            </button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="min-w-[180px]">
            {modes.map((mode) => {
              const Icon = MODE_ICON[mode];
              const isActive = mode === active;
              const selected = mode === view;
              return (
                <DropdownMenuItem
                  key={mode}
                  aria-current={selected ? "true" : undefined}
                  onSelect={() => onView(mode)}
                  className={cn(
                    "gap-2",
                    isActive && MODE_TONE[mode].text,
                    selected && "font-semibold",
                  )}
                >
                  <Icon
                    className="h-3.5 w-3.5"
                    strokeWidth={2}
                    aria-hidden="true"
                  />
                  {t(`mode.names.${mode}`)}
                  {isActive && (
                    <span
                      aria-label={t("mode.active")}
                      role="img"
                      className={cn(
                        "ms-auto h-1.5 w-1.5 rounded-full",
                        MODE_TONE[mode].dot,
                      )}
                    />
                  )}
                </DropdownMenuItem>
              );
            })}
          </DropdownMenuContent>
        </DropdownMenu>
        <HelpTip title={t("mode.help.title")}>
          {modes.map((mode) => (
            <span key={mode} className="block">
              {t(`mode.help.${mode}`)}
            </span>
          ))}
        </HelpTip>
      </div>

      {failover && (
        <HoverTip content={t("mode.failover")}>
          <label className="flex shrink-0 cursor-pointer items-center gap-1.5">
            <Shuffle
              className="h-4 w-4 text-fg-2"
              strokeWidth={1.5}
              aria-hidden="true"
            />
            <Switch
              checked={failover.enabled}
              disabled={failover.disabled}
              onCheckedChange={failover.onChange}
              aria-label={t("mode.failover")}
            />
          </label>
        </HoverTip>
      )}
      {onOpenRouteSettings && (
        <HoverTip content={t("mode.routeSettings")}>
          <Button
            variant="quiet"
            size="compact"
            className="h-8 w-8 shrink-0 px-0"
            aria-label={t("mode.routeSettings")}
            onClick={onOpenRouteSettings}
          >
            <Settings2 className="h-4 w-4" strokeWidth={1.75} />
          </Button>
        </HoverTip>
      )}
      {onOpenStackSettings && (
        <HoverTip content={t("mode.stackSettings.title")}>
          <Button
            variant="quiet"
            size="compact"
            className="h-8 w-8 shrink-0 px-0"
            aria-label={t("mode.stackSettings.title")}
            onClick={onOpenStackSettings}
          >
            <Settings2 className="h-4 w-4" strokeWidth={1.75} />
          </Button>
        </HoverTip>
      )}
    </div>
  );
}
