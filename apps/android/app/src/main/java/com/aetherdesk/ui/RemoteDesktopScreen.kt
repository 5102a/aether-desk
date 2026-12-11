package com.aetherdesk.ui

import android.app.Activity
import android.content.pm.ActivityInfo
import android.view.SurfaceHolder
import android.view.SurfaceView
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.ui.platform.LocalContext
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import com.aetherdesk.data.ActiveViewerState
import com.aetherdesk.data.AetherAppState
import com.aetherdesk.data.QualityOption
import com.aetherdesk.data.TouchInputMode
import com.aetherdesk.data.formatDurationSec
import com.aetherdesk.ffi.mapTouchToRemotePoint
import com.aetherdesk.theme.AetherMonoFont
import com.aetherdesk.theme.AetherSpacing
import com.aetherdesk.theme.AetherWeights
import com.aetherdesk.theme.LocalAetherColors
import com.aetherdesk.theme.PhIcon
import com.aetherdesk.theme.PhosphorIcon
import kotlinx.coroutines.delay

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun RemoteDesktopScreen(
    state: AetherAppState,
    viewer: ActiveViewerState,
) {
    val c = LocalAetherColors.current
    val activity = LocalContext.current as? Activity
    var isLandscape by remember { mutableStateOf(false) }
    var viewportSize by remember { mutableStateOf(IntSize(1080, 1920)) }
    var showControlSheet by remember { mutableStateOf(false) }
    var showTextSendDialog by remember { mutableStateOf(false) }
    var elapsedSec by remember { mutableLongStateOf(0L) }

    LaunchedEffect(viewer.connectedAtMs) {
        while (true) {
            elapsedSec = (System.currentTimeMillis() - viewer.connectedAtMs) / 1000L
            delay(1000L)
        }
    }

    DisposableEffect(Unit) {
        onDispose {
            activity?.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
            state.videoDecoder.detachSurface()
        }
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(Color(0xFF05070D))
            .onSizeChanged { viewportSize = it }
            .pointerInput(viewer.touchMode, viewer.displayWidth, viewer.displayHeight, viewportSize) {
                detectTapGestures(
                    onTap = { offset ->
                        if (viewer.touchMode == TouchInputMode.DIRECT) {
                            val pt = mapTouchToRemotePoint(
                                touchX = offset.x,
                                touchY = offset.y,
                                viewportW = viewportSize.width.toFloat(),
                                viewportH = viewportSize.height.toFloat(),
                                videoW = viewer.displayWidth.toFloat(),
                                videoH = viewer.displayHeight.toFloat(),
                            )
                            state.sendMouseClick(pt.x, pt.y, "left")
                        } else {
                            state.sendMouseClick(viewer.cursorNormX, viewer.cursorNormY, "left")
                        }
                    },
                    onDoubleTap = { offset ->
                        val (tx, ty) = if (viewer.touchMode == TouchInputMode.DIRECT) {
                            val pt = mapTouchToRemotePoint(
                                offset.x, offset.y,
                                viewportSize.width.toFloat(), viewportSize.height.toFloat(),
                                viewer.displayWidth.toFloat(), viewer.displayHeight.toFloat(),
                            )
                            pt.x to pt.y
                        } else {
                            viewer.cursorNormX to viewer.cursorNormY
                        }
                        state.sendMouseClick(tx, ty, "left")
                        state.sendMouseClick(tx, ty, "left")
                    },
                    onLongPress = { offset ->
                        val (tx, ty) = if (viewer.touchMode == TouchInputMode.DIRECT) {
                            val pt = mapTouchToRemotePoint(
                                offset.x, offset.y,
                                viewportSize.width.toFloat(), viewportSize.height.toFloat(),
                                viewer.displayWidth.toFloat(), viewer.displayHeight.toFloat(),
                            )
                            pt.x to pt.y
                        } else {
                            viewer.cursorNormX to viewer.cursorNormY
                        }
                        state.sendMouseClick(tx, ty, "right")
                    },
                )
            }
            .pointerInput(viewer.touchMode, viewer.displayWidth, viewer.displayHeight, viewportSize) {
                detectDragGestures { change, dragAmount ->
                    change.consume()
                    val vw = viewportSize.width.coerceAtLeast(1).toFloat()
                    val vh = viewportSize.height.coerceAtLeast(1).toFloat()
                    if (viewer.touchMode == TouchInputMode.DIRECT) {
                        val pt = mapTouchToRemotePoint(
                            change.position.x, change.position.y,
                            vw, vh,
                            viewer.displayWidth.toFloat(), viewer.displayHeight.toFloat(),
                        )
                        state.sendPointerMove(pt.x, pt.y, dragAmount.x.toInt(), dragAmount.y.toInt())
                    } else {
                        val nx = (viewer.cursorNormX + dragAmount.x / vw).coerceIn(0f, 1f)
                        val ny = (viewer.cursorNormY + dragAmount.y / vh).coerceIn(0f, 1f)
                        state.sendPointerMove(nx, ny, dragAmount.x.toInt(), dragAmount.y.toInt())
                    }
                }
            },
    ) {
        // Aspect-ratio-preserving Hardware MediaCodec SurfaceView (zero stretch in portrait or landscape)
        BoxWithConstraints(
            modifier = Modifier.fillMaxSize(),
            contentAlignment = Alignment.Center,
        ) {
            val videoAspect = viewer.displayWidth.coerceAtLeast(1).toFloat() /
                viewer.displayHeight.coerceAtLeast(1).toFloat()
            val containerAspect = if (maxHeight.value > 0f) maxWidth.value / maxHeight.value else 1f
            val (surfaceW, surfaceH) = if (containerAspect > videoAspect) {
                (maxHeight * videoAspect) to maxHeight
            } else {
                maxWidth to (maxWidth / videoAspect)
            }

            AndroidView(
                modifier = Modifier.size(width = surfaceW, height = surfaceH),
                factory = { ctx ->
                    SurfaceView(ctx).apply {
                        holder.addCallback(object : SurfaceHolder.Callback {
                            override fun surfaceCreated(holder: SurfaceHolder) {
                                state.videoDecoder.attachSurface(
                                    holder.surface,
                                    viewer.displayWidth,
                                    viewer.displayHeight,
                                    viewer.codec,
                                )
                            }

                            override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
                                state.videoDecoder.attachSurface(
                                    holder.surface,
                                    viewer.displayWidth,
                                    viewer.displayHeight,
                                    viewer.codec,
                                )
                            }

                            override fun surfaceDestroyed(holder: SurfaceHolder) {
                                state.videoDecoder.detachSurface()
                            }
                        })
                    }
                },
            )
        }

        // Connecting Spinner Overlay
        if (viewer.connecting) {
            Box(
                modifier = Modifier.fillMaxSize().background(Color(0xB3070A12)),
                contentAlignment = Alignment.Center,
            ) {
                GlassBentoCard(padding = 22.dp, elevated = true) {
                    Column(horizontalAlignment = Alignment.CenterHorizontally) {
                        CircularProgressIndicator(color = c.accent, strokeWidth = 2.5.dp, modifier = Modifier.size(32.dp))
                        Spacer(Modifier.height(12.dp))
                        Text(
                            text = "正在连接 ${viewer.hostName}…",
                            color = c.textPrimary,
                            fontSize = 14.sp,
                            fontWeight = AetherWeights.SemiBold,
                        )
                        Spacer(Modifier.height(4.dp))
                        Text(
                            text = "建立加密 QUIC 隧道与硬件解码通道",
                            color = c.textSecondary,
                            fontSize = 12.sp,
                        )
                    }
                }
            }
        }

        // Top Floating Glass Control Island (Spatial Bento Glass E-style Mobile Pill)
        Row(
            modifier = Modifier
                .align(Alignment.TopCenter)
                .statusBarsPadding()
                .padding(horizontal = 12.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Surface(
                shape = RoundedCornerShape(999.dp),
                color = Color(0xCC111827),
                border = BorderStroke(1.dp, Color(0x2EFFFFFF)),
                shadowElevation = 10.dp,
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 12.dp, vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    PhosphorIcon(PhIcon.SHIELD, tint = c.success, size = 14.dp)
                    Text(
                        text = viewer.hostName.ifBlank { viewer.device.name },
                        color = Color(0xFFF1F5F9),
                        fontSize = 13.sp,
                        fontWeight = AetherWeights.SemiBold,
                    )
                    val rttText = viewer.telemetry?.let { "${it.rttMs.toInt()}ms" } ?: "--ms"
                    Text(
                        text = rttText,
                        color = c.accent,
                        fontSize = 11.5.sp,
                        fontFamily = AetherMonoFont,
                        fontWeight = AetherWeights.Medium,
                        modifier = Modifier.clickable { state.toggleViewerStatsOverlay() },
                    )
                    Box(
                        modifier = Modifier
                            .size(30.dp)
                            .clip(CircleShape)
                            .background(Color(0x22FFFFFF))
                            .clickable {
                                isLandscape = !isLandscape
                                activity?.requestedOrientation = if (isLandscape) {
                                    ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                                } else {
                                    ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
                                }
                            },
                        contentAlignment = Alignment.Center,
                    ) {
                        PhosphorIcon(PhIcon.MAXIMIZE, tint = Color.White, size = 14.dp)
                    }
                    Box(
                        modifier = Modifier
                            .size(30.dp)
                            .clip(CircleShape)
                            .background(Color(0x22FFFFFF))
                            .clickable { showControlSheet = true },
                        contentAlignment = Alignment.Center,
                    ) {
                        PhosphorIcon(PhIcon.SLIDERS, tint = Color.White, size = 15.dp)
                    }
                    Box(
                        modifier = Modifier
                            .size(30.dp)
                            .clip(CircleShape)
                            .background(Color(0x38F87171))
                            .clickable { state.disconnectRemoteDesktop() },
                        contentAlignment = Alignment.Center,
                    ) {
                        PhosphorIcon(PhIcon.CLOSE, tint = Color(0xFFFCA5A5), size = 15.dp)
                    }
                }
            }
        }

        // Bottom-Right Translucent Real-Time Telemetry Overlay (Non-interactive pass-through)
        if (viewer.showStatsOverlay && !viewer.connecting) {
            val t = viewer.telemetry
            val modeLabel = if (t?.pathMode == "p2p") "UDP P2P" else "Relay"
            val bitrateStr = t?.let {
                if (it.bitrateKbps >= 1000f) String.format("%.2f Mbps", it.bitrateKbps / 1000f)
                else String.format("%.0f Kbps", it.bitrateKbps)
            } ?: "--"

            Column(
                modifier = Modifier
                    .align(Alignment.BottomEnd)
                    .navigationBarsPadding()
                    .padding(end = 12.dp, bottom = if (viewer.showShortcutBar) 66.dp else 14.dp)
                    .clip(RoundedCornerShape(12.dp))
                    .background(c.hudBackdrop)
                    .border(1.dp, Color(0x22FFFFFF), RoundedCornerShape(12.dp))
                    .padding(horizontal = 10.dp, vertical = 8.dp),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                HudRow("时长", formatDurationSec(elapsedSec))
                HudRow("链路", modeLabel)
                HudRow("帧率", t?.let { String.format("%.1f fps", it.fps) } ?: "--")
                HudRow("码率", bitrateStr)
                HudRow("延迟", t?.let { String.format("%.1f ms", it.rttMs) } ?: "--")
                HudRow("丢包", t?.let { String.format("%.2f%%", it.packetLossPct) } ?: "0.00%")
                HudRow("画面", "${viewer.displayWidth}×${viewer.displayHeight} ${viewer.codec.uppercase()}")
            }
        }

        // Bottom-Left Badges (View-Only / Privacy Screen / Host Notice)
        Column(
            modifier = Modifier
                .align(Alignment.BottomStart)
                .navigationBarsPadding()
                .padding(start = 12.dp, bottom = if (viewer.showShortcutBar) 66.dp else 14.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            if (viewer.viewOnly) {
                StatusPill("只读观摩", c.warning, c.hudBackdrop, PhIcon.EYE_OFF)
            }
            if (viewer.privacyActive) {
                StatusPill("防窥屏已开启", c.accent, c.hudBackdrop, PhIcon.LOCK)
            }
            viewer.hostNotice?.let { notice ->
                StatusPill(notice, c.warning, c.hudBackdrop, PhIcon.WARNING_CIRCLE)
            }
        }

        // Bottom Virtual Shortcut Bar
        if (viewer.showShortcutBar) {
            Row(
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .fillMaxWidth()
                    .navigationBarsPadding()
                    .padding(horizontal = 10.dp, vertical = 8.dp)
                    .clip(RoundedCornerShape(14.dp))
                    .background(Color(0xD6101624))
                    .border(1.dp, Color(0x22FFFFFF), RoundedCornerShape(14.dp))
                    .horizontalScroll(rememberScrollState())
                    .padding(horizontal = 8.dp, vertical = 6.dp),
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                ShortcutKeyPill(
                    label = if (viewer.touchMode == TouchInputMode.TRACKPAD) "触控板" else "直触",
                    accent = true,
                    onClick = {
                        val next = if (viewer.touchMode == TouchInputMode.TRACKPAD) TouchInputMode.DIRECT else TouchInputMode.TRACKPAD
                        state.setViewerTouchMode(next)
                    },
                )
                ShortcutKeyPill("右键") {
                    state.sendMouseClick(viewer.cursorNormX, viewer.cursorNormY, "right")
                }
                ShortcutKeyPill("上滚") { state.sendMouseScroll(0f, 120f) }
                ShortcutKeyPill("下滚") { state.sendMouseScroll(0f, -120f) }
                ShortcutKeyPill("发文本") { showTextSendDialog = true }
                ShortcutKeyPill("Esc") { state.sendVirtualShortcut("esc") }
                ShortcutKeyPill("Tab") { state.sendVirtualShortcut("tab") }
                ShortcutKeyPill("Ctrl+C") { state.sendVirtualShortcut("ctrl_c") }
                ShortcutKeyPill("Ctrl+V") { state.sendVirtualShortcut("ctrl_v") }
                ShortcutKeyPill("Alt+Tab") { state.sendVirtualShortcut("alt_tab") }
                ShortcutKeyPill("Win+D") { state.sendVirtualShortcut("win_d") }
                ShortcutKeyPill("任务管理器") { state.sendSystemShortcut("task_mgr") }
            }
        }
    }

    // Control Center Bottom Sheet
    if (showControlSheet) {
        ModalBottomSheet(
            onDismissRequest = { showControlSheet = false },
            containerColor = c.bgCardElevated,
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 18.dp, vertical = 8.dp)
                    .navigationBarsPadding(),
                verticalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                Text("控制中心", color = c.textPrimary, fontSize = 17.sp, fontWeight = AetherWeights.SemiBold)

                // Multi-Display Switcher
                if (viewer.displays.isNotEmpty()) {
                    Text("屏幕切换", color = c.textSecondary, fontSize = 12.sp)
                    Row(
                        modifier = Modifier.horizontalScroll(rememberScrollState()),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        viewer.displays.forEachIndexed { idx, disp ->
                            val active = disp.displayId == viewer.activeDisplayId
                            ShortcutKeyPill(
                                label = "屏 ${idx + 1} (${disp.width}×${disp.height})",
                                accent = active,
                                onClick = { state.selectRemoteDisplay(disp.displayId) },
                            )
                        }
                    }
                }

                // Quality Preset
                Text("画质偏好", color = c.textSecondary, fontSize = 12.sp)
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    QualityOption.entries.forEach { opt ->
                        ShortcutKeyPill(
                            label = opt.label,
                            accent = viewer.qualityKey == opt.key,
                            onClick = { state.updateViewerQuality(opt.key, viewer.targetFps) },
                        )
                    }
                }

                // Toggles
                SheetToggleRow("实时数据面板", viewer.showStatsOverlay) { state.toggleViewerStatsOverlay() }
                SheetToggleRow("快捷操作栏", viewer.showShortcutBar) { state.toggleViewerShortcutBar() }
                SheetToggleRow("只读观摩模式", viewer.viewOnly) { state.toggleViewerViewOnly() }
                SheetToggleRow("远端防窥屏", viewer.privacyActive) { state.toggleViewerPrivacy() }

                // System Actions
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                    SecondaryGlassButton("锁屏", PhIcon.LOCK, modifier = Modifier.weight(1f)) {
                        state.sendRemotePower("lock")
                        showControlSheet = false
                    }
                    SecondaryGlassButton("Ctrl+Alt+Del", PhIcon.SHIELD, modifier = Modifier.weight(1f)) {
                        state.sendSystemShortcut("ctrl_alt_del")
                        showControlSheet = false
                    }
                }

                SecondaryGlassButton(
                    text = "断开远程控制",
                    icon = PhIcon.POWER,
                    tint = c.danger,
                    modifier = Modifier.fillMaxWidth(),
                    onClick = {
                        showControlSheet = false
                        state.disconnectRemoteDesktop()
                    },
                )
                Spacer(Modifier.height(10.dp))
            }
        }
    }

    if (showTextSendDialog) {
        var textToSend by remember { mutableStateOf("") }
        AlertDialog(
            onDismissRequest = { showTextSendDialog = false },
            containerColor = c.bgCardElevated,
            title = { Text("发送文本到远端剪贴板", color = c.textPrimary, fontSize = 16.sp, fontWeight = AetherWeights.SemiBold) },
            text = {
                OutlinedTextField(
                    value = textToSend,
                    onValueChange = { textToSend = it },
                    label = { Text("输入文本（远端按 Ctrl+V 粘贴）", fontSize = 12.sp) },
                    modifier = Modifier.fillMaxWidth(),
                )
            },
            confirmButton = {
                TextButton(onClick = {
                    state.sendClipboardToRemote(textToSend)
                    showTextSendDialog = false
                }) { Text("发送", color = c.accent, fontWeight = AetherWeights.SemiBold) }
            },
            dismissButton = {
                TextButton(onClick = { showTextSendDialog = false }) { Text("取消", color = c.textSecondary) }
            },
        )
    }
}

