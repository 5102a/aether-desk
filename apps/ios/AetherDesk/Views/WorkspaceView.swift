import SwiftUI
import UniformTypeIdentifiers

struct WorkspaceView: View {
    @ObservedObject var state: AetherAppState
    let palette: AetherPalette

    @State private var showNewForwardSheet = false
    @State private var showNewFolderAlert = false
    @State private var newFolderName = ""
    @State private var showFileImporter = false

    var body: some View {
        let tunnel = state.tunnelState

        if tunnel.connected,
           state.workspaceSubTab == .terminals,
           let termId = tunnel.activeTerminalId,
           let term = tunnel.terminals.first(where: { $0.id == termId }) {
            SingleTerminalView(state: state, term: term, palette: palette)
        } else if tunnel.connected,
                  state.workspaceSubTab == .forwards,
                  let fwdId = tunnel.selectedForwardId,
                  let fwd = tunnel.forwards.first(where: { $0.ruleId == fwdId }) {
            SingleForwardView(state: state, forward: fwd, palette: palette)
        } else {
            VStack(spacing: 12) {
                HStack {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("工作台")
                            .font(.system(size: 22, weight: .semibold))
                            .foregroundColor(palette.textPrimary)
                        Text(tunnel.connected ? "\(tunnel.hostName) (\(tunnel.hostOs))" : "未连接远端隧道")
                            .font(.system(size: 12))
                            .foregroundColor(tunnel.connected ? palette.success : palette.textSecondary)
                    }
                    Spacer()
                    if tunnel.connected {
                        CircleIconButton(icon: .power, palette: palette, tint: palette.danger) {
                            state.disconnectTunnel()
                        }
                    }
                }

                Picker("", selection: $state.workspaceSubTab) {
                    ForEach(WorkspaceSubTab.allCases) { tab in
                        Text(tab.rawValue).tag(tab)
                    }
                }
                .pickerStyle(.segmented)
                .onChange(of: state.workspaceSubTab) { next in
                    if next == .files && tunnel.connected && tunnel.remoteEntries.isEmpty {
                        state.refreshRemoteFiles("")
                    } else if next == .forwards && tunnel.connected {
                        state.refreshForwards()
                    }
                }

                if tunnel.connecting {
                    Spacer()
                    ProgressView("正在建立安全隧道…")
                    Spacer()
                } else if !tunnel.connected {
                    GlassBentoCard(palette: palette, padding: 18) {
                        Text("选择一台设备连接工作台")
                            .font(.system(size: 15, weight: .semibold))
                            .foregroundColor(palette.textPrimary)
                        Spacer().frame(height: 6)
                        Text("支持多标签原生远程终端、多条端口映射规则与双向文件管理。")
                            .font(.system(size: 12.5))
                            .foregroundColor(palette.textSecondary)
                        Spacer().frame(height: 12)
                        ForEach(state.devices.prefix(4)) { dev in
                            SecondaryGlassButton(title: "连接 \(dev.name)", icon: .link, palette: palette) {
                                state.connectTunnel(dev, autoLoadFiles: state.workspaceSubTab == .files)
                            }
                            .padding(.bottom, 6)
                        }
                    }
                    Spacer()
                } else {
                    ScrollView {
                        LazyVStack(spacing: 10) {
                            switch state.workspaceSubTab {
                            case .terminals:
                                PrimaryGlassButton(title: "新建远程终端", icon: .plusCircle, palette: palette) {
                                    state.createNewTerminal()
                                }
                                ForEach(tunnel.terminals) { term in
                                    GlassBentoCard(palette: palette) {
                                        HStack {
                                            PhosphorIconView(icon: .terminal, color: term.closed ? palette.textTertiary : palette.accent, size: 19)
                                            VStack(alignment: .leading) {
                                                Text(term.title).font(.system(size: 14, weight: .semibold)).foregroundColor(palette.textPrimary)
                                                Text(term.closed ? (term.exitMessage ?? "已结束") : "运行中 · 点击进入").font(.system(size: 12)).foregroundColor(term.closed ? palette.textTertiary : palette.success)
                                            }
                                            Spacer()
                                            PhosphorIconView(icon: .caretRight, color: palette.textTertiary, size: 15)
                                        }
                                        .contentShape(Rectangle())
                                        .onTapGesture { state.tunnelState.activeTerminalId = term.id }
                                    }
                                }

                            case .forwards:
                                PrimaryGlassButton(title: "添加端口映射规则", icon: .plusCircle, palette: palette) {
                                    showNewForwardSheet = true
                                }
                                ForEach(tunnel.forwards, id: \.ruleId) { fwd in
                                    GlassBentoCard(palette: palette) {
                                        HStack {
                                            VStack(alignment: .leading, spacing: 4) {
                                                HStack(spacing: 6) {
                                                    StatusPillView(text: fwd.kind == "local" ? "正向" : "反向", tint: palette.accent, bg: palette.accentSoft)
                                                    Text(fwd.summary).font(.system(size: 13, weight: .medium, design: .monospaced)).foregroundColor(palette.textPrimary)
                                                }
                                                Text("活跃 \(fwd.activeConnections) · 累计 \(fwd.totalConnections) · ↑\(formatBytes(fwd.bytesTx)) ↓\(formatBytes(fwd.bytesRx))")
                                                    .font(.system(size: 11.5, design: .monospaced))
                                                    .foregroundColor(palette.textSecondary)
                                            }
                                            Spacer()
                                            PhosphorIconView(icon: .caretRight, color: palette.textTertiary, size: 15)
                                        }
                                        .contentShape(Rectangle())
                                        .onTapGesture { state.tunnelState.selectedForwardId = fwd.ruleId }
                                    }
                                }

                            case .files:
                                let dirCount = tunnel.remoteEntries.filter { $0.isDir }.count
                                let fileCount = tunnel.remoteEntries.count - dirCount
                                GlassBentoCard(palette: palette, padding: 12) {
                                    Text(tunnel.remotePath.isEmpty ? "~" : tunnel.remotePath)
                                        .font(.system(size: 12.5, design: .monospaced))
                                        .foregroundColor(palette.textPrimary)
                                    Text("远端目录：文件夹 \(dirCount) · 文件 \(fileCount)")
                                        .font(.system(size: 11.5))
                                        .foregroundColor(palette.textSecondary)
                                        .padding(.top, 2)
                                    ScrollView(.horizontal, showsIndicators: false) {
                                        HStack(spacing: 8) {
                                            SecondaryGlassButton(title: "上级", icon: .arrowLeft, palette: palette) {
                                                if let p = tunnel.remoteParentPath { state.refreshRemoteFiles(p) }
                                            }
                                            SecondaryGlassButton(title: "主目录", icon: .house, palette: palette) {
                                                state.refreshRemoteFiles("")
                                            }
                                            SecondaryGlassButton(title: "上传文件", icon: .upload, tint: palette.accent, palette: palette) {
                                                showFileImporter = true
                                            }
                                            SecondaryGlassButton(title: "新建文件夹", icon: .folderPlus, palette: palette) {
                                                showNewFolderAlert = true
                                            }
                                        }
                                    }
                                    .padding(.top, 8)
                                }

                                ForEach(tunnel.remoteEntries, id: \.path) { entry in
                                    GlassBentoCard(palette: palette, padding: 12) {
                                        HStack(spacing: 10) {
                                            PhosphorIconView(icon: entry.isDir ? .folder : .file, color: entry.isDir ? palette.accent : palette.textSecondary, size: 19)
                                            VStack(alignment: .leading) {
                                                Text(entry.name).font(.system(size: 13.5, weight: .medium)).foregroundColor(palette.textPrimary).lineLimit(1)
                                                Text(entry.isDir ? "文件夹" : formatBytes(entry.sizeBytes)).font(.system(size: 11, design: .monospaced)).foregroundColor(palette.textTertiary)
                                            }
                                            Spacer()
                                            if !entry.isDir {
                                                CircleIconButton(icon: .download, palette: palette, tint: palette.accent, size: 34) {
                                                    state.downloadRemoteEntry(entry)
                                                }
                                            }
                                            CircleIconButton(icon: .trash, palette: palette, tint: palette.danger, size: 34) {
                                                state.removeRemoteEntry(entry)
                                            }
                                        }
                                        .contentShape(Rectangle())
                                        .onTapGesture {
                                            if entry.isDir { state.refreshRemoteFiles(entry.path) }
                                            else { state.downloadRemoteEntry(entry) }
                                        }
                                    }
                                }
                            }
                        }
                        .padding(.bottom, 108)
                    }
                }
            }
            .padding(.horizontal, 16)
            .padding(.top, 12)
            .sheet(isPresented: $showNewForwardSheet) {
                AddForwardSheet(state: state)
            }
            .alert("新建远端文件夹", isPresented: $showNewFolderAlert) {
                TextField("文件夹名称", text: $newFolderName)
                Button("创建") { state.createRemoteFolder(newFolderName); newFolderName = "" }
                Button("取消", role: .cancel) {}
            }
            .fileImporter(isPresented: $showFileImporter, allowedContentTypes: [.item]) { res in
                if case .success(let url) = res { state.uploadLocalFile(url) }
            }
        }
    }
}

