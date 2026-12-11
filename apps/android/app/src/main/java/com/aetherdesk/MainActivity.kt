package com.aetherdesk

import android.app.Activity
import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.material3.Scaffold
import androidx.compose.runtime.Composable
import androidx.compose.runtime.SideEffect
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.unit.dp
import androidx.core.view.WindowCompat
import com.aetherdesk.data.AetherAppState
import com.aetherdesk.data.MainTab
import com.aetherdesk.theme.AetherDeskTheme
import com.aetherdesk.theme.LocalAetherColors
import com.aetherdesk.ui.DevicesScreen
import com.aetherdesk.ui.FloatingGlassBottomDock
import com.aetherdesk.ui.FloatingToastHost
import com.aetherdesk.ui.HostSafetyOrbOverlay
import com.aetherdesk.ui.RemoteDesktopScreen
import com.aetherdesk.ui.SettingsScreen
import com.aetherdesk.ui.WorkspaceScreen

class MainActivity : ComponentActivity() {
    private lateinit var appState: AetherAppState

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        appState = AetherAppState(applicationContext)
        handleIncomingIntent(intent)
        appState.probeAllDevices()

        setContent {
            AetherDeskTheme(themeMode = appState.prefs.resolvedTheme()) {
                AetherMobileRoot(appState)
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handleIncomingIntent(intent)
    }

    private fun handleIncomingIntent(intent: Intent?) {
        val data = intent?.dataString ?: return
        if (data.startsWith("aether://pair", ignoreCase = true) ||
            data.startsWith("aether://connect", ignoreCase = true)
        ) {
            appState.importPairUri(data, connectImmediately = data.startsWith("aether://connect", ignoreCase = true))
        }
    }

    override fun onDestroy() {
        super.onDestroy()
        if (isFinishing) {
            appState.dispose()
        }
    }
}

@Composable
private fun AetherMobileRoot(state: AetherAppState) {
    val c = LocalAetherColors.current
    val viewer = state.activeViewer
    val view = LocalView.current
    val darkBars = viewer != null || c.isDark
    SideEffect {
        val window = (view.context as? Activity)?.window ?: return@SideEffect
        val controller = WindowCompat.getInsetsController(window, view)
        controller.isAppearanceLightStatusBars = !darkBars
        controller.isAppearanceLightNavigationBars = !darkBars
    }

    Box(modifier = Modifier.fillMaxSize()) {
        if (viewer != null) {
            RemoteDesktopScreen(state = state, viewer = viewer)
        } else {
            val ambientBrush = if (c.isDark) {
                Brush.verticalGradient(
                    colors = listOf(Color(0xFF0E1629), c.bgCanvas, Color(0xFF070B12)),
                )
            } else {
                Brush.verticalGradient(
                    colors = listOf(Color(0xFFEAF1FC), c.bgCanvas, Color(0xFFF6F8FC)),
                )
            }

            Scaffold(
                modifier = Modifier.fillMaxSize().background(ambientBrush),
                containerColor = Color.Transparent,
            ) { innerPadding ->
                Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .padding(top = innerPadding.calculateTopPadding()),
                ) {
                    when (state.activeTab) {
                        MainTab.DEVICES -> DevicesScreen(state = state, bottomPadding = innerPadding)
                        MainTab.WORKSPACE -> WorkspaceScreen(state = state, bottomPadding = innerPadding)
                        MainTab.SETTINGS -> SettingsScreen(state = state, bottomPadding = innerPadding)
                    }

                    FloatingGlassBottomDock(
                        activeTab = state.activeTab,
                        onSelect = { tab ->
                            state.activeTab = tab
                            if (tab == MainTab.DEVICES) {
                                state.selectedDeviceDetailId = null
                            }
                        },
                        modifier = Modifier
                            .align(Alignment.BottomCenter)
                            .navigationBarsPadding()
                            .padding(bottom = 14.dp),
                    )
                }
            }
        }

        // Local-Only Host Safety Floating Orb (auto-shows when PC controls this phone)
        HostSafetyOrbOverlay(state = state)

        // Top Floating Toast Overlay (never shifts layout)
        FloatingToastHost(
            toasts = state.toasts,
            modifier = Modifier
                .align(Alignment.TopCenter)
                .statusBarsPadding()
                .padding(top = 12.dp),
        )
    }
}
