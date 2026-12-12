package com.aetherdesk.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.aetherdesk.data.AetherAppState
import com.aetherdesk.data.DeviceFilter
import com.aetherdesk.data.DeviceProbeSnapshot
import com.aetherdesk.data.SavedDevice
import com.aetherdesk.data.ToastTone
import com.aetherdesk.data.WorkspaceSubTab
import com.aetherdesk.data.shortDeviceId
import com.aetherdesk.theme.AetherMonoFont
import com.aetherdesk.theme.AetherSpacing
import com.aetherdesk.theme.AetherWeights
import com.aetherdesk.theme.LocalAetherColors
import com.aetherdesk.theme.PhIcon
import com.aetherdesk.theme.PhosphorIcon

@Composable
fun DevicesScreen(
    state: AetherAppState,
    bottomPadding: PaddingValues,
) {
    val detailId = state.selectedDeviceDetailId
    val detailDevice = detailId?.let { id ->
        state.devices.firstOrNull { it.id.equals(id, ignoreCase = true) }
    }

    if (detailDevice != null) {
        DeviceDetailScreen(
            state = state,
            device = detailDevice,
            bottomPadding = bottomPadding,
            onBack = { state.selectedDeviceDetailId = null },
        )
        return
    }

    val c = LocalAetherColors.current
    var showAddDialog by remember { mutableStateOf(false) }
    var showQrScanner by remember { mutableStateOf(false) }

    val filteredDevices = state.devices.filter { dev ->
        val snap = state.probeStates[dev.id.lowercase()]
        val connected = state.isDeviceConnected(dev.id)
        when (state.deviceFilter) {
            DeviceFilter.ALL -> true
            DeviceFilter.CONNECTED -> connected
            DeviceFilter.ONLINE -> connected || (snap?.online == true)
            DeviceFilter.HISTORY -> dev.lastConnectedAtMs > 0L && !connected
        }
    }

    val connectedCount = state.devices.count { state.isDeviceConnected(it.id) }
    val onlineCount = state.devices.count {
        state.isDeviceConnected(it.id) || state.probeStates[it.id.lowercase()]?.online == true
    }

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
        // Header Row
        item {
            Row(
                modifier = Modifier.fillMaxWidth().padding(vertical = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Column {
                    Text(
                        text = "设备",
                        color = c.textPrimary,
                        fontSize = 22.sp,
                        fontWeight = AetherWeights.SemiBold,
                        letterSpacing = (-0.4).sp,
                    )
                    Text(
                        text = "本机 ID ${state.shortLocalId} · 在线 $onlineCount / ${state.devices.size}",
                        color = c.textSecondary,
                        fontSize = 12.sp,
                        fontWeight = AetherWeights.Regular,
                        fontFamily = AetherMonoFont,
                    )
                }
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    CircleIconAction(
                        icon = PhIcon.SCAN,
                        onClick = { showQrScanner = true },
                    )
                    CircleIconAction(
                        icon = PhIcon.REFRESH,
                        onClick = {
                            state.probeAllDevices()
                            state.showToast("正在刷新设备状态", ToastTone.INFO)
                        },
                    )
                    CircleIconAction(
                        icon = PhIcon.PLUS,
                        tint = if (c.isDark) Color(0xFF06111F) else Color.White,
                        bg = c.accent,
                        onClick = { showAddDialog = true },
                    )
                }
            }
        }

        // Filter Pills Row
        item {
            Row(
                modifier = Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                DeviceFilter.entries.forEach { filter ->
                    val selected = state.deviceFilter == filter
                    val count = when (filter) {
                        DeviceFilter.ALL -> state.devices.size
                        DeviceFilter.CONNECTED -> connectedCount
                        DeviceFilter.ONLINE -> onlineCount
                        DeviceFilter.HISTORY -> state.devices.count { it.lastConnectedAtMs > 0L && !state.isDeviceConnected(it.id) }
                    }
                    val bg = if (selected) c.accentSoft else c.bgCard
                    val fg = if (selected) c.accent else c.textSecondary
                    val border = if (selected) c.accent.copy(alpha = 0.45f) else c.borderHairline
                    Surface(
                        modifier = Modifier
                            .clip(RoundedCornerShape(999.dp))
                            .clickable { state.deviceFilter = filter },
                        shape = RoundedCornerShape(999.dp),
                        color = bg,
                        border = BorderStroke(1.dp, border),
                    ) {
                        Text(
                            text = "${filter.label} ($count)",
                            color = fg,
                            fontSize = 12.sp,
                            fontWeight = AetherWeights.Medium,
                            modifier = Modifier.padding(horizontal = 12.dp, vertical = 7.dp),
                        )
                    }
                }
            }
        }

        // Empty State
        if (filteredDevices.isEmpty()) {
            item {
                GlassBentoCard(
                    modifier = Modifier.fillMaxWidth().padding(top = 8.dp),
                    padding = AetherSpacing.CardPadLg,
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(44.dp)
                                .clip(RoundedCornerShape(12.dp))
                                .background(c.accentSoft),
                            contentAlignment = Alignment.Center,
                        ) {
                            PhosphorIcon(PhIcon.DESKTOP, tint = c.accent, size = 22.dp)
                        }
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = if (state.devices.isEmpty()) "还没有添加电脑" else "该分类下暂无设备",
                                color = c.textPrimary,
                                fontSize = 15.sp,
                                fontWeight = AetherWeights.SemiBold,
                            )
                            Spacer(Modifier.height(3.dp))
                            Text(
                                text = if (state.devices.isEmpty()) {
                                    "粘贴电脑端的配对链接，或手动输入设备 ID 与局域网地址即可秒连。"
                                } else {
                                    "切换其他筛选条件，或点击右上角 + 添加新设备。"
                                },
                                color = c.textSecondary,
                                fontSize = 12.5.sp,
                                lineHeight = 18.sp,
                            )
                        }
                    }
                    if (state.devices.isEmpty()) {
                        Spacer(Modifier.height(14.dp))
                        PrimaryGlassButton(
                            text = "添加电脑",
                            icon = PhIcon.PLUS_CIRCLE,
                            modifier = Modifier.fillMaxWidth(),
                            onClick = { showAddDialog = true },
                        )
                    }
                }
            }
        } else {
            // Hero Card for the first / most recent device
            val hero = filteredDevices.first()
            item(key = "hero-${hero.id}") {
                DeviceHeroCard(
                    device = hero,
                    probe = state.probeStates[hero.id.lowercase()],
                    connected = state.isDeviceConnected(hero.id),
                    onClick = { state.selectedDeviceDetailId = hero.id },
                    onQuickConnect = { state.connectRemoteDesktop(hero) },
                )
            }

            // Remaining devices as clean Bento cards
            items(filteredDevices.drop(1), key = { it.id }) { dev ->
                DeviceListCard(
                    device = dev,
                    probe = state.probeStates[dev.id.lowercase()],
                    connected = state.isDeviceConnected(dev.id),
                    onClick = { state.selectedDeviceDetailId = dev.id },
                )
            }
        }
    }

    if (showQrScanner) {
        QrScannerDialog(
            onScanned = { raw ->
                showQrScanner = false
                if (state.importPairUri(raw, connectImmediately = true) == null) {
                    state.showToast("未识别到有效的 AetherDesk 共享链接", ToastTone.WARNING)
                }
            },
            onPasteClipboard = {
                val text = state.readClipboardText()
                if (text != null && state.importPairUri(text, connectImmediately = false) != null) {
                    showQrScanner = false
                } else {
                    state.showToast("剪贴板中没有有效的共享链接", ToastTone.WARNING)
                }
            },
            onDismiss = { showQrScanner = false },
        )
    }

    if (showAddDialog) {
        AddDeviceDialog(
            defaultRelayUrl = state.prefs.defaultRelayUrl,
            onDismiss = { showAddDialog = false },
            onRequestScan = {
                showAddDialog = false
                showQrScanner = true
            },
            onPasteClipboard = { state.readClipboardText() },
            onImportUri = { uri ->
                if (state.importPairUri(uri, connectImmediately = false) != null) {
                    showAddDialog = false
                } else {
                    state.showToast("共享链接格式无效", ToastTone.ERROR)
                }
            },
            onSaveManual = { dev ->
                if (state.upsertDevice(dev)) {
                    state.showToast("已添加设备 ${dev.name}", ToastTone.SUCCESS)
                    showAddDialog = false
                }
            },
        )
    }
}

