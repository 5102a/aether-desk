import { parsePairUri } from "@aetherdesk/core";
import { type BarcodeScanningResult, CameraView, useCameraPermissions } from "expo-camera";
import { Alert, Button, Card, Chip } from "heroui-native";
import { CameraIcon, FlashlightIcon, QrCodeIcon, XIcon } from "phosphor-react-native";
import { useEffect, useRef, useState } from "react";
import { Linking, Modal, StatusBar, StyleSheet, Text, View } from "react-native";
import { useSafeAreaInsets } from "react-native-safe-area-context";
import { useMobileTheme } from "../theme/useMobileTheme";

interface QrCameraScannerModalProps {
  visible: boolean;
  onClose: () => void;
  onShowMyCard: () => void;
  onScannedUri: (uri: string) => void;
}

/**
 * Full-screen immersive camera QR scanner backed by `expo-camera` (CameraX + ML Kit on Android,
 * AVFoundation/Vision on iOS) with HeroUI Native controls and safe-area edge-to-edge layout.
 */
export function QrCameraScannerModal({
  visible,
  onClose,
  onShowMyCard,
  onScannedUri,
}: QrCameraScannerModalProps) {
  const { palette } = useMobileTheme();
  const insets = useSafeAreaInsets();
  const [permission, requestPermission] = useCameraPermissions();
  const [torchOn, setTorchOn] = useState(false);
  const [scanError, setScanError] = useState<string | null>(null);
  const scanLockRef = useRef(false);
  const unlockTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    if (!visible) {
      setTorchOn(false);
      setScanError(null);
      scanLockRef.current = false;
      if (unlockTimerRef.current) {
        clearTimeout(unlockTimerRef.current);
        unlockTimerRef.current = null;
      }
      return;
    }

    if (permission && !permission.granted && permission.canAskAgain) {
      void requestPermission();
    }
  }, [visible, permission, requestPermission]);

  useEffect(() => {
    return () => {
      if (unlockTimerRef.current) {
        clearTimeout(unlockTimerRef.current);
      }
    };
  }, []);

  const handleBarcodeScanned = (result: BarcodeScanningResult) => {
    if (scanLockRef.current) return;
    const raw = (result.data ?? "").trim();
    if (!raw) return;

    try {
      parsePairUri(raw);
      scanLockRef.current = true;
      setScanError(null);
      setTorchOn(false);
      onScannedUri(raw);
    } catch {
      scanLockRef.current = true;
      setScanError("未识别为 AetherDesk 配对码，请对准以 aether:// 开头的设备二维码");
      if (unlockTimerRef.current) {
        clearTimeout(unlockTimerRef.current);
      }
      unlockTimerRef.current = setTimeout(() => {
        scanLockRef.current = false;
        setScanError(null);
      }, 2200);
    }
  };

  return (
    <Modal
      visible={visible}
      animationType="slide"
      presentationStyle="fullScreen"
      statusBarTranslucent
      onRequestClose={onClose}
    >
      <StatusBar barStyle="light-content" />
      <View className="flex-1 bg-[#070B14]">
        {permission?.granted ? (
          <>
            <CameraView
              style={StyleSheet.absoluteFill}
              facing="back"
              enableTorch={torchOn}
              barcodeScannerSettings={{ barcodeTypes: ["qr"] }}
              onBarcodeScanned={handleBarcodeScanned}
            />

            {/* Top Safe-Area Header Overlay */}
            <View
              style={{ paddingTop: Math.max(insets.top, 16) + 8 }}
              className="flex-row items-center justify-between bg-[#070B14]/70 px-[16px] pb-[14px]"
            >
              <View className="flex-1 pr-[12px]">
                <Text className="text-[16px] font-semibold text-white">扫描设备二维码</Text>
                <Text className="mt-[2px] text-[11.5px] text-slate-300">
                  对准 PC 或其他设备的 AetherDesk 配对二维码自动添加
                </Text>
              </View>
              <Button
                isIconOnly
                size="sm"
                variant="secondary"
                aria-label="关闭相机扫码"
                onPress={onClose}
                className="h-[36px] w-[36px] rounded-[10px] border border-white/15 bg-white/12"
              >
                <XIcon size={17} weight="regular" color="#FFFFFF" />
              </Button>
            </View>

            {/* Centered Viewfinder Frame */}
            <View className="flex-1 items-center justify-center px-[24px]">
              <View className="h-[244px] w-[244px] items-center justify-center rounded-[22px] border border-white/25 bg-transparent">
                <View className="border-ad-accent-cyan absolute top-[-2px] left-[-2px] h-[30px] w-[30px] rounded-tl-[20px] border-t-[3px] border-l-[3px]" />
                <View className="border-ad-accent-cyan absolute top-[-2px] right-[-2px] h-[30px] w-[30px] rounded-tr-[20px] border-t-[3px] border-r-[3px]" />
                <View className="border-ad-accent-cyan absolute bottom-[-2px] left-[-2px] h-[30px] w-[30px] rounded-bl-[20px] border-b-[3px] border-l-[3px]" />
                <View className="border-ad-accent-cyan absolute right-[-2px] bottom-[-2px] h-[30px] w-[30px] rounded-br-[20px] border-r-[3px] border-b-[3px]" />
              </View>

              <View className="mt-[18px] w-full items-center justify-center">
                <Chip
                  size="sm"
                  variant="soft"
                  className="self-center border border-white/15 bg-[#0A1020]/75 px-[12px]"
                >
                  <Chip.Label className="text-center text-[11.5px] text-slate-200">
                    支持 aether://connect 零信任公钥自动配对
                  </Chip.Label>
                </Chip>
              </View>

              {scanError ? (
                <Alert
                  status="warning"
                  className="mt-[12px] w-full max-w-[320px] rounded-[12px] px-[12px] py-[10px]"
                >
                  <Alert.Content>
                    <Alert.Description className="text-[11.5px]">{scanError}</Alert.Description>
                  </Alert.Content>
                </Alert>
              ) : null}
            </View>

            {/* Bottom Safe-Area Controls */}
            <View
              style={{ paddingBottom: Math.max(insets.bottom, 20) + 12 }}
              className="flex-row items-center justify-center gap-[12px] bg-[#070B14]/75 px-[16px] pt-[14px]"
            >
              <Button
                size="md"
                variant={torchOn ? "primary" : "secondary"}
                onPress={() => setTorchOn((prev) => !prev)}
                className="h-[44px] flex-1 flex-row items-center justify-center gap-[6px] rounded-[11px]"
              >
                <FlashlightIcon
                  size={16}
                  weight="regular"
                  color={torchOn ? "#FFFFFF" : palette.accentCyan}
                />
                <Button.Label>{torchOn ? "关闭手电筒" : "手电筒"}</Button.Label>
              </Button>
              <Button
                size="md"
                variant="secondary"
                onPress={onShowMyCard}
                className="h-[44px] flex-1 flex-row items-center justify-center gap-[6px] rounded-[11px]"
              >
                <QrCodeIcon size={16} weight="regular" color={palette.accentCyan} />
                <Button.Label>本机名片码</Button.Label>
              </Button>
            </View>
          </>
        ) : (
          <View
            style={{
              paddingTop: Math.max(insets.top, 16) + 12,
              paddingBottom: Math.max(insets.bottom, 20) + 12,
            }}
            className="flex-1 justify-between px-[18px]"
          >
            <View className="flex-row items-center justify-between">
              <Text className="text-[16px] font-semibold text-white">相机扫码配对</Text>
              <Button
                isIconOnly
                size="sm"
                variant="secondary"
                aria-label="关闭相机扫码"
                onPress={onClose}
                className="h-[36px] w-[36px] rounded-[10px]"
              >
                <XIcon size={17} weight="regular" color="#FFFFFF" />
              </Button>
            </View>

            <Card className="gap-[14px] rounded-[18px] border border-white/12 bg-[#11192B] p-[18px]">
              <View className="flex-row items-center gap-[10px]">
                <View className="bg-ad-accent/20 h-[42px] w-[42px] items-center justify-center rounded-[12px]">
                  <CameraIcon size={20} weight="regular" color={palette.accentCyan} />
                </View>
                <View className="flex-1">
                  <Text className="text-[14.5px] font-semibold text-white">需要授予相机权限</Text>
                  <Text className="mt-[2px] text-[12px] text-slate-300">
                    仅用于实时识别设备配对二维码，不开启麦克风或录制视频。
                  </Text>
                </View>
              </View>

              <Button
                size="lg"
                variant="primary"
                onPress={() => {
                  if (permission && !permission.canAskAgain) {
                    void Linking.openSettings();
                  } else {
                    void requestPermission();
                  }
                }}
                className="h-[48px] w-full flex-row items-center justify-center gap-[6px] rounded-[11px]"
              >
                <CameraIcon size={17} weight="regular" color="#FFFFFF" />
                <Button.Label>
                  {permission && !permission.canAskAgain
                    ? "前往系统设置开启相机"
                    : "授权并打开相机"}
                </Button.Label>
              </Button>

              <Button
                size="md"
                variant="secondary"
                onPress={onShowMyCard}
                className="h-[44px] w-full flex-row items-center justify-center gap-[6px] rounded-[10px]"
              >
                <QrCodeIcon size={16} weight="regular" color={palette.accentCyan} />
                <Button.Label>返回查看本机名片 / 粘贴链接</Button.Label>
              </Button>
            </Card>

            <View />
          </View>
        )}
      </View>
    </Modal>
  );
}
