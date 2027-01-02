import { compactEndpointId, type RuntimeBridge, useAetherStore } from "@aetherdesk/core";
import { Button } from "@heroui/react";
import { CheckCircle, Circle, LockSimple, Monitor } from "@phosphor-icons/react";
import { usePairing, waiting } from "../bridge/pairing";
import { cancelDesktop, useViewerDial } from "../bridge/viewer-dial";

interface ConnectingViewProps {
  bridge: RuntimeBridge;
}

const STEPS = [
  { title: "核对设备与权限", detail: "确认设备 ID、配对状态与访问权限" },
  { title: "建立加密连接", detail: "协商会话密钥并建立点对点通道" },
  { title: "等待远端画面", detail: "首帧到达后进入远控" },
] as const;

/**
 * Focused connecting screen (pairing -> handshake -> first frame).
 * One flat neutral card, three explicit steps, single cancel action.
 */
export function ConnectingView({ bridge }: ConnectingViewProps) {
  const pending = useViewerDial((s) => s.pending);
  const host = useAetherStore((s) => s.config.saved_hosts.find((item) => item.id === pending?.id));
  const phase = usePairing((s) => (pending ? s[pending.id] : undefined));
  const pairingWaiting = waiting(phase);
  const activeStep = pairingWaiting ? 0 : 1;
  const cancelling = pending?.cancelling ?? false;

  return (
    <main
      aria-label="正在连接"
      className="bg-ad-bg text-ad-fg flex h-screen w-screen items-center justify-center p-[24px]"
    >
      <section className="border-ad-border bg-ad-surface flex w-full max-w-[460px] flex-col gap-[18px] rounded-[12px] border p-[24px]">
        <div className="flex items-start gap-[12px]">
          <div className="bg-ad-surface-warm text-ad-accent flex h-[36px] w-[36px] shrink-0 items-center justify-center rounded-[8px]">
            <LockSimple size={18} weight="regular" />
          </div>
          <div className="min-w-0">
            <h1 className="text-ad-fg m-0 text-[18px] leading-[1.25] font-semibold tracking-[-0.02em]">
              正在连接
            </h1>
            <div
              className="text-ad-fg-2 mt-[4px] truncate text-[13px] font-medium"
              title={host?.label}
            >
              {host?.label ?? "远端设备"}
            </div>
            {host ? (
              <div className="tabular-telemetry text-ad-muted mt-[2px] text-[11px]">
                {compactEndpointId(host.id)}
              </div>
            ) : null}
          </div>
        </div>

        <div
          className="bg-ad-surface-warm h-[4px] w-full overflow-hidden rounded-full"
          role="progressbar"
          aria-label="连接进度"
          aria-valuemin={1}
          aria-valuemax={STEPS.length}
          aria-valuenow={activeStep + 1}
        >
          <div
            className="bg-ad-accent h-full rounded-full transition-[width] duration-150"
            style={{ width: `${((activeStep + 1) / STEPS.length) * 100}%` }}
          />
        </div>

        <ol className="m-0 flex list-none flex-col gap-[10px] p-0">
          {STEPS.map((step, index) => {
            const done = index < activeStep;
            const active = index === activeStep;
            const Icon = done
              ? CheckCircle
              : index === 0
                ? Circle
                : index === 1
                  ? LockSimple
                  : Monitor;
            return (
              <li key={step.title} className="flex items-start gap-[10px]">
                <Icon
                  size={16}
                  weight="regular"
                  className={
                    done
                      ? "text-ad-success mt-[1px] shrink-0"
                      : active
                        ? "text-ad-accent mt-[1px] shrink-0"
                        : "text-ad-meta mt-[1px] shrink-0"
                  }
                />
                <div className="min-w-0">
                  <div
                    className={
                      active
                        ? "text-ad-fg text-[13px] font-medium"
                        : done
                          ? "text-ad-fg-2 text-[13px]"
                          : "text-ad-muted text-[13px]"
                    }
                  >
                    {step.title}
                    {active ? <span className="text-ad-muted"> · 进行中</span> : null}
                  </div>
                  <div className="text-ad-muted mt-[2px] text-[11.5px]">{step.detail}</div>
                </div>
              </li>
            );
          })}
        </ol>

        <div className="border-ad-border-soft flex items-center justify-between gap-[12px] border-t pt-[14px]">
          <span className="tabular-telemetry text-ad-muted text-[11px]">
            步骤 {activeStep + 1} / {STEPS.length}
          </span>
          <Button
            size="md"
            variant="secondary"
            isPending={cancelling}
            onPress={() => void cancelDesktop(bridge)}
          >
            取消连接
          </Button>
        </div>
      </section>
    </main>
  );
}
