import type { AppIdWith } from "@/config/appSpecs";

/** 支持插件的应用（由 `APP_SPECS` 的 `plugins` 派生）。 */
export type PluginApp = AppIdWith<"plugins">;
