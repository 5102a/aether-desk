import { DeskAppConfigSchema } from "@aetherdesk/contracts";
import { describe, expect, it } from "vitest";
import { createDesktopRuntimeBridge, getHostPreviewMeta } from "./desktop-bridge";
import { domButtonToPointerButton, domCodeToHidUsage } from "./hid-map";

describe("desktop-bridge (web fallback & helpers)", () => {
  it("hydrates default config, starts/stops host, and discovers A2A agents", async () => {
    const bridge = createDesktopRuntimeBridge();
    expect(bridge.platform).toBe("web");

    const cfg = await bridge.loadConfig();
    expect(cfg.saved_hosts.length).toBeGreaterThan(0);

    const started = await bridge.startHost();
    expect(started.state).toBe("listening");

    const stopped = await bridge.stopHost();
    expect(stopped.state).toBe("stopped");

    const hub = await bridge.discoverAgents();
    expect(hub.local_agents.length).toBe(3);
    expect(hub.remote_peers.length).toBeGreaterThan(0);

    let streamed = "";
    const res = await bridge.dispatchAgentTask(
      { agentId: "codex", prompt: "Verify workspace" },
      (delta) => {
        streamed += delta;
      },
    );
    expect(res.output).toBe(streamed);
    expect(streamed).toContain("codex");
  });

  it("maps DOM keyboard codes and mouse buttons to USB HID / pointer enums", () => {
    expect(domCodeToHidUsage("KeyA")).toBe(0x04);
    expect(domCodeToHidUsage("Enter")).toBe(0x28);
    expect(domCodeToHidUsage("Escape")).toBe(0x29);
    expect(domCodeToHidUsage("ControlLeft")).toBe(0xe0);
    expect(domCodeToHidUsage("UnknownKey")).toBeNull();

    expect(domButtonToPointerButton(0)).toBe("left");
    expect(domButtonToPointerButton(1)).toBe("middle");
    expect(domButtonToPointerButton(2)).toBe("right");
  });

  it("prioritizes live runtime probe metrics over static fallback metadata", () => {
    const cfg = DeskAppConfigSchema.parse({});
    const hostId = "a".repeat(64);
    const meta = getHostPreviewMeta(
      {
        id: hostId,
        label: "Real-Host",
        direct_addr: "192.0.2.99:4433",
        mac_address: "",
        last_os: "Windows",
        viewer_overrides: {},
        agent_discovery_enabled: true,
      },
      {
        enabled: true,
        local_endpoint_id: "b".repeat(64),
        local_device_name: cfg.device_name,
        gateway_url: null,
        local_agents: [],
        remote_peers: [],
        recent_tasks: [],
      },
      {
        [hostId]: {
          id: hostId,
          online: true,
          rtt_ms: 3.4,
          os: "Windows",
          path_mode: "DirectP2p",
          privacy_active: false,
        },
      },
    );
    expect(meta.online).toBe(true);
    expect(meta.pathLabel).toBe("UDP P2P");
    expect(meta.rttMs).toBe(3.4);
    expect(meta).toMatchObject({
      fps: null,
      bitrateKbps: null,
      codecLabel: null,
      displays: [],
      status: "探测在线",
    });
  });
});
