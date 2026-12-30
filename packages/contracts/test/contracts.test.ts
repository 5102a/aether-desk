import { describe, expect, it } from "vitest";
import {
  DeskAppConfigSchema,
  denyAllPermissions,
  effectivePermissions,
  hasCapability,
  narrowWithViewerOverride,
  PairInviteSchema,
  PEER_CAPABILITY_KEYS,
  PeerEntrySchema,
  PeerPermissionsSchema,
  PerHostViewerOverridesSchema,
  pairingDefaultPermissions,
  pairingState,
  peerHasCapability,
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

  it("fails closed on every one of the 11 capabilities when fields are missing", () => {
    expect(PEER_CAPABILITY_KEYS).toHaveLength(11);
    const empty = PeerPermissionsSchema.parse({});
    expect(empty).toEqual(denyAllPermissions());
    for (const key of PEER_CAPABILITY_KEYS) {
      expect(empty[key]).toBe(false);
      const single = PeerPermissionsSchema.parse({ [key]: true });
      for (const other of PEER_CAPABILITY_KEYS) {
        expect(single[other]).toBe(other === key);
        expect(hasCapability(single, other)).toBe(other === key);
      }
    }
  });

  it("defaults a fresh pairing to screen view only and never grants agent_hub or IO", () => {
    const fresh = pairingDefaultPermissions();
    expect(fresh.desktop_view).toBe(true);
    for (const key of PEER_CAPABILITY_KEYS) {
      if (key !== "desktop_view") {
        expect(fresh[key]).toBe(false);
      }
    }
    const peer = PeerEntrySchema.parse({
      id: "a".repeat(64),
      label: "viewer",
      permissions: pairingDefaultPermissions(),
    });
    expect(peer.permissions).toEqual(pairingDefaultPermissions());
    expect(pairingState(peer)).toBe("paired");
    expect(peerHasCapability(peer, "desktop_view")).toBe(true);
    expect(peerHasCapability(peer, "input_control")).toBe(false);
    expect(peerHasCapability(peer, "audio")).toBe(false);
    expect(peerHasCapability(peer, "agent_hub")).toBe(false);
    expect(peerHasCapability(peer, "remote_terminal")).toBe(false);
    expect(peerHasCapability(peer, "file_transfer")).toBe(false);
    expect(peerHasCapability(peer, "port_forward")).toBe(false);
    expect(peerHasCapability(peer, "power_control")).toBe(false);
    expect(peerHasCapability(peer, "audit_read")).toBe(false);
  });

  it("decouples paired identity from holding all connection capabilities", () => {
    // A paired identity with only screen view is still "paired", not "restricted".
    const viewer = PeerEntrySchema.parse({
      id: "b".repeat(64),
      label: "viewer",
      permissions: { desktop_view: true },
    });
    expect(pairingState(viewer)).toBe("paired");
    // A record with zero capabilities is not connectable.
    const none = PeerEntrySchema.parse({
      id: "c".repeat(64),
      label: "none",
      permissions: {},
    });
    expect(pairingState(none)).toBe("restricted");
    // An explicit but empty/partial `permissions` block fails closed per missing field.
    const legacy = PeerEntrySchema.parse({
      id: "d".repeat(64),
      label: "legacy",
      permissions: {},
    });
    expect(legacy.permissions).toEqual(denyAllPermissions());
    expect(pairingState(legacy)).toBe("restricted");
    expect(effectivePermissions(legacy)).toEqual(denyAllPermissions());
    // Expiry boundary is inclusive: now == expires_at is expired and denies all.
    const timed = PeerEntrySchema.parse({
      id: "e".repeat(64),
      label: "timed",
      permissions: { desktop_view: true, input_control: true, agent_hub: true },
      expires_at_unix: 100,
    });
    expect(pairingState(timed, 99)).toBe("paired");
    expect(peerHasCapability(timed, "desktop_view", 99)).toBe(true);
    expect(pairingState(timed, 100)).toBe("expired");
    expect(effectivePermissions(timed, 100)).toEqual(denyAllPermissions());
    for (const key of PEER_CAPABILITY_KEYS) {
      expect(peerHasCapability(timed, key, 100)).toBe(false);
    }
  });

  it("legacy restricted config records are not auto-upgraded and overrides only narrow", () => {
    const legacyConfig = DeskAppConfigSchema.parse({
      allowed_peers: [
        {
          id: "f".repeat(64),
          label: "Old-Restricted",
          permissions: {
            desktop_view: true,
            input_control: false,
            clipboard: false,
            audio: false,
            file_transfer: false,
            port_forward: false,
            remote_terminal: false,
            privacy_screen: false,
            power_control: true,
          },
        },
      ],
    });
    const peer = legacyConfig.allowed_peers[0];
    if (!peer) throw new Error("legacy peer record missing");
    expect(peer.permissions.desktop_view).toBe(true);
    expect(peer.permissions.power_control).toBe(true);
    expect(peer.permissions.agent_hub).toBe(false);
    expect(peer.permissions.audit_read).toBe(false);
    expect(peer.permissions.input_control).toBe(false);

    const hostScope = PeerPermissionsSchema.parse({
      desktop_view: true,
      audio: true,
      clipboard: true,
      agent_hub: false,
    });
    // Viewer override cannot enable a Host-denied capability.
    const widened = narrowWithViewerOverride(hostScope, {
      desktop_view: true,
      audio: true,
      clipboard: true,
      agent_hub: true,
      input_control: true,
    });
    expect(widened).toEqual(hostScope);
    // Viewer override that denies capabilities narrows the Host grant.
    const narrowed = narrowWithViewerOverride(hostScope, {
      audio: false,
      clipboard: false,
    });
    expect(narrowed.desktop_view).toBe(true);
    expect(narrowed.audio).toBe(false);
    expect(narrowed.clipboard).toBe(false);
    expect(narrowed.agent_hub).toBe(false);
    // Runtime garbage overrides must not widen or silently pass through as "not false".
    for (const bad of [null, "false", 0, ""]) {
      const result = narrowWithViewerOverride(hostScope, {
        audio: bad,
      } as unknown as Partial<typeof hostScope>);
      expect(result.audio).toBe(false);
      expect(result.desktop_view).toBe(true);
    }
  });

  it("fails closed on non-finite clock input for timed records", () => {
    const timed = PeerEntrySchema.parse({
      id: "1".repeat(64),
      label: "timed",
      permissions: pairingDefaultPermissions(),
      expires_at_unix: 100,
    });
    for (const bad of [Number.NaN, Number.NEGATIVE_INFINITY, Number.POSITIVE_INFINITY]) {
      expect(pairingState(timed, bad)).toBe("expired");
      expect(effectivePermissions(timed, bad)).toEqual(denyAllPermissions());
      expect(peerHasCapability(timed, "desktop_view", bad)).toBe(false);
    }
    // A permanent record has no expiry boundary and is unaffected by a non-finite clock.
    const permanent = PeerEntrySchema.parse({
      id: "2".repeat(64),
      label: "permanent",
      permissions: pairingDefaultPermissions(),
    });
    expect(pairingState(permanent, Number.NaN)).toBe("paired");
    expect(peerHasCapability(permanent, "desktop_view", Number.NaN)).toBe(true);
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
