import SwiftUI

struct DevicesView: View {
    @ObservedObject var state: AetherAppState
    let palette: AetherPalette
    @State private var showAddSheet = false

    private var filteredDevices: [SavedDevice] {
        state.devices.filter { dev in
            let snap = state.probeStates[dev.id.lowercased()]
            let connected = state.isDeviceConnected(dev.id)
            switch state.deviceFilter {
            case .all: return true
            case .connected: return connected
            case .online: return connected || (snap?.online == true)
            case .history: return dev.lastConnectedAtMs > 0 && !connected
            }
        }
    }

    var body: some View {
        if let detailId = state.selectedDeviceDetailId,
           let detailDevice = state.devices.first(where: { $0.id.caseInsensitiveCompare(detailId) == .orderedSame }) {
            DeviceDetailView(state: state, device: detailDevice, palette: palette)
        } else {
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 10) {
                    // Header
                    HStack {
                        VStack(alignment: .leading, spacing: 2) {
                            Text("设备")
                                .font(.system(size: 22, weight: .semibold))
                                .foregroundColor(palette.textPrimary)
                            Text("本机 ID \(state.shortLocalId) · 共 \(state.devices.count) 台")
                                .font(.system(size: 12, design: .monospaced))
                                .foregroundColor(palette.textSecondary)
                        }
                        Spacer()
                        HStack(spacing: 8) {
                            CircleIconButton(icon: .refresh, palette: palette) {
                                state.probeAllDevices()
                                state.showToast("正在刷新设备状态")
                            }
                            CircleIconButton(
                                icon: .plus,
                                palette: palette,
                                tint: palette.isDark ? Color(hex: 0x06111F) : .white,
                                bg: palette.accent
                            ) {
                                showAddSheet = true
                            }
                        }
                    }
                    .padding(.vertical, 4)

                    // Filter Pills
                    ScrollView(.horizontal, showsIndicators: false) {
                        HStack(spacing: 8) {
                            ForEach(DeviceFilter.allCases) { filter in
                                let selected = state.deviceFilter == filter
                                Button {
                                    state.deviceFilter = filter
                                } label: {
                                    Text(filter.rawValue)
                                        .font(.system(size: 12, weight: .medium))
                                        .foregroundColor(selected ? palette.accent : palette.textSecondary)
                                        .padding(.horizontal, 12)
                                        .padding(.vertical, 7)
                                        .background(selected ? palette.accentSoft : palette.bgCard)
                                        .clipShape(Capsule())
                                        .overlay(
                                            Capsule().strokeBorder(selected ? palette.accent.opacity(0.45) : palette.borderHairline, lineWidth: 1)
                                        )
                                }
                            }
                        }
                    }

                    if filteredDevices.isEmpty {
                        GlassBentoCard(palette: palette, padding: 18) {
                            Text(state.devices.isEmpty ? "还没有添加电脑" : "该分类下暂无设备")
                                .font(.system(size: 15, weight: .semibold))
                                .foregroundColor(palette.textPrimary)
                            Spacer().frame(height: 6)
                            Text("粘贴电脑端的配对链接，或手动填写设备 ID 与局域网直连地址即可连接。")
                                .font(.system(size: 12.5))
                                .foregroundColor(palette.textSecondary)
                            if state.devices.isEmpty {
                                Spacer().frame(height: 14)
                                PrimaryGlassButton(title: "添加电脑", icon: .plusCircle, palette: palette) {
                                    showAddSheet = true
                                }
                            }
                        }
                    } else {
                        if let hero = filteredDevices.first {
                            DeviceHeroCard(device: hero, state: state, palette: palette)
                        }
                        ForEach(Array(filteredDevices.dropFirst())) { dev in
                            DeviceCompactCard(device: dev, state: state, palette: palette)
                        }
                    }
                }
                .padding(.horizontal, 16)
                .padding(.top, 12)
                .padding(.bottom, 108)
            }
            .sheet(isPresented: $showAddSheet) {
                AddDeviceSheet(state: state, palette: palette)
            }
        }
    }
}

private struct DeviceHeroCard: View {
    let device: SavedDevice
    @ObservedObject var state: AetherAppState
    let palette: AetherPalette

