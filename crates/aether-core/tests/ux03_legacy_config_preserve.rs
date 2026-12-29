//! UX-03 contract tests: legacy `app-config.json` preservation across load/save upgrades.
//!
//! Preservation is structural, not lexical: unknown values round-trip structurally equal and
//! reserialization is idempotent (numbers follow `serde_json::Value` semantics and extra keys
//! serialize in `BTreeMap` lexicographic order).
//!
//! Fixtures are synthetic and use RFC 5737 documentation IPs plus placeholder URLs/tokens.

use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use aether_core::app_config::{
    deny_all_permissions, now_unix_secs, DeskAppConfig, ExtraConfigFields, PeerEntry,
    PerHostViewerOverrides, SavedForwardTemplate, SavedHost, CURRENT_CONFIG_SCHEMA_VERSION,
};
use aether_core::protocol::control::PrivacyScreenFit;
use aether_core::protocol::input::ModifierMapMode;
use aether_core::protocol::media::QualityPreset;
use aether_core::protocol::tunnel::{PeerPermissions, TunnelCapabilities};
use serde::de::{Error as _, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after epoch")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "aether-core-ux03-{label}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn write_fixture(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join("app-config.json");
    fs::write(&path, body).expect("write fixture config");
    fs::write(dir.join(name), body).expect("keep fixture copy");
    path
}

/// Parses JSON while rejecting duplicate object keys at every nesting level.
struct UniqueJson(serde_json::Value);

impl<'de> Deserialize<'de> for UniqueJson {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct UniqueJsonVisitor;

        impl<'de> Visitor<'de> for UniqueJsonVisitor {
            type Value = UniqueJson;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("any JSON value with unique object keys")
            }

            fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
                Ok(UniqueJson(serde_json::Value::Bool(value)))
            }

            fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
                Ok(UniqueJson(serde_json::Value::Number(value.into())))
            }

            fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
                Ok(UniqueJson(serde_json::Value::Number(value.into())))
            }

            fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E> {
                Ok(UniqueJson(
                    serde_json::Number::from_f64(value)
                        .map(serde_json::Value::Number)
                        .unwrap_or(serde_json::Value::Null),
                ))
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
                Ok(UniqueJson(serde_json::Value::String(value.to_string())))
            }

            fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
                Ok(UniqueJson(serde_json::Value::String(value)))
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(UniqueJson(serde_json::Value::Null))
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(UniqueJson(serde_json::Value::Null))
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let mut values = Vec::new();
                while let Some(value) = seq.next_element::<UniqueJson>()? {
                    values.push(value.0);
                }
                Ok(UniqueJson(serde_json::Value::Array(values)))
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut seen = BTreeSet::new();
                let mut object = serde_json::Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if !seen.insert(key.clone()) {
                        return Err(A::Error::custom(format!(
                            "duplicate JSON object key `{key}`"
                        )));
                    }
                    object.insert(key, map.next_value::<UniqueJson>()?.0);
                }
                Ok(UniqueJson(serde_json::Value::Object(object)))
            }
        }

        deserializer.deserialize_any(UniqueJsonVisitor)
    }
}

const PRIMARY_TOKEN: &str = "placeholder-primary-relay-token";
const BACKUP1_TOKEN: &str = "placeholder-backup1-relay-token";
const PRIMARY_RELAY: &str = "https://relay.legacy.example/";
const BACKUP1_RELAY: &str = "https://backup1.legacy.example/";
const BACKUP2_RELAY: &str = "https://backup2.legacy.example/";

fn legacy_v1_fixture() -> String {
    format!(
        r#"{{
  "device_name": "Legacy-Studio",
  "relay_url": "{PRIMARY_RELAY}",
  "backup_relay_urls": ["{BACKUP1_RELAY}", "{BACKUP2_RELAY}"],
  "relay_token": "{PRIMARY_TOKEN},{BACKUP1_TOKEN}",
  "allow_relay_fallback": true,
  "allow_relay_media": true,
  "disable_os_input": true,
  "allowed_peers": [
    {{
      "id": "peer0000000000000000000000000000000000000000000000000000000000001",
      "label": "Custom-Perm-Peer",
      "permissions": {{
        "desktop_view": true,
        "input_control": false,
        "clipboard": false,
        "audio": true,
        "file_transfer": false,
        "port_forward": true,
        "remote_terminal": false,
        "privacy_screen": false,
        "power_control": true,
        "agent_hub": false,
        "audit_read": true,
        "future_permission_scope": "read-only"
      }},
      "expires_at_unix": 2000000000,
      "bound_nic_mac": "AA:BB:CC:DD:EE:01",
      "granted_at_unix": 1700000000,
      "peer_note": "legacy-note"
    }},
    {{
      "id": "peer0000000000000000000000000000000000000000000000000000000000002",
      "label": "Minimal-Legacy-Peer"
    }},
    {{
      "id": "peer0000000000000000000000000000000000000000000000000000000000003",
      "label": "Restricted-Legacy-Peer",
      "permissions": {{
        "desktop_view": true,
        "input_control": false,
        "clipboard": false,
        "audio": false,
        "file_transfer": false,
        "port_forward": false,
        "remote_terminal": false,
        "privacy_screen": false,
        "power_control": false
      }}
    }}
  ],
  "saved_hosts": [
    {{
      "id": "host0000000000000000000000000000000000000000000000000000000000001",
      "label": "Legacy-Studio-Host",
      "direct_addr": "192.0.2.25:4433",
      "mac_address": "AA:BB:CC:DD:EE:02",
      "last_connected_at": 1700000100,
      "last_os": "Windows",
      "viewer_overrides": {{
        "quality_preset": "Smooth",
        "target_fps": 90,
        "display_scale_mode": "actual",
        "enable_audio": false,
        "enable_clipboard_sync": false,
        "privacy_screen": true,
        "view_only": true,
        "future_override": "kept"
      }},
      "agent_discovery_enabled": false,
      "host_alias": "legacy-alias"
    }},
    {{
      "id": "host0000000000000000000000000000000000000000000000000000000000002",
      "label": "Minimal-Legacy-Host",
      "direct_addr": "192.0.2.26:4433"
    }}
  ],
  "quality_preset": "Smooth",
  "modifier_map": "Native",
  "invert_scroll": false,
  "target_fps": 45,
  "enable_virtual_display": true,
  "match_viewer_resolution": true,
  "virtual_width": 1920,
  "virtual_height": 1080,
  "auto_start_host": true,
  "enable_clipboard_sync": false,
  "enable_audio": false,
  "minimize_to_tray_on_close": false,
  "launch_at_startup": true,
  "tunnel_capabilities": {{
    "allow_port_forward": false,
    "allow_lan_forward_targets": true,
    "allow_remote_terminal": false,
    "allow_file_transfer": true
  }},
  "privacy_screensaver": {{
    "auto_enable_on_connect": true,
    "block_local_input": true,
    "mode": "color",
    "title": "Legacy Shield",
    "subtitle": "Legacy Subtitle",
    "bg_rgb": [12, 34, 56],
    "fg_rgb": [200, 210, 220],
    "image_path": "",
    "image_fit": "Contain",
    "legacy_screensaver_flag": true
  }},
  "saved_forwards": [
    {{
      "id": "fwd-legacy-local-1",
      "label": "Local Dev Server",
      "target_host_id": "host0000000000000000000000000000000000000000000000000000000000001",
      "target_host_label": "Legacy-Studio-Host",
      "is_reverse": false,
      "local_bind": "127.0.0.1",
      "local_port": 3000,
      "remote_host": "127.0.0.1",
      "remote_port": 8080,
      "auto_start": true,
      "bind_ipv6_only": false
    }},
    {{
      "id": "fwd-legacy-reverse-2",
      "label": "Reverse SSH",
      "target_host_id": "host0000000000000000000000000000000000000000000000000000000000001",
      "target_host_label": "Legacy-Studio-Host",
      "is_reverse": true,
      "local_bind": "127.0.0.1",
      "local_port": 2222,
      "remote_host": "127.0.0.1",
      "remote_port": 22,
      "auto_start": false
    }}
  ],
  "allow_power_control": true,
  "lock_on_disconnect": true,
  "idle_timeout_mins": 15,
  "display_scale_mode": "actual",
  "theme_mode": "dark",
  "show_live_stats_overlay": false,
  "show_host_floating_orb": false,
  "remote_hud_style": "floating",
  "socks5_bind_port": 1088,
  "agent_hub": {{
    "enabled": true,
    "expose_to_peers": false,
    "auto_wake_agents": false,
    "local_http_port": 18080,
    "max_hops": 3,
    "task_timeout_secs": 120,
    "agents": [
      {{
        "id": "legacy-agent",
        "name": "Legacy Agent",
        "description": "Legacy A2A agent",
        "adapter": "a2a-http",
        "enabled": true,
        "expose_to_peers": false,
        "executable": "",
        "endpoint_url": "http://192.0.2.40:9999/rpc",
        "auth_token": "placeholder-agent-token",
        "default_cwd": "",
        "model": "legacy-model",
        "extra_args": ["--legacy"],
        "skills": ["legacy-skill"],
        "auto_approve": false
      }}
    ],
    "legacy_hub_flag": 7
  }},
  "legacy_top_level_section": {{
    "preserved": true,
    "threshold": 42,
    "note": "kept-structurally"
  }}
}}"#
    )
}

