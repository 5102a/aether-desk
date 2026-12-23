import { Button } from "@heroui/react";
import { CheckCircle, Info, WarningCircle, X } from "@phosphor-icons/react";
import { create } from "zustand";

type Kind = "error" | "info" | "success";
type Action = { label: string; run: () => void };
type Notice = {
  id: number;
  message: string;
  kind: Kind;
  action?: Action;
  timer: ReturnType<typeof setTimeout>;
};

const useNotices = create<Notice[]>(() => []);
let sequence = 0;
export function dismiss(id: number) {
  const item = useNotices.getState().find((n) => n.id === id);
  if (!item) return;
  clearTimeout(item.timer);
  useNotices.setState((items) => items.filter((n) => n.id !== id), true);
}
export function notify(message: string, kind: Kind = "info", action?: Action) {
  const id = ++sequence;
  const previous = useNotices.getState().find((n) => n.message === message && n.kind === kind);
  if (previous) dismiss(previous.id);
  const oldest = useNotices.getState()[0];
  if (oldest && useNotices.getState().length >= 4) dismiss(oldest.id);
  const timer = setTimeout(() => dismiss(id), 5000);
  useNotices.setState((items) => [...items, { id, message, kind, action, timer }], true);
  return id;
}
export function Notifications() {
  const notifications = useNotices();
  return (
    <div
      data-react-aria-top-layer=""
      className="pointer-events-none fixed right-[18px] bottom-[18px] z-[9999] flex w-[370px] max-w-[calc(100vw-36px)] flex-col gap-[8px]"
    >
      {notifications.map(({ id, message, kind, action }) => {
        const Icon = kind === "error" ? WarningCircle : kind === "success" ? CheckCircle : Info;
        return (
          <div
            key={id}
            role={kind === "error" ? "alert" : "status"}
            className="bg-ad-surface text-ad-fg border-ad-border pointer-events-auto flex items-start gap-[9px] rounded-[13px] border p-[12px] shadow-xl"
          >
            <Icon
              size={18}
              weight="regular"
              className={`mt-[3px] shrink-0 ${kind === "error" ? "text-ad-danger" : kind === "success" ? "text-ad-success" : "text-ad-accent"}`}
            />
            <div className="min-w-0 flex-1 text-[13px] leading-[23px] [overflow-wrap:anywhere]">
              <div className="aether-scroll max-h-[18vh] overflow-y-auto">{message}</div>
              {action ? (
                <Button
                  size="sm"
                  variant="secondary"
                  className="mt-[6px]"
                  onPress={() => {
                    dismiss(id);
                    action.run();
                  }}
                >
                  {action.label}
                </Button>
              ) : null}
            </div>
            <Button
              isIconOnly
              size="sm"
              variant="ghost"
              className="h-[24px] w-[24px] shrink-0"
              aria-label="关闭通知"
              onPress={() => dismiss(id)}
            >
              <X size={14} />
            </Button>
          </div>
        );
      })}
    </div>
  );
}
