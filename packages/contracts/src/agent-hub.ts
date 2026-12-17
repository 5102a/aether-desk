import { z } from "zod";
import { LocalAgentConfigSchema } from "./config";

export const A2aTaskStateSchema = z.enum([
  "submitted",
  "working",
  "input-required",
  "completed",
  "failed",
  "canceled",
]);
export type A2aTaskState = z.infer<typeof A2aTaskStateSchema>;

export const AgentCardSchema = z.object({
  id: z.string().min(1),
  name: z.string().min(1),
  description: z.string().default(""),
  skills: z.array(z.string()).default([]),
  streaming: z.boolean().default(true),
  host_endpoint_id: z.string().optional(),
  host_device_name: z.string().optional(),
});
export type AgentCard = z.infer<typeof AgentCardSchema>;

export const RemotePeerCatalogSchema = z.object({
  endpoint_id: z.string().min(1),
  device_name: z.string(),
  os: z.string().default("unknown"),
  online: z.boolean().default(false),
  rtt_ms: z.number().nullable().optional(),
  agents: z.array(AgentCardSchema).default([]),
  last_synced_unix: z.number().int().nonnegative().optional(),
});
export type RemotePeerCatalog = z.infer<typeof RemotePeerCatalogSchema>;

export const HubTaskSummarySchema = z.object({
  task_id: z.string().min(1),
  agent_id: z.string().min(1),
  target_peer_id: z.string().nullable().optional(),
  target_device_name: z.string().default("Local"),
  state: A2aTaskStateSchema,
  prompt_preview: z.string().default(""),
  output_preview: z.string().default(""),
  created_unix_secs: z.number().int().nonnegative(),
  updated_unix_secs: z.number().int().nonnegative(),
});
export type HubTaskSummary = z.infer<typeof HubTaskSummarySchema>;

export const AgentHubSnapshotSchema = z.object({
  enabled: z.boolean(),
  local_endpoint_id: z.string(),
  local_device_name: z.string(),
  gateway_url: z.string().nullable().optional(),
  local_agents: z.array(LocalAgentConfigSchema).default([]),
  remote_peers: z.array(RemotePeerCatalogSchema).default([]),
  recent_tasks: z.array(HubTaskSummarySchema).default([]),
});
export type AgentHubSnapshot = z.infer<typeof AgentHubSnapshotSchema>;

/** Zero-trust Human-in-the-Loop approval card contract for AI-native actions. */
export const ToolApprovalRiskSchema = z.enum(["low", "medium", "high", "critical"]);
export type ToolApprovalRisk = z.infer<typeof ToolApprovalRiskSchema>;

export const ToolApprovalRequestSchema = z.object({
  request_id: z.string().min(1),
  task_id: z.string().min(1),
  agent_id: z.string().min(1),
  source_device_name: z.string().min(1),
  target_device_name: z.string().min(1),
  action_kind: z.enum([
    "shell_exec",
    "file_write",
    "remote_power",
    "privacy_override",
    "agent_dispatch",
    "port_forward",
  ]),
  title: z.string().min(1),
  summary: z.string(),
  command_preview: z.string().optional(),
  risk: ToolApprovalRiskSchema,
  requested_at_unix: z.number().int().nonnegative(),
  status: z.enum(["pending", "approved", "denied", "expired"]).default("pending"),
});
export type ToolApprovalRequest = z.infer<typeof ToolApprovalRequestSchema>;