@Composable
private fun HudRow(label: String, value: String) {
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            text = label,
            color = Color(0xFF94A3B8),
            fontSize = 10.5.sp,
            lineHeight = 14.sp,
            fontFamily = AetherMonoFont,
        )
        Text(
            text = value,
            color = Color(0xFFF1F5F9),
            fontSize = 10.5.sp,
            lineHeight = 14.sp,
            fontFamily = AetherMonoFont,
            fontWeight = AetherWeights.Medium,
        )
    }
}

@Composable
private fun ShortcutKeyPill(
    label: String,
    accent: Boolean = false,
    onClick: () -> Unit,
) {
    val c = LocalAetherColors.current
    val bg = if (accent) c.accentSoft else Color(0x1FFFFFFF)
    val fg = if (accent) c.accent else Color(0xFFE2E8F0)
    Surface(
        modifier = Modifier.clip(RoundedCornerShape(8.dp)).clickable(onClick = onClick),
        shape = RoundedCornerShape(8.dp),
        color = bg,
        border = BorderStroke(1.dp, if (accent) c.accent.copy(alpha = 0.45f) else Color(0x26FFFFFF)),
    ) {
        Text(
            text = label,
            color = fg,
            fontSize = 12.sp,
            fontWeight = AetherWeights.Medium,
            modifier = Modifier.padding(horizontal = 10.dp, vertical = 7.dp),
        )
    }
}

@Composable
private fun SheetToggleRow(
    label: String,
    checked: Boolean,
    onToggle: () -> Unit,
) {
    val c = LocalAetherColors.current
    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        Text(label, color = c.textPrimary, fontSize = 14.sp, fontWeight = AetherWeights.Medium)
        Switch(checked = checked, onCheckedChange = { onToggle() })
    }
}