fn assert_config_fields_equal(before: &DeskAppConfig, after: &DeskAppConfig) {
    assert_eq!(before.schema_version, after.schema_version);
    assert_eq!(before.device_name, after.device_name);
    assert_eq!(before.relay_url, after.relay_url);
    assert_eq!(before.backup_relay_urls, after.backup_relay_urls);
    assert_eq!(before.relay_from_invite, after.relay_from_invite);
    assert_eq!(before.relay_token, after.relay_token);
    assert_eq!(before.allow_relay_fallback, after.allow_relay_fallback);
    assert_eq!(before.allow_relay_media, after.allow_relay_media);
    assert_eq!(before.disable_os_input, after.disable_os_input);
    assert_eq!(before.allowed_peers, after.allowed_peers);
    assert_eq!(before.saved_hosts, after.saved_hosts);
    assert_eq!(before.quality_preset, after.quality_preset);
    assert_eq!(before.modifier_map, after.modifier_map);
    assert_eq!(before.invert_scroll, after.invert_scroll);
    assert_eq!(before.target_fps, after.target_fps);
    assert_eq!(before.enable_virtual_display, after.enable_virtual_display);
    assert_eq!(
        before.match_viewer_resolution,
        after.match_viewer_resolution
    );
    assert_eq!(before.virtual_width, after.virtual_width);
    assert_eq!(before.virtual_height, after.virtual_height);
    assert_eq!(before.auto_start_host, after.auto_start_host);
    assert_eq!(before.enable_clipboard_sync, after.enable_clipboard_sync);
    assert_eq!(before.enable_audio, after.enable_audio);
    assert_eq!(
        before.minimize_to_tray_on_close,
        after.minimize_to_tray_on_close
    );
    assert_eq!(before.launch_at_startup, after.launch_at_startup);
    assert_eq!(before.tunnel_capabilities, after.tunnel_capabilities);
    assert_eq!(before.privacy_screensaver, after.privacy_screensaver);
    assert_eq!(before.saved_forwards, after.saved_forwards);
    assert_eq!(before.allow_power_control, after.allow_power_control);
    assert_eq!(before.lock_on_disconnect, after.lock_on_disconnect);
    assert_eq!(before.idle_timeout_mins, after.idle_timeout_mins);
    assert_eq!(before.display_scale_mode, after.display_scale_mode);
    assert_eq!(before.theme_mode, after.theme_mode);
    assert_eq!(
        before.show_live_stats_overlay,
        after.show_live_stats_overlay
    );
    assert_eq!(before.show_host_floating_orb, after.show_host_floating_orb);
    assert_eq!(before.remote_hud_style, after.remote_hud_style);
    assert_eq!(before.socks5_bind_port, after.socks5_bind_port);
    assert_eq!(before.agent_hub, after.agent_hub);
    assert_eq!(before.extra_fields, after.extra_fields);
}

fn assert_behavior_stable(before: &DeskAppConfig, after: &DeskAppConfig) {
    let viewer_before = before.build_viewer_config();
    let viewer_after = after.build_viewer_config();
    assert_eq!(viewer_before.device_name, viewer_after.device_name);
    assert_eq!(
        viewer_before.default_preference,
        viewer_after.default_preference
    );

    let transport_before = before.build_transport_config(false);
    let transport_after = after.build_transport_config(false);
    assert_eq!(
        transport_before.allow_relay_fallback,
        transport_after.allow_relay_fallback
    );
    assert_eq!(
        transport_before.use_default_public_relays,
        transport_after.use_default_public_relays
    );
    assert_eq!(
        transport_before.effective_relay_servers(),
        transport_after.effective_relay_servers()
    );
    assert_eq!(transport_before.relay_urls, transport_after.relay_urls);

    let host_before = before.build_host_config();
    let host_after = after.build_host_config();
    assert_eq!(host_before.device_name, host_after.device_name);
    assert_eq!(
        host_before.enable_virtual_display,
        host_after.enable_virtual_display
    );
    assert_eq!(
        host_before.tunnel_capabilities,
        host_after.tunnel_capabilities
    );
    assert_eq!(
        host_before.transport.effective_relay_servers(),
        host_after.transport.effective_relay_servers()
    );

    assert_eq!(
        before.privacy_screensaver.to_privacy_config(true),
        after.privacy_screensaver.to_privacy_config(true)
    );
    assert_eq!(
        before.permissions_for_peer(
            "peer0000000000000000000000000000000000000000000000000000000000001"
        ),
        after.permissions_for_peer(
            "peer0000000000000000000000000000000000000000000000000000000000001"
        )
    );
    assert_eq!(
        before.permissions_for_peer(
            "peer0000000000000000000000000000000000000000000000000000000000003"
        ),
        after.permissions_for_peer(
            "peer0000000000000000000000000000000000000000000000000000000000003"
        )
    );
    assert_eq!(
        before.active_allowed_peer_ids_at(1_999_999_999),
        after.active_allowed_peer_ids_at(1_999_999_999)
    );
    assert_eq!(
        before.active_allowed_peer_ids_at(2_000_000_000),
        after.active_allowed_peer_ids_at(2_000_000_000)
    );
}

