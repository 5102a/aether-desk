import { readFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import type { AgentHubDescriptor } from "./types.js";

/**
 * Resolve the platform-standard path of AetherDesk's local A2A Gateway descriptor
 * (`agent-hub.json`, mode 0600 on Unix).
 *
 * Honors `AETHER_HUB_DESCRIPTOR` when explicitly set.
 */
export function defaultDescriptorPath(
  platform: NodeJS.Platform = process.platform,
  env: NodeJS.ProcessEnv = process.env,
  homeDir: string = os.homedir(),
): string {
  const override = env.AETHER_HUB_DESCRIPTOR?.trim();
  if (override) {
    return override;
  }
  if (platform === "win32") {
    const appData = env.APPDATA?.trim() || path.join(homeDir, "AppData", "Roaming");
    return path.join(appData, "AetherDesk", "agent-hub.json");
  }
  if (platform === "darwin") {
    return path.join(homeDir, "Library", "Application Support", "AetherDesk", "agent-hub.json");
  }
  const xdgConfig = env.XDG_CONFIG_HOME?.trim() || path.join(homeDir, ".config");
  return path.join(xdgConfig, "aether-desk", "agent-hub.json");
}

/**
 * Read and validate AetherDesk's local A2A Gateway descriptor (`agent-hub.json`).
 */
export async function loadGatewayDescriptor(
  descriptorPath: string = defaultDescriptorPath(),
): Promise<AgentHubDescriptor> {
  let raw: string;
  try {
    raw = await readFile(descriptorPath, "utf8");
  } catch (err) {
    throw new Error(
      `Unable to read AetherDesk Agent Hub descriptor at '${descriptorPath}'. ` +
        `Start AetherDesk GUI or 'aether-host daemon' first. (${String(err)})`,
    );
  }
  const parsed = JSON.parse(raw) as Partial<AgentHubDescriptor>;
  if (!parsed.base_url || !parsed.auth_token) {
    throw new Error(
      `Invalid AetherDesk Agent Hub descriptor at '${descriptorPath}': missing base_url or auth_token`,
    );
  }
  return {
    base_url: parsed.base_url.replace(/\/+$/, ""),
    auth_token: parsed.auth_token,
    endpoint_id: parsed.endpoint_id ?? "",
    device_name: parsed.device_name ?? "local",
    pid: parsed.pid,
    app_version: parsed.app_version,
    started_at_unix: parsed.started_at_unix,
  };
}
