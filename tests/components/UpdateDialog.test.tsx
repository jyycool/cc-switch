import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, expect, it, vi } from "vitest";
import { UpdateDialog } from "@/components/UpdateDialog";

const update = vi.hoisted(() => ({
  updateInfo: { version: "4.1.0", notes: "1. 新增 xxx", force: false },
  dialogOpen: true,
  routingInUse: false,
  snoozeUpdate: vi.fn(),
  refreshAutoUpdate: vi.fn(async () => {}),
  checkUpdate: vi.fn(async () => false),
}));
const api = vi.hoisted(() => ({
  installAppUpdate: vi.fn(),
  openAppUpdateDownload: vi.fn(async () => true),
}));
const exit = vi.hoisted(() => vi.fn());

vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));
vi.mock("@/contexts/UpdateContext", () => ({ useUpdate: () => update }));
vi.mock("@/lib/api", () => ({ settingsApi: api }));
vi.mock("@tauri-apps/plugin-process", () => ({ exit }));

beforeEach(() => {
  vi.clearAllMocks();
  update.updateInfo.force = false;
});

it("shows the notes and lets the user postpone a normal update", async () => {
  render(<UpdateDialog />);
  expect(screen.getByText("1. 新增 xxx")).toBeInTheDocument();
  await userEvent.click(screen.getByText("autoUpdate.later"));
  expect(update.snoozeUpdate).toHaveBeenCalledTimes(1);
  expect(api.installAppUpdate).not.toHaveBeenCalled();
});

it("a forced update can only be installed or the app quit", async () => {
  update.updateInfo.force = true;
  render(<UpdateDialog />);
  expect(screen.queryByText("autoUpdate.later")).toBeNull();
  fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
  expect(update.snoozeUpdate).not.toHaveBeenCalled();
  await userEvent.click(screen.getByText("autoUpdate.quit"));
  expect(exit).toHaveBeenCalledWith(0);
});

it("keeps the failure visible and offers the browser download", async () => {
  api.installAppUpdate.mockRejectedValue("校验不通过");
  render(<UpdateDialog />);
  await userEvent.click(screen.getByText("autoUpdate.updateNow"));
  expect(await screen.findByRole("alert")).toHaveTextContent("校验不通过");
  await userEvent.click(screen.getByText("autoUpdate.browserDownload"));
  await waitFor(() =>
    expect(screen.getByText("autoUpdate.browserOpened")).toBeInTheDocument(),
  );
});
