package com.aetherdesk.ui

import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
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
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.LinearProgressIndicator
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
import com.aetherdesk.data.TerminalSessionUi
import com.aetherdesk.data.WorkspaceSubTab
import com.aetherdesk.data.formatBytes
import com.aetherdesk.ffi.MobileForwardStats
import com.aetherdesk.theme.AetherMonoFont
import com.aetherdesk.theme.AetherSpacing
import com.aetherdesk.theme.AetherWeights
import com.aetherdesk.theme.LocalAetherColors
import com.aetherdesk.theme.PhIcon
import com.aetherdesk.theme.PhosphorIcon

@Composable
fun WorkspaceScreen(
    state: AetherAppState,
    bottomPadding: PaddingValues,
) {
    val c = LocalAetherColors.current
    val tunnel = state.tunnelState

    val filePickerLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.OpenDocument(),
    ) { uri: Uri? ->
        if (uri != null) {
            state.uploadUriToRemote(uri)
        }
    }

    // Active single-terminal full view
    val activeTerm = tunnel.activeTerminalId?.let { id ->
        tunnel.terminals.firstOrNull { it.ptyId == id }
    }
    if (tunnel.connected && state.workspaceSubTab == WorkspaceSubTab.TERMINALS && activeTerm != null) {
        SingleTerminalScreen(
            term = activeTerm,
            onBack = { state.selectTerminal(null) },
            onSend = { text -> state.sendTerminalInput(activeTerm.ptyId, text) },
            onClose = { state.closeTerminal(activeTerm.ptyId) },
            bottomPadding = bottomPadding,
        )
        return
    }

    // Active single-forward detail view
    val activeForward = tunnel.selectedForwardId?.let { id ->
        tunnel.forwards.firstOrNull { it.ruleId == id }
    }
    if (tunnel.connected && state.workspaceSubTab == WorkspaceSubTab.FORWARDS && activeForward != null) {
        SingleForwardDetailScreen(
            forward = activeForward,
            onBack = { state.selectForward(null) },
            onRefresh = { state.refreshForwards() },
            onRemove = { state.removeForward(activeForward.ruleId) },
            bottomPadding = bottomPadding,
        )
        return
    }

    var showNewForwardDialog by remember { mutableStateOf(false) }
    var showNewFolderDialog by remember { mutableStateOf(false) }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .padding(horizontal = 16.dp, vertical = 12.dp),
    ) {
        // Header
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Column {
                Text(
                    text = "工作台",
                    color = c.textPrimary,
                    fontSize = 22.sp,
                    fontWeight = AetherWeights.SemiBold,
                )
                Text(
                    text = when {
                        tunnel.connecting -> "正在连接 ${tunnel.device?.name ?: ""}…"
                        tunnel.connected -> "${tunnel.hostName} (${tunnel.hostOs}) · ${if (tunnel.pathMode == "p2p") "P2P" else "中继"}"
                        else -> "未连接远端隧道"
                    },
                    color = if (tunnel.connected) c.success else c.textSecondary,
                    fontSize = 12.sp,
                )
            }
            if (tunnel.connected) {
                CircleIconAction(
                    icon = PhIcon.POWER,
                    tint = c.danger,
                    onClick = { state.disconnectTunnel() },
                )
            }
        }

        Spacer(Modifier.height(12.dp))

        // Segmented Sub-Tab Switcher
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(12.dp))
                .background(c.bgCard)
                .padding(4.dp),
            horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            WorkspaceSubTab.entries.forEach { tab ->
                val selected = state.workspaceSubTab == tab
                val bg = if (selected) c.accentSoft else Color.Transparent
                val fg = if (selected) c.accent else c.textSecondary
                Box(
                    modifier = Modifier
                        .weight(1f)
                        .clip(RoundedCornerShape(9.dp))
                        .background(bg)
                        .clickable {
                            state.workspaceSubTab = tab
                            if (tab == WorkspaceSubTab.FILES && tunnel.connected && tunnel.remoteEntries.isEmpty()) {
                                state.refreshRemoteFiles("")
                            }
                            if (tab == WorkspaceSubTab.FORWARDS && tunnel.connected) {
                                state.refreshForwards()
                            }
                        }
                        .padding(vertical = 10.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = tab.label,
                        color = fg,
                        fontSize = 13.sp,
                        fontWeight = if (selected) AetherWeights.SemiBold else AetherWeights.Medium,
                    )
                }
            }
        }

        Spacer(Modifier.height(12.dp))

        if (tunnel.connecting) {
            Box(modifier = Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                Column(horizontalAlignment = Alignment.CenterHorizontally) {
                    CircularProgressIndicator(color = c.accent, strokeWidth = 2.5.dp)
                    Spacer(Modifier.height(10.dp))
                    Text("正在建立安全隧道…", color = c.textSecondary, fontSize = 13.sp)
                }
            }
            return
        }

        if (!tunnel.connected) {
            GlassBentoCard(modifier = Modifier.fillMaxWidth(), padding = AetherSpacing.CardPadLg) {
                Text(
                    text = "选择一台设备连接工作台",
                    color = c.textPrimary,
                    fontSize = 15.sp,
                    fontWeight = AetherWeights.SemiBold,
                )
                Spacer(Modifier.height(6.dp))
                Text(
                    text = "无需打开远程画面，即可直接管理多个远端终端、多条端口映射规则和双向文件传输。",
                    color = c.textSecondary,
                    fontSize = 12.5.sp,
                    lineHeight = 18.sp,
                )
                if (state.devices.isNotEmpty()) {
                    Spacer(Modifier.height(14.dp))
                    state.devices.take(4).forEach { dev ->
                        SecondaryGlassButton(
                            text = "连接 ${dev.name}",
                            icon = PhIcon.LINK,
                            modifier = Modifier.fillMaxWidth().padding(bottom = 8.dp),
                            onClick = { state.connectTunnel(dev, autoLoadFiles = state.workspaceSubTab == WorkspaceSubTab.FILES) },
                        )
                    }
                }
            }
            return
        }

        when (state.workspaceSubTab) {
            WorkspaceSubTab.TERMINALS -> {
                LazyColumn(
                    modifier = Modifier.fillMaxSize(),
                    contentPadding = PaddingValues(bottom = bottomPadding.calculateBottomPadding() + 92.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    item {
                        PrimaryGlassButton(
                            text = "新建远程终端",
                            icon = PhIcon.PLUS_CIRCLE,
                            modifier = Modifier.fillMaxWidth(),
                            onClick = { state.createNewTerminal() },
                        )
                    }
                    if (tunnel.terminals.isEmpty()) {
                        item {
                            GlassBentoCard(modifier = Modifier.fillMaxWidth(), padding = AetherSpacing.CardPadLg) {
                                Text("暂无打开的终端", color = c.textPrimary, fontSize = 14.sp, fontWeight = AetherWeights.SemiBold)
                                Spacer(Modifier.height(4.dp))
                                Text("点击上方按钮可同时创建多个独立 Shell 会话。", color = c.textSecondary, fontSize = 12.5.sp)
                            }
                        }
                    } else {
                        items(tunnel.terminals, key = { it.ptyId.toLong() }) { term ->
                            GlassBentoCard(
                                modifier = Modifier.fillMaxWidth(),
                                onClick = { state.selectTerminal(term.ptyId) },
                            ) {
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.SpaceBetween,
                                ) {
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                                        modifier = Modifier.weight(1f),
                                    ) {
                                        PhosphorIcon(PhIcon.TERMINAL, tint = if (term.closed) c.textTertiary else c.accent, size = 19.dp)
                                        Column {
                                            Text(term.title, color = c.textPrimary, fontSize = 14.sp, fontWeight = AetherWeights.SemiBold)
                                            Text(
                                                text = if (term.closed) (term.exitMessage ?: "已结束") else "运行中 · 点击进入操作",
                                                color = if (term.closed) c.textTertiary else c.success,
                                                fontSize = 12.sp,
                                            )
                                        }
                                    }
                                    PhosphorIcon(PhIcon.CARET_RIGHT, tint = c.textTertiary, size = 15.dp)
                                }
                            }
                        }
                    }
                }
            }

            WorkspaceSubTab.FORWARDS -> {
                LazyColumn(
                    modifier = Modifier.fillMaxSize(),
                    contentPadding = PaddingValues(bottom = bottomPadding.calculateBottomPadding() + 92.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    item {
                        PrimaryGlassButton(
                            text = "添加端口映射规则",
                            icon = PhIcon.PLUS_CIRCLE,
                            modifier = Modifier.fillMaxWidth(),
                            onClick = { showNewForwardDialog = true },
                        )
                    }
                    if (tunnel.forwards.isEmpty()) {
                        item {
                            GlassBentoCard(modifier = Modifier.fillMaxWidth(), padding = AetherSpacing.CardPadLg) {
                                Text("暂无端口映射规则", color = c.textPrimary, fontSize = 14.sp, fontWeight = AetherWeights.SemiBold)
                                Spacer(Modifier.height(4.dp))
                                Text("支持同时配置多条正向（手机访问电脑端口）与反向（电脑访问手机端口）规则。", color = c.textSecondary, fontSize = 12.5.sp)
                            }
                        }
                    } else {
                        items(tunnel.forwards, key = { it.ruleId.toLong() }) { fwd ->
                            GlassBentoCard(
                                modifier = Modifier.fillMaxWidth(),
                                onClick = { state.selectForward(fwd.ruleId) },
                            ) {
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.SpaceBetween,
                                ) {
                                    Column(modifier = Modifier.weight(1f)) {
                                        Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
                                            StatusPill(
                                                text = if (fwd.kind == "local") "正向" else "反向",
                                                tint = c.accent,
                                                bg = c.accentSoft,
                                            )
                                            Text(
                                                text = fwd.summary,
                                                color = c.textPrimary,
                                                fontSize = 13.5.sp,
                                                fontWeight = AetherWeights.Medium,
                                                fontFamily = AetherMonoFont,
                                            )
                                        }
                                        Spacer(Modifier.height(6.dp))
                                        Text(
                                            text = "活跃 ${fwd.activeConnections} · 累计 ${fwd.totalConnections} · ↑${formatBytes(fwd.bytesTx.toLong())} ↓${formatBytes(fwd.bytesRx.toLong())}",
                                            color = c.textSecondary,
                                            fontSize = 11.5.sp,
                                            fontFamily = AetherMonoFont,
                                        )
                                    }
                                    PhosphorIcon(PhIcon.CARET_RIGHT, tint = c.textTertiary, size = 15.dp)
                                }
                            }
                        }
                    }
                }
            }

            WorkspaceSubTab.FILES -> {
                val dirCount = tunnel.remoteEntries.count { it.isDir }
                val fileCount = tunnel.remoteEntries.count { !it.isDir }

                LazyColumn(
                    modifier = Modifier.fillMaxSize(),
                    contentPadding = PaddingValues(bottom = bottomPadding.calculateBottomPadding() + 92.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    item {
                        GlassBentoCard(modifier = Modifier.fillMaxWidth(), padding = 12.dp) {
                            Text(
                                text = tunnel.remotePath.ifBlank { "~" },
                                color = c.textPrimary,
                                fontSize = 12.5.sp,
                                fontFamily = AetherMonoFont,
                                maxLines = 2,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Spacer(Modifier.height(4.dp))
                            Text(
                                text = "远端目录：文件夹 $dirCount · 文件 $fileCount",
                                color = c.textSecondary,
                                fontSize = 11.5.sp,
                            )
                            Spacer(Modifier.height(10.dp))
                            Row(
                                modifier = Modifier.horizontalScroll(rememberScrollState()),
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                SecondaryGlassButton("上级", PhIcon.ARROW_LEFT, enabled = tunnel.remoteParentPath != null) {
                                    tunnel.remoteParentPath?.let { state.refreshRemoteFiles(it) }
                                }
                                SecondaryGlassButton("主目录", PhIcon.HOUSE) {
                                    state.refreshRemoteFiles("")
                                }
                                SecondaryGlassButton("上传文件", PhIcon.UPLOAD, tint = c.accent) {
                                    filePickerLauncher.launch(arrayOf("*/*"))
                                }
                                SecondaryGlassButton("新建文件夹", PhIcon.FOLDER_PLUS) {
                                    showNewFolderDialog = true
                                }
                                SecondaryGlassButton("刷新", PhIcon.REFRESH) {
                                    state.refreshRemoteFiles(tunnel.remotePath)
                                }
                            }
                            tunnel.transferProgress?.let { (done, total) ->
                                Spacer(Modifier.height(10.dp))
                                Text(
                                    text = "${tunnel.transferLabel} (${formatBytes(done)} / ${formatBytes(total)})",
                                    color = c.accent,
                                    fontSize = 11.5.sp,
                                    fontFamily = AetherMonoFont,
                                )
                                Spacer(Modifier.height(4.dp))
                                LinearProgressIndicator(
                                    progress = { (done.toFloat() / total.coerceAtLeast(1L).toFloat()).coerceIn(0f, 1f) },
                                    modifier = Modifier.fillMaxWidth(),
                                    color = c.accent,
                                )
                            }
                        }
                    }

                    if (tunnel.fsLoading) {
                        item {
                            Box(modifier = Modifier.fillMaxWidth().padding(24.dp), contentAlignment = Alignment.Center) {
                                CircularProgressIndicator(color = c.accent, strokeWidth = 2.dp, modifier = Modifier.size(26.dp))
                            }
                        }
                    } else {
                        items(tunnel.remoteEntries, key = { it.path }) { entry ->
                            GlassBentoCard(
                                modifier = Modifier.fillMaxWidth(),
                                padding = 12.dp,
                                onClick = {
                                    if (entry.isDir) state.refreshRemoteFiles(entry.path)
                                    else state.downloadRemoteEntry(entry)
                                },
                            ) {
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                                ) {
                                    PhosphorIcon(
                                        icon = if (entry.isDir) PhIcon.FOLDER else PhIcon.FILE,
                                        tint = if (entry.isDir) c.accent else c.textSecondary,
                                        size = 19.dp,
                                    )
                                    Column(modifier = Modifier.weight(1f)) {
                                        Text(
                                            text = entry.name,
                                            color = c.textPrimary,
                                            fontSize = 13.5.sp,
                                            fontWeight = AetherWeights.Medium,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                        Text(
                                            text = if (entry.isDir) "文件夹" else formatBytes(entry.sizeBytes.toLong()),
                                            color = c.textTertiary,
                                            fontSize = 11.sp,
                                            fontFamily = AetherMonoFont,
                                        )
                                    }
                                    if (!entry.isDir) {
                                        CircleIconAction(
                                            icon = PhIcon.DOWNLOAD,
                                            tint = c.accent,
                                            size = 36.dp,
                                            iconSize = 15.dp,
                                            onClick = { state.downloadRemoteEntry(entry) },
                                        )
                                    }
                                    CircleIconAction(
                                        icon = PhIcon.TRASH,
                                        tint = c.danger,
                                        size = 36.dp,
                                        iconSize = 15.dp,
                                        onClick = { state.removeRemoteEntry(entry) },
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if (showNewForwardDialog) {
        AddForwardDialog(
            onDismiss = { showNewForwardDialog = false },
            onAddLocal = { lPort, tHost, tPort ->
                state.addLocalForward(lPort, tHost, tPort)
                showNewForwardDialog = false
            },
            onAddReverse = { rPort, lHost, lPort ->
                state.addReverseForward(rPort, lHost, lPort)
                showNewForwardDialog = false
            },
        )
    }

    if (showNewFolderDialog) {
        var folderName by remember { mutableStateOf("") }
        AlertDialog(
            onDismissRequest = { showNewFolderDialog = false },
            containerColor = c.bgCardElevated,
            title = { Text("新建远端文件夹", color = c.textPrimary, fontSize = 16.sp, fontWeight = AetherWeights.SemiBold) },
            text = {
                OutlinedTextField(
                    value = folderName,
                    onValueChange = { folderName = it },
                    label = { Text("文件夹名称", fontSize = 12.sp) },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
            },
            confirmButton = {
                TextButton(onClick = {
                    state.createRemoteFolder(folderName)
                    showNewFolderDialog = false
                }) { Text("创建", color = c.accent, fontWeight = AetherWeights.SemiBold) }
            },
            dismissButton = {
                TextButton(onClick = { showNewFolderDialog = false }) { Text("取消", color = c.textSecondary) }
            },
        )
    }
}

@Composable
private fun SingleTerminalScreen(
    term: TerminalSessionUi,
    onBack: () -> Unit,
    onSend: (String) -> Unit,
    onClose: () -> Unit,
    bottomPadding: PaddingValues,
) {
    val c = LocalAetherColors.current
    var commandInput by remember { mutableStateOf("") }
    val scrollState = rememberScrollState()

    Column(
        modifier = Modifier
            .fillMaxSize()
            .padding(
                start = 14.dp,
                end = 14.dp,
                top = 10.dp,
                bottom = bottomPadding.calculateBottomPadding() + 86.dp,
            ),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                CircleIconAction(icon = PhIcon.ARROW_LEFT, onClick = onBack)
                Column {
                    Text(term.title, color = c.textPrimary, fontSize = 17.sp, fontWeight = AetherWeights.SemiBold)
                    Text(if (term.closed) "会话已结束" else "实时交互终端", color = if (term.closed) c.textTertiary else c.success, fontSize = 11.5.sp)
                }
            }
            CircleIconAction(icon = PhIcon.TRASH, tint = c.danger, onClick = onClose)
        }

        Spacer(Modifier.height(10.dp))

        Box(
            modifier = Modifier
                .weight(1f)
                .fillMaxWidth()
                .clip(RoundedCornerShape(14.dp))
                .background(Color(0xFF070B12))
                .padding(12.dp)
                .verticalScroll(scrollState),
        ) {
            Text(
                text = term.output.ifEmpty { "等待远端 Shell 输出…" },
                color = Color(0xFFE2E8F0),
                fontSize = 12.sp,
                lineHeight = 17.sp,
                fontFamily = AetherMonoFont,
            )
        }

        Spacer(Modifier.height(8.dp))

        Row(
            modifier = Modifier.horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            listOf("Ctrl+C" to "\u0003", "Tab" to "\t", "ls" to "ls\n", "pwd" to "pwd\n", "clear" to "clear\n").forEach { (label, seq) ->
                Surface(
                    modifier = Modifier.clip(RoundedCornerShape(8.dp)).clickable { onSend(seq) },
                    shape = RoundedCornerShape(8.dp),
                    color = c.bgCard,
                    border = BorderStroke(1.dp, c.borderHairline),
                ) {
                    Text(
                        text = label,
                        color = c.textPrimary,
                        fontSize = 12.sp,
                        fontFamily = AetherMonoFont,
                        modifier = Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
                    )
                }
            }
        }

        Spacer(Modifier.height(8.dp))

        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            OutlinedTextField(
                value = commandInput,
                onValueChange = { commandInput = it },
                placeholder = { Text("输入命令后发送…", fontSize = 13.sp) },
                singleLine = true,
                modifier = Modifier.weight(1f),
                colors = OutlinedTextFieldDefaults.colors(
                    focusedBorderColor = c.accent,
                    unfocusedBorderColor = c.borderHairline,
                    focusedTextColor = c.textPrimary,
                    unfocusedTextColor = c.textPrimary,
                ),
            )
            PrimaryGlassButton(
                text = "发送",
                icon = PhIcon.ARROW_RIGHT,
                enabled = !term.closed,
                onClick = {
                    onSend(commandInput + "\n")
                    commandInput = ""
                },
            )
        }
    }
}

@Composable
private fun SingleForwardDetailScreen(
    forward: MobileForwardStats,
    onBack: () -> Unit,
    onRefresh: () -> Unit,
    onRemove: () -> Unit,
    bottomPadding: PaddingValues,
) {
    val c = LocalAetherColors.current
    Column(
        modifier = Modifier
            .fillMaxSize()
            .padding(
                start = 16.dp,
                end = 16.dp,
                top = 12.dp,
                bottom = bottomPadding.calculateBottomPadding() + 92.dp,
            ),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                CircleIconAction(icon = PhIcon.ARROW_LEFT, onClick = onBack)
                Text("端口映射详情", color = c.textPrimary, fontSize = 18.sp, fontWeight = AetherWeights.SemiBold)
            }
            CircleIconAction(icon = PhIcon.REFRESH, onClick = onRefresh)
        }

        GlassBentoCard(modifier = Modifier.fillMaxWidth(), padding = AetherSpacing.CardPadLg, elevated = true) {
            StatusPill(
                text = if (forward.kind == "local") "正向映射（本机 -> 远端）" else "反向映射（远端 -> 本机）",
                tint = c.accent,
                bg = c.accentSoft,
            )
            Spacer(Modifier.height(10.dp))
            Text(forward.summary, color = c.textPrimary, fontSize = 15.sp, fontFamily = AetherMonoFont, fontWeight = AetherWeights.SemiBold)
            Spacer(Modifier.height(12.dp))
            Text("当前活跃连接：${forward.activeConnections}", color = c.textSecondary, fontSize = 13.sp, fontFamily = AetherMonoFont)
            Text("累计建立连接：${forward.totalConnections}", color = c.textSecondary, fontSize = 13.sp, fontFamily = AetherMonoFont)
            Text("发送流量：${formatBytes(forward.bytesTx.toLong())}", color = c.textSecondary, fontSize = 13.sp, fontFamily = AetherMonoFont)
            Text("接收流量：${formatBytes(forward.bytesRx.toLong())}", color = c.textSecondary, fontSize = 13.sp, fontFamily = AetherMonoFont)
            Spacer(Modifier.height(16.dp))
            SecondaryGlassButton(
                text = "停止并删除该规则",
                icon = PhIcon.STOP,
                tint = c.danger,
                modifier = Modifier.fillMaxWidth(),
                onClick = onRemove,
            )
        }
    }
}

@Composable
private fun AddForwardDialog(
    onDismiss: () -> Unit,
    onAddLocal: (Int, String, Int) -> Unit,
    onAddReverse: (Int, String, Int) -> Unit,
) {
    val c = LocalAetherColors.current
    var isReverse by remember { mutableStateOf(false) }
    var listenPort by remember { mutableStateOf("8080") }
    var targetHost by remember { mutableStateOf("127.0.0.1") }
    var targetPort by remember { mutableStateOf("3000") }

    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = c.bgCardElevated,
        title = { Text("添加端口映射", color = c.textPrimary, fontSize = 16.sp, fontWeight = AetherWeights.SemiBold) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    SecondaryGlassButton(
                        text = "正向映射",
                        tint = if (!isReverse) c.accent else c.textSecondary,
                        modifier = Modifier.weight(1f),
                        onClick = { isReverse = false },
                    )
                    SecondaryGlassButton(
                        text = "反向映射",
                        tint = if (isReverse) c.accent else c.textSecondary,
                        modifier = Modifier.weight(1f),
                        onClick = { isReverse = true },
                    )
                }
                OutlinedTextField(
                    value = listenPort,
                    onValueChange = { listenPort = it },
                    label = { Text(if (isReverse) "远端监听端口" else "手机本地监听端口", fontSize = 12.sp) },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = targetHost,
                    onValueChange = { targetHost = it },
                    label = { Text(if (isReverse) "手机目标主机" else "远端目标主机", fontSize = 12.sp) },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = targetPort,
                    onValueChange = { targetPort = it },
                    label = { Text(if (isReverse) "手机目标端口" else "远端目标端口", fontSize = 12.sp) },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        },
        confirmButton = {
            TextButton(onClick = {
                val p1 = listenPort.trim().toIntOrNull() ?: return@TextButton
                val p2 = targetPort.trim().toIntOrNull() ?: return@TextButton
                if (isReverse) onAddReverse(p1, targetHost.trim(), p2)
                else onAddLocal(p1, targetHost.trim(), p2)
            }) { Text("启动", color = c.accent, fontWeight = AetherWeights.SemiBold) }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text("取消", color = c.textSecondary) }
        },
    )
}
