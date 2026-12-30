import type { ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it, vi } from "vitest";
import { PairingInbox } from "./PairingInbox";

vi.mock("./Modals", () => ({
  AetherModal: ({ children, footer }: { children: ReactNode; footer: ReactNode }) => (
    <div>
      {children}
      {footer}
    </div>
  ),
}));
vi.mock("@heroui/react", () => ({
  Button: ({ children, isDisabled }: { children: ReactNode; isDisabled: boolean }) => (
    <button type="button" disabled={isDisabled}>
      {children}
    </button>
  ),
}));
vi.mock("./MacHostAccess", () => ({
  useMacHostAccess: () => ({ access: { screen: false, keyboard: false } }),
  MacAccessStatus: () => null,
}));

function dialog(canGrant: boolean) {
  return renderToStaticMarkup(
    <PairingInbox
      current={{ peer: "a".repeat(64), ticket: 42 }}
      open
      count={1}
      canGrant={canGrant}
      show={vi.fn()}
      clear={vi.fn()}
    />,
  );
}
it("presents one informed consent or rejection regardless of system permission state", () => {
  const text = dialog(true);
  expect(text.match(/<button/g)).toHaveLength(2);
  expect(text).toContain('type="button">确认配对');
  expect(text).toContain("拒绝");
  for (const term of [
    "a".repeat(64),
    "屏幕",
    "键鼠",
    "剪贴板",
    "音频",
    "文件",
    "终端",
    "端口",
    "防窥",
    "Agent",
    "长期有效",
    "解除",
    "反向连接",
    "系统权限",
  ]) {
    expect(text).toContain(term);
  }
  expect(text).toContain("仅授予观看本机屏幕");
  expect(text).toContain("显式开启");
  expect(text).not.toContain("对方将能查看");
});
it("blocks consent while controlled and leaves rejection available", () => {
  expect(dialog(false)).toContain('disabled="">确认配对');
  expect(dialog(false)).toContain('type="button">拒绝');
});