@Composable
private fun DeviceHeroCard(
    device: SavedDevice,
    probe: DeviceProbeSnapshot?,
    connected: Boolean,
    onClick: () -> Unit,
    onQuickConnect: () -> Unit,
) {
    val c = LocalAetherColors.current
    val isOnline = connected || probe?.online == true
    val osIcon = if (device.osHint.contains("mac", ignoreCase = true)) PhIcon.LAPTOP else PhIcon.DESKTOP

    GlassBentoCard(
        modifier = Modifier.fillMaxWidth(),
        padding = AetherSpacing.CardPadLg,
        elevated = true,
        onClick = onClick,
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                modifier = Modifier.weight(1f),
            ) {
                Box(
                    modifier = Modifier
                        .size(44.dp)
                        .clip(RoundedCornerShape(12.dp))
                        .background(if (isOnline) c.accentSoft else c.bgInput)
                        .border(1.dp, c.borderHairline, RoundedCornerShape(12.dp)),
                    contentAlignment = Alignment.Center,
                ) {
                    PhosphorIcon(osIcon, tint = if (isOnline) c.accent else c.textSecondary, size = 22.dp)
                }
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = device.name,
                        color = c.textPrimary,
                        fontSize = 16.sp,
                        fontWeight = AetherWeights.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Spacer(Modifier.height(2.dp))
                    Text(
                        text = "${probe?.os?.ifBlank { device.osHint } ?: device.osHint} · ${shortDeviceId(device.id)}",
                        color = c.textSecondary,
                        fontSize = 12.sp,
                        fontFamily = AetherMonoFont,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
            PhosphorIcon(PhIcon.CARET_RIGHT, tint = c.textTertiary, size = 16.dp)
        }

        Spacer(Modifier.height(12.dp))

        Row(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            when {
                connected -> StatusPill("连接中", c.success, c.successSoft, PhIcon.CHECK_CIRCLE)
                probe?.probing == true -> StatusPill("检测中…", c.accent, c.accentSoft, PhIcon.REFRESH)
                probe?.online == true -> {
                    val pathText = if (probe.pathMode == "p2p") "直连 P2P" else "中继"
                    StatusPill(pathText, c.success, c.successSoft, PhIcon.WIFI)
                    if (probe.rttMs > 0f) {
                        StatusPill(
                            text = "${probe.rttMs.toInt()} ms",
                            tint = c.textPrimary,
                            bg = c.bgInput,
                            mono = true,
                        )
                    }
                }
                else -> StatusPill("离线 / 未响应", c.textSecondary, c.bgInput, PhIcon.CLOCK_HISTORY)
            }
            if (device.directAddr.isNotBlank()) {
                StatusPill(device.directAddr, c.textSecondary, c.bgInput, mono = true)
            }
        }

        Spacer(Modifier.height(14.dp))

        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(AetherSpacing.SiblingControls),
        ) {
            PrimaryGlassButton(
                text = "连接桌面",
                icon = PhIcon.MONITOR,
                modifier = Modifier.weight(1f),
                onClick = onQuickConnect,
            )
            SecondaryGlassButton(
                text = "进入详情",
                icon = PhIcon.SLIDERS,
                onClick = onClick,
            )
        }
    }
}