#[test]
fn legacy_v1_config_upgrade_preserves_custom_relay_quality_shortcuts_forwards_and_permissions() {
    let dir = unique_temp_dir("legacy-full");
    let cfg_path = write_fixture(&dir, "legacy.v1.json", &legacy_v1_fixture());
    let key_path = dir.join("device.key");
    let creds_path = dir.join("relay-creds.sealed");
    DeskAppConfig::load_or_create_device_key(&key_path).expect("create synthetic device key");

    // --- 1. Load legacy v1 snapshot (no schema_version) with custom values. ---
    let loaded = DeskAppConfig::load_or_default(&cfg_path);
    assert_eq!(loaded.schema_version, CURRENT_CONFIG_SCHEMA_VERSION);
    assert_eq!(loaded.schema_version, 2);
    assert_eq!(loaded.device_name, "Legacy-Studio");
    assert_eq!(loaded.relay_url, PRIMARY_RELAY);
    assert_eq!(
        loaded.backup_relay_urls,
        vec![BACKUP1_RELAY.to_string(), BACKUP2_RELAY.to_string()]
    );
    assert_eq!(
        loaded.relay_token,
        format!("{PRIMARY_TOKEN},{BACKUP1_TOKEN}")
    );
    assert!(loaded.allow_relay_fallback);
    assert!(loaded.allow_relay_media);
    assert!(loaded.disable_os_input);

    // Quality / display / input / shortcut-like settings.
    assert_eq!(loaded.quality_preset, QualityPreset::Smooth);
    assert_eq!(loaded.target_fps, 45);
    assert_eq!(loaded.display_scale_mode, "actual");
    assert!(!loaded.invert_scroll);
    assert_eq!(loaded.modifier_map, ModifierMapMode::Native);
    assert_eq!(loaded.remote_hud_style, "floating");
    assert_eq!(loaded.socks5_bind_port, 1088);
    assert_eq!(loaded.theme_mode, "dark");
    assert!(!loaded.show_live_stats_overlay);
    assert!(!loaded.show_host_floating_orb);
    assert!(loaded.lock_on_disconnect);
    assert_eq!(loaded.idle_timeout_mins, 15);
    assert!(loaded.allow_power_control);
    assert!(loaded.auto_start_host);
    assert!(loaded.enable_virtual_display);
    assert_eq!(loaded.virtual_width, 1920);
    assert_eq!(loaded.virtual_height, 1080);
    assert!(!loaded.enable_clipboard_sync);
    assert!(!loaded.enable_audio);
    assert!(!loaded.minimize_to_tray_on_close);
    assert!(loaded.launch_at_startup);

    // Tunnel capabilities.
    assert_eq!(
        loaded.tunnel_capabilities,
        TunnelCapabilities {
            allow_port_forward: false,
            allow_lan_forward_targets: true,
            allow_remote_terminal: false,
            allow_file_transfer: true,
        }
    );

    // Privacy screensaver settings + preserved unknown nested field.
    assert!(loaded.privacy_screensaver.auto_enable_on_connect);
    assert!(loaded.privacy_screensaver.block_local_input);
    assert_eq!(loaded.privacy_screensaver.mode, "color");
    assert_eq!(loaded.privacy_screensaver.title, "Legacy Shield");
    assert_eq!(loaded.privacy_screensaver.subtitle, "Legacy Subtitle");
    assert_eq!(loaded.privacy_screensaver.bg_rgb, [12, 34, 56]);
    assert_eq!(loaded.privacy_screensaver.fg_rgb, [200, 210, 220]);
    assert_eq!(
        loaded.privacy_screensaver.image_fit,
        PrivacyScreenFit::Contain
    );
    assert_eq!(
        loaded
            .privacy_screensaver
            .extra_fields
            .get("legacy_screensaver_flag"),
        Some(&serde_json::json!(true))
    );

    // Forwarding rules.
    assert_eq!(loaded.saved_forwards.len(), 2);
    let fwd0 = &loaded.saved_forwards[0];
    assert_eq!(fwd0.id, "fwd-legacy-local-1");
    assert_eq!(fwd0.label, "Local Dev Server");
    assert_eq!(fwd0.local_bind, "127.0.0.1");
    assert_eq!(fwd0.local_port, 3000);
    assert_eq!(fwd0.remote_host, "127.0.0.1");
    assert_eq!(fwd0.remote_port, 8080);
    assert!(fwd0.auto_start);
    assert!(!fwd0.is_reverse);
    assert_eq!(
        fwd0.extra_fields.get("bind_ipv6_only"),
        Some(&serde_json::json!(false))
    );
    let fwd1 = &loaded.saved_forwards[1];
    assert_eq!(fwd1.id, "fwd-legacy-reverse-2");
    assert!(fwd1.is_reverse);
    assert_eq!(fwd1.local_port, 2222);
    assert_eq!(fwd1.remote_port, 22);
    assert!(!fwd1.auto_start);

    // Permissions.
    let peer1 = &loaded.allowed_peers[0];
    assert_eq!(
        peer1.permissions,
        PeerPermissions {
            desktop_view: true,
            input_control: false,
            clipboard: false,
            audio: true,
            file_transfer: false,
            port_forward: true,
            remote_terminal: false,
            privacy_screen: false,
            power_control: true,
            agent_hub: false,
            audit_read: true,
        }
    );
    assert_eq!(peer1.expires_at_unix, Some(2_000_000_000));
    assert_eq!(peer1.bound_nic_mac.as_deref(), Some("AA:BB:CC:DD:EE:01"));
    assert_eq!(peer1.granted_at_unix, Some(1_700_000_000));
    assert_eq!(
        peer1.extra_fields.get("peer_note"),
        Some(&serde_json::json!("legacy-note"))
    );
    assert_eq!(
        peer1
            .permissions_extra_fields
            .get("future_permission_scope"),
        Some(&serde_json::json!("read-only"))
    );
    // Fail-closed migration: a missing `permissions` block grants nothing.
    assert_eq!(loaded.allowed_peers[1].permissions, deny_all_permissions());
    // Missing `agent_hub`/`audit_read` fields now fail closed to `false`; the old
    // restricted record is preserved as-is and never auto-upgraded.
    assert_eq!(
        loaded.allowed_peers[2].permissions,
        PeerPermissions {
            desktop_view: true,
            input_control: false,
            clipboard: false,
            audio: false,
            file_transfer: false,
            port_forward: false,
            remote_terminal: false,
            privacy_screen: false,
            power_control: false,
            agent_hub: false,
            audit_read: false,
        }
    );
    assert_eq!(
        loaded.permissions_for_peer(&loaded.allowed_peers[0].id),
        peer1.permissions
    );

    // Saved hosts and per-host viewer overrides.
    let host0 = &loaded.saved_hosts[0];
    assert_eq!(host0.label, "Legacy-Studio-Host");
    assert_eq!(host0.direct_addr, "192.0.2.25:4433");
    assert_eq!(host0.mac_address, "AA:BB:CC:DD:EE:02");
    assert_eq!(host0.last_connected_at, Some(1_700_000_100));
    assert_eq!(host0.last_os, "Windows");
    assert!(!host0.agent_discovery_enabled);
    assert_eq!(
        host0.viewer_overrides.quality_preset,
        Some(QualityPreset::Smooth)
    );
    assert_eq!(host0.viewer_overrides.target_fps, Some(90));
    assert_eq!(
        host0.viewer_overrides.display_scale_mode.as_deref(),
        Some("actual")
    );
    assert_eq!(host0.viewer_overrides.enable_audio, Some(false));
    assert_eq!(host0.viewer_overrides.enable_clipboard_sync, Some(false));
    assert_eq!(host0.viewer_overrides.privacy_screen, Some(true));
    assert_eq!(host0.viewer_overrides.view_only, Some(true));
    assert_eq!(
        host0.viewer_overrides.extra_fields.get("future_override"),
        Some(&serde_json::json!("kept"))
    );
    assert_eq!(
        host0.extra_fields.get("host_alias"),
        Some(&serde_json::json!("legacy-alias"))
    );
    assert_eq!(loaded.saved_hosts[1].direct_addr, "192.0.2.26:4433");

    // Agent Hub custom config preserved (agent list unchanged from fixture).
    assert!(loaded.agent_hub.enabled);
    assert!(!loaded.agent_hub.expose_to_peers);
    assert!(!loaded.agent_hub.auto_wake_agents);
    assert_eq!(loaded.agent_hub.local_http_port, 18080);
    assert_eq!(loaded.agent_hub.max_hops, 3);
    assert_eq!(loaded.agent_hub.task_timeout_secs, 120);
    assert_eq!(loaded.agent_hub.agents.len(), 1);
    assert_eq!(loaded.agent_hub.agents[0].id, "legacy-agent");
    assert_eq!(loaded.agent_hub.agents[0].model, "legacy-model");
    assert_eq!(
        loaded.agent_hub.agents[0].auth_token,
        "placeholder-agent-token"
    );
    assert_eq!(
        loaded.agent_hub.extra_fields.get("legacy_hub_flag"),
        Some(&serde_json::json!(7))
    );

    // Unknown top-level section is kept structurally equal, not lexically verbatim.
    assert_eq!(
        loaded.extra_fields.get("legacy_top_level_section"),
        Some(&serde_json::json!({
            "preserved": true,
            "threshold": 42,
            "note": "kept-structurally"
        }))
    );

    // Sealed migration happened on load because device.key exists.
    assert!(
        creds_path.is_file(),
        "legacy plaintext token should be sealed on load"
    );

    // --- 2. Effective runtime configs before saving the upgraded file. ---
    let transport_before = loaded.build_transport_config(false);
    let servers = transport_before.effective_relay_servers();
    assert_eq!(servers.len(), 3);
    assert_eq!(servers[0].url, PRIMARY_RELAY);
    assert_eq!(servers[0].auth_token.as_deref(), Some(PRIMARY_TOKEN));
    assert_eq!(servers[1].url, BACKUP1_RELAY);
    assert_eq!(servers[1].auth_token.as_deref(), Some(BACKUP1_TOKEN));
    assert_eq!(servers[2].url, BACKUP2_RELAY);
    assert_eq!(servers[2].auth_token, None);
    assert!(transport_before.allow_relay_fallback);

    let viewer_before = loaded.build_viewer_config();
    assert_eq!(
        viewer_before.default_preference.quality_preset,
        QualityPreset::Smooth
    );
    assert_eq!(viewer_before.default_preference.target_fps, 45);
    assert_eq!(
        viewer_before.default_preference.modifier_map,
        ModifierMapMode::Native
    );
    assert!(!viewer_before.default_preference.invert_scroll);
    assert!(!viewer_before.default_preference.enable_clipboard_sync);
    assert!(!viewer_before.default_preference.enable_audio);
    assert!(viewer_before.default_preference.match_viewer_resolution);

    let host_before = loaded.build_host_config();
    assert_eq!(host_before.tunnel_capabilities, loaded.tunnel_capabilities);
    // Fail-closed: peer 2 has no `permissions` block (zero granted capabilities),
    // so it is not connectable even before its (absent) expiry.
    assert_eq!(
        loaded.active_allowed_peer_ids_at(1_999_999_999),
        vec![
            "peer0000000000000000000000000000000000000000000000000000000000001".to_string(),
            "peer0000000000000000000000000000000000000000000000000000000000003".to_string(),
        ]
    );
    assert_eq!(
        loaded.active_allowed_peer_ids_at(2_000_000_000),
        vec!["peer0000000000000000000000000000000000000000000000000000000000003".to_string(),]
    );

    // --- 3. Save upgraded config: schema v2, no plaintext token, unknown fields kept. ---
    loaded
        .save_to(&cfg_path)
        .expect("save upgraded legacy config");
    let saved_raw = fs::read_to_string(&cfg_path).expect("read upgraded config");
    assert!(saved_raw.contains("\"schema_version\": 2"));
    assert!(!saved_raw.contains(PRIMARY_TOKEN));
    assert!(!saved_raw.contains(BACKUP1_TOKEN));
    assert!(!saved_raw.contains("\"relay_token\""));
    let saved_json: serde_json::Value = serde_json::from_str(&saved_raw).expect("valid saved JSON");
    assert_eq!(saved_json["schema_version"], serde_json::json!(2));
    assert_eq!(
        saved_json["legacy_top_level_section"],
        serde_json::json!({
            "preserved": true,
            "threshold": 42,
            "note": "kept-structurally"
        })
    );
    assert_eq!(
        saved_json["allowed_peers"][0]["permissions"]["future_permission_scope"],
        serde_json::json!("read-only")
    );
    assert_eq!(
        saved_json["allowed_peers"][0]["peer_note"],
        serde_json::json!("legacy-note")
    );
    assert_eq!(
        saved_json["saved_hosts"][0]["viewer_overrides"]["future_override"],
        serde_json::json!("kept")
    );
    assert_eq!(
        saved_json["saved_hosts"][0]["host_alias"],
        serde_json::json!("legacy-alias")
    );
    assert_eq!(
        saved_json["saved_forwards"][0]["bind_ipv6_only"],
        serde_json::json!(false)
    );
    assert_eq!(
        saved_json["privacy_screensaver"]["legacy_screensaver_flag"],
        serde_json::json!(true)
    );
    assert_eq!(
        saved_json["agent_hub"]["legacy_hub_flag"],
        serde_json::json!(7)
    );

    // --- 4. Reload: all typed values, extras, sealed token, and behavior are unchanged. ---
    let reloaded = DeskAppConfig::load_or_default(&cfg_path);
    assert_eq!(reloaded.schema_version, 2);
    assert_eq!(
        reloaded.relay_token,
        format!("{PRIMARY_TOKEN},{BACKUP1_TOKEN}")
    );
    assert_config_fields_equal(&loaded, &reloaded);
    assert_behavior_stable(&loaded, &reloaded);

    // Saving a second time is idempotent for the reserialized app-config.json bytes (structural
    // preservation: serde_json::Value numbers and BTreeMap key order, not lexical formatting).
    reloaded.save_to(&cfg_path).expect("save reloaded config");
    let saved_raw_second = fs::read_to_string(&cfg_path).expect("read second save");
    assert_eq!(saved_raw, saved_raw_second);

    // Sanitized before/after evidence summary (never prints token values).
    println!(
        "UX03_EVIDENCE config={} schema_version=legacy_v1->{} token_redacted(plaintext_in_json=false,sealed_restored=true)",
        cfg_path.display(),
        reloaded.schema_version
    );
    println!(
        "UX03_EVIDENCE relay_url=preserved backups=preserved:{} token_slots=preserved:3 allow_relay_fallback=preserved:{} allow_relay_media=preserved:{}",
        reloaded.backup_relay_urls.len(),
        reloaded.allow_relay_fallback,
        reloaded.allow_relay_media
    );
    println!(
        "UX03_EVIDENCE quality=preserved:{:?} target_fps=preserved:{} modifier_map=preserved:{:?} invert_scroll=preserved:{} display_scale_mode=preserved:{} remote_hud_style=preserved:{}",
        reloaded.quality_preset,
        reloaded.target_fps,
        reloaded.modifier_map,
        reloaded.invert_scroll,
        reloaded.display_scale_mode,
        reloaded.remote_hud_style
    );
    println!(
        "UX03_EVIDENCE forwards=preserved:{} peers=preserved:{} peer_permissions=preserved(11_fields+1_unknown) peer_timeouts_and_nic=preserved saved_hosts=preserved:{} overrides=preserved:{}",
        reloaded.saved_forwards.len(),
        reloaded.allowed_peers.len(),
        reloaded.saved_hosts.len(),
        reloaded
            .saved_hosts
            .iter()
            .filter(|h| h.viewer_overrides != Default::default())
            .count()
    );
    println!(
        "UX03_EVIDENCE unknown_fields=structurally_preserved(top_level:{},permissions:{},peer:{},forward:{},host:{},override:{},screensaver:{},agent_hub:{}) app_config_json_resave_idempotent=true",
        reloaded.extra_fields.len(),
        reloaded.allowed_peers[0].permissions_extra_fields.len(),
        reloaded.allowed_peers[0].extra_fields.len(),
        reloaded.saved_forwards[0].extra_fields.len(),
        reloaded.saved_hosts[0].extra_fields.len(),
        reloaded.saved_hosts[0].viewer_overrides.extra_fields.len(),
        reloaded.privacy_screensaver.extra_fields.len(),
        reloaded.agent_hub.extra_fields.len()
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn legacy_permissions_missing_new_fields_resolve_to_documented_defaults_and_roundtrip() {
    let dir = unique_temp_dir("permissions-defaults");
    let cfg_path = write_fixture(
        &dir,
        "legacy-perms.json",
        r#"{
  "device_name": "Legacy-Perms",
  "allowed_peers": [
    {
      "id": "peer0000000000000000000000000000000000000000000000000000000000003",
      "label": "Restricted-Legacy-Peer",
      "permissions": {
        "desktop_view": true,
        "input_control": false,
        "clipboard": false,
        "audio": false,
        "file_transfer": false,
        "port_forward": false,
        "remote_terminal": false,
        "privacy_screen": false,
        "power_control": false
      }
    },
    {
      "id": "peer0000000000000000000000000000000000000000000000000000000000002",
      "label": "No-Permissions-Peer"
    }
  ]
}"#,
    );

    let loaded = DeskAppConfig::load_or_default(&cfg_path);
    let restricted = loaded
        .permissions_for_peer("peer0000000000000000000000000000000000000000000000000000000000003");
    assert_eq!(
        restricted,
        PeerPermissions {
            desktop_view: true,
            input_control: false,
            clipboard: false,
            audio: false,
            file_transfer: false,
            port_forward: false,
            remote_terminal: false,
            privacy_screen: false,
            power_control: false,
            // Fail-closed migration: missing `agent_hub` and `audit_read` both default false.
            agent_hub: false,
            audit_read: false,
        }
    );
    assert_eq!(
        loaded.permissions_for_peer(
            "peer0000000000000000000000000000000000000000000000000000000000002"
        ),
        deny_all_permissions()
    );
    assert_eq!(
        loaded.permissions_for_peer(
            "peer0000000000000000000000000000000000000000000000000000000000003"
        ),
        restricted
    );

    loaded.save_to(&cfg_path).expect("save permissions config");
    let raw = fs::read_to_string(&cfg_path).expect("read permissions config");
    let saved: serde_json::Value = serde_json::from_str(&raw).expect("valid JSON");
    assert_eq!(
        saved["allowed_peers"][0]["permissions"]["agent_hub"],
        serde_json::json!(false)
    );
    assert_eq!(
        saved["allowed_peers"][0]["permissions"]["audit_read"],
        serde_json::json!(false)
    );
    assert_eq!(
        saved["allowed_peers"][0]["permissions"]["input_control"],
        serde_json::json!(false)
    );
    assert_eq!(
        saved["allowed_peers"][1]["permissions"]["power_control"],
        serde_json::json!(false)
    );

    let reloaded = DeskAppConfig::load_or_default(&cfg_path);
    assert_eq!(
        reloaded.permissions_for_peer(
            "peer0000000000000000000000000000000000000000000000000000000000003"
        ),
        restricted
    );
    assert_eq!(
        reloaded.permissions_for_peer(
            "peer0000000000000000000000000000000000000000000000000000000000002"
        ),
        deny_all_permissions()
    );
    println!(
        "UX03_EVIDENCE legacy_missing_permission_defaults=agent_hub:false,audit_read:false,power_control:false resolved_once_and_stable_after_resave=true"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn newer_schema_version_and_unknown_fields_are_preserved_without_downgrade() {
    let dir = unique_temp_dir("future-schema");
    let cfg_path = write_fixture(
        &dir,
        "future.v3.json",
        r#"{
  "schema_version": 3,
  "device_name": "Future-Client",
  "relay_url": "https://relay.future.example/",
  "quality_preset": "CodingSharp",
  "future_top_level": {
    "mode": "experimental",
    "weights": [1, 2, 3]
  },
  "allowed_peers": [
    {
      "id": "peer0000000000000000000000000000000000000000000000000000000000009",
      "label": "Future-Peer",
      "permissions": {
        "desktop_view": true,
        "input_control": false,
        "future_scope": "figma"
      },
      "future_peer_field": true
    }
  ],
  "saved_forwards": [
    {
      "id": "fwd-future-1",
      "label": "Future Forward",
      "target_host_id": "host0000000000000000000000000000000000000000000000000000000000009",
      "target_host_label": "Future-Host",
      "is_reverse": false,
      "local_bind": "127.0.0.1",
      "local_port": 9000,
      "remote_host": "127.0.0.1",
      "remote_port": 9000,
      "auto_start": false,
      "future_forward_option": "v3"
    }
  ]
}"#,
    );

    let loaded = DeskAppConfig::load_or_default(&cfg_path);
    assert_eq!(loaded.schema_version, 3);
    assert_eq!(loaded.device_name, "Future-Client");
    assert_eq!(loaded.quality_preset, QualityPreset::CodingSharp);
    assert_eq!(
        loaded.extra_fields.get("future_top_level"),
        Some(&serde_json::json!({"mode": "experimental", "weights": [1, 2, 3]}))
    );
    assert_eq!(
        loaded.allowed_peers[0]
            .permissions_extra_fields
            .get("future_scope"),
        Some(&serde_json::json!("figma"))
    );
    assert_eq!(
        loaded.allowed_peers[0]
            .extra_fields
            .get("future_peer_field"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        loaded.saved_forwards[0]
            .extra_fields
            .get("future_forward_option"),
        Some(&serde_json::json!("v3"))
    );
    assert_eq!(
        loaded.permissions_for_peer(
            "peer0000000000000000000000000000000000000000000000000000000000009"
        ),
        PeerPermissions {
            desktop_view: true,
            input_control: false,
            ..deny_all_permissions()
        }
    );

    loaded
        .save_to(&cfg_path)
        .expect("save future schema config");
    let raw = fs::read_to_string(&cfg_path).expect("read future schema config");
    let saved: serde_json::Value = serde_json::from_str(&raw).expect("valid JSON");
    assert_eq!(saved["schema_version"], serde_json::json!(3));
    assert_eq!(
        saved["future_top_level"],
        serde_json::json!({"mode": "experimental", "weights": [1, 2, 3]})
    );
    assert_eq!(
        saved["allowed_peers"][0]["permissions"]["future_scope"],
        serde_json::json!("figma")
    );
    assert_eq!(
        saved["allowed_peers"][0]["future_peer_field"],
        serde_json::json!(true)
    );
    assert_eq!(
        saved["saved_forwards"][0]["future_forward_option"],
        serde_json::json!("v3")
    );

    let reloaded = DeskAppConfig::load_or_default(&cfg_path);
    assert_eq!(reloaded.schema_version, 3);
    assert_eq!(loaded.extra_fields, reloaded.extra_fields);
    assert_eq!(loaded.allowed_peers, reloaded.allowed_peers);
    assert_eq!(loaded.saved_forwards, reloaded.saved_forwards);
    println!(
        "UX03_EVIDENCE future_schema=schema_version:3_preserved_no_downgrade unknown_fields=preserved_bytes={}",
        raw.len()
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn legacy_plaintext_token_without_device_key_is_not_persisted_but_urls_and_peers_survive() {
    let dir = unique_temp_dir("no-device-key");
    let cfg_path = write_fixture(
        &dir,
        "legacy-no-key.json",
        &format!(
            r#"{{
  "device_name": "Legacy-No-Key",
  "relay_url": "{PRIMARY_RELAY}",
  "backup_relay_urls": ["{BACKUP1_RELAY}"],
  "relay_token": "{PRIMARY_TOKEN}",
  "quality_preset": "Smooth",
  "target_fps": 90,
  "modifier_map": "Native",
  "saved_forwards": [
    {{
      "id": "fwd-legacy-1",
      "label": "Legacy Forward",
      "target_host_id": "host0000000000000000000000000000000000000000000000000000000000001",
      "target_host_label": "Legacy-Host",
      "is_reverse": false,
      "local_bind": "127.0.0.1",
      "local_port": 3000,
      "remote_host": "127.0.0.1",
      "remote_port": 8080,
      "auto_start": true
    }}
  ],
  "allowed_peers": [
    {{
      "id": "peer0000000000000000000000000000000000000000000000000000000000001",
      "label": "Legacy-Peer",
      "permissions": {{
        "desktop_view": true,
        "input_control": false
      }}
    }}
  ]
}}"#
        ),
    );

    let loaded = DeskAppConfig::load_or_default(&cfg_path);
    assert_eq!(loaded.relay_token, PRIMARY_TOKEN);
    loaded
        .save_to(&cfg_path)
        .expect("save config without device key");

    let raw = fs::read_to_string(&cfg_path).expect("read saved config");
    assert!(!raw.contains(PRIMARY_TOKEN));
    assert!(!raw.contains("\"relay_token\""));
    assert!(!dir.join("relay-creds.sealed").exists());
    assert!(raw.contains(PRIMARY_RELAY));
    assert!(raw.contains(BACKUP1_RELAY));
    assert!(raw.contains("\"fwd-legacy-1\""));
    assert!(raw.contains("\"peer0000000000000000000000000000000000000000000000000000000000001\""));

    let reloaded = DeskAppConfig::load_or_default(&cfg_path);
    assert!(reloaded.relay_token.is_empty());
    assert_eq!(reloaded.relay_url, PRIMARY_RELAY);
    assert_eq!(reloaded.backup_relay_urls, vec![BACKUP1_RELAY.to_string()]);
    assert_eq!(reloaded.quality_preset, QualityPreset::Smooth);
    assert_eq!(reloaded.target_fps, 90);
    assert_eq!(reloaded.saved_forwards[0].id, "fwd-legacy-1");
    assert_eq!(
        reloaded.permissions_for_peer(
            "peer0000000000000000000000000000000000000000000000000000000000001"
        ),
        PeerPermissions {
            desktop_view: true,
            input_control: false,
            ..deny_all_permissions()
        }
    );
    // Guard against using a real wall-clock-dependent value as a fixture constant.
    assert!(now_unix_secs() > 1_700_000_000);
    println!(
        "UX03_EVIDENCE no_device_key=tokens_dropped_from_json:true urls_preserved:2 forwards_preserved:1 permissions_preserved:true"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn invalid_permissions_and_duplicate_keys_fail_closed() {
    let dir = unique_temp_dir("invalid-shapes");
    let cfg_path = dir.join("app-config.json");

    let peer_config = |permissions_json: &str| {
        format!(
            r#"{{
  "device_name": "Legacy-Invalid",
  "relay_url": "{PRIMARY_RELAY}",
  "allowed_peers": [
    {{
      "id": "peer0000000000000000000000000000000000000000000000000000000000004",
      "label": "Invalid-Peer",
      "permissions": {permissions_json}
    }}
  ]
}}"#
        )
    };

    let malformed_permissions = [
        ("null", "null"),
        ("string", r#""not-an-object""#),
        ("array", "[]"),
        ("wrong_field_type", r#"{"input_control":"yes"}"#),
        (
            "duplicate_known_key",
            r#"{"desktop_view":true,"input_control":false,"input_control":true}"#,
        ),
        (
            "duplicate_unknown_key",
            r#"{"desktop_view":true,"future_scope":"a","future_scope":"b"}"#,
        ),
    ];
    assert_eq!(malformed_permissions.len(), 6);
    for (label, permissions_json) in malformed_permissions {
        let raw = peer_config(permissions_json);
        let err = serde_json::from_str::<DeskAppConfig>(&raw)
            .expect_err(&format!("{label} must fail closed"))
            .to_string();
        assert!(
            err.contains("permissions")
                || err.contains("invalid type")
                || err.contains("duplicate field"),
            "{label} unexpected error: {err}"
        );
        fs::write(&cfg_path, &raw).expect("write malformed fixture");
        let loaded = DeskAppConfig::load_or_default(&cfg_path);
        assert!(
            loaded.allowed_peers.is_empty(),
            "{label} must not grant a default-permission peer"
        );
        assert_ne!(loaded.device_name, "Legacy-Invalid");
    }

    let duplicate_top_level = format!(
        r#"{{"device_name":"Legacy-Invalid","relay_url":"{PRIMARY_RELAY}","device_name":"Other"}}"#
    );
    let duplicate_top_err = serde_json::from_str::<DeskAppConfig>(&duplicate_top_level)
        .expect_err("duplicate top-level key must fail closed")
        .to_string();
    assert!(
        duplicate_top_err.contains("duplicate field"),
        "unexpected duplicate top-level error: {duplicate_top_err}"
    );

    let duplicate_permissions_member = r#"{
  "device_name": "Legacy-Invalid",
  "allowed_peers": [
    {
      "id": "peer0000000000000000000000000000000000000000000000000000000000004",
      "label": "Duplicate-Permissions",
      "permissions": {},
      "permissions": {}
    }
  ]
}"#;
    let duplicate_member_err = serde_json::from_str::<DeskAppConfig>(duplicate_permissions_member)
        .expect_err("duplicate peer permissions member must fail closed")
        .to_string();
    assert!(
        duplicate_member_err.contains("duplicate field"),
        "unexpected duplicate peer permissions error: {duplicate_member_err}"
    );

    // Missing `permissions` fails closed to deny-all and round-trips stably.
    let missing_permissions = format!(
        r#"{{
  "device_name": "Legacy-Missing-Permissions",
  "relay_url": "{PRIMARY_RELAY}",
  "allowed_peers": [
    {{
      "id": "peer0000000000000000000000000000000000000000000000000000000000004",
      "label": "Missing-Permissions"
    }}
  ]
}}"#
    );
    let parsed: DeskAppConfig =
        serde_json::from_str(&missing_permissions).expect("missing permissions remains accepted");
    assert_eq!(parsed.allowed_peers[0].permissions, deny_all_permissions());
    let reserialized =
        serde_json::to_string(&parsed).expect("serialize missing-permissions config");
    let reparsed: DeskAppConfig =
        serde_json::from_str(&reserialized).expect("reparse missing-permissions config");
    assert_eq!(
        reparsed.allowed_peers[0].permissions,
        deny_all_permissions()
    );
    assert_eq!(reparsed.allowed_peers[0].id, parsed.allowed_peers[0].id);

    println!(
        "UX03_EVIDENCE invalid_config_fail_closed=permissions_null:err,permissions_type:err,permissions_duplicate_known:err,permissions_duplicate_unknown:err,duplicate_top_level:err,duplicate_peer_permissions_member:err missing_permissions_default_roundtrip=true"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn extra_fields_known_key_collisions_are_skipped_on_serialize() {
    let dir = unique_temp_dir("extra-collisions");
    let cfg_path = dir.join("app-config.json");

    let mut peer_extra = ExtraConfigFields::new();
    peer_extra.insert("id".to_string(), serde_json::json!("collision-peer"));
    peer_extra.insert("label".to_string(), serde_json::json!("Collision-Peer"));
    peer_extra.insert(
        "permissions".to_string(),
        serde_json::json!({"input_control": false}),
    );
    peer_extra.insert("future_peer".to_string(), serde_json::json!("kept"));
    let mut permissions_extra = ExtraConfigFields::new();
    permissions_extra.insert("desktop_view".to_string(), serde_json::json!(false));
    permissions_extra.insert("future_scope".to_string(), serde_json::json!("kept"));

    let mut config = DeskAppConfig {
        device_name: "Legacy-Collision".to_string(),
        relay_url: PRIMARY_RELAY.to_string(),
        allow_relay_fallback: true,
        ..Default::default()
    };
    config.extra_fields.insert(
        "relay_url".to_string(),
        serde_json::json!("https://collision.example/"),
    );
    config.extra_fields.insert(
        "relay_token".to_string(),
        serde_json::json!("placeholder-collision-token"),
    );
    config.extra_fields.insert(
        "device_name".to_string(),
        serde_json::json!("Collision-Name"),
    );
    config
        .extra_fields
        .insert("future_top".to_string(), serde_json::json!({"kept": true}));
    config.allowed_peers.push(PeerEntry {
        id: "peer0000000000000000000000000000000000000000000000000000000000005".to_string(),
        label: "Primary-Peer".to_string(),
        permissions: PeerPermissions::default(),
        expires_at_unix: None,
        bound_nic_mac: None,
        granted_at_unix: None,
        extra_fields: peer_extra,
        permissions_extra_fields: permissions_extra,
    });

    let mut override_extra = ExtraConfigFields::new();
    override_extra.insert("target_fps".to_string(), serde_json::json!(15));
    override_extra.insert("future_override".to_string(), serde_json::json!("kept"));
    let mut host_extra = ExtraConfigFields::new();
    host_extra.insert("id".to_string(), serde_json::json!("collision-host"));
    host_extra.insert(
        "direct_addr".to_string(),
        serde_json::json!("198.51.100.99:1"),
    );
    host_extra.insert("future_host".to_string(), serde_json::json!("kept"));
    config.saved_hosts.push(SavedHost {
        id: "host0000000000000000000000000000000000000000000000000000000000001".to_string(),
        label: "Host".to_string(),
        direct_addr: "192.0.2.10:443".to_string(),
        mac_address: String::new(),
        last_connected_at: Some(1_700_000_000),
        last_os: "Windows".to_string(),
        viewer_overrides: PerHostViewerOverrides {
            target_fps: Some(60),
            extra_fields: override_extra,
            ..Default::default()
        },
        agent_discovery_enabled: true,
        extra_fields: host_extra,
    });

    let mut forward_extra = ExtraConfigFields::new();
    forward_extra.insert("local_port".to_string(), serde_json::json!(9999));
    forward_extra.insert("future_forward".to_string(), serde_json::json!("kept"));
    config.saved_forwards.push(SavedForwardTemplate {
        id: "fwd-1".to_string(),
        label: "Forward".to_string(),
        target_host_id: "host0000000000000000000000000000000000000000000000000000000000001"
            .to_string(),
        target_host_label: "Host".to_string(),
        is_reverse: false,
        local_bind: "127.0.0.1".to_string(),
        local_port: 3000,
        remote_host: "127.0.0.1".to_string(),
        remote_port: 8080,
        auto_start: true,
        extra_fields: forward_extra,
    });

    config.privacy_screensaver.mode = "text".to_string();
    config
        .privacy_screensaver
        .extra_fields
        .insert("mode".to_string(), serde_json::json!("color"));
    config
        .privacy_screensaver
        .extra_fields
        .insert("future_screen".to_string(), serde_json::json!(true));
    config
        .agent_hub
        .extra_fields
        .insert("enabled".to_string(), serde_json::json!(false));
    config
        .agent_hub
        .extra_fields
        .insert("future_hub".to_string(), serde_json::json!("kept"));

    let raw = serde_json::to_string(&config).expect("serialize with known-key collisions");
    serde_json::from_str::<UniqueJson>(&raw)
        .expect("serialized JSON must not contain duplicate object keys");
    assert_eq!(raw.matches("\"relay_url\"").count(), 1);
    assert!(!raw.contains("collision.example"));
    assert!(!raw.contains("placeholder-collision-token"));
    assert!(!raw.contains("\"relay_token\""));

    let decoded: DeskAppConfig =
        serde_json::from_str(&raw).expect("collision-safe config self-deserializes");
    assert_eq!(decoded.relay_url, config.relay_url);
    assert_eq!(decoded.device_name, config.device_name);
    assert!(!decoded.extra_fields.contains_key("relay_url"));
    assert!(!decoded.extra_fields.contains_key("relay_token"));
    assert_eq!(
        decoded.extra_fields.get("future_top"),
        Some(&serde_json::json!({"kept": true}))
    );
    let peer = &decoded.allowed_peers[0];
    assert_eq!(peer.id, config.allowed_peers[0].id);
    assert_eq!(peer.permissions, PeerPermissions::default());
    assert!(!peer.permissions_extra_fields.contains_key("desktop_view"));
    assert_eq!(
        peer.permissions_extra_fields.get("future_scope"),
        Some(&serde_json::json!("kept"))
    );
    assert_eq!(
        peer.extra_fields.get("future_peer"),
        Some(&serde_json::json!("kept"))
    );
    let host = &decoded.saved_hosts[0];
    assert_eq!(host.id, config.saved_hosts[0].id);
    assert_eq!(host.direct_addr, config.saved_hosts[0].direct_addr);
    assert_eq!(host.viewer_overrides.target_fps, Some(60));
    assert!(!host
        .viewer_overrides
        .extra_fields
        .contains_key("target_fps"));
    assert_eq!(
        host.viewer_overrides.extra_fields.get("future_override"),
        Some(&serde_json::json!("kept"))
    );
    assert_eq!(
        host.extra_fields.get("future_host"),
        Some(&serde_json::json!("kept"))
    );
    assert_eq!(decoded.saved_forwards[0].local_port, 3000);
    assert_eq!(
        decoded.saved_forwards[0].extra_fields.get("future_forward"),
        Some(&serde_json::json!("kept"))
    );
    assert_eq!(decoded.privacy_screensaver.mode, "text");
    assert!(!decoded
        .privacy_screensaver
        .extra_fields
        .contains_key("mode"));
    assert_eq!(
        decoded
            .privacy_screensaver
            .extra_fields
            .get("future_screen"),
        Some(&serde_json::json!(true))
    );
    assert!(decoded.agent_hub.enabled);
    assert!(!decoded.agent_hub.extra_fields.contains_key("enabled"));
    assert_eq!(
        decoded.agent_hub.extra_fields.get("future_hub"),
        Some(&serde_json::json!("kept"))
    );

    decoded
        .save_to(&cfg_path)
        .expect("save collision-safe config through production path");
    let reloaded = DeskAppConfig::load_or_default(&cfg_path);
    assert_eq!(reloaded.relay_url, config.relay_url);
    assert_eq!(reloaded.device_name, config.device_name);
    assert_eq!(reloaded.allowed_peers, decoded.allowed_peers);
    assert_eq!(reloaded.saved_hosts, decoded.saved_hosts);
    assert_eq!(reloaded.saved_forwards, decoded.saved_forwards);
    assert_eq!(reloaded.privacy_screensaver, decoded.privacy_screensaver);
    assert_eq!(reloaded.agent_hub, decoded.agent_hub);
    assert_eq!(reloaded.extra_fields, decoded.extra_fields);

    println!(
        "UX03_EVIDENCE extra_known_key_collisions=skipped_on_serialize(top_level:relay_url+relay_token+device_name,peer:id+label+permissions,permissions:desktop_view,override:target_fps,host:id+direct_addr,forward:local_port,screensaver:mode,agent_hub:enabled) no_duplicate_keys=true save_reload_self_read=true"
    );

    let _ = fs::remove_dir_all(&dir);
}
