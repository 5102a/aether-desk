import { z } from "zod";
import {
  BitDepthSchema,
  ChromaSubsamplingSchema,
  PathModeSchema,
  VideoCodecSchema,
  VideoDeliveryModeSchema,
} from "./config";

export const HostStatusSchema = z.discriminatedUnion("state", [
  z.object({ state: z.literal("stopped") }),
  z.object({ state: z.literal("starting") }),
  z.object({
    state: z.literal("listening"),
    relay_online: z.boolean(),
    direct_addrs: z.array(z.string()),
  }),
  z.object({
    state: z.literal("connected"),
    peer_id: z.string(),
    client_name: z.string(),
    client_os: z.string(),
    input_control: z.boolean().optional(),
    path_mode: PathModeSchema,
    delivery_mode: VideoDeliveryModeSchema,
  }),
  z.object({
    state: z.literal("error"),
    message: z.string(),
  }),
]);
export type HostStatus = z.infer<typeof HostStatusSchema>;

export const DisplayDescriptorSchema = z.object({
  id: z.number().int().nonnegative(),
  name: z.string(),
  width: z.number().int().positive(),
  height: z.number().int().positive(),
  is_primary: z.boolean().default(false),
});
export type DisplayDescriptor = z.infer<typeof DisplayDescriptorSchema>;

export const ViewerSessionInfoSchema = z.object({
  host_name: z.string(),
  desktop_access: z
    .object({
      input_control: z.boolean(),
      audio: z.boolean(),
      clipboard: z.boolean(),
      privacy_screen: z.boolean(),
    })
    .nullish(),
  host_id: z.string(),
  codec: VideoCodecSchema,
  bit_depth: BitDepthSchema,
  chroma: ChromaSubsamplingSchema,
  still_rgb_enabled: z.boolean(),
  display_width: z.number().int().positive(),
  display_height: z.number().int().positive(),
  displays: z.array(DisplayDescriptorSchema).default([]),
});
export type ViewerSessionInfo = z.infer<typeof ViewerSessionInfoSchema>;

export const ViewerLiveTelemetrySchema = z.object({
  path_mode: PathModeSchema,
  delivery_mode: VideoDeliveryModeSchema,
  rtt_ms: z.number().nonnegative(),
  fps: z.number().nonnegative(),
  bitrate_kbps: z.number().nonnegative(),
  decode_ms: z.number().nonnegative(),
  packet_loss_pct: z.number().min(0).max(100),
  fec_recoveries: z.number().int().nonnegative(),
  still_frames: z.number().int().nonnegative(),
});
export type ViewerLiveTelemetry = z.infer<typeof ViewerLiveTelemetrySchema>;

export const PairInviteSchema = z.object({
  endpoint_id: z.string().regex(/^[0-9a-fA-F]{64}$/, "EndpointId must be 64-char hex Ed25519 key"),
  label: z.string().default(""),
  direct_addr: z.string().default(""),
  relay_url: z.string().default(""),
  mac_address: z.string().default(""),
});
export type PairInvite = z.infer<typeof PairInviteSchema>;