@Composable
private fun DeviceListCard(
    device: SavedDevice,
    probe: DeviceProbeSnapshot?,
    connected: Boolean,
    onClick: () -> Unit,
) {
    val c = LocalAetherColors.current
    val isOnline = connected || probe?.online == true
    val osIcon = if (device.osHint.contains("mac", ignoreCase = true)) PhIcon.LAPTOP else PhIcon.DESKTOP

    GlassBentoCard(
        modifier = Modifier.fillMaxWidth(),
        padding = AetherSpacing.CardPadSm,
        onClick = onClick,
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Box(
                modifier = Modifier
                    .size(40.dp)
                    .clip(RoundedCornerShape(10.dp))
                    .background(if (isOnline) c.accentSoft else c.bgInput),
                contentAlignment = Alignment.Center,
            ) {
                PhosphorIcon(osIcon, tint = if (isOnline) c.accent else c.textSecondary, size = 19.dp)
            }
            Column(modifier = Modifier.weight(1f)) {
                Text(
                    text = device.name,
                    color = c.textPrimary,
                    fontSize = 14.sp,
                    fontWeight = AetherWeights.SemiBold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Spacer(Modifier.height(2.dp))
                Text(
                    text = shortDeviceId(device.id),
                    color = c.textSecondary,
                    fontSize = 11.5.sp,
                    fontFamily = AetherMonoFont,
                )
            }
            if (connected) {
                StatusPill("连接中", c.success, c.successSoft)
            } else if (probe?.online == true) {
                StatusPill(
                    text = if (probe.rttMs > 0f) "${probe.rttMs.toInt()} ms" else "在线",
                    tint = c.success,
                    bg = c.successSoft,
                    mono = true,
                )
            } else {
                StatusPill("离线", c.textTertiary, c.bgInput)
            }
            PhosphorIcon(PhIcon.CARET_RIGHT, tint = c.textTertiary, size = 15.dp)
        }
    }
}

