import { describe, expect, it } from "vitest";
import {
  DeskAppConfigSchema,
  PairInviteSchema,
  PerHostViewerOverridesSchema,
  ToolApprovalRequestSchema,
  ViewerLiveTelemetrySchema,
} from "../src/index";

describe("@aetherdesk/contracts", () => {
  it("parses default DeskAppConfig matching Rust DeskAppConfig defaults", () => {
    const cfg = DeskAppConfigSchema.parse({});
    expect(cfg.schema_version).toBe(2);
    expect(cfg.quality_preset).toBe("CodingSharp");
    expect(cfg.modifier_map).toBe("OfficeProductivity");
    expect(cfg.target_fps).toBe(60);
    expect(cfg.show_host_floating_orb).toBe(true);
    expect(cfg.show_live_stats_overlay).toBe(true);
    expect(cfg.remote_hud_style).toBe("topbar");
    expect(cfg.agent_hub.local_http_port).toBe(17860);
  });

  it("preserves unknown Rust DeskAppConfig fields across JSON round-trips", () => {
    const raw = {
      device_name: "WinWorkstation",
      relay_from_invite: true,
      saved_forwards: [{ id: "fwd-1", local_port: 3000, remote_port: 3000 }],
    };
    const parsed = DeskAppConfigSchema.parse(raw) as Record<string, unknown>;
    expect(parsed.relay_from_invite).toBe(true);
    expect(parsed.saved_forwards).toEqual(raw.saved_forwards);
  });

  it("keeps PerHostViewerOverrides unset by default so Host policy applies first", () => {
    const overrides = PerHostViewerOverridesSchema.parse({});
    expect(overrides.privacy_screen).toBeUndefined();
    expect(overrides.quality_preset).toBeUndefined();
    expect(overrides.view_only).toBeUndefined();
  });

  it("validates 64-char hex EndpointId in PairInvite", () => {
    const valid = PairInviteSchema.safeParse({
      endpoint_id: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
      label: "Studio Mac",
      direct_addr: "192.0.2.20:4433",
    });
    expect(valid.success).toBe(true);

    const invalid = PairInviteSchema.safeParse({ endpoint_id: "short-id" });
    expect(invalid.success).toBe(false);
  });

  it("validates telemetry and AI-native ToolApprovalRequest contracts", () => {
    const tel = ViewerLiveTelemetrySchema.parse({
      path_mode: "DirectP2p",
      delivery_mode: "P2pDatagramFec",
      rtt_ms: 8.4,
      fps: 60,
      bitrate_kbps: 4200,
      decode_ms: 2.1,
      packet_loss_pct: 0,
      fec_recoveries: 0,
      still_frames: 4,
    });
    expect(tel.path_mode).toBe("DirectP2p");

    const approval = ToolApprovalRequestSchema.parse({
      request_id: "req-1",
      task_id: "task-42",
      agent_id: "codex",
      source_device_name: "MacBook Pro",
      target_device_name: "Win4090",
      action_kind: "shell_exec",
      title: "Run cargo test on Win4090",
      summary: "Execute unit test suite in workspace",
      command_preview: "cargo test --workspace --locked",
      risk: "medium",
      requested_at_unix: 1_765_900_000,
    });
    expect(approval.status).toBe("pending");
  });
});
