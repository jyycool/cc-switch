import { invoke } from "@tauri-apps/api/core";
import type { AppId } from "./types";

/** AI-Stack 登录用的环境配置（设置页可改；出厂是占位值） */
export interface AiStackConfig {
  issuer: string;
  clientId: string;
  /** 「充值」打开的页面，留空时打开 issuer */
  rechargeUrl: string;
}

export interface AiStackUser {
  sub: string;
  name?: string | null;
  preferredUsername?: string | null;
  email?: string | null;
  tenantName?: string | null;
  role?: string | null;
}

export interface AiStackSession {
  loggedIn: boolean;
  user: AiStackUser | null;
  issuer: string;
  /** issuer 与 client_id 都填好了，可以发起登录 */
  configured: boolean;
}

export interface AiStackBalance {
  currency: string;
  available: number;
}

/** 「一键配置」加出来的卡片的分类，供应商页按它分组 */
export const AISTACK_CATEGORY = "aistack";

export const aistackApi = {
  getConfig: () => invoke<AiStackConfig>("aistack_get_config"),
  setConfig: (config: AiStackConfig) =>
    invoke<AiStackSession>("aistack_set_config", { config }),
  getSession: () => invoke<AiStackSession>("aistack_get_session"),
  login: () => invoke<AiStackSession>("aistack_login"),
  cancelLogin: () => invoke<void>("aistack_cancel_login"),
  logout: () => invoke<AiStackSession>("aistack_logout"),
  getBalance: () => invoke<AiStackBalance>("aistack_get_balance"),
  openRecharge: () => invoke<void>("aistack_open_recharge"),
  configureApp: (app: AppId) =>
    invoke<string>("aistack_configure_app", { app }),
};
