import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { dismiss, Notifications, notify } from "./Notifications";

const render = () => renderToStaticMarkup(<Notifications />);
beforeEach(() => {
  vi.useFakeTimers();
  vi.spyOn(React, "useSyncExternalStore").mockImplementation(
    (_subscribe, getSnapshot, getServerSnapshot) =>
      getServerSnapshot?.() === true ? true : getSnapshot(),
  );
});
afterEach(() => {
  vi.runAllTimers();
  vi.useRealTimers();
  vi.restoreAllMocks();
});
it("renders notices bottom right and dismisses at five seconds", () => {
  notify("保存出错", "error", { label: "重试", run: vi.fn() });
  const html = render();
  expect(html).toContain("fixed right-[18px] bottom-[18px]");
  expect(html).toContain("关闭通知");
  expect(html).toContain("重试");
  expect(html).toContain('role="alert"');
  vi.advanceTimersByTime(4999);
  expect(render()).toContain("保存出错");
  vi.advanceTimersByTime(1);
  expect(render()).not.toContain("保存出错");
});
it("resets only the duplicate and lets the operator dismiss another toast", () => {
  notify("复制完成", "success");
  const id = notify("正在连接");
  vi.advanceTimersByTime(4000);
  notify("复制完成", "success");
  dismiss(id);
  expect(render()).not.toContain("正在连接");
  vi.advanceTimersByTime(1500);
  expect(render().match(/复制完成/g)).toHaveLength(1);
  vi.advanceTimersByTime(3500);
  expect(render()).not.toContain("复制完成");
});
