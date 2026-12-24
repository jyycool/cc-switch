import { act, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { UpdateProvider, useUpdate } from "@/contexts/UpdateContext";

const mocks = vi.hoisted(() => ({
  status: {
    supported: true,
    enabled: false,
    downloading: false,
    ready: null as { version: string } | null,
    routingInUse: false,
  },
  checkAppUpdate: vi.fn(),
  downloadAppUpdate: vi.fn(),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => () => {}),
}));

vi.mock("@/lib/api/settings", () => ({
  settingsApi: {
    // 每次返回新对象，和真实 IPC 一样
    getAutoUpdateStatus: vi.fn(async () => ({
      ...mocks.status,
      ready: mocks.status.ready ? { ...mocks.status.ready } : null,
    })),
    downloadAppUpdate: mocks.downloadAppUpdate,
    checkAppUpdate: mocks.checkAppUpdate,
  },
}));

let ctx: ReturnType<typeof useUpdate>;
function Probe() {
  ctx = useUpdate();
  return (
    <div data-testid="probe">
      {String(ctx.hasUpdate)}:{ctx.updateInfo?.version ?? "-"}
    </div>
  );
}

describe("UpdateProvider auto update", () => {
  beforeEach(() => {
    vi.useRealTimers();
    localStorage.clear();
    mocks.status.ready = null;
    mocks.status.enabled = false;
    mocks.status.downloading = false;
    mocks.checkAppUpdate.mockReset();
    mocks.downloadAppUpdate.mockReset();
    mocks.downloadAppUpdate.mockResolvedValue(null);
  });

  afterEach(() => {
    vi.unstubAllEnvs();
    vi.useRealTimers();
  });

  const available = (version: string, force = false) => ({ version, force });

  it("starts the background download as soon as the startup check finds a new version", async () => {
    // 开发构建不主动下载，这里按正式构建测
    vi.stubEnv("DEV", false);
    mocks.status.enabled = true;
    mocks.checkAppUpdate.mockResolvedValue(available("4.1.0"));

    render(
      <UpdateProvider>
        <Probe />
      </UpdateProvider>,
    );

    // 启动检查在挂载 1 秒后才跑
    await waitFor(
      () => expect(mocks.downloadAppUpdate).toHaveBeenCalledTimes(1),
      { timeout: 3000 },
    );
    // 再查一次同一版本不会重复触发下载
    await act(async () => {
      await ctx.checkUpdate();
      await ctx.refreshAutoUpdate();
    });
    expect(mocks.downloadAppUpdate).toHaveBeenCalledTimes(1);
  });

  it("does not download when the toggle is off", async () => {
    mocks.checkAppUpdate.mockResolvedValue(available("4.1.0"));

    render(
      <UpdateProvider>
        <Probe />
      </UpdateProvider>,
    );

    await waitFor(
      () => expect(screen.getByTestId("probe")).toHaveTextContent("true:4.1.0"),
      { timeout: 3000 },
    );
    expect(mocks.downloadAppUpdate).not.toHaveBeenCalled();
  });

  it("treats a downloaded package as an available update even when the online check fails", async () => {
    mocks.status.ready = { version: "4.1.0" };
    mocks.checkAppUpdate.mockRejectedValue(new Error("offline"));

    render(
      <UpdateProvider>
        <Probe />
      </UpdateProvider>,
    );

    await waitFor(() =>
      expect(screen.getByTestId("probe")).toHaveTextContent("true:4.1.0"),
    );
  });

  it("rechecks online at most once per downloaded version while the prompt polls", async () => {
    mocks.status.ready = { version: "4.1.0" };
    mocks.checkAppUpdate.mockRejectedValue(new Error("offline"));

    render(
      <UpdateProvider>
        <Probe />
      </UpdateProvider>,
    );
    await waitFor(() => expect(ctx.readyUpdate?.version).toBe("4.1.0"));
    // 启动检查（1 秒后）之外，补查只该发生一次
    await waitFor(() => expect(mocks.checkAppUpdate).toHaveBeenCalled());
    const callsAfterFirstRecheck = mocks.checkAppUpdate.mock.calls.length;

    for (let i = 0; i < 3; i += 1) {
      await act(async () => {
        await ctx.refreshAutoUpdate();
      });
    }
    expect(mocks.checkAppUpdate.mock.calls.length).toBe(callsAfterFirstRecheck);
  });

  it("checks every 6 hours and asks again the next day after 'later'", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date(2026, 11, 1, 9));
    mocks.checkAppUpdate.mockImplementation(async () => available("4.1.0"));
    render(
      <UpdateProvider>
        <Probe />
      </UpdateProvider>,
    );
    await act(() => vi.advanceTimersByTimeAsync(1000));
    expect(ctx.dialogOpen).toBe(true);
    act(() => ctx.snoozeUpdate());
    expect(ctx.dialogOpen).toBe(false);

    const hours = (n: number) =>
      act(() => vi.advanceTimersByTimeAsync(n * 60 * 60 * 1000));
    await hours(12);
    expect(mocks.checkAppUpdate).toHaveBeenCalledTimes(3);
    expect(ctx.dialogOpen).toBe(false);
    // 关于页的按钮随时能打开
    act(() => ctx.openDialog());
    expect(ctx.dialogOpen).toBe(true);
    act(() => ctx.snoozeUpdate());

    await hours(6);
    expect(ctx.dialogOpen).toBe(true);
  });

  it("keeps a forced update open", async () => {
    mocks.checkAppUpdate.mockResolvedValue(available("4.1.0", true));
    render(
      <UpdateProvider>
        <Probe />
      </UpdateProvider>,
    );
    await waitFor(() => expect(ctx.dialogOpen).toBe(true), { timeout: 3000 });
    act(() => ctx.snoozeUpdate());
    expect(ctx.dialogOpen).toBe(true);
  });
});
