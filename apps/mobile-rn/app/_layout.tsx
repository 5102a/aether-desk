import "../global.css";
import { useAetherStore } from "@aetherdesk/core";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { Tabs } from "expo-router";
import { HeroUINativeProvider } from "heroui-native";
import { GearSixIcon, MonitorIcon, RobotIcon, StackIcon } from "phosphor-react-native";
import { StatusBar } from "react-native";
import { GestureHandlerRootView } from "react-native-gesture-handler";
import { SafeAreaProvider, useSafeAreaInsets } from "react-native-safe-area-context";
import { useMobileTheme, useMobileThemeSync } from "../src/theme/useMobileTheme";

const queryClient = new QueryClient();

function MobileTabNavigator() {
  useMobileThemeSync();
  const { isDark, palette } = useMobileTheme();
  const insets = useSafeAreaInsets();
  const bottomInset = Math.max(insets.bottom, 10);
  const tabBarBg = isDark ? "#0D1322" : "#FFFFFF";
  const activeTint = isDark ? palette.accentCyan : palette.accent;

  const pendingCount = useAetherStore(
    (s) => s.pendingApprovals.filter((a) => a.status === "pending").length,
  );
  const sessionCount = useAetherStore((s) => s.suspendedSessions.length);

  return (
    <>
      <StatusBar barStyle={isDark ? "light-content" : "dark-content"} />
      <Tabs
        screenOptions={{
          headerShown: false,
          sceneStyle: {
            backgroundColor: palette.bg,
          },
          tabBarStyle: {
            backgroundColor: tabBarBg,
            borderTopColor: palette.border,
            borderTopWidth: 1,
            height: 58 + bottomInset,
            paddingTop: 6,
            paddingBottom: bottomInset,
          },
          tabBarActiveTintColor: activeTint,
          tabBarInactiveTintColor: palette.muted,
          tabBarLabelStyle: {
            fontSize: 11,
            fontWeight: "500",
            marginTop: 2,
          },
          tabBarBadgeStyle: {
            fontSize: 10,
            fontWeight: "600",
            minWidth: 16,
            height: 16,
            lineHeight: 15,
            top: -2,
          },
        }}
      >
        <Tabs.Screen
          name="index"
          options={{
            title: "连接",
            tabBarIcon: ({ color }) => (
              <MonitorIcon
                size={19}
                weight="regular"
                color={typeof color === "string" ? color : palette.muted}
              />
            ),
          }}
        />
        <Tabs.Screen
          name="agents"
          options={{
            title: "Agent",
            tabBarBadge: pendingCount > 0 ? pendingCount : undefined,
            tabBarIcon: ({ color }) => (
              <RobotIcon
                size={19}
                weight="regular"
                color={typeof color === "string" ? color : palette.muted}
              />
            ),
          }}
        />
        <Tabs.Screen
          name="sessions"
          options={{
            title: "会话舱",
            tabBarBadge: sessionCount > 0 ? sessionCount : undefined,
            tabBarIcon: ({ color }) => (
              <StackIcon
                size={19}
                weight="regular"
                color={typeof color === "string" ? color : palette.muted}
              />
            ),
          }}
        />
        <Tabs.Screen
          name="settings"
          options={{
            title: "设置",
            tabBarIcon: ({ color }) => (
              <GearSixIcon
                size={19}
                weight="regular"
                color={typeof color === "string" ? color : palette.muted}
              />
            ),
          }}
        />
      </Tabs>
    </>
  );
}

export default function RootLayout() {
  return (
    <GestureHandlerRootView style={{ flex: 1 }}>
      <SafeAreaProvider>
        <QueryClientProvider client={queryClient}>
          <HeroUINativeProvider>
            <MobileTabNavigator />
          </HeroUINativeProvider>
        </QueryClientProvider>
      </SafeAreaProvider>
    </GestureHandlerRootView>
  );
}
