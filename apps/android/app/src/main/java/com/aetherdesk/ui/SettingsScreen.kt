package com.aetherdesk.ui

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.media.projection.MediaProjectionManager
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.aetherdesk.data.AetherAppState
import com.aetherdesk.data.QualityOption
import com.aetherdesk.data.ToastTone
import com.aetherdesk.data.TouchInputMode
import com.aetherdesk.ffi.sdkVersion
import com.aetherdesk.host.AetherAccessibilityService
import com.aetherdesk.host.AetherHostProjectionService
import com.aetherdesk.theme.AetherMonoFont
import com.aetherdesk.theme.AetherSpacing
import com.aetherdesk.theme.AetherWeights
import com.aetherdesk.theme.LocalAetherColors
import com.aetherdesk.theme.PhIcon
import com.aetherdesk.theme.PhosphorIcon
import com.aetherdesk.theme.ThemeMode

@Composable
fun SettingsScreen(
    state: AetherAppState,
    bottomPadding: PaddingValues,
) {
    val c = LocalAetherColors.current
    val context = LocalContext.current
    val prefs = state.prefs
    val hostUi = state.hostUiState

    val projectionLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.StartActivityForResult(),
    ) { res ->
        val data = res.data
        if (res.resultCode == Activity.RESULT_OK && data != null) {
            state.onProjectionGranted(res.resultCode, data)
        } else {
            state.showToast("未授予屏幕共享权限", ToastTone.WARNING)
        }
    }

    LaunchedEffect(Unit) {
        state.refreshHostPermissionsState()
    }

    var deviceNameDraft by remember(prefs.deviceName) { mutableStateOf(prefs.deviceName) }
    var relayUrlDraft by remember(prefs.defaultRelayUrl) { mutableStateOf(prefs.defaultRelayUrl) }
    var relayTokenDraft by remember(prefs.defaultRelayToken) { mutableStateOf(prefs.defaultRelayToken) }
    var showQrShareDialog by remember { mutableStateOf(false) }

    val fieldColors = OutlinedTextFieldDefaults.colors(
        focusedBorderColor = c.accent,
        unfocusedBorderColor = c.borderHairline,
        focusedTextColor = c.textPrimary,
        unfocusedTextColor = c.textPrimary,
        focusedLabelColor = c.accent,
        unfocusedLabelColor = c.textSecondary,
    )

    LazyColumn(
        modifier = Modifier.fillMaxSize(),
        contentPadding = PaddingValues(
            start = 16.dp,
            end = 16.dp,
            top = 12.dp,
            bottom = bottomPadding.calculateBottomPadding() + 92.dp,
        ),
        verticalArrangement = Arrangement.spacedBy(AetherSpacing.BentoGrid),
    ) {
        item {
            Text(
                text = "设置",
                color = c.textPrimary,
                fontSize = 22.sp,
                fontWeight = AetherWeights.SemiBold,
                modifier = Modifier.padding(vertical = 4.dp),
            )
        }

        // Section 0: Mobile Host Mode (Allow Windows / Mac to control this Android phone)
        item {
            GlassBentoCard(modifier = Modifier.fillMaxWidth(), padding = AetherSpacing.CardPadLg, elevated = true) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    SectionHeader("本机被控（电脑控制此手机）", PhIcon.RADIO)
                    Switch(
                        checked = hostUi.running,
                        onCheckedChange = { on ->
                            state.updatePrefs { it.copy(autoStartHost = on) }
                            if (on) state.startMobileHost() else state.stopMobileHost()
                        },
                    )
                }
                Spacer(Modifier.height(6.dp))
                Text(
                    text = hostUi.statusMessage,
                    color = if (hostUi.running) c.success else c.textSecondary,
                    fontSize = 12.5.sp,
                )
                Spacer(Modifier.height(10.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    StatusPill(
                        text = if (hostUi.projectionActive) "屏幕共享已授权" else "未授屏幕共享",
                        tint = if (hostUi.projectionActive) c.success else c.warning,
                        bg = if (hostUi.projectionActive) c.successSoft else c.warningSoft,
                    )
                    val accessibilityOn by AetherAccessibilityService.connectedState.collectAsState()
                    StatusPill(
                        text = if (accessibilityOn) "远程触控已开启" else "未开无障碍触控",
                        tint = if (accessibilityOn) c.success else c.warning,
                        bg = if (accessibilityOn) c.successSoft else c.warningSoft,
                    )
                }
                Spacer(Modifier.height(12.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                    PrimaryGlassButton(
                        text = "授权屏幕共享",
                        icon = PhIcon.MONITOR,
                        modifier = Modifier.weight(1f),
                        onClick = {
                            val mgr = context.getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
                            projectionLauncher.launch(AetherHostProjectionService.consentIntent(mgr))
                        },
                    )
                    SecondaryGlassButton(
                        text = "无障碍触控",
                        icon = PhIcon.SLIDERS,
                        modifier = Modifier.weight(1f),
                        onClick = {
                            context.startActivity(
                                Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                            )
                        },
                    )
                }
                Spacer(Modifier.height(12.dp))
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text("被控时显示安全小浮窗", color = c.textPrimary, fontSize = 13.sp, fontWeight = AetherWeights.Medium)
                        Text("仅本机可点，支持吸边半隐藏与一键强制断开", color = c.textSecondary, fontSize = 11.5.sp)
                    }
                    Switch(
                        checked = prefs.showHostFloatingOrb,
                        onCheckedChange = { on -> state.updatePrefs { it.copy(showHostFloatingOrb = on) } },
                    )
                }
                Spacer(Modifier.height(8.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                    SecondaryGlassButton(
                        text = "出示本机二维码",
                        icon = PhIcon.QR_CODE,
                        modifier = Modifier.weight(1f),
                        onClick = { showQrShareDialog = true },
                    )
                    SecondaryGlassButton(
                        text = if (hostUi.previewOrb) "关闭浮窗预览" else "预览安全浮窗",
                        icon = PhIcon.SHIELD,
                        modifier = Modifier.weight(1f),
                        onClick = { state.setHostOrbPreview(!hostUi.previewOrb) },
                    )
                }
            }
        }

        item {
            GlassBentoCard(modifier = Modifier.fillMaxWidth(), padding = AetherSpacing.CardPadLg) {
                SectionHeader("允许连接本机的设备", PhIcon.SHIELD)
                Text(
                    "请核对完整设备 ID。配对后对方可以查看本机屏幕并操作本机，直至解除配对。仍需系统共享与无障碍权限。保存设备不会授权反向连接。",
                    color = c.textSecondary, fontSize = 12.sp,
                )
                val paired = state.allowedPeerIds()
                val saved = state.devices.map { it.id.trim().lowercase() }
                if (hostUi.running) {
                    Text("新增配对请先关闭被控。解除配对会断开该设备，名单清空时停止被控。", color = c.warning, fontSize = 12.sp)
                }
                if (paired.isEmpty() && saved.isEmpty()) {
                    Text("请先在设备页添加对方，再回来确认配对。", color = c.textSecondary, fontSize = 12.sp)
                }
                (paired + saved).distinct().forEach { id ->
                    val trusted = id in paired
                    Spacer(Modifier.height(10.dp))
                    Text(id, fontFamily = AetherMonoFont, color = c.textPrimary, fontSize = 12.sp)
                    SecondaryGlassButton(
                        text = if (trusted) "解除配对" else "确认配对",
                        enabled = trusted || !hostUi.running,
                        onClick = { state.setHostPairing(id, !trusted) },
                    )
                }
            }
        }

        // Section 1: Local Mobile Identity (for desktop trust allowlist)
        item {
            GlassBentoCard(modifier = Modifier.fillMaxWidth(), padding = AetherSpacing.CardPadLg) {
                SectionHeader("本机身份（用于电脑端加信任）", PhIcon.SHIELD)
                Spacer(Modifier.height(10.dp))
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(10.dp))
                        .background(c.bgInput)
                        .clickable { state.copyToClipboard("本机设备 ID", state.localEndpointId) }
                        .padding(horizontal = 12.dp, vertical = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Text(
                        text = state.localEndpointId,
                        color = c.textPrimary,
                        fontSize = 11.5.sp,
                        fontFamily = AetherMonoFont,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    PhosphorIcon(PhIcon.COPY, tint = c.accent, size = 16.dp)
                }
                Spacer(Modifier.height(10.dp))
                OutlinedTextField(
                    value = deviceNameDraft,
                    onValueChange = { deviceNameDraft = it },
                    label = { Text("本机显示名称", fontSize = 12.sp) },
                    singleLine = true,
                    colors = fieldColors,
                    modifier = Modifier.fillMaxWidth(),
                )
                Spacer(Modifier.height(10.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    SecondaryGlassButton("保存名称", PhIcon.CHECK_CIRCLE, modifier = Modifier.weight(1f)) {
                        state.updatePrefs { it.copy(deviceName = deviceNameDraft.trim().ifEmpty { "Android 手机" }) }
                    }
                    SecondaryGlassButton("复制共享链接", PhIcon.LINK, modifier = Modifier.weight(1f)) {
                        val uri = state.core.buildShareUri(prefs.defaultRelayUrl, prefs.defaultRelayToken, false)
                        state.copyToClipboard("共享连接 URL", uri)
                    }
                }
            }
        }

        // Section 2: Viewer Control Defaults
        item {
            GlassBentoCard(modifier = Modifier.fillMaxWidth(), padding = AetherSpacing.CardPadLg) {
                SectionHeader("控制端默认设置", PhIcon.MONITOR)
                Spacer(Modifier.height(12.dp))

                Text("默认画质", color = c.textSecondary, fontSize = 12.sp)
                Spacer(Modifier.height(6.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                    QualityOption.entries.forEach { opt ->
                        OptionChip(
                            label = opt.label,
                            selected = prefs.defaultQuality == opt.key,
                            modifier = Modifier.weight(1f),
                            onClick = { state.updatePrefs { it.copy(defaultQuality = opt.key) } },
                        )
                    }
                }

                Spacer(Modifier.height(12.dp))
                Text("默认帧率", color = c.textSecondary, fontSize = 12.sp)
                Spacer(Modifier.height(6.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                    listOf(30, 60).forEach { fps ->
                        OptionChip(
                            label = "$fps FPS",
                            selected = prefs.defaultFps == fps,
                            modifier = Modifier.weight(1f),
                            onClick = { state.updatePrefs { it.copy(defaultFps = fps) } },
                        )
                    }
                }

                Spacer(Modifier.height(12.dp))
                Text("默认触控方式", color = c.textSecondary, fontSize = 12.sp)
                Spacer(Modifier.height(6.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                    TouchInputMode.entries.forEach { mode ->
                        val key = if (mode == TouchInputMode.DIRECT) "direct" else "trackpad"
                        OptionChip(
                            label = mode.label,
                            selected = prefs.resolvedTouchMode() == mode,
                            modifier = Modifier.weight(1f),
                            onClick = { state.updatePrefs { it.copy(touchMode = key) } },
                        )
                    }
                }

                Spacer(Modifier.height(12.dp))
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Column {
                        Text("右下角实时数据面板", color = c.textPrimary, fontSize = 14.sp, fontWeight = AetherWeights.Medium)
                        Text("远程控制时显示延迟、帧率与码率", color = c.textSecondary, fontSize = 12.sp)
                    }
                    Switch(
                        checked = prefs.showTelemetryOverlay,
                        onCheckedChange = { checked -> state.updatePrefs { it.copy(showTelemetryOverlay = checked) } },
                    )
                }
            }
        }

        // Section 3: Network & Private Relay
        item {
            GlassBentoCard(modifier = Modifier.fillMaxWidth(), padding = AetherSpacing.CardPadLg) {
                SectionHeader("网络与自定义中继", PhIcon.GLOBE)
                Spacer(Modifier.height(10.dp))
                OutlinedTextField(
                    value = relayUrlDraft,
                    onValueChange = { relayUrlDraft = it; relayTokenDraft = "" },
                    label = { Text("默认中继 URL（可选）", fontSize = 12.sp) },
                    singleLine = true,
                    colors = fieldColors,
                    modifier = Modifier.fillMaxWidth(),
                )
                Spacer(Modifier.height(8.dp))
                OutlinedTextField(
                    value = relayTokenDraft,
                    onValueChange = { relayTokenDraft = it },
                    label = { Text("中继令牌（重启后需重输）", fontSize = 12.sp) },
                    visualTransformation = androidx.compose.ui.text.input.PasswordVisualTransformation(),
                    singleLine = true,
                    colors = fieldColors,
                    modifier = Modifier.fillMaxWidth(),
                )
                Spacer(Modifier.height(10.dp))
                PrimaryGlassButton(
                    text = "保存网络设置",
                    icon = PhIcon.CHECK_CIRCLE,
                    modifier = Modifier.fillMaxWidth(),
                    onClick = {
                        state.updatePrefs {
                            it.copy(
                                defaultRelayUrl = relayUrlDraft.trim(),
                                defaultRelayToken = relayTokenDraft.trim(),
                            )
                        }
                    },
                )
            }
        }

        // Section 4: Appearance & About
        item {
            GlassBentoCard(modifier = Modifier.fillMaxWidth(), padding = AetherSpacing.CardPadLg) {
                SectionHeader("外观主题", PhIcon.SPARKLES)
                Spacer(Modifier.height(10.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                    ThemeMode.entries.forEach { mode ->
                        OptionChip(
                            label = mode.label,
                            selected = prefs.resolvedTheme() == mode,
                            modifier = Modifier.weight(1f),
                            onClick = { state.updatePrefs { it.copy(themeMode = mode.name) } },
                        )
                    }
                }
                Spacer(Modifier.height(12.dp))
                Text(
                    text = "AetherDesk Mobile · ${sdkVersion()}",
                    color = c.textTertiary,
                    fontSize = 11.5.sp,
                    fontFamily = AetherMonoFont,
                )
            }
        }
    }

    if (showQrShareDialog) {
        QrShareDialog(
            state = state,
            onDismiss = { showQrShareDialog = false },
        )
    }
}

@Composable
private fun SectionHeader(title: String, icon: PhIcon) {
    val c = LocalAetherColors.current
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        PhosphorIcon(icon, tint = c.accent, size = 17.dp)
        Text(title, color = c.textPrimary, fontSize = 15.sp, fontWeight = AetherWeights.SemiBold)
    }
}

@Composable
private fun OptionChip(
    label: String,
    selected: Boolean,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    val c = LocalAetherColors.current
    Surface(
        modifier = modifier.clip(RoundedCornerShape(10.dp)).clickable(onClick = onClick),
        shape = RoundedCornerShape(10.dp),
        color = if (selected) c.accentSoft else c.bgInput,
        border = BorderStroke(1.dp, if (selected) c.accent.copy(alpha = 0.5f) else c.borderHairline),
    ) {
        Text(
            text = label,
            color = if (selected) c.accent else c.textSecondary,
            fontSize = 12.5.sp,
            fontWeight = if (selected) AetherWeights.SemiBold else AetherWeights.Medium,
            modifier = Modifier.padding(horizontal = 10.dp, vertical = 10.dp),
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}
