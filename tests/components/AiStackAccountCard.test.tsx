import { act, render, screen } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { http, HttpResponse } from "msw";
import { expect, it } from "vitest";
import { AiStackAccountCard } from "@/components/shell/AiStackAccountCard";
import { server } from "../msw/server";
import { emitTauriEvent } from "../msw/tauriMocks";
import { createTestQueryClient } from "../utils/testQueryClient";

const session = (extra: Record<string, unknown>) =>
  server.use(
    http.post("http://tauri.local/aistack_get_session", () =>
      HttpResponse.json({
        loggedIn: false,
        user: null,
        issuer: "https://ai-stack.example",
        configured: true,
        ...extra,
      }),
    ),
    http.post("http://tauri.local/aistack_get_balance", () =>
      HttpResponse.json({ currency: "CNY", available: 12.5 }),
    ),
  );

it("shows why sign-in failed, then the user once the backend signs in", async () => {
  session({ loginError: "登录超时" });
  render(
    <QueryClientProvider client={createTestQueryClient()}>
      <AiStackAccountCard collapsed={false} activeApp="claude" />
    </QueryClientProvider>,
  );
  expect(await screen.findByRole("alert")).toHaveTextContent("登录超时");

  // 登录在后台完成，不是由这个窗口的登录请求返回的
  session({
    loggedIn: true,
    user: { sub: "1024", preferredUsername: "alice@org-1", name: "Alice" },
  });
  act(() => emitTauriEvent("aistack-session-changed", null));
  expect(await screen.findByText("alice@org-1")).toBeInTheDocument();
  expect(await screen.findByText("¥12.50")).toBeInTheDocument();
  expect(screen.queryByRole("alert")).toBeNull();
});
