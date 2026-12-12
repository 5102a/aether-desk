import SwiftUI

struct SettingsView: View {
    @ObservedObject var state: AetherAppState
    let palette: AetherPalette

    @State private var deviceNameDraft = ""
    @State private var relayUrlDraft = ""
    @State private var relayTokenDraft = ""

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                Text("设置")
                    .font(.system(size: 22, weight: .semibold))
                    .foregroundColor(palette.textPrimary)
                    .padding(.vertical, 4)

                // Identity
                GlassBentoCard(palette: palette, padding: 18) {
                    sectionTitle("本机身份（用于电脑端加信任）", icon: .shield)
                    Spacer().frame(height: 10)
                    HStack {
                        Text(state.localEndpointId)
                            .font(.system(size: 11.5, design: .monospaced))
                            .foregroundColor(palette.textPrimary)
                            .lineLimit(2)
                        Spacer()
                        PhosphorIconView(icon: .copy, color: palette.accent, size: 16)
                    }
                    .padding(10)
                    .background(palette.bgInput)
                    .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                    .onTapGesture { state.copyToClipboard(label: "本机设备 ID", text: state.localEndpointId) }

                    Spacer().frame(height: 10)
                    TextField("本机显示名称", text: $deviceNameDraft)
                        .textFieldStyle(.roundedBorder)
                    Spacer().frame(height: 10)
                    HStack(spacing: 8) {
                        SecondaryGlassButton(title: "保存名称", icon: .checkCircle, palette: palette) {
                            state.updatePrefs { $0.deviceName = deviceNameDraft.isEmpty ? "iPhone" : deviceNameDraft }
                            state.showToast("已更新设备名称", tone: .success)
                        }
                        SecondaryGlassButton(title: "复制配对链接", icon: .link, palette: palette) {
                            let uri = state.core.buildPairUri(relayUrl: state.prefs.defaultRelayUrl)
                            state.copyToClipboard(label: "配对链接", text: uri)
                        }
                    }
                }

                // Viewer Control Defaults
                GlassBentoCard(palette: palette, padding: 18) {
                    sectionTitle("控制端默认设置", icon: .monitor)
                    Spacer().frame(height: 10)
                    Picker("默认画质", selection: Binding(
                        get: { state.prefs.defaultQuality },
                        set: { val in state.updatePrefs { $0.defaultQuality = val } }
                    )) {
                        ForEach(QualityOption.allCases) { opt in
                            Text(opt.label).tag(opt.rawValue)
                        }
                    }
                    .pickerStyle(.segmented)

                    Spacer().frame(height: 10)
                    Picker("默认触控方式", selection: Binding(
                        get: { state.prefs.touchMode },
                        set: { val in state.updatePrefs { $0.touchMode = val } }
                    )) {
                        ForEach(TouchInputMode.allCases) { m in
                            Text(m.label).tag(m)
                        }
                    }
                    .pickerStyle(.segmented)

                    Spacer().frame(height: 10)
                    Toggle("右下角实时数据面板", isOn: Binding(
                        get: { state.prefs.showTelemetryOverlay },
                        set: { val in state.updatePrefs { $0.showTelemetryOverlay = val } }
                    ))
                    .foregroundColor(palette.textPrimary)
                }

                // Network & Relay
                GlassBentoCard(palette: palette, padding: 18) {
                    sectionTitle("网络与自定义中继", icon: .globe)
                    Spacer().frame(height: 10)
                    TextField("默认中继 URL（可选）", text: Binding(
                        get: { relayUrlDraft },
                        set: { relayUrlDraft = $0; relayTokenDraft = "" }
                    ))
                        .textFieldStyle(.roundedBorder)
                        .autocorrectionDisabled()
                        .textInputAutocapitalization(.never)
                    Spacer().frame(height: 8)
                    SecureField("中继令牌（重启后需重输）", text: $relayTokenDraft)
                        .textFieldStyle(.roundedBorder)
                        .autocorrectionDisabled()
                        .textInputAutocapitalization(.never)
                    Spacer().frame(height: 10)
                    PrimaryGlassButton(title: "保存网络设置", icon: .checkCircle, palette: palette) {
                        state.updatePrefs {
                            $0.defaultRelayUrl = relayUrlDraft.trimmingCharacters(in: .whitespacesAndNewlines)
                            $0.defaultRelayToken = relayTokenDraft.trimmingCharacters(in: .whitespacesAndNewlines)
                        }
                    }
                }

                // Appearance
                GlassBentoCard(palette: palette, padding: 18) {
                    sectionTitle("外观主题", icon: .sparkles)
                    Spacer().frame(height: 10)
                    Picker("主题", selection: Binding(
                        get: { state.prefs.themeMode },
                        set: { val in state.updatePrefs { $0.themeMode = val } }
                    )) {
                        ForEach(AetherThemeMode.allCases) { mode in
                            Text(mode.label).tag(mode)
                        }
                    }
                    .pickerStyle(.segmented)
                    Spacer().frame(height: 12)
                    Text("AetherDesk iOS · \(sdkVersion())")
                        .font(.system(size: 11.5, design: .monospaced))
                        .foregroundColor(palette.textTertiary)
                }
            }
            .padding(.horizontal, 16)
            .padding(.top, 12)
            .padding(.bottom, 108)
        }
        .onAppear {
            deviceNameDraft = state.prefs.deviceName
            relayUrlDraft = state.prefs.defaultRelayUrl
            relayTokenDraft = state.prefs.defaultRelayToken
        }
    }

    private func sectionTitle(_ text: String, icon: PhIcon) -> some View {
        HStack(spacing: 8) {
            PhosphorIconView(icon: icon, color: palette.accent, size: 17)
            Text(text).font(.system(size: 15, weight: .semibold)).foregroundColor(palette.textPrimary)
        }
    }
}