@Composable
private fun DeviceDetailScreen(
    state: AetherAppState,
    device: SavedDevice,
    bottomPadding: PaddingValues,
    onBack: () -> Unit,
) {
    val c = LocalAetherColors.current
    val probe = state.probeStates[device.id.lowercase()]
    val connected = state.isDeviceConnected(device.id)
    var showEditDialog by remember { mutableStateOf(false) }
    var pendingPowerAction by remember { mutableStateOf<Pair<String, String>?>(null) }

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
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    CircleIconAction(icon = PhIcon.ARROW_LEFT, onClick = onBack)
                    Column {
                        Text(
                            text = device.name,
                            color = c.textPrimary,
                            fontSize = 19.sp,
                            fontWeight = AetherWeights.SemiBold,
                        )
                        Text(
                            text = probe?.os?.ifBlank { device.osHint } ?: device.osHint,
                            color = c.textSecondary,
                            fontSize = 12.sp,
                        )
                    }
                }
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    CircleIconAction(icon = PhIcon.REFRESH, onClick = { state.probeDevice(device) })
                    CircleIconAction(icon = PhIcon.PENCIL, onClick = { showEditDialog = true })
                }
            }
        }

        // Connection Status Summary Card
        item {
            GlassBentoCard(modifier = Modifier.fillMaxWidth(), padding = AetherSpacing.CardPadLg, elevated = true) {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    when {
                        connected -> StatusPill("连接中", c.success, c.successSoft, PhIcon.CHECK_CIRCLE)
                        probe?.online == true -> {
                            val mode = if (probe.pathMode == "p2p") "局域网 / P2P 直连" else "中继在线"
                            StatusPill(mode, c.success, c.successSoft, PhIcon.WIFI)
                            if (probe.rttMs > 0f) {
                                StatusPill("${probe.rttMs.toInt()} ms", c.textPrimary, c.bgInput, mono = true)
                            }
                        }
                        probe?.probing == true -> StatusPill("正在探测…", c.accent, c.accentSoft, PhIcon.REFRESH)
                        else -> StatusPill("未在线", c.textSecondary, c.bgInput, PhIcon.CLOCK_HISTORY)
                    }
                }

                Spacer(Modifier.height(12.dp))

                Text("设备 ID", color = c.textTertiary, fontSize = 11.5.sp)
                Spacer(Modifier.height(4.dp))
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(10.dp))
                        .background(c.bgInput)
                        .clickable { state.copyToClipboard("设备 ID", device.id) }
                        .padding(horizontal = 12.dp, vertical = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Text(
                        text = device.id,
                        color = c.textPrimary,
                        fontSize = 12.sp,
                        fontFamily = AetherMonoFont,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    Spacer(Modifier.width(8.dp))
                    PhosphorIcon(PhIcon.COPY, tint = c.accent, size = 15.dp)
                }

                if (device.directAddr.isNotBlank()) {
                    Spacer(Modifier.height(8.dp))
                    Text(
                        text = "直连地址：${device.directAddr}",
                        color = c.textSecondary,
                        fontSize = 12.sp,
                        fontFamily = AetherMonoFont,
                    )
                }

                if (!probe?.lastError.isNullOrBlank() && probe?.online != true) {
                    Spacer(Modifier.height(8.dp))
                    Text(
                        text = "上次探测：${probe?.lastError}",
                        color = c.warning,
                        fontSize = 12.sp,
                    )
                }

                Spacer(Modifier.height(16.dp))

                PrimaryGlassButton(
                    text = "连接远程桌面",
                    icon = PhIcon.MONITOR,
                    modifier = Modifier.fillMaxWidth(),
                    onClick = { state.connectRemoteDesktop(device) },
                )
            }
        }

        // Bento 2-Column Feature Tiles (Direct device actions — zero fake navigation to settings)
        item {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(AetherSpacing.BentoGrid),
            ) {
                BentoActionTile(
                    icon = PhIcon.TERMINAL,
                    title = "远程终端",
                    subtitle = "多标签原生 Shell",
                    modifier = Modifier.weight(1f),
                    onClick = { state.openWorkspaceForDevice(device, WorkspaceSubTab.TERMINALS) },
                )
                BentoActionTile(
                    icon = PhIcon.NETWORK,
                    title = "端口映射",
                    subtitle = "正向与反向转发",
                    modifier = Modifier.weight(1f),
                    onClick = { state.openWorkspaceForDevice(device, WorkspaceSubTab.FORWARDS) },
                )
            }
        }

        item {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(AetherSpacing.BentoGrid),
            ) {
                BentoActionTile(
                    icon = PhIcon.FOLDER,
                    title = "文件管理",
                    subtitle = "浏览上传与下载",
                    modifier = Modifier.weight(1f),
                    onClick = { state.openWorkspaceForDevice(device, WorkspaceSubTab.FILES) },
                )
                BentoActionTile(
                    icon = PhIcon.TRASH,
                    title = "移除设备",
                    subtitle = "从本机列表删除",
                    tint = c.danger,
                    modifier = Modifier.weight(1f),
                    onClick = { state.removeDevice(device.id) },
                )
            }
        }
        // Remote Power Control Card (Wake-on-LAN / Restart / Shutdown / Sleep)
        item {
            GlassBentoCard(modifier = Modifier.fillMaxWidth(), padding = AetherSpacing.CardPadLg) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    PhosphorIcon(PhIcon.POWER, tint = c.warning, size = 17.dp)
                    Text("远程电源控制", color = c.textPrimary, fontSize = 15.sp, fontWeight = AetherWeights.SemiBold)
                }
                Spacer(Modifier.height(4.dp))
                Text(
                    text = "支持局域网开机唤醒，以及在线远程重启与关机（需对方允许）",
                    color = c.textSecondary,
                    fontSize = 11.5.sp,
                )
                Spacer(Modifier.height(12.dp))
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    SecondaryGlassButton(
                        text = if (device.macAddress.isNotBlank()) "开机唤醒" else "填 MAC 唤醒",
                        icon = PhIcon.POWER,
                        modifier = Modifier.weight(1f),
                        onClick = {
                            if (device.macAddress.isNotBlank()) {
                                state.wakeDeviceWol(device)
                            } else {
                                showEditDialog = true
                            }
                        },
                    )
                    SecondaryGlassButton(
                        text = "重启电脑",
                        icon = PhIcon.REFRESH,
                        modifier = Modifier.weight(1f),
                        onClick = { pendingPowerAction = "restart" to "重启电脑" },
                    )
                }
                Spacer(Modifier.height(8.dp))
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    SecondaryGlassButton(
                        text = "休眠",
                        icon = PhIcon.MOON,
                        modifier = Modifier.weight(1f),
                        onClick = { state.sendDevicePowerAction(device, "sleep") },
                    )
                    SecondaryGlassButton(
                        text = "关闭电脑",
                        icon = PhIcon.POWER,
                        modifier = Modifier.weight(1f),
                        onClick = { pendingPowerAction = "shutdown" to "关闭电脑" },
                    )
                }
                if (device.viewerOverrides.hasAny()) {
                    Spacer(Modifier.height(10.dp))
                    SecondaryGlassButton(
                        text = "恢复该设备为被控端默认配置",
                        icon = PhIcon.REFRESH,
                        modifier = Modifier.fillMaxWidth(),
                        onClick = { state.clearDeviceViewerOverrides(device.id) },
                    )
                }
            }
        }
    }

    pendingPowerAction?.let { (actKey, actLabel) ->
        AlertDialog(
            onDismissRequest = { pendingPowerAction = null },
            containerColor = c.bgCardElevated,
            title = {
                Text(
                    text = "确认${actLabel}？",
                    color = c.textPrimary,
                    fontSize = 16.sp,
                    fontWeight = AetherWeights.SemiBold,
                )
            },
            text = {
                Text(
                    text = "即将向 ${device.name} 发送「$actLabel」指令，请确保对方已保存重要工作且允许远程电源控制。",
                    color = c.textSecondary,
                    fontSize = 13.sp,
                )
            },
            confirmButton = {
                TextButton(
                    onClick = {
                        pendingPowerAction = null
                        state.sendDevicePowerAction(device, actKey)
                    },
                ) {
                    Text("确认$actLabel", color = c.danger, fontWeight = AetherWeights.SemiBold)
                }
            },
            dismissButton = {
                TextButton(onClick = { pendingPowerAction = null }) {
                    Text("取消", color = c.textSecondary)
                }
            },
        )
    }

    if (showEditDialog) {
        AddDeviceDialog(
            existing = device,
            defaultRelayUrl = state.prefs.defaultRelayUrl,
            onDismiss = { showEditDialog = false },
            onRequestScan = null,
            onPasteClipboard = { state.readClipboardText() },
            onImportUri = { uri ->
                if (state.importPairUri(uri, connectImmediately = false) != null) showEditDialog = false
            },
            onSaveManual = { updated ->
                if (state.upsertDevice(updated)) {
                    state.showToast("已保存设备信息", ToastTone.SUCCESS)
                    showEditDialog = false
                }
            },
        )
    }
}

