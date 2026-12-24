import { invoke } from "@tauri-apps/api/core";
import type { AppId } from "./types";

/** AI-Stack 的可改设置；平台地址和 client_id 内置在后端，不在这里 */
export interface AiStackConfig {
  /** 「充值」打开的页面，留空时打开平台地址 */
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
  /** 内置了平台地址和 client_id，可以发起登录 */
  configured: boolean;
  /** 最近一次登录失败的原因；登录成功或重新登录后清空 */
  loginError?: string | null;
}

export interface AiStackBalance {
  currency: string;
  available: number;
}

/** 「一键配置」加出来的卡片的分类，供应商页按它分组 */
export const AISTACK_CATEGORY = "aistack";

export interface AiStackConfigureResult {
  id: string;
  /** 卡片里现有的平台模型数；0 是这个应用的卡片没有模型列表 */
  models: number;
  /** 卡片配好了，但模型列表没加上 */
  modelsError: string | null;
}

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
    invoke<AiStackConfigureResult>("aistack_configure_app", { app }),
};