    var body: some View {
        let probe = state.probeStates[device.id.lowercased()]
        let connected = state.isDeviceConnected(device.id)
        let isOnline = connected || (probe?.online == true)
        let osIcon: PhIcon = device.osHint.lowercased().contains("mac") ? .laptop : .desktop

        GlassBentoCard(palette: palette, padding: 18, elevated: true) {
            HStack(spacing: 12) {
                PhosphorIconView(icon: osIcon, color: isOnline ? palette.accent : palette.textSecondary, size: 22)
                    .frame(width: 44, height: 44)
                    .background(isOnline ? palette.accentSoft : palette.bgInput)
                    .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                VStack(alignment: .leading, spacing: 2) {
                    Text(device.name)
                        .font(.system(size: 16, weight: .semibold))
                        .foregroundColor(palette.textPrimary)
                    Text("\(probe?.os.isEmpty == false ? probe!.os : device.osHint) · \(shortDeviceId(device.id))")
                        .font(.system(size: 12, design: .monospaced))
                        .foregroundColor(palette.textSecondary)
                }
                Spacer()
                PhosphorIconView(icon: .caretRight, color: palette.textTertiary, size: 16)
            }
            .contentShape(Rectangle())
            .onTapGesture { state.selectedDeviceDetailId = device.id }

            Spacer().frame(height: 12)

            HStack(spacing: 8) {
                if connected {
                    StatusPillView(text: "连接中", tint: palette.success, bg: palette.successSoft, icon: .checkCircle)
                } else if probe?.online == true {
                    StatusPillView(text: probe?.pathMode == "p2p" ? "直连 P2P" : "中继", tint: palette.success, bg: palette.successSoft, icon: .wifi)
                    if let rtt = probe?.rttMs, rtt > 0 {
                        StatusPillView(text: "\(Int(rtt)) ms", tint: palette.textPrimary, bg: palette.bgInput, mono: true)
                    }
                } else {
                    StatusPillView(text: "离线", tint: palette.textSecondary, bg: palette.bgInput, icon: .clockHistory)
                }
            }

            Spacer().frame(height: 14)

            HStack(spacing: 8) {
                PrimaryGlassButton(title: "连接桌面", icon: .monitor, palette: palette) {
                    state.connectRemoteDesktop(device)
                }
                SecondaryGlassButton(title: "详情", icon: .sliders, palette: palette) {
                    state.selectedDeviceDetailId = device.id
                }
            }
        }
    }
}

private struct DeviceCompactCard: View {
    let device: SavedDevice
    @ObservedObject var state: AetherAppState
    let palette: AetherPalette

    var body: some View {
        let probe = state.probeStates[device.id.lowercased()]
        let connected = state.isDeviceConnected(device.id)
        let isOnline = connected || (probe?.online == true)

        GlassBentoCard(palette: palette, padding: 14) {
            HStack(spacing: 12) {
                PhosphorIconView(icon: .desktop, color: isOnline ? palette.accent : palette.textSecondary, size: 19)
                    .frame(width: 40, height: 40)
                    .background(isOnline ? palette.accentSoft : palette.bgInput)
                    .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                VStack(alignment: .leading, spacing: 2) {
                    Text(device.name)
                        .font(.system(size: 14, weight: .semibold))
                        .foregroundColor(palette.textPrimary)
                    Text(shortDeviceId(device.id))
                        .font(.system(size: 11.5, design: .monospaced))
                        .foregroundColor(palette.textSecondary)
                }
                Spacer()
                if connected {
                    StatusPillView(text: "连接中", tint: palette.success, bg: palette.successSoft)
                } else if probe?.online == true {
                    StatusPillView(text: "\(Int(probe?.rttMs ?? 0)) ms", tint: palette.success, bg: palette.successSoft, mono: true)
                } else {
                    StatusPillView(text: "离线", tint: palette.textTertiary, bg: palette.bgInput)
                }
                PhosphorIconView(icon: .caretRight, color: palette.textTertiary, size: 15)
            }
            .contentShape(Rectangle())
            .onTapGesture { state.selectedDeviceDetailId = device.id }
        }
    }
}

private struct DeviceDetailView: View {
    @ObservedObject var state: AetherAppState
    let device: SavedDevice
    let palette: AetherPalette

    @State private var sessionToken = ""

