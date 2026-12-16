import { type PluginApp } from "@/lib/api/plugins";

/**
 * 插件页的数据：已安装、市场目录、市场三份查询，外加带乐观更新的写操作。
 *
 * 每次查询都要起一次 CLI（Claude Code 约 1s），所以：
 * - 已安装列表小，存一份本地缓存，打开页面先显示上次的结果，后台再刷新；
 * - 目录大（Claude Code 官方目录几千项）且只随市场变，只放内存，装、卸都不重读；
 * - 启停、卸载先改界面，失败再改回；装好后直接把条目加进已安装；
 * - 同一应用的操作全部结束后才在后台对一次账，中途不让刷新覆盖掉乐观状态。
 */

export const pluginKeys = {
  all: ["plugins"] as const,
  installed: (app: PluginApp) => ["plugins", app, "installed"] as const,
  catalog: (app: PluginApp) => ["plugins", app, "catalog"] as const,
  marketplaces: (app: PluginApp) => ["plugins", app, "marketplaces"] as const,
};
