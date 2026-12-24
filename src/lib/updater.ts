/** 平台上比当前更新的版本（后端 `app_update::AppUpdate`）。 */
export interface UpdateInfo {
  version: string;
  notes?: string | null;
  /** 当前版本低于最低可用版本，必须升级 */
  force: boolean;
}

/** 点了更新之后的结果（后端 `UpdateOutcome`）：应用即将退出 / 已用浏览器打开下载 / 已是最新 */
export type UpdateOutcome = "installing" | "browser" | "upToDate";

/** 自动更新在后台下好、等用户确认安装的版本（后端 `app_update::ReadyUpdate`）。 */
export interface ReadyUpdate {
  version: string;
  notes?: string | null;
}

/** 后端 `app_update::AutoUpdateStatus`。 */
export interface AutoUpdateStatus {
  /** 这台机器能不能自动安装（便携版、Linux 不行） */
  supported: boolean;
  /** 自动下载开关是否打开 */
  enabled: boolean;
  downloading: boolean;
  ready: ReadyUpdate | null;
  /** 有应用在用路由服务：重启会切断进行中的请求 */
  routingInUse: boolean;
}

/** 待安装版本变了的事件，载荷是 {@link ReadyUpdate}；null 表示下好的版本被撤回 */
export const UPDATE_READY_EVENT = "app-update-ready";