    var body: some View {
        let probe = state.probeStates[device.id.lowercased()]
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                HStack(spacing: 10) {
                    CircleIconButton(icon: .arrowLeft, palette: palette) {
                        state.selectedDeviceDetailId = nil
                    }
                    VStack(alignment: .leading, spacing: 2) {
                        Text(device.name)
                            .font(.system(size: 19, weight: .semibold))
                            .foregroundColor(palette.textPrimary)
                        Text(probe?.os.isEmpty == false ? probe!.os : device.osHint)
                            .font(.system(size: 12))
                            .foregroundColor(palette.textSecondary)
                    }
                    Spacer()
                    CircleIconButton(icon: .refresh, palette: palette) {
                        state.probeDevice(device)
                    }
                }

                GlassBentoCard(palette: palette, padding: 18, elevated: true) {
                    Text("设备 ID")
                        .font(.system(size: 11.5))
                        .foregroundColor(palette.textTertiary)
                    Spacer().frame(height: 4)
                    HStack {
                        Text(device.id)
                            .font(.system(size: 12, design: .monospaced))
                            .foregroundColor(palette.textPrimary)
                            .lineLimit(1)
                        Spacer()
                        PhosphorIconView(icon: .copy, color: palette.accent, size: 15)
                    }
                    .padding(10)
                    .background(palette.bgInput)
                    .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                    .onTapGesture { state.copyToClipboard(label: "设备 ID", text: device.id) }

                    Spacer().frame(height: 14)

                    PrimaryGlassButton(title: "连接远程桌面", icon: .monitor, palette: palette) {
                        state.connectRemoteDesktop(device)
                    }
                }

                GlassBentoCard(palette: palette, padding: 14) {
                    SecureField("专属中继令牌（重启后需重输）", text: $sessionToken)
                        .textFieldStyle(.roundedBorder)
                        .autocorrectionDisabled()
                        .textInputAutocapitalization(.never)
                    PrimaryGlassButton(title: "应用本次令牌", icon: .checkCircle, palette: palette) {
                        state.setSessionToken(sessionToken, for: device.id)
                        sessionToken = ""
                    }
                }

                LazyVGrid(columns: [GridItem(.flexible(), spacing: 10), GridItem(.flexible(), spacing: 10)], spacing: 10) {
                    ActionTile(icon: .terminal, title: "远程终端", subtitle: "多标签原生 Shell", tint: palette.accent, palette: palette) {
                        state.openWorkspace(for: device, tab: .terminals)
                    }
                    ActionTile(icon: .network, title: "端口映射", subtitle: "正向与反向转发", tint: palette.accent, palette: palette) {
                        state.openWorkspace(for: device, tab: .forwards)
                    }
                    ActionTile(icon: .folder, title: "文件管理", subtitle: "浏览上传与下载", tint: palette.accent, palette: palette) {
                        state.openWorkspace(for: device, tab: .files)
                    }
                    ActionTile(icon: .trash, title: "移除设备", subtitle: "从本机列表删除", tint: palette.danger, palette: palette) {
                        state.removeDevice(device.id)
                    }
                }
            }
            .padding(.horizontal, 16)
            .padding(.top, 12)
            .padding(.bottom, 108)
        }
    }
}

private struct ActionTile: View {
    let icon: PhIcon
    let title: String
    let subtitle: String
    let tint: Color
    let palette: AetherPalette
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            GlassBentoCard(palette: palette, padding: 14) {
                PhosphorIconView(icon: icon, color: tint, size: 18)
                    .frame(width: 36, height: 36)
                    .background(tint.opacity(0.14))
                    .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                Spacer().frame(height: 10)
                Text(title)
                    .font(.system(size: 14, weight: .semibold))
                    .foregroundColor(tint == palette.danger ? tint : palette.textPrimary)
                Spacer().frame(height: 2)
                Text(subtitle)
                    .font(.system(size: 11.5))
                    .foregroundColor(palette.textSecondary)
            }
        }
        .buttonStyle(.plain)
    }
}

private struct AddDeviceSheet: View {
    @ObservedObject var state: AetherAppState
    let palette: AetherPalette
    @Environment(\.dismiss) private var dismiss

    @State private var pairUri = ""
    @State private var name = ""
    @State private var id = ""
    @State private var directAddr = ""
    @State private var relayUrl = ""
    @State private var relayToken = ""

    var body: some View {
        NavigationStack {
            Form {
                Section("快捷导入") {
                    TextField("粘贴配对链接 (aether://pair?...)", text: $pairUri)
                        .autocorrectionDisabled()
                        .textInputAutocapitalization(.never)
                }
                Section("手动填写") {
                    TextField("设备名称（如 工作室主力机）", text: $name)
                    TextField("设备 ID（64位公钥）", text: $id)
                        .autocorrectionDisabled()
                        .textInputAutocapitalization(.never)
                    TextField("局域网直连地址（可选，如 192.168.1.20:4433）", text: $directAddr)
                        .autocorrectionDisabled()
                        .textInputAutocapitalization(.never)
                    TextField("自定义中继地址（可选）", text: $relayUrl)
                        .onChange(of: relayUrl) { _ in relayToken = "" }
                        .autocorrectionDisabled()
                        .textInputAutocapitalization(.never)
                    SecureField("中继令牌（重启后需重输）", text: $relayToken)
                        .autocorrectionDisabled()
                        .textInputAutocapitalization(.never)
                }
            }
            .navigationTitle("添加电脑")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("取消") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("保存") {
                        let cleanUri = pairUri.trimmingCharacters(in: .whitespacesAndNewlines)
                        if cleanUri.lowercased().hasPrefix("aether://") {
                            if state.importPairUri(cleanUri) { dismiss() }
                        } else if !id.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                            state.upsertDevice(SavedDevice(
                                id: id,
                                name: name,
                                directAddr: directAddr,
                                relayUrl: relayUrl,
                                relayToken: relayToken
                            ))
                            dismiss()
                        }
                    }
                }
            }
        }
    }
}