private struct SingleTerminalView: View {
    @ObservedObject var state: AetherAppState
    let term: TerminalSessionUi
    let palette: AetherPalette
    @State private var input = ""

    var body: some View {
        VStack(spacing: 10) {
            HStack {
                CircleIconButton(icon: .arrowLeft, palette: palette) { state.tunnelState.activeTerminalId = nil }
                Text(term.title).font(.system(size: 17, weight: .semibold)).foregroundColor(palette.textPrimary)
                Spacer()
                CircleIconButton(icon: .trash, palette: palette, tint: palette.danger) { state.closeTerminal(ptyId: term.id) }
            }
            ScrollView {
                Text(term.output.isEmpty ? "等待远端 Shell 输出…" : term.output)
                    .font(.system(size: 12, design: .monospaced))
                    .foregroundColor(Color(hex: 0xE2E8F0))
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(12)
            }
            .background(Color(hex: 0x070B12))
            .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))

            HStack(spacing: 8) {
                TextField("输入命令后发送…", text: $input)
                    .textFieldStyle(.roundedBorder)
                    .autocorrectionDisabled()
                    .textInputAutocapitalization(.never)
                Button("发送") {
                    state.sendTerminalInput(ptyId: term.id, text: input + "\n")
                    input = ""
                }
                .buttonStyle(.borderedProminent)
            }
        }
        .padding(.horizontal, 14)
        .padding(.top, 10)
        .padding(.bottom, 96)
    }
}

