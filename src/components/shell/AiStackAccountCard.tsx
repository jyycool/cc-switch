import { useTranslation } from "react-i18next";
import { ChevronRight, LogIn, LogOut, Plus, Wand2 } from "lucide-react";
import type { AppId } from "@/lib/api";
import {
  useAiStackBalance,
  useAiStackConfigureApp,
  useAiStackLogin,
  useAiStackLogout,
  useAiStackSession,
} from "@/lib/query/aistack";
import { aistackApi, type AiStackUser } from "@/lib/api/aistack";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { HoverTip } from "@/components/ui/hover-tip";
import { cn } from "@/lib/utils";
import { APP_DISPLAY_NAME } from "./AppGlyph";

/** AI-Stack 的品牌蓝：只给「充值」「一键配置」这类引导用户使用 AI-Stack 的主操作 */
export const BRAND_BUTTON =
  "inline-flex items-center justify-center gap-1 rounded-control bg-brand font-semibold text-white transition-[background-color,scale] hover:bg-brand-hover active:scale-[0.96] disabled:pointer-events-none disabled:opacity-60";

const CURRENCY_SYMBOL: Record<string, string> = { USD: "$", CNY: "¥" };

export function formatAiStackMoney(amount: number, currency: string) {
  const symbol = CURRENCY_SYMBOL[currency.toUpperCase()];
  const value = amount.toFixed(2);
  return symbol ? `${symbol}${value}` : `${value} ${currency}`;
}

function displayName(user: AiStackUser) {
  return user.email || user.preferredUsername || user.name || user.sub;
}

function Avatar({ user, size = 24 }: { user: AiStackUser; size?: number }) {
  const initial = (displayName(user).trim()[0] ?? "?").toUpperCase();
  return (
    <span
      aria-hidden="true"
      style={{ width: size, height: size }}
      className="flex shrink-0 items-center justify-center rounded-full bg-brand text-caption font-semibold text-white"
    >
      {initial}
    </span>
  );
}

/**
 * 侧栏左下角的 AI-Stack 账号卡：未登录时是「登录」按钮；登录后显示账号、余额、充值和
 * 「一键配置」（给当前应用加 / 切到 AI-Stack 卡）。侧栏收起时只剩头像（或登录图标）。
 */
