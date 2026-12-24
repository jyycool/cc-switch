import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { aistackApi, type AiStackConfig } from "@/lib/api/aistack";
import type { AppId } from "@/lib/api/types";
import { useTauriEvent } from "@/hooks/useTauriEvent";
import { toast } from "@/lib/toast";
import { refreshAdditiveLiveState } from "./additiveLiveState";

export const aistackKeys = {
  session: ["aistack", "session"] as const,
  config: ["aistack", "config"] as const,
  balance: ["aistack", "balance"] as const,
};

const errorText = (error: unknown) =>
  error instanceof Error ? error.message : String(error);

/** 登录可能在后台完成（窗口重建过、软件重启过），以后端通知为准刷新账号和余额 */
export function useAiStackSessionBridge() {
  const queryClient = useQueryClient();
  useTauriEvent("aistack-session-changed", () =>
    queryClient.invalidateQueries({ queryKey: ["aistack"] }),
  );
}

export function useAiStackSession() {
  return useQuery({
    queryKey: aistackKeys.session,
    queryFn: aistackApi.getSession,
    staleTime: 60_000,
  });
}

export function useAiStackConfig() {
  return useQuery({
    queryKey: aistackKeys.config,
    queryFn: aistackApi.getConfig,
  });
}

export function useAiStackBalance(enabled: boolean) {
  return useQuery({
    queryKey: aistackKeys.balance,
    queryFn: aistackApi.getBalance,
    enabled,
    staleTime: 60_000,
    refetchInterval: enabled ? 5 * 60_000 : false,
    retry: false,
  });
}

export function useAiStackLogin() {
  const queryClient = useQueryClient();
  const { t } = useTranslation();
  return useMutation({
    mutationFn: aistackApi.login,
    onSuccess: (session) => {
      queryClient.setQueryData(aistackKeys.session, session);
      void queryClient.invalidateQueries({ queryKey: aistackKeys.balance });
      toast.success(t("aistack.loginSuccess"));
    },
    onError: (error) => toast.error(errorText(error)),
  });
}

export function useAiStackLogout() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: aistackApi.logout,
    onSuccess: (session) => {
      queryClient.setQueryData(aistackKeys.session, session);
      queryClient.removeQueries({ queryKey: aistackKeys.balance });
    },
    onError: (error) => toast.error(errorText(error)),
  });
}

export function useSaveAiStackConfig() {
  const queryClient = useQueryClient();
  const { t } = useTranslation();
  return useMutation({
    mutationFn: (config: AiStackConfig) => aistackApi.setConfig(config),
    onSuccess: async (session) => {
      queryClient.setQueryData(aistackKeys.session, session);
      await queryClient.invalidateQueries({ queryKey: aistackKeys.config });
      queryClient.removeQueries({ queryKey: aistackKeys.balance });
      toast.success(t("aistack.configSaved"));
    },
    onError: (error) => toast.error(errorText(error)),
  });
}

/** 一键配置：没登录先登录，再在当前应用里加 / 切到 AI-Stack 卡，并换成平台的模型列表 */
export function useAiStackConfigureApp() {
  const queryClient = useQueryClient();
  const { t } = useTranslation();
  return useMutation({
    mutationFn: async (app: AppId) => {
      const session = await aistackApi.getSession();
      if (!session.loggedIn) {
        const next = await aistackApi.login();
        queryClient.setQueryData(aistackKeys.session, next);
      }
      return aistackApi.configureApp(app);
    },
    onSuccess: async ({ models, modelsError }, app) => {
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["providers", app] }),
        queryClient.invalidateQueries({ queryKey: [app] }),
        refreshAdditiveLiveState(queryClient, app),
        queryClient.invalidateQueries({ queryKey: aistackKeys.balance }),
      ]);
      if (modelsError) {
        toast.warning(t("aistack.modelsNotAdded"), {
          description: modelsError,
          closeButton: true,
        });
      } else {
        toast.success(
          models > 0
            ? t("aistack.configuredWithModels", { count: models })
            : t("aistack.configured"),
        );
      }
    },
    onError: (error) => toast.error(errorText(error)),
  });
}
