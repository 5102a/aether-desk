import { type PairInvite, PairInviteSchema } from "@aetherdesk/contracts";

/**
 * Parse an `aether://connect?id=<64-hex>&name=...&addr=...&relay=...&mac=...` invite link.
 */
export function parsePairUri(raw: string): PairInvite {
  const trimmed = raw.trim();
  if (!trimmed.toLowerCase().startsWith("aether://")) {
    throw new Error("Invalid AetherDesk invite URI: must start with aether://");
  }

  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    throw new Error("Malformed aether:// invite URI");
  }

  const params = parsed.searchParams;
  const endpointId =
    params.get("id") ??
    params.get("endpoint") ??
    params.get("peer") ??
    (parsed.pathname.replace(/^\/+/, "") || "");

  return PairInviteSchema.parse({
    endpoint_id: endpointId.trim(),
    label: (params.get("name") ?? params.get("label") ?? "").trim(),
    direct_addr: (params.get("addr") ?? params.get("direct") ?? "").trim(),
    relay_url: (params.get("relay") ?? "").trim(),
    mac_address: (params.get("mac") ?? "").trim(),
  });
}

/**
 * Serialize a validated `PairInvite` into a shareable `aether://connect?...` URI.
 */
export function buildPairUri(invite: PairInvite): string {
  const validated = PairInviteSchema.parse(invite);
  const params = new URLSearchParams();
  params.set("id", validated.endpoint_id);
  if (validated.label) params.set("name", validated.label);
  if (validated.direct_addr) params.set("addr", validated.direct_addr);
  if (validated.relay_url) params.set("relay", validated.relay_url);
  if (validated.mac_address) params.set("mac", validated.mac_address);
  return `aether://connect?${params.toString()}`;
}

export function compactEndpointId(id: string): string {
  const clean = id.trim();
  if (clean.length <= 14) return clean;
  return `${clean.slice(0, 8)}…${clean.slice(-4)}`;
}
