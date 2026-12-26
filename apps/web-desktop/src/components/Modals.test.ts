import { DeskAppConfigSchema } from "@aetherdesk/contracts";
import { useAetherStore } from "@aetherdesk/core";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { applyControlCenterOverride } from "./Modals";

const initial = useAetherStore.getState();
const overrides = () => useAetherStore.getState().config.saved_hosts[0]?.viewer_overrides;
const updateSessionOverrides = vi.fn(async () => {});
const bridge = { updateSessionOverrides };

beforeEach(() => {
  updateSessionOverrides.mockClear();
  useAetherStore.setState({
    config: DeskAppConfigSchema.parse({
      saved_hosts: [
        {
          id: "pc",
          label: "PC",
          viewer_overrides: {
            enable_audio: false,
            enable_clipboard_sync: false,
            privacy_screen: true,
            view_only: true,
            target_fps: 120,
          },
        },
      ],
    }),
    activeViewer: {
      host_id: "pc",
      host_name: "PC",
      codec: "Hevc",
      bit_depth: "Bit10",
      chroma: "Yuv444",
      display_width: 800,
      display_height: 600,
      displays: [],
      still_rgb_enabled: false,
    },
  });
});
afterEach(() => useAetherStore.setState(initial));

it("applies the full preference snapshot without replaying privacy or input commands", async () => {
  const saving = applyControlCenterOverride("pc", { target_fps: 90 }, bridge);
  expect(overrides()?.target_fps).toBe(120);
  await saving;
  expect(updateSessionOverrides).toHaveBeenCalledWith({
    quality_preset: useAetherStore.getState().config.quality_preset,
    target_fps: 90,
    enable_audio: false,
    enable_clipboard_sync: false,
  });
  expect(overrides()?.target_fps).toBe(90);
  expect(overrides()?.privacy_screen).toBe(true);
});

it("restores session settings and clears the record only after success", async () => {
  const saving = applyControlCenterOverride("pc", null, bridge);
  expect(overrides()?.view_only).toBe(true);
  await saving;
  expect(updateSessionOverrides).toHaveBeenCalledWith({
    quality_preset: useAetherStore.getState().config.quality_preset,
    target_fps: 60,
    enable_audio: true,
    enable_clipboard_sync: true,
    view_only: false,
    privacy_screen: false,
  });
  expect(overrides()).toEqual({});
});

it("does not activate default privacy when clearing only an audio override", async () => {
  const state = useAetherStore.getState();
  state.clearHostViewerOverrides("pc");
  state.updateHostViewerOverrides("pc", { enable_audio: false });
  useAetherStore.setState({
    config: {
      ...useAetherStore.getState().config,
      privacy_screensaver: { ...state.config.privacy_screensaver, auto_enable_on_connect: true },
    },
  });
  await applyControlCenterOverride("pc", null, bridge);
  expect(updateSessionOverrides.mock.calls[0]).toEqual([
    {
      quality_preset: state.config.quality_preset,
      target_fps: 60,
      enable_audio: true,
      enable_clipboard_sync: true,
    },
  ]);
});

it("preserves the record on missing capability, failed update or failed reset", async () => {
  const original = overrides();
  await expect(applyControlCenterOverride("pc", null)).rejects.toThrow();
  for (const patch of [null, { enable_audio: true }]) {
    updateSessionOverrides.mockRejectedValueOnce(new Error("disconnected"));
    await expect(applyControlCenterOverride("pc", patch, bridge)).rejects.toThrow("disconnected");
    expect(overrides()).toBe(original);
  }
});

it("saves an offline device preference without contacting another session", async () => {
  useAetherStore.setState({ activeViewer: null });
  await applyControlCenterOverride("pc", { enable_audio: true }, bridge);
  expect(updateSessionOverrides).not.toHaveBeenCalled();
  expect(overrides()?.enable_audio).toBe(true);
});

it("keeps the host's view-only grant when clearing overrides and refuses input escalation", async () => {
  const session = useAetherStore.getState().activeViewer;
  if (!session) throw new Error("missing viewer");
  useAetherStore.setState({
    activeViewer: {
      ...session,
      desktop_access: {
        input_control: false,
        audio: false,
        clipboard: false,
        privacy_screen: false,
      },
    },
  });
  await expect(applyControlCenterOverride("pc", { view_only: false }, bridge)).rejects.toThrow(
    "仅允许查看",
  );
  expect(updateSessionOverrides).not.toHaveBeenCalled();
  await applyControlCenterOverride("pc", null, bridge);
  expect(updateSessionOverrides).toHaveBeenCalledWith({
    quality_preset: useAetherStore.getState().config.quality_preset,
    target_fps: 60,
    enable_audio: false,
    enable_clipboard_sync: false,
    view_only: true,
  });
  expect(overrides()).toEqual({});
});