export function AiStackAccountCard({
  collapsed,
  activeApp,
}: {
  collapsed: boolean;
  activeApp: AppId;
}) {
  const { t } = useTranslation();
  const { data: session } = useAiStackSession();
  const loggedIn = Boolean(session?.loggedIn && session.user);
  const { data: balance, isError: balanceFailed } = useAiStackBalance(loggedIn);
  const login = useAiStackLogin();
  const logout = useAiStackLogout();
  const configure = useAiStackConfigureApp();

  const balanceText = balance
    ? formatAiStackMoney(balance.available, balance.currency)
    : balanceFailed
      ? "—"
      : "…";

  if (!loggedIn || !session?.user) {
    const label = login.isPending ? t("aistack.loggingIn") : t("aistack.login");
    if (collapsed) {
      return (
        <HoverTip content={label} side="right" disableHoverableContent>
          <button
            type="button"
            aria-label={label}
            onClick={() => login.mutate()}
            disabled={login.isPending}
            className={cn(BRAND_BUTTON, "mx-auto my-1 h-8 w-8")}
          >
            <LogIn className="h-4 w-4" />
          </button>
        </HoverTip>
      );
    }
    return (
      <div className="mx-2 mb-1 rounded-panel border border-border bg-surface p-3 shadow-v7-sm">
        <div className="text-body font-semibold text-fg-1">
          {t("aistack.loginTitle")}
        </div>
        <p className="mt-0.5 whitespace-normal text-caption text-fg-3">
          {session && !session.configured
            ? t("aistack.notConfiguredHint")
            : t("aistack.loginHint")}
        </p>
        <div className="mt-2 flex gap-1.5">
          <button
            type="button"
            onClick={() => login.mutate()}
            disabled={login.isPending}
            className={cn(BRAND_BUTTON, "h-8 flex-1 px-3 text-body")}
          >
            <LogIn className="h-3.5 w-3.5" />
            {label}
          </button>
          {login.isPending && (
            <button
              type="button"
              onClick={() => void aistackApi.cancelLogin()}
              className="h-8 rounded-control px-2 text-caption text-fg-2 hover:bg-subtle hover:text-fg-1"
            >
              {t("common.cancel")}
            </button>
          )}
        </div>
      </div>
    );
  }

  const user = session.user;
  const name = displayName(user);
  const configureLabel = t("aistack.configureFor", {
    app: APP_DISPLAY_NAME[activeApp],
  });

  const accountMenu = (trigger: React.ReactNode) => (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>{trigger}</DropdownMenuTrigger>
      <DropdownMenuContent
        side={collapsed ? "right" : "top"}
        align="start"
        className="min-w-[220px]"
      >
        <DropdownMenuLabel className="space-y-0.5">
          <div className="truncate text-body font-semibold text-fg-1">
            {user.name || user.preferredUsername || name}
          </div>
          {user.email && (
            <div className="truncate text-caption font-normal text-fg-3">
              {user.email}
            </div>
          )}
          {user.tenantName && (
            <div className="truncate text-caption font-normal text-fg-3">
              {user.tenantName}
              {user.role
                ? ` · ${t(`aistack.roles.${user.role}`, { defaultValue: user.role })}`
                : ""}
            </div>
          )}
        </DropdownMenuLabel>
        {collapsed && (
          <>
            <DropdownMenuSeparator />
            <DropdownMenuLabel className="text-caption font-normal text-fg-2">
              {t("aistack.balance")} {balanceText}
            </DropdownMenuLabel>
            <DropdownMenuItem onSelect={() => void aistackApi.openRecharge()}>
              <Plus className="h-4 w-4" />
              {t("aistack.recharge")}
            </DropdownMenuItem>
            <DropdownMenuItem onSelect={() => configure.mutate(activeApp)}>
              <Wand2 className="h-4 w-4" />
              {configureLabel}
            </DropdownMenuItem>
          </>
        )}
        <DropdownMenuSeparator />
        <DropdownMenuItem onSelect={() => logout.mutate()}>
          <LogOut className="h-4 w-4" />
          {t("aistack.logout")}
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );

  if (collapsed) {
    return (
      <div className="my-1 flex justify-center">
        {accountMenu(
          <button
            type="button"
            aria-label={name}
            className="flex h-8 w-8 items-center justify-center rounded-control hover:bg-subtle"
          >
            <Avatar user={user} />
          </button>,
        )}
      </div>
    );
  }

  return (
    <div className="mx-2 mb-1 rounded-panel border border-border bg-surface p-2.5 shadow-v7-sm">
      {accountMenu(
        <button
          type="button"
          className="-m-1 flex w-[calc(100%+0.5rem)] items-center gap-2 rounded-control p-1 text-start hover:bg-subtle"
        >
          <Avatar user={user} />
          <span className="min-w-0 flex-1 truncate text-caption text-fg-1">
            {name}
          </span>
          <ChevronRight className="h-3.5 w-3.5 shrink-0 text-fg-3" />
        </button>,
      )}
      <div className="mt-2 text-caption text-fg-3">{t("aistack.balance")}</div>
      <div className="flex items-center gap-1.5">
        <span
          className="min-w-0 flex-1 truncate text-[18px] font-semibold tabular-nums text-fg-1"
          title={balanceFailed ? t("aistack.balanceFailed") : undefined}
        >
          {balanceText}
        </span>
        <button
          type="button"
          onClick={() => void aistackApi.openRecharge()}
          className={cn(BRAND_BUTTON, "h-7 shrink-0 px-2.5 text-caption")}
        >
          <Plus className="h-3.5 w-3.5" />
          {t("aistack.recharge")}
        </button>
        <HoverTip content={configureLabel} side="top" disableHoverableContent>
          <button
            type="button"
            aria-label={configureLabel}
            onClick={() => configure.mutate(activeApp)}
            disabled={configure.isPending}
            className="flex h-7 w-7 shrink-0 items-center justify-center rounded-control bg-subtle text-fg-2 transition-colors hover:text-fg-1 disabled:opacity-60"
          >
            <Wand2 className="h-3.5 w-3.5" />
          </button>
        </HoverTip>
      </div>
    </div>
  );
}