@Composable
private fun BentoActionTile(
    icon: PhIcon,
    title: String,
    subtitle: String,
    modifier: Modifier = Modifier,
    tint: Color? = null,
    onClick: () -> Unit,
) {
    val c = LocalAetherColors.current
    val fg = tint ?: c.accent
    GlassBentoCard(
        modifier = modifier.heightIn(min = 104.dp),
        padding = AetherSpacing.CardPadSm,
        onClick = onClick,
    ) {
        Box(
            modifier = Modifier
                .size(36.dp)
                .clip(RoundedCornerShape(10.dp))
                .background(fg.copy(alpha = 0.14f)),
            contentAlignment = Alignment.Center,
        ) {
            PhosphorIcon(icon, tint = fg, size = 18.dp)
        }
        Spacer(Modifier.height(10.dp))
        Text(
            text = title,
            color = if (tint != null) tint else c.textPrimary,
            fontSize = 14.sp,
            fontWeight = AetherWeights.SemiBold,
        )
        Spacer(Modifier.height(2.dp))
        Text(
            text = subtitle,
            color = c.textSecondary,
            fontSize = 11.5.sp,
        )
    }
}

@Composable
private fun AddDeviceDialog(
    existing: SavedDevice? = null,
    defaultRelayUrl: String,
    onDismiss: () -> Unit,
    onRequestScan: (() -> Unit)? = null,
    onPasteClipboard: () -> String? = { null },
    onImportUri: (String) -> Unit,
    onSaveManual: (SavedDevice) -> Unit,
) {
    val c = LocalAetherColors.current
    var pairUri by remember { mutableStateOf("") }
    var name by remember { mutableStateOf(existing?.name ?: "") }
    var id by remember { mutableStateOf(existing?.id ?: "") }
    var directAddr by remember { mutableStateOf(existing?.directAddr ?: "") }
    var macAddress by remember { mutableStateOf(existing?.macAddress ?: "") }
    var relayUrl by remember { mutableStateOf(existing?.relayUrl ?: defaultRelayUrl) }
    var relayToken by remember { mutableStateOf(existing?.relayToken.orEmpty()) }

    val fieldColors = OutlinedTextFieldDefaults.colors(
        focusedBorderColor = c.accent,
        unfocusedBorderColor = c.borderHairline,
        focusedTextColor = c.textPrimary,
        unfocusedTextColor = c.textPrimary,
        focusedLabelColor = c.accent,
        unfocusedLabelColor = c.textSecondary,
    )

    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = c.bgCardElevated,
        title = {
            Text(
                text = if (existing == null) "添加设备" else "编辑设备",
                color = c.textPrimary,
                fontSize = 17.sp,
                fontWeight = AetherWeights.SemiBold,
            )
        },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                if (existing == null) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        if (onRequestScan != null) {
                            PrimaryGlassButton(
                                text = "扫二维码",
                                icon = PhIcon.SCAN,
                                modifier = Modifier.weight(1f),
                                onClick = onRequestScan,
                            )
                        }
                        SecondaryGlassButton(
                            text = "粘贴链接",
                            icon = PhIcon.CLIPBOARD,
                            modifier = Modifier.weight(1f),
                            onClick = {
                                val clip = onPasteClipboard()
                                if (!clip.isNullOrBlank()) {
                                    pairUri = clip
                                }
                            },
                        )
                    }
                    OutlinedTextField(
                        value = pairUri,
                        onValueChange = { pairUri = it },
                        label = { Text("共享链接 (aether://connect?...)", fontSize = 12.sp) },
                        singleLine = true,
                        colors = fieldColors,
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
                OutlinedTextField(
                    value = name,
                    onValueChange = { name = it },
                    label = { Text("设备名称（如 工作室主力机）", fontSize = 12.sp) },
                    singleLine = true,
                    colors = fieldColors,
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = id,
                    onValueChange = { id = it },
                    label = { Text("设备 ID（64位公钥）", fontSize = 12.sp) },
                    singleLine = true,
                    enabled = existing == null,
                    colors = fieldColors,
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = macAddress,
                    onValueChange = { macAddress = it },
                    label = { Text("开机唤醒 MAC（可选，如 AA:BB:CC:DD:EE:FF）", fontSize = 12.sp) },
                    singleLine = true,
                    colors = fieldColors,
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = directAddr,
                    onValueChange = { directAddr = it },
                    label = { Text("局域网直连地址（可选）", fontSize = 12.sp) },
                    singleLine = true,
                    colors = fieldColors,
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = relayUrl,
                    onValueChange = { relayUrl = it; relayToken = "" },
                    label = { Text("自定义中继地址（可选）", fontSize = 12.sp) },
                    singleLine = true,
                    colors = fieldColors,
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = relayToken,
                    onValueChange = { relayToken = it },
                    label = { Text("中继令牌（重启后需重输）", fontSize = 12.sp) },
                    visualTransformation = androidx.compose.ui.text.input.PasswordVisualTransformation(),
                    singleLine = true,
                    colors = fieldColors,
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        },
        confirmButton = {
            TextButton(
                onClick = {
                    val trimmedUri = pairUri.trim()
                    if (existing == null && (trimmedUri.startsWith("aether://", ignoreCase = true) || trimmedUri.startsWith("http", ignoreCase = true))) {
                        onImportUri(trimmedUri)
                    } else if (id.trim().isNotEmpty()) {
                        onSaveManual(
                            SavedDevice(
                                id = id.trim(),
                                name = name.trim().ifEmpty { shortDeviceId(id.trim()) },
                                directAddr = directAddr.trim(),
                                macAddress = macAddress.trim(),
                                relayUrl = relayUrl.trim(),
                                relayToken = relayToken.trim(),
                                osHint = existing?.osHint ?: "Desktop",
                                lastConnectedAtMs = existing?.lastConnectedAtMs ?: 0L,
                                viewerOverrides = existing?.viewerOverrides ?: com.aetherdesk.data.PerDeviceViewerOverrides(),
                            )
                        )
                    }
                },
            ) {
                Text(if (existing == null) "确认添加" else "保存", color = c.accent, fontWeight = AetherWeights.SemiBold)
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) {
                Text("取消", color = c.textSecondary)
            }
        },
    )
}
