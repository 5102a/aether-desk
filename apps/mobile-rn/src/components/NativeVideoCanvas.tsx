import type { TouchInputMode } from "@aetherdesk/core";
import {
  Platform,
  requireNativeComponent,
  type StyleProp,
  Text,
  UIManager,
  View,
  type ViewStyle,
} from "react-native";
import { getMobileNativeCapabilities } from "../native/AetherNativeBridge";

interface AetherVideoSurfaceNativeProps {
  touchMode: TouchInputMode;
  style?: StyleProp<ViewStyle>;
}

const HAS_NATIVE_SURFACE =
  Platform.OS === "android" && UIManager.getViewManagerConfig("AetherVideoSurfaceView") != null;

const NativeAetherVideoSurface = HAS_NATIVE_SURFACE
  ? requireNativeComponent<AetherVideoSurfaceNativeProps>("AetherVideoSurfaceView")
  : null;

interface NativeVideoCanvasProps {
  sessionHostName: string;
  touchMode?: TouchInputMode;
}

/**
 * Zero-copy native hardware decoder surface boundary.
 *
 * On Android, mounts `AetherVideoSurfaceView` backed directly by `:aether-client-sdk`'s
 * `HardwareVideoDecoder` (`MediaCodec -> SurfaceView`) and native `OnTouchListener` -> Rust QUIC
 * `AetherStreamSlot` (decoded frames and high-frequency touch events never traverse the JS thread).
 */
export function NativeVideoCanvas({
  sessionHostName,
  touchMode = "trackpad",
}: NativeVideoCanvasProps) {
  const caps = getMobileNativeCapabilities();

  if (NativeAetherVideoSurface) {
    return <NativeAetherVideoSurface touchMode={touchMode} style={{ flex: 1, width: "100%" }} />;
  }

  return (
    <View className="border-ad-border flex-1 items-center justify-center rounded-[18px] border bg-black/90 p-[18px]">
      <Text className="text-[14px] font-semibold text-white">{sessionHostName}</Text>
      <Text className="mt-[6px] text-[11px] font-medium text-sky-400">
        {caps.videoDecoderBackend} · Zero-Copy Native Hot-Path
      </Text>
    </View>
  );
}