private struct SingleForwardView: View {
    @ObservedObject var state: AetherAppState
    let forward: MobileForwardStats
    let palette: AetherPalette

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                CircleIconButton(icon: .arrowLeft, palette: palette) { state.tunnelState.selectedForwardId = nil }
                Text("端口映射详情").font(.system(size: 18, weight: .semibold)).foregroundColor(palette.textPrimary)
                Spacer()
                CircleIconButton(icon: .refresh, palette: palette) { state.refreshForwards() }
            }
            GlassBentoCard(palette: palette, padding: 18, elevated: true) {
                StatusPillView(text: forward.kind == "local" ? "正向映射" : "反向映射", tint: palette.accent, bg: palette.accentSoft)
                Spacer().frame(height: 10)
                Text(forward.summary).font(.system(size: 15, weight: .semibold, design: .monospaced)).foregroundColor(palette.textPrimary)
                Spacer().frame(height: 10)
                Text("活跃连接：\(forward.activeConnections) · 累计：\(forward.totalConnections)").font(.system(size: 13, design: .monospaced)).foregroundColor(palette.textSecondary)
                Text("发送：\(formatBytes(forward.bytesTx)) · 接收：\(formatBytes(forward.bytesRx))").font(.system(size: 13, design: .monospaced)).foregroundColor(palette.textSecondary)
                Spacer().frame(height: 16)
                SecondaryGlassButton(title: "停止并删除规则", icon: .stop, tint: palette.danger, palette: palette) {
                    state.removeForward(forward.ruleId)
                }
            }
            Spacer()
        }
        .padding(.horizontal, 16)
        .padding(.top, 12)
    }
}

private struct AddForwardSheet: View {
    @ObservedObject var state: AetherAppState
    @Environment(\.dismiss) private var dismiss

    @State private var isReverse = false
    @State private var listenPort = "8080"
    @State private var targetHost = "127.0.0.1"
    @State private var targetPort = "3000"

    var body: some View {
        NavigationStack {
            Form {
                Picker("方向", selection: $isReverse) {
                    Text("正向映射（本机 -> 远端）").tag(false)
                    Text("反向映射（远端 -> 本机）").tag(true)
                }
                TextField(isReverse ? "远端监听端口" : "本机监听端口", text: $listenPort).keyboardType(.numberPad)
                TextField("目标主机", text: $targetHost).autocorrectionDisabled()
                TextField("目标端口", text: $targetPort).keyboardType(.numberPad)
            }
            .navigationTitle("添加端口映射")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("取消") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("启动") {
                        if let p1 = UInt16(listenPort), let p2 = UInt16(targetPort) {
                            if isReverse { state.addReverseForward(remotePort: p1, localHost: targetHost, localPort: p2) }
                            else { state.addLocalForward(listenPort: p1, targetHost: targetHost, targetPort: p2) }
                            dismiss()
                        }
                    }
                }
            }
        }
    }
}
