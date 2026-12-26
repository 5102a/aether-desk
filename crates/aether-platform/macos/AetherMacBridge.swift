// AetherDesk macOS Apple Silicon (M2 Pro) Native Bridge (Route A2)
//
// Compiled as a static library via `crates/aether-platform/build.rs` when targeting macOS:
//   - ScreenCaptureKit (SCStream -> CVPixelBuffer, zero-copy, showsCursor=false)
//   - VideoToolbox (HEVC Main10 4:2:0 / H.264 High, RealTime=true, 0 B-frames, Annex-B output)
//   - Lossless RGB24 Still-Refinement snapshot capture for razor-sharp static code text
//   - CGEvent normalized mouse + USB HID -> CGKeyCode keyboard injection + anti-stuck-key guard
//   - IOPMAssertion display keep-awake + dynamic ObjC CGVirtualDisplay headless virtual monitor

import Foundation
import AppKit
import ApplicationServices
import CoreImage
import CoreGraphics
import CoreAudio
import CoreMedia
import CoreVideo
import VideoToolbox
import ScreenCaptureKit
import IOKit
import IOKit.pwr_mgt
import ObjectiveC.runtime

// ============================================================================
// C-ABI callback types shared with `crates/aether-platform/src/macos.rs`
// ============================================================================

public typealias AetherMacVideoCallback = @convention(c) (
    UnsafeMutableRawPointer?, // user_ctx
    UnsafePointer<UInt8>,     // annex_b_data
    Int,                      // annex_b_len
    UInt32,                   // frame_id
    UInt8,                    // is_keyframe (0/1)
    UInt64,                   // timestamp_us
    UInt32                    // encode_us
) -> Void

public typealias AetherMacStillRgbCallback = @convention(c) (
    UnsafeMutableRawPointer?, // user_ctx
    UnsafePointer<UInt8>,     // rgb24_data
    Int,                      // rgb24_len
    UInt32,                   // width
    UInt32,                   // height
    UInt32,                   // base_frame_id
    UInt64                    // timestamp_us
) -> Void

public typealias AetherMacAudioCallback = @convention(c) (
    UnsafeMutableRawPointer?, // user_ctx
    UnsafePointer<Float>,     // interleaved_f32_stereo
    Int,                      // sample_count (frames * channels)
    UInt32,                   // sample_rate
    UInt8                     // channels
) -> Void

// ============================================================================
// 1. Permissions & Keep-Awake (IOPMAssertion)
// ============================================================================

// AppKit resets the standard buttons when the window becomes key or sharing
// changes. Own the overlay geometry here instead of also enabling Wry's
// trafficLightPosition, which mutates the title bar on each draw.
@MainActor
private final class DesktopWindowChrome: NSObject {
    static let main = DesktopWindowChrome()
    private weak var window: NSWindow?
    private var pending = false

    func attach(to window: NSWindow) {
        let center = NotificationCenter.default
        center.removeObserver(self)
        self.window = window
        for name in [NSWindow.didBecomeKeyNotification, NSWindow.didResignKeyNotification,
                     NSWindow.didResizeNotification, NSWindow.didExitFullScreenNotification] {
            center.addObserver(self, selector: #selector(schedule), name: name, object: window)
        }
        if let close = window.standardWindowButton(.closeButton) {
            close.postsFrameChangedNotifications = true
            center.addObserver(self, selector: #selector(schedule),
                               name: NSView.frameDidChangeNotification, object: close)
        }
        schedule()
    }

    @objc private func schedule() {
        guard !pending else { return }
        pending = true
        DispatchQueue.main.async {
            self.alignButtons()
            self.pending = false
        }
    }

    private func alignButtons() {
        guard let window, !window.styleMask.contains(.fullScreen),
              let close = window.standardWindowButton(.closeButton),
              let minimize = window.standardWindowButton(.miniaturizeButton),
              let zoom = window.standardWindowButton(.zoomButton) else { return }
        // Preserve AppKit's spacing, hit targets and native behaviour. Match
        // the 36pt shared toolbar and 14pt left inset in window-chrome.ts.
        let first = close.convert(close.bounds, to: nil)
        let dx = 14 - first.minX
        let dy = window.frame.height - 18 - first.midY
        guard abs(dx) >= 0.5 || abs(dy) >= 0.5 else { return }
        for button in [close, minimize, zoom] {
            guard let parent = button.superview else { continue }
            let frame = button.convert(button.bounds, to: nil).offsetBy(dx: dx, dy: dy)
            button.setFrameOrigin(parent.convert(frame, from: nil).origin)
        }
    }
}

@MainActor
@_cdecl("aether_mac_install_window_chrome")
public func aether_mac_install_window_chrome(_ pointer: UnsafeMutableRawPointer) {
    DesktopWindowChrome.main.attach(to: Unmanaged<NSWindow>.fromOpaque(pointer).takeUnretainedValue())
}

// UI status only. Never trigger a system prompt or enumerate windows here.
@_cdecl("aether_mac_preflight_permissions")
public func aether_mac_preflight_permissions(
    outScreenCapture: UnsafeMutablePointer<UInt8>?,
    outAccessibility: UnsafeMutablePointer<UInt8>?
) {
    outScreenCapture?.pointee = CGPreflightScreenCaptureAccess() ? 1 : 0
    outAccessibility?.pointee = AXIsProcessTrusted() ? 1 : 0
}

@_cdecl("aether_mac_check_permissions")
public func aether_mac_check_permissions(
    outScreenCapture: UnsafeMutablePointer<UInt8>?,
    outAccessibility: UnsafeMutablePointer<UInt8>?
) {
    let preflightSc = CGPreflightScreenCaptureAccess()
    var scGranted = preflightSc
    var liveErrDesc = "skipped"
    // On macOS 15 Sequoia, CGPreflightScreenCaptureAccess() can stay stale/false after permission
    // changes or ad-hoc re-signing; perform a live ScreenCaptureKit check as the true authority.
    if !scGranted {
        if #available(macOS 13.0, *) {
            let sem = DispatchSemaphore(value: 0)
            var liveOk = false
            SCShareableContent.getExcludingDesktopWindows(false, onScreenWindowsOnly: true) { content, err in
                if let err = err {
                    liveErrDesc = err.localizedDescription
                } else if let content = content, !content.displays.isEmpty {
                    liveOk = true
                    liveErrDesc = "ok(\(content.displays.count) displays)"
                } else {
                    liveErrDesc = "empty_displays"
                }
                sem.signal()
            }
            let waitRes = sem.wait(timeout: .now() + .milliseconds(800))
            if waitRes == .timedOut {
                liveErrDesc = "timeout"
            }
            if liveOk {
                scGranted = true
            }
        }
    }
    let axGranted = AXIsProcessTrusted()
    let bundleId = Bundle.main.bundleIdentifier ?? "<none>"
    let execPath = Bundle.main.executablePath ?? CommandLine.arguments.first ?? "<unknown>"
    NSLog(
        "[AetherMacBridge] permissions check bundle=%@ exec=%@ preflightSC=%d liveSC=%@ finalSC=%d AX=%d",
        bundleId,
        execPath,
        preflightSc ? 1 : 0,
        liveErrDesc,
        scGranted ? 1 : 0,
        axGranted ? 1 : 0
    )
    outScreenCapture?.pointee = scGranted ? 1 : 0
    outAccessibility?.pointee = axGranted ? 1 : 0
}

@_cdecl("aether_mac_request_permissions")
public func aether_mac_request_permissions(kind: UInt8) {
    if kind == 0 {
        _ = CGRequestScreenCaptureAccess()
    } else {
        let key = kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String
        let opts = [key: true] as CFDictionary
        _ = AXIsProcessTrustedWithOptions(opts)
    }
}

@_cdecl("aether_mac_start_keep_awake")
public func aether_mac_start_keep_awake() -> UInt32 {
    var assertionID: IOPMAssertionID = 0
    let reason = "AetherDesk active remote desktop session" as CFString
    let status = IOPMAssertionCreateWithName(
        kIOPMAssertionTypePreventUserIdleDisplaySleep as CFString,
        IOPMAssertionLevel(kIOPMAssertionLevelOn),
        reason,
        &assertionID
    )
    return status == kIOReturnSuccess ? assertionID : 0
}

@_cdecl("aether_mac_stop_keep_awake")
public func aether_mac_stop_keep_awake(assertionId: UInt32) {
    if assertionId != 0 {
        IOPMAssertionRelease(assertionId)
    }
}

// ============================================================================
// 2. Display Discovery & Dynamic CGVirtualDisplay (Clamshell / Resolution Match)
// ============================================================================

@_cdecl("aether_mac_list_displays")
public func aether_mac_list_displays(
    outDisplayIds: UnsafeMutablePointer<UInt32>?,
    outWidths: UnsafeMutablePointer<UInt32>?,
    outHeights: UnsafeMutablePointer<UInt32>?,
    outScales: UnsafeMutablePointer<UInt32>?,
    outRefreshHz: UnsafeMutablePointer<UInt16>?,
    outIsPrimary: UnsafeMutablePointer<UInt8>?,
    maxCount: UInt32
) -> UInt32 {
    guard maxCount > 0 else { return 0 }
    var ids = [CGDirectDisplayID](repeating: 0, count: Int(maxCount))
    var count: UInt32 = 0
    let err = CGGetActiveDisplayList(maxCount, &ids, &count)
    guard err == .success else { return 0 }

    let n = min(count, maxCount)
    for i in 0..<Int(n) {
        let did = ids[i]
        let bounds = CGDisplayBounds(did)
        let mode = CGDisplayCopyDisplayMode(did)
        let pixelW = UInt32(mode?.pixelWidth ?? Int(bounds.width))
        let pixelH = UInt32(mode?.pixelHeight ?? Int(bounds.height))
        let scale = bounds.width > 0 ? UInt32((Double(pixelW) / Double(bounds.width)) * 1000.0) : 1000
        let hz = UInt16(max(30, Int(mode?.refreshRate ?? 60.0)))

        outDisplayIds?[i] = did
        outWidths?[i] = pixelW
        outHeights?[i] = pixelH
        outScales?[i] = scale
        outRefreshHz?[i] = hz
        outIsPrimary?[i] = CGDisplayIsMain(did) != 0 ? 1 : 0
    }
    return n
}

private final class VirtualDisplayHolder {
    let displayObject: AnyObject
    let displayId: UInt32

    init(displayObject: AnyObject, displayId: UInt32) {
        self.displayObject = displayObject
        self.displayId = displayId
    }
}

@_cdecl("aether_mac_create_virtual_display")
public func aether_mac_create_virtual_display(
    width: UInt32,
    height: UInt32,
    refreshHz: UInt16,
    hidpi: UInt8,
    outDisplayId: UnsafeMutablePointer<UInt32>?
) -> UnsafeMutableRawPointer? {
    guard
        let descCls = NSClassFromString("CGVirtualDisplayDescriptor") as? NSObject.Type,
        let modeCls = NSClassFromString("CGVirtualDisplayMode") as? NSObject.Type,
        let settingsCls = NSClassFromString("CGVirtualDisplaySettings") as? NSObject.Type,
        let vdCls = NSClassFromString("CGVirtualDisplay") as? NSObject.Type
    else {
        return nil
    }

    let desc = descCls.init()
    desc.setValue("AetherDesk Virtual Display", forKey: "name")
    desc.setValue(NSNumber(value: width), forKey: "maxPixelsWide")
    desc.setValue(NSNumber(value: height), forKey: "maxPixelsHigh")
    desc.setValue(NSValue(size: NSSize(width: 600, height: 340)), forKey: "sizeInMillimeters")
    desc.setValue(NSNumber(value: 0xAE01 as UInt32), forKey: "productID")
    desc.setValue(NSNumber(value: 0xAE00 as UInt32), forKey: "vendorID")
    desc.setValue(NSNumber(value: 1 as UInt32), forKey: "serialNum")

    typealias InitDisplayFn = @convention(c) (AnyObject, Selector, AnyObject) -> AnyObject?
    let initSel = NSSelectorFromString("initWithDescriptor:")
    let allocObj = vdCls.perform(NSSelectorFromString("alloc")).takeUnretainedValue()
    guard let initImp = class_getMethodImplementation(vdCls, initSel) else { return nil }
    let initFn = unsafeBitCast(initImp, to: InitDisplayFn.self)
    guard let vdObj = initFn(allocObj, initSel, desc) else { return nil }

    // Create mode via `initWithWidth:height:refreshRate:`
    typealias InitModeFn = @convention(c) (AnyObject, Selector, UInt32, UInt32, Double) -> AnyObject?
    let modeSel = NSSelectorFromString("initWithWidth:height:refreshRate:")
    let modeAlloc = modeCls.perform(NSSelectorFromString("alloc")).takeUnretainedValue()
    guard let modeImp = class_getMethodImplementation(modeCls, modeSel) else { return nil }
    let modeFn = unsafeBitCast(modeImp, to: InitModeFn.self)
    guard let modeObj = modeFn(modeAlloc, modeSel, width, height, Double(refreshHz)) else {
        return nil
    }

    let settings = settingsCls.init()
    settings.setValue(NSNumber(value: hidpi != 0 ? 1 : 0), forKey: "hiDPI")
    settings.setValue([modeObj], forKey: "modes")

    typealias ApplySettingsFn = @convention(c) (AnyObject, Selector, AnyObject) -> Bool
    let applySel = NSSelectorFromString("applySettings:")
    guard let applyImp = class_getMethodImplementation(vdCls, applySel) else { return nil }
    let applyFn = unsafeBitCast(applyImp, to: ApplySettingsFn.self)
    guard applyFn(vdObj, applySel, settings) else { return nil }

    let displayId = (vdObj.value(forKey: "displayID") as? NSNumber)?.uint32Value ?? 0
    outDisplayId?.pointee = displayId

    let holder = VirtualDisplayHolder(displayObject: vdObj, displayId: displayId)
    return Unmanaged.passRetained(holder).toOpaque()
}

@_cdecl("aether_mac_destroy_virtual_display")
public func aether_mac_destroy_virtual_display(handle: UnsafeMutableRawPointer?) {
    guard let handle = handle else { return }
    Unmanaged<VirtualDisplayHolder>.fromOpaque(handle).release()
}

// ============================================================================
// 3. Zero-Copy ScreenCaptureKit -> VideoToolbox HEVC 10-bit 4:2:0 / H.264 Pipeline
// ============================================================================

@available(macOS 13.0, *)
private final class MacCaptureEncodePipeline: NSObject, SCStreamOutput, SCStreamDelegate {
    private let displayId: CGDirectDisplayID
    private let codecIsHevc: Bool
    private let bitDepth: UInt8
    private let width: Int32
    private let height: Int32
    private let targetFps: Int32
    private let userCtx: UnsafeMutableRawPointer?
    private let videoCallback: AetherMacVideoCallback
    private let stillCallback: AetherMacStillRgbCallback?
    private var audioCallback: AetherMacAudioCallback?

    private let stateLock = NSLock()
    private let captureQueue = DispatchQueue(label: "com.aetherdesk.sck.capture", qos: .userInteractive)
    private let audioQueue = DispatchQueue(label: "com.aetherdesk.sck.audio", qos: .userInteractive)
    private var vtSession: VTCompressionSession?
    private var scStream: SCStream?
    private var capturedDisplay: SCDisplay?
    private var nextFrameId: UInt32 = 0
    private var forceNextKeyframe: Bool = true
    private var pendingStillRgb: Bool = false
    private var encodeStartUsMap: [UInt32: UInt64] = [:]

    init(
        displayId: CGDirectDisplayID,
        codecIsHevc: Bool,
        bitDepth: UInt8,
        width: Int32,
        height: Int32,
        targetFps: Int32,
        bitrateKbps: Int32,
        userCtx: UnsafeMutableRawPointer?,
        videoCallback: @escaping AetherMacVideoCallback,
        stillCallback: AetherMacStillRgbCallback?
    ) throws {
        self.displayId = displayId
        self.codecIsHevc = codecIsHevc
        self.bitDepth = bitDepth
        self.width = width
        self.height = height
        self.targetFps = max(1, targetFps)
        self.userCtx = userCtx
        self.videoCallback = videoCallback
        self.stillCallback = stillCallback
        super.init()

        try setupVideoToolbox(bitrateKbps: bitrateKbps)
    }

    private func setupVideoToolbox(bitrateKbps: Int32) throws {
        let codecType: CMVideoCodecType = codecIsHevc ? kCMVideoCodecType_HEVC : kCMVideoCodecType_H264
        let encoderSpec: [CFString: Any] = [
            kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder: true,
        ]

        let outputCallback: VTCompressionOutputCallback = { refcon, sourceFrameRefcon, status, _, sampleBuffer in
            if status != noErr {
                NSLog("[AetherMacBridge] VTCompressionOutputCallback error status=%d", status)
                return
            }
            guard let refcon = refcon, let sampleBuffer = sampleBuffer else { return }
            let pipeline = Unmanaged<MacCaptureEncodePipeline>.fromOpaque(refcon).takeUnretainedValue()
            let frameId = UInt32(UInt(bitPattern: sourceFrameRefcon))
            pipeline.handleEncodedSample(sampleBuffer: sampleBuffer, frameId: frameId)
        }

        var session: VTCompressionSession?
        let status = VTCompressionSessionCreate(
            allocator: kCFAllocatorDefault,
            width: width,
            height: height,
            codecType: codecType,
            encoderSpecification: encoderSpec as CFDictionary,
            imageBufferAttributes: nil,
            compressedDataAllocator: nil,
            outputCallback: outputCallback,
            refcon: Unmanaged.passUnretained(self).toOpaque(),
            compressionSessionOut: &session
        )
        guard status == noErr, let vt = session else {
            throw NSError(domain: "AetherMacBridge", code: Int(status), userInfo: [
                NSLocalizedDescriptionKey: "VTCompressionSessionCreate failed with status \(status)"
            ])
        }

        // Strict Route A2 low-latency hardware encoder parameters (0 B-frames, RealTime priority,
        // long GOP relying on instant PLI RequestKeyframe instead of periodic 2s IDR spikes).
        VTSessionSetProperty(vt, key: kVTCompressionPropertyKey_RealTime, value: kCFBooleanTrue)
        VTSessionSetProperty(vt, key: kVTCompressionPropertyKey_AllowFrameReordering, value: kCFBooleanFalse)
        VTSessionSetProperty(vt, key: kVTCompressionPropertyKey_MaximizePowerEfficiency, value: kCFBooleanFalse)
        VTSessionSetProperty(vt, key: kVTCompressionPropertyKey_ExpectedFrameRate, value: NSNumber(value: targetFps))
        VTSessionSetProperty(vt, key: kVTCompressionPropertyKey_MaxKeyFrameInterval, value: NSNumber(value: targetFps * 30))

        let profile: CFString
        if codecIsHevc {
            profile = (bitDepth >= 10)
                ? kVTProfileLevel_HEVC_Main10_AutoLevel
                : kVTProfileLevel_HEVC_Main_AutoLevel
        } else {
            profile = kVTProfileLevel_H264_High_AutoLevel
        }
        VTSessionSetProperty(vt, key: kVTCompressionPropertyKey_ProfileLevel, value: profile)

        // BT.709 color tags to match Viewer `wgpu` BT.709 shader exactly.
        VTSessionSetProperty(vt, key: kVTCompressionPropertyKey_ColorPrimaries, value: kCVImageBufferColorPrimaries_ITU_R_709_2)
        VTSessionSetProperty(vt, key: kVTCompressionPropertyKey_TransferFunction, value: kCVImageBufferTransferFunction_ITU_R_709_2)
        VTSessionSetProperty(vt, key: kVTCompressionPropertyKey_YCbCrMatrix, value: kCVImageBufferYCbCrMatrix_ITU_R_709_2)

        self.vtSession = vt
        setBitrate(kbps: bitrateKbps)
        VTCompressionSessionPrepareToEncodeFrames(vt)
    }

    func start() throws {
        let contentSem = DispatchSemaphore(value: 0)
        var fetchError: Error?
        var targetDisplay: SCDisplay?
        var excludedWindows: [SCWindow] = []
        let privacyWinIds = AetherMacPrivacyCurtain.shared.activeWindowIDs()

        SCShareableContent.getExcludingDesktopWindows(false, onScreenWindowsOnly: true) { [weak self] content, error in
            defer { contentSem.signal() }
            guard let self = self else { return }
            if let error = error {
                fetchError = error
                return
            }
            guard let content = content else {
                fetchError = NSError(domain: "AetherMacBridge", code: -1)
                return
            }
            targetDisplay = content.displays.first(where: { $0.displayID == self.displayId }) ?? content.displays.first
            if !privacyWinIds.isEmpty {
                excludedWindows = content.windows.filter { privacyWinIds.contains($0.windowID) }
            }
            if targetDisplay == nil {
                fetchError = NSError(domain: "AetherMacBridge", code: -2)
            }
        }

        if contentSem.wait(timeout: .now() + .seconds(5)) == .timedOut {
            throw NSError(domain: "AetherMacBridge", code: -10, userInfo: [
                NSLocalizedDescriptionKey: "SCShareableContent timed out (5s); check Screen Recording permission"
            ])
        }
        if let err = fetchError {
            throw err
        }
        guard let display = targetDisplay else {
            throw NSError(domain: "AetherMacBridge", code: -2)
        }
        self.capturedDisplay = display

        let filter = SCContentFilter(display: display, excludingWindows: excludedWindows)

        // ScreenCaptureKit officially supports only BGRA, 420v, 420f, and l10r (10-bit RGB).
        // `kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange` is NOT valid for SCStreamConfiguration
        // and causes startCapture to fail on macOS. Try l10r for 10-bit HEVC, falling back to 420v / BGRA.
        let candidateFormats: [OSType] = (self.codecIsHevc && self.bitDepth >= 10)
            ? [
                kCVPixelFormatType_ARGB2101010LEPacked,
                kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                kCVPixelFormatType_32BGRA,
            ]
            : [
                kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                kCVPixelFormatType_32BGRA,
            ]

        var lastErr: Error?
        for pixFmt in candidateFormats {
            let cfg = SCStreamConfiguration()
            cfg.width = Int(self.width)
            cfg.height = Int(self.height)
            cfg.minimumFrameInterval = CMTime(value: 1, timescale: self.targetFps)
            cfg.showsCursor = false // Independent hardware cursor channel
            cfg.queueDepth = 2
            cfg.pixelFormat = pixFmt
            cfg.colorSpaceName = CGColorSpace.sRGB
            cfg.colorMatrix = kCVImageBufferYCbCrMatrix_ITU_R_709_2
            if #available(macOS 15.0, *) {
                cfg.captureDynamicRange = .SDR
            }
            cfg.capturesAudio = true
            cfg.excludesCurrentProcessAudio = true
            cfg.sampleRate = 48000
            cfg.channelCount = 2

            let stream = SCStream(filter: filter, configuration: cfg, delegate: self)
            do {
                try stream.addStreamOutput(self, type: .screen, sampleHandlerQueue: self.captureQueue)
                try? stream.addStreamOutput(self, type: .audio, sampleHandlerQueue: self.audioQueue)
                let startSem = DispatchSemaphore(value: 0)
                var capErr: Error?
                stream.startCapture { err in
                    capErr = err
                    startSem.signal()
                }
                if startSem.wait(timeout: .now() + .seconds(5)) == .timedOut {
                    capErr = NSError(domain: "AetherMacBridge", code: -11, userInfo: [
                        NSLocalizedDescriptionKey: "SCStream startCapture timed out (5s)"
                    ])
                }
                if let capErr = capErr {
                    NSLog("[AetherMacBridge] SCStream startCapture failed for pixelFormat=0x%08x: %@", pixFmt, capErr.localizedDescription)
                    lastErr = capErr
                    continue
                }
                NSLog("[AetherMacBridge] SCStream started successfully (%dx%d @ %dfps, pixelFormat=0x%08x)", self.width, self.height, self.targetFps, pixFmt)
                self.scStream = stream
                AetherActivePipelineRegistry.shared.register(self)
                return
            } catch {
                NSLog("[AetherMacBridge] SCStream addStreamOutput failed for pixelFormat=0x%08x: %@", pixFmt, error.localizedDescription)
                lastErr = error
            }
        }

        throw lastErr ?? NSError(domain: "AetherMacBridge", code: -3)
    }

    func stop() {
        AetherActivePipelineRegistry.shared.unregister(self)
        if let stream = scStream {
            let sem = DispatchSemaphore(value: 0)
            stream.stopCapture { _ in sem.signal() }
            _ = sem.wait(timeout: .now() + .seconds(2))
            scStream = nil
        }
        capturedDisplay = nil
        if let vt = vtSession {
            VTCompressionSessionCompleteFrames(vt, untilPresentationTimeStamp: .invalid)
            VTCompressionSessionInvalidate(vt)
            vtSession = nil
        }
    }

    func refreshPrivacyExclusion() {
        guard let stream = scStream, let display = capturedDisplay else { return }
        let privacyWinIds = AetherMacPrivacyCurtain.shared.activeWindowIDs()
        SCShareableContent.getExcludingDesktopWindows(false, onScreenWindowsOnly: true) { content, _ in
            guard let content = content else { return }
            let excluded = privacyWinIds.isEmpty
                ? []
                : content.windows.filter { privacyWinIds.contains($0.windowID) }
            let newFilter = SCContentFilter(display: display, excludingWindows: excluded)
            stream.updateContentFilter(newFilter) { err in
                if let err = err {
                    NSLog("[AetherMacBridge] updateContentFilter failed: %@", err.localizedDescription)
                }
            }
        }
    }

    func setBitrate(kbps: Int32) {
        guard let vt = vtSession else { return }
        let bps = max(500, Int(kbps)) * 1000
        VTSessionSetProperty(vt, key: kVTCompressionPropertyKey_AverageBitRate, value: NSNumber(value: bps))
        let bytesPerSec = Double(bps) / 8.0 * 1.5
        let limits: [NSNumber] = [NSNumber(value: bytesPerSec), NSNumber(value: 1.0)]
        VTSessionSetProperty(vt, key: kVTCompressionPropertyKey_DataRateLimits, value: limits as CFArray)
    }

    func forceKeyframe() {
        stateLock.lock()
        forceNextKeyframe = true
        stateLock.unlock()
    }

    func requestStillRgb() {
        stateLock.lock()
        pendingStillRgb = true
        stateLock.unlock()
    }

    func setAudioCallback(_ cb: AetherMacAudioCallback?) {
        stateLock.lock()
        audioCallback = cb
        stateLock.unlock()
    }

    private func handleAudioSampleBuffer(_ sampleBuffer: CMSampleBuffer) {
        stateLock.lock()
        let cb = audioCallback
        stateLock.unlock()
        guard let cb = cb else { return }
        guard sampleBuffer.isValid else { return }
        let frameCount = CMSampleBufferGetNumSamples(sampleBuffer)
        guard frameCount > 0 else { return }

        // Allocate space for up to 2 non-interleaved stereo AudioBuffers.
        let ablSize = MemoryLayout<AudioBufferList>.size + MemoryLayout<AudioBuffer>.size
        let ablRaw = UnsafeMutableRawPointer.allocate(
            byteCount: ablSize,
            alignment: MemoryLayout<AudioBufferList>.alignment
        )
        defer { ablRaw.deallocate() }
        let ablPtr = ablRaw.assumingMemoryBound(to: AudioBufferList.self)
        var blockBuffer: CMBlockBuffer?
        let status = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sampleBuffer,
            bufferListSizeNeededOut: nil,
            bufferListOut: ablPtr,
            bufferListSize: ablSize,
            blockBufferAllocator: nil,
            blockBufferMemoryAllocator: nil,
            flags: kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment,
            blockBufferOut: &blockBuffer
        )
        guard status == noErr else { return }

        let bufs = UnsafeMutableAudioBufferListPointer(ablPtr)
        if bufs.count == 2,
           let lPtr = bufs[0].mData?.assumingMemoryBound(to: Float.self),
           let rPtr = bufs[1].mData?.assumingMemoryBound(to: Float.self) {
            let n = min(frameCount, Int(bufs[0].mDataByteSize) / MemoryLayout<Float>.size)
            guard n > 0 else { return }
            var interleaved = [Float](repeating: 0, count: n * 2)
            for i in 0..<n {
                interleaved[i * 2] = lPtr[i]
                interleaved[i * 2 + 1] = rPtr[i]
            }
            interleaved.withUnsafeBufferPointer { ptr in
                if let base = ptr.baseAddress {
                    cb(userCtx, base, n * 2, 48000, 2)
                }
            }
        } else if bufs.count == 1,
                  let dataPtr = bufs[0].mData?.assumingMemoryBound(to: Float.self) {
            let totalFloats = Int(bufs[0].mDataByteSize) / MemoryLayout<Float>.size
            let ch = Int(bufs[0].mNumberChannels)
            if ch == 2 && totalFloats >= frameCount * 2 {
                cb(userCtx, dataPtr, frameCount * 2, 48000, 2)
            } else if ch == 1 && totalFloats >= frameCount {
                var interleaved = [Float](repeating: 0, count: frameCount * 2)
                for i in 0..<frameCount {
                    let s = dataPtr[i]
                    interleaved[i * 2] = s
                    interleaved[i * 2 + 1] = s
                }
                interleaved.withUnsafeBufferPointer { ptr in
                    if let base = ptr.baseAddress {
                        cb(userCtx, base, frameCount * 2, 48000, 2)
                    }
                }
            }
        }
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sampleBuffer: CMSampleBuffer, of type: SCStreamOutputType) {
        if type == .audio {
            handleAudioSampleBuffer(sampleBuffer)
            return
        }
        guard type == .screen, let vt = vtSession else { return }
        guard sampleBuffer.isValid else { return }
        if let attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
           let statusRaw = attachments.first?[.status] as? Int,
           let frameStatus = SCFrameStatus(rawValue: statusRaw),
           frameStatus != .complete {
            return
        }
        guard let pixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer) else { return }

        stateLock.lock()
        nextFrameId &+= 1
        let frameId = nextFrameId
        let forceIdr = forceNextKeyframe
        forceNextKeyframe = false
        let captureStill = pendingStillRgb
        pendingStillRgb = false
        encodeStartUsMap[frameId] = currentUnixMicros()
        stateLock.unlock()

        let pts = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
        let frameProps: CFDictionary? = forceIdr
            ? ([kVTEncodeFrameOptionKey_ForceKeyFrame: kCFBooleanTrue] as CFDictionary)
            : nil

        // Zero-copy GPU CVPixelBuffer handoff directly into VideoToolbox hardware encoder.
        var flagsOut = VTEncodeInfoFlags()
        let encStatus = VTCompressionSessionEncodeFrame(
            vt,
            imageBuffer: pixelBuffer,
            presentationTimeStamp: pts,
            duration: .invalid,
            frameProperties: frameProps,
            sourceFrameRefcon: UnsafeMutableRawPointer(bitPattern: UInt(frameId)),
            infoFlagsOut: &flagsOut
        )
        if encStatus != noErr {
            NSLog("[AetherMacBridge] VTCompressionSessionEncodeFrame failed status=%d frameId=%u", encStatus, frameId)
        } else if frameId == 1 {
            NSLog("[AetherMacBridge] submitted first SCStream frame to VideoToolbox (frameId=1, forceIdr=%d)", forceIdr ? 1 : 0)
        }

        if captureStill, let cb = stillCallback {
            emitStillRgbSnapshot(pixelBuffer: pixelBuffer, baseFrameId: frameId, callback: cb)
        }
    }

    private let ciContext = CIContext(options: [.useSoftwareRenderer: false])

    private func emitStillRgbSnapshot(
        pixelBuffer: CVPixelBuffer,
        baseFrameId: UInt32,
        callback: AetherMacStillRgbCallback
    ) {
        let ciImage = CIImage(cvPixelBuffer: pixelBuffer)
        let extent = ciImage.extent
        let w = Int(extent.width)
        let h = Int(extent.height)
        guard w > 0, h > 0 else { return }

        var rgba = [UInt8](repeating: 0, count: w * h * 4)
        let cs = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()
        ciContext.render(
            ciImage,
            toBitmap: &rgba,
            rowBytes: w * 4,
            bounds: extent,
            format: .RGBA8,
            colorSpace: cs
        )

        let ts = currentUnixMicros()
        rgba.withUnsafeBufferPointer { buf in
            if let base = buf.baseAddress {
                callback(userCtx, base, buf.count, UInt32(w), UInt32(h), baseFrameId, ts)
            }
        }
    }

    private func handleEncodedSample(sampleBuffer: CMSampleBuffer, frameId: UInt32) {
        // Keyframes may omit sample attachments or omit `kCMSampleAttachmentKey_NotSync`;
        // never drop a sample when attachments are absent!
        let attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: false) as? [[CFString: Any]]
        let notSync = (attachments?.first?[kCMSampleAttachmentKey_NotSync] as? Bool) ?? false
        let isKeyframe = !notSync

        // Obtain compressed data pointer first so we can pre-allocate `annexB` once with zero reallocs.
        guard let blockBuf = CMSampleBufferGetDataBuffer(sampleBuffer) else { return }
        var totalLen: Int = 0
        var dataPtr: UnsafeMutablePointer<Int8>?
        guard CMBlockBufferGetDataPointer(
            blockBuf, atOffset: 0, lengthAtOffsetOut: nil, totalLengthOut: &totalLen, dataPointerOut: &dataPtr
        ) == kCMBlockBufferNoErr, let rawPtr = dataPtr else { return }

        var annexB = Data(capacity: totalLen + 128)
        let startCode: [UInt8] = [0x00, 0x00, 0x00, 0x01]

        // Prepend VPS/SPS/PPS parameter sets before keyframes for self-contained Annex-B decoding.
        if isKeyframe, let fmtDesc = CMSampleBufferGetFormatDescription(sampleBuffer) {
            if codecIsHevc {
                var paramCount: Int = 0
                CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                    fmtDesc, parameterSetIndex: 0, parameterSetPointerOut: nil,
                    parameterSetSizeOut: nil, parameterSetCountOut: &paramCount, nalUnitHeaderLengthOut: nil
                )
                for idx in 0..<paramCount {
                    var ptr: UnsafePointer<UInt8>?
                    var size: Int = 0
                    if CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                        fmtDesc, parameterSetIndex: idx, parameterSetPointerOut: &ptr,
                        parameterSetSizeOut: &size, parameterSetCountOut: nil, nalUnitHeaderLengthOut: nil
                    ) == noErr, let ptr = ptr {
                        annexB.append(contentsOf: startCode)
                        annexB.append(ptr, count: size)
                    }
                }
            } else {
                var paramCount: Int = 0
                CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    fmtDesc, parameterSetIndex: 0, parameterSetPointerOut: nil,
                    parameterSetSizeOut: nil, parameterSetCountOut: &paramCount, nalUnitHeaderLengthOut: nil
                )
                for idx in 0..<paramCount {
                    var ptr: UnsafePointer<UInt8>?
                    var size: Int = 0
                    if CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                        fmtDesc, parameterSetIndex: idx, parameterSetPointerOut: &ptr,
                        parameterSetSizeOut: &size, parameterSetCountOut: nil, nalUnitHeaderLengthOut: nil
                    ) == noErr, let ptr = ptr {
                        annexB.append(contentsOf: startCode)
                        annexB.append(ptr, count: size)
                    }
                }
            }
        }

        // Convert length-prefixed AVCC/HVCC NAL units into Annex-B start-code stream.
        let bytes = UnsafeRawPointer(rawPtr).assumingMemoryBound(to: UInt8.self)
        var offset = 0
        while offset + 4 <= totalLen {
            let naluLen =
                (Int(bytes[offset]) << 24) |
                (Int(bytes[offset + 1]) << 16) |
                (Int(bytes[offset + 2]) << 8) |
                Int(bytes[offset + 3])
            offset += 4
            if naluLen <= 0 || offset + naluLen > totalLen { break }
            annexB.append(contentsOf: startCode)
            annexB.append(bytes.advanced(by: offset), count: naluLen)
            offset += naluLen
        }

        let nowUs = currentUnixMicros()
        stateLock.lock()
        let startUs = encodeStartUsMap.removeValue(forKey: frameId) ?? nowUs
        stateLock.unlock()
        let encodeUs = UInt32(min(UInt64(UInt32.max), nowUs >= startUs ? nowUs - startUs : 0))

        if frameId == 1 {
            NSLog("[AetherMacBridge] encoded first Annex-B video frame (frameId=1, keyframe=%d, bytes=%d)", isKeyframe ? 1 : 0, annexB.count)
        }
        annexB.withUnsafeBytes { rawBuf in
            if let base = rawBuf.baseAddress?.assumingMemoryBound(to: UInt8.self) {
                videoCallback(userCtx, base, rawBuf.count, frameId, isKeyframe ? 1 : 0, nowUs, encodeUs)
            }
        }
    }
}

private func currentUnixMicros() -> UInt64 {
    UInt64(Date().timeIntervalSince1970 * 1_000_000.0)
}

@_cdecl("aether_mac_pipeline_start")
public func aether_mac_pipeline_start(
    displayId: UInt32,
    codecIsHevc: UInt8,
    bitDepth: UInt8,
    width: UInt32,
    height: UInt32,
    targetFps: UInt16,
    bitrateKbps: UInt32,
    userCtx: UnsafeMutableRawPointer?,
    videoCallback: AetherMacVideoCallback,
    stillCallback: AetherMacStillRgbCallback?
) -> UnsafeMutableRawPointer? {
    if #available(macOS 13.0, *) {
        do {
            let pipeline = try MacCaptureEncodePipeline(
                displayId: displayId,
                codecIsHevc: codecIsHevc != 0,
                bitDepth: bitDepth,
                width: Int32(width),
                height: Int32(height),
                targetFps: Int32(targetFps),
                bitrateKbps: Int32(bitrateKbps),
                userCtx: userCtx,
                videoCallback: videoCallback,
                stillCallback: stillCallback
            )
            try pipeline.start()
            return Unmanaged.passRetained(pipeline).toOpaque()
        } catch {
            NSLog("[AetherMacBridge] aether_mac_pipeline_start failed: %@", error.localizedDescription)
            return nil
        }
    }
    return nil
}

@_cdecl("aether_mac_pipeline_set_bitrate")
public func aether_mac_pipeline_set_bitrate(handle: UnsafeMutableRawPointer?, bitrateKbps: UInt32) {
    if #available(macOS 13.0, *), let handle = handle {
        Unmanaged<MacCaptureEncodePipeline>.fromOpaque(handle)
            .takeUnretainedValue()
            .setBitrate(kbps: Int32(bitrateKbps))
    }
}

@_cdecl("aether_mac_pipeline_force_keyframe")
public func aether_mac_pipeline_force_keyframe(handle: UnsafeMutableRawPointer?) {
    if #available(macOS 13.0, *), let handle = handle {
        Unmanaged<MacCaptureEncodePipeline>.fromOpaque(handle)
            .takeUnretainedValue()
            .forceKeyframe()
    }
}

@_cdecl("aether_mac_pipeline_request_still_rgb")
public func aether_mac_pipeline_request_still_rgb(handle: UnsafeMutableRawPointer?) {
    if #available(macOS 13.0, *), let handle = handle {
        Unmanaged<MacCaptureEncodePipeline>.fromOpaque(handle)
            .takeUnretainedValue()
            .requestStillRgb()
    }
}

@_cdecl("aether_mac_pipeline_set_audio_callback")
public func aether_mac_pipeline_set_audio_callback(
    handle: UnsafeMutableRawPointer?,
    audioCallback: AetherMacAudioCallback?
) {
    if #available(macOS 13.0, *), let handle = handle {
        Unmanaged<MacCaptureEncodePipeline>.fromOpaque(handle)
            .takeUnretainedValue()
            .setAudioCallback(audioCallback)
    }
}

@_cdecl("aether_mac_pipeline_stop")
public func aether_mac_pipeline_stop(handle: UnsafeMutableRawPointer?) {
    if #available(macOS 13.0, *), let handle = handle {
        let pipeline = Unmanaged<MacCaptureEncodePipeline>.fromOpaque(handle).takeRetainedValue()
        pipeline.stop()
    }
}

// ============================================================================
// 4. Native CGEvent Mouse & Keyboard Input Injection (Anti-Stuck-Key Guarded)
// ============================================================================

private final class MacInputState {
    let lock = NSLock()
    let source = CGEventSource(stateID: .hidSystemState)
    var pressedKeys: Set<CGKeyCode> = []
    var activeFlags: CGEventFlags = []
    var pressedButtons: Set<UInt8> = []

    func flagForKeyCode(_ code: CGKeyCode) -> CGEventFlags? {
        switch code {
        case 0x37, 0x36: return .maskCommand
        case 0x3B, 0x3E: return .maskControl
        case 0x3A, 0x3D: return .maskAlternate
        case 0x38, 0x3C: return .maskShift
        default: return nil
        }
    }
}

private let globalInputState = MacInputState()

private func denormalizePoint(displayId: UInt32, nx: Float, ny: Float) -> CGPoint {
    let targetId = displayId == 0 ? CGMainDisplayID() : displayId
    let bounds = CGDisplayBounds(targetId)
    let x = bounds.origin.x + CGFloat(max(0.0, min(1.0, nx))) * max(1.0, bounds.width - 1.0)
    let y = bounds.origin.y + CGFloat(max(0.0, min(1.0, ny))) * max(1.0, bounds.height - 1.0)
    return CGPoint(x: x, y: y)
}

@_cdecl("aether_mac_inject_pointer")
public func aether_mac_inject_pointer(displayId: UInt32, nx: Float, ny: Float) {
    let pt = denormalizePoint(displayId: displayId, nx: nx, ny: ny)
    globalInputState.lock.lock()
    let eventType: CGEventType
    let button: CGMouseButton
    if globalInputState.pressedButtons.contains(0) {
        eventType = .leftMouseDragged
        button = .left
    } else if globalInputState.pressedButtons.contains(1) {
        eventType = .rightMouseDragged
        button = .right
    } else {
        eventType = .mouseMoved
        button = .left
    }
    let src = globalInputState.source
    globalInputState.lock.unlock()

    if let ev = CGEvent(mouseEventSource: src, mouseType: eventType, mouseCursorPosition: pt, mouseButton: button) {
        ev.post(tap: .cghidEventTap)
    }
}

@_cdecl("aether_mac_inject_mouse_button")
public func aether_mac_inject_mouse_button(
    displayId: UInt32,
    nx: Float,
    ny: Float,
    buttonCode: UInt8, // 0=Left, 1=Right, 2=Middle, 3=Back, 4=Forward
    pressed: UInt8
) {
    let pt = denormalizePoint(displayId: displayId, nx: nx, ny: ny)
    let isDown = pressed != 0

    globalInputState.lock.lock()
    if isDown {
        globalInputState.pressedButtons.insert(buttonCode)
    } else {
        globalInputState.pressedButtons.remove(buttonCode)
    }
    let src = globalInputState.source
    let flags = globalInputState.activeFlags
    globalInputState.lock.unlock()

    let (evType, cgBtn): (CGEventType, CGMouseButton) = {
        switch buttonCode {
        case 0: return (isDown ? .leftMouseDown : .leftMouseUp, .left)
        case 1: return (isDown ? .rightMouseDown : .rightMouseUp, .right)
        default: return (isDown ? .otherMouseDown : .otherMouseUp, .center)
        }
    }()

    if let ev = CGEvent(mouseEventSource: src, mouseType: evType, mouseCursorPosition: pt, mouseButton: cgBtn) {
        ev.flags = flags
        if buttonCode >= 3 {
            ev.setIntegerValueField(.mouseEventButtonNumber, value: Int64(buttonCode))
        }
        ev.post(tap: .cghidEventTap)
    }
}

@_cdecl("aether_mac_inject_mouse_wheel")
public func aether_mac_inject_mouse_wheel(deltaX: Float, deltaY: Float, pixelPrecise: UInt8) {
    let units: CGScrollEventUnit = pixelPrecise != 0 ? .pixel : .line
    let dy = Int32(deltaY.rounded())
    let dx = Int32(deltaX.rounded())
    if let ev = CGEvent(
        scrollWheelEvent2Source: globalInputState.source,
        units: units,
        wheelCount: 2,
        wheel1: dy,
        wheel2: dx,
        wheel3: 0
    ) {
        ev.post(tap: .cghidEventTap)
    }
}

@_cdecl("aether_mac_inject_key")
public func aether_mac_inject_key(cgKeyCode: UInt16, pressed: UInt8) {
    let code = CGKeyCode(cgKeyCode)
    let isDown = pressed != 0

    globalInputState.lock.lock()
    if isDown {
        globalInputState.pressedKeys.insert(code)
    } else {
        globalInputState.pressedKeys.remove(code)
    }
    if let modFlag = globalInputState.flagForKeyCode(code) {
        if isDown {
            globalInputState.activeFlags.insert(modFlag)
        } else {
            globalInputState.activeFlags.remove(modFlag)
        }
    }
    let flags = globalInputState.activeFlags
    let src = globalInputState.source
    globalInputState.lock.unlock()

    if let ev = CGEvent(keyboardEventSource: src, virtualKey: code, keyDown: isDown) {
        ev.flags = flags
        ev.post(tap: .cghidEventTap)
    }
}

@_cdecl("aether_mac_release_all_keys")
public func aether_mac_release_all_keys() {
    globalInputState.lock.lock()
    let keys = Array(globalInputState.pressedKeys)
    globalInputState.pressedKeys.removeAll()
    globalInputState.activeFlags = []
    let buttons = globalInputState.pressedButtons
    globalInputState.pressedButtons.removeAll()
    let src = globalInputState.source
    globalInputState.lock.unlock()

    if !buttons.isEmpty, let point = CGEvent(source: nil)?.location {
        for code in buttons {
            let type: CGEventType = code == 0 ? .leftMouseUp : (code == 1 ? .rightMouseUp : .otherMouseUp)
            let button: CGMouseButton = code == 0 ? .left : (code == 1 ? .right : .center)
            if let ev = CGEvent(mouseEventSource: src, mouseType: type, mouseCursorPosition: point, mouseButton: button) {
                ev.setIntegerValueField(.mouseEventButtonNumber, value: Int64(code))
                ev.post(tap: .cghidEventTap)
            }
        }
    }
    for code in keys {
        if let ev = CGEvent(keyboardEventSource: src, virtualKey: code, keyDown: false) {
            ev.flags = []
            ev.post(tap: .cghidEventTap)
        }
    }
}

// ============================================================================
// 5. Hardware VideoToolbox Decoder (Annex-B H.264 / HEVC 8-bit & 10-bit -> NV12/P010/BGRA)
// ============================================================================

public typealias AetherMacDecodedFrameCallback = @convention(c) (
    UnsafeMutableRawPointer?, // user_ctx
    UInt8,                    // pixel_format: 0=NV12, 1=P010, 2=BGRA
    UInt32,                   // width
    UInt32,                   // height
    UInt32,                   // plane0_stride
    UnsafePointer<UInt8>,     // plane0_ptr
    Int,                      // plane0_len
    UInt32,                   // plane1_stride (0 for BGRA)
    UnsafePointer<UInt8>?,    // plane1_ptr (nil for BGRA)
    Int                       // plane1_len (0 for BGRA)
) -> Void

private final class MacVideoDecoderBridge {
    private let codecIsHevc: Bool
    private let preferredBitDepth: UInt8

    private var cachedVps: Data?
    private var cachedSps: Data?
    private var cachedPps: Data?
    private var formatDesc: CMVideoFormatDescription?
    private var session: VTDecompressionSession?

    private var activeUserCtx: UnsafeMutableRawPointer?
    private var activeCallback: AetherMacDecodedFrameCallback?
    private var preferZeroCopy: Bool = false
    private var zeroCopyPixelBuffer: UnsafeMutableRawPointer?
    private var zeroCopyWidth: UInt32 = 0
    private var zeroCopyHeight: UInt32 = 0
    private var zeroCopyIsP010: UInt8 = 0
    private var decodedInCurrentCall: Bool = false

    init(codecIsHevc: Bool, preferredBitDepth: UInt8) {
        self.codecIsHevc = codecIsHevc
        self.preferredBitDepth = preferredBitDepth
    }

    deinit {
        invalidateSession()
    }

    private func invalidateSession() {
        if let s = session {
            VTDecompressionSessionInvalidate(s)
            session = nil
        }
    }

    private static func parseAnnexBNalus(_ bytes: UnsafePointer<UInt8>, len: Int) -> [Data] {
        guard len >= 4 else { return [] }
        var nalus: [Data] = []
        var i = 0
        var naluStart: Int? = nil

        while i < len {
            var scLen = 0
            if i + 3 < len && bytes[i] == 0 && bytes[i + 1] == 0 && bytes[i + 2] == 0 && bytes[i + 3] == 1 {
                scLen = 4
            } else if i + 2 < len && bytes[i] == 0 && bytes[i + 1] == 0 && bytes[i + 2] == 1 {
                scLen = 3
            }

            if scLen > 0 {
                if let start = naluStart, i > start {
                    nalus.append(Data(bytes: bytes.advanced(by: start), count: i - start))
                }
                i += scLen
                naluStart = i
            } else {
                i += 1
            }
        }
        if let start = naluStart, len > start {
            nalus.append(Data(bytes: bytes.advanced(by: start), count: len - start))
        }
        return nalus
    }

    private func updateFormatDescriptionIfNeeded() -> Bool {
        var newDesc: CMVideoFormatDescription?
        let status: OSStatus

        if codecIsHevc {
            guard let vps = cachedVps, let sps = cachedSps, let pps = cachedPps else {
                return false
            }
            status = vps.withUnsafeBytes { vpsBuf in
                sps.withUnsafeBytes { spsBuf in
                    pps.withUnsafeBytes { ppsBuf in
                        guard
                            let vpsPtr = vpsBuf.baseAddress?.assumingMemoryBound(to: UInt8.self),
                            let spsPtr = spsBuf.baseAddress?.assumingMemoryBound(to: UInt8.self),
                            let ppsPtr = ppsBuf.baseAddress?.assumingMemoryBound(to: UInt8.self)
                        else {
                            return OSStatus(-1)
                        }
                        var ptrs: [UnsafePointer<UInt8>] = [vpsPtr, spsPtr, ppsPtr]
                        var sizes: [Int] = [vps.count, sps.count, pps.count]
                        return CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                            allocator: kCFAllocatorDefault,
                            parameterSetCount: 3,
                            parameterSetPointers: &ptrs,
                            parameterSetSizes: &sizes,
                            nalUnitHeaderLength: 4,
                            extensions: nil,
                            formatDescriptionOut: &newDesc
                        )
                    }
                }
            }
        } else {
            guard let sps = cachedSps, let pps = cachedPps else {
                return false
            }
            status = sps.withUnsafeBytes { spsBuf in
                pps.withUnsafeBytes { ppsBuf in
                    guard
                        let spsPtr = spsBuf.baseAddress?.assumingMemoryBound(to: UInt8.self),
                        let ppsPtr = ppsBuf.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    else {
                        return OSStatus(-1)
                    }
                    var ptrs: [UnsafePointer<UInt8>] = [spsPtr, ppsPtr]
                    var sizes: [Int] = [sps.count, pps.count]
                    return CMVideoFormatDescriptionCreateFromH264ParameterSets(
                        allocator: kCFAllocatorDefault,
                        parameterSetCount: 2,
                        parameterSetPointers: &ptrs,
                        parameterSetSizes: &sizes,
                        nalUnitHeaderLength: 4,
                        formatDescriptionOut: &newDesc
                    )
                }
            }
        }

        guard status == noErr, let desc = newDesc else {
            NSLog("[AetherMacBridge] CMVideoFormatDescriptionCreate failed status=%d hevc=%d", status, codecIsHevc ? 1 : 0)
            return false
        }

        self.formatDesc = desc
        if let existing = session, VTDecompressionSessionCanAcceptFormatDescription(existing, formatDescription: desc) {
            return true
        }
        return createSession(formatDesc: desc)
    }

    private func createSession(formatDesc: CMVideoFormatDescription) -> Bool {
        invalidateSession()

        let decoderSpec: [CFString: Any] = [
            kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder: true,
        ]

        let outputCallback: VTDecompressionOutputCallback = { refcon, _, status, _, imageBuffer, _, _ in
            guard status == noErr, let refcon = refcon, let pixelBuffer = imageBuffer else {
                if status != noErr {
                    NSLog("[AetherMacBridge] VTDecompressionOutputCallback error status=%d", status)
                }
                return
            }
            let bridge = Unmanaged<MacVideoDecoderBridge>.fromOpaque(refcon).takeUnretainedValue()
            bridge.handleDecodedPixelBuffer(pixelBuffer)
        }

        var callbackRecord = VTDecompressionOutputCallbackRecord(
            decompressionOutputCallback: outputCallback,
            decompressionOutputRefCon: Unmanaged.passUnretained(self).toOpaque()
        )

        let candidateFormats: [OSType] = (codecIsHevc && preferredBitDepth >= 10)
            ? [
                kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange,
                kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                kCVPixelFormatType_32BGRA,
            ]
            : [
                kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                kCVPixelFormatType_32BGRA,
            ]

        for pixFmt in candidateFormats {
            let destAttrs: [CFString: Any] = [
                kCVPixelBufferPixelFormatTypeKey: pixFmt,
                kCVPixelBufferMetalCompatibilityKey: true,
                kCVPixelBufferIOSurfacePropertiesKey: [:] as [CFString: Any],
            ]
            var newSession: VTDecompressionSession?
            let status = VTDecompressionSessionCreate(
                allocator: kCFAllocatorDefault,
                formatDescription: formatDesc,
                decoderSpecification: decoderSpec as CFDictionary,
                imageBufferAttributes: destAttrs as CFDictionary,
                outputCallback: &callbackRecord,
                decompressionSessionOut: &newSession
            )
            if status == noErr, let vt = newSession {
                VTSessionSetProperty(vt, key: kVTDecompressionPropertyKey_RealTime, value: kCFBooleanTrue)
                self.session = vt
                let dims = CMVideoFormatDescriptionGetDimensions(formatDesc)
                NSLog(
                    "[AetherMacBridge] VTDecompressionSession ready (%dx%d, hevc=%d, pixFmt=0x%08x)",
                    dims.width,
                    dims.height,
                    codecIsHevc ? 1 : 0,
                    pixFmt
                )
                return true
            }
            NSLog("[AetherMacBridge] VTDecompressionSessionCreate failed for pixFmt=0x%08x status=%d", pixFmt, status)
        }
        return false
    }

    private func handleDecodedPixelBuffer(_ pixelBuffer: CVPixelBuffer) {
        let w = UInt32(CVPixelBufferGetWidth(pixelBuffer))
        let h = UInt32(CVPixelBufferGetHeight(pixelBuffer))
        let pixFmt = CVPixelBufferGetPixelFormatType(pixelBuffer)

        if preferZeroCopy,
           CVPixelBufferGetIOSurface(pixelBuffer) != nil,
           CVPixelBufferIsPlanar(pixelBuffer),
           CVPixelBufferGetPlaneCount(pixelBuffer) >= 2 {
            if let prev = zeroCopyPixelBuffer {
                Unmanaged<CVPixelBuffer>.fromOpaque(prev).release()
            }
            zeroCopyPixelBuffer = Unmanaged.passRetained(pixelBuffer).toOpaque()
            zeroCopyWidth = w
            zeroCopyHeight = h
            zeroCopyIsP010 = (
                pixFmt == kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange ||
                pixFmt == kCVPixelFormatType_420YpCbCr10BiPlanarFullRange
            ) ? 1 : 0
            decodedInCurrentCall = true
            return
        }

        guard let cb = activeCallback else { return }
        CVPixelBufferLockBaseAddress(pixelBuffer, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(pixelBuffer, .readOnly) }

        if CVPixelBufferIsPlanar(pixelBuffer), CVPixelBufferGetPlaneCount(pixelBuffer) >= 2 {
            guard
                let yRaw = CVPixelBufferGetBaseAddressOfPlane(pixelBuffer, 0),
                let uvRaw = CVPixelBufferGetBaseAddressOfPlane(pixelBuffer, 1)
            else {
                return
            }
            let yStride = UInt32(CVPixelBufferGetBytesPerRowOfPlane(pixelBuffer, 0))
            let uvStride = UInt32(CVPixelBufferGetBytesPerRowOfPlane(pixelBuffer, 1))
            let yLen = Int(yStride) * CVPixelBufferGetHeightOfPlane(pixelBuffer, 0)
            let uvLen = Int(uvStride) * CVPixelBufferGetHeightOfPlane(pixelBuffer, 1)
            let fmtCode: UInt8 = (
                pixFmt == kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange ||
                pixFmt == kCVPixelFormatType_420YpCbCr10BiPlanarFullRange
            ) ? 1 : 0
            cb(
                activeUserCtx,
                fmtCode,
                w,
                h,
                yStride,
                yRaw.assumingMemoryBound(to: UInt8.self),
                yLen,
                uvStride,
                uvRaw.assumingMemoryBound(to: UInt8.self),
                uvLen
            )
            decodedInCurrentCall = true
        } else if let baseRaw = CVPixelBufferGetBaseAddress(pixelBuffer) {
            let stride = UInt32(CVPixelBufferGetBytesPerRow(pixelBuffer))
            let totalLen = Int(stride) * Int(h)
            cb(
                activeUserCtx,
                2,
                w,
                h,
                stride,
                baseRaw.assumingMemoryBound(to: UInt8.self),
                totalLen,
                0,
                nil,
                0
            )
            decodedInCurrentCall = true
        }
    }

    func decode(
        data: UnsafePointer<UInt8>,
        len: Int,
        timestampUs: UInt64,
        userCtx: UnsafeMutableRawPointer?,
        callback: AetherMacDecodedFrameCallback?,
        zeroCopy: Bool,
        outCvpb: UnsafeMutablePointer<UnsafeMutableRawPointer?>?,
        outWidth: UnsafeMutablePointer<UInt32>?,
        outHeight: UnsafeMutablePointer<UInt32>?,
        outIsP010: UnsafeMutablePointer<UInt8>?
    ) -> Int32 {
        let nalus = Self.parseAnnexBNalus(data, len: len)
        if nalus.isEmpty {
            return 0
        }

        var paramsChanged = false
        var vclNalus: [Data] = []
        vclNalus.reserveCapacity(nalus.count)

        if codecIsHevc {
            for nalu in nalus {
                guard nalu.count >= 2 else { continue }
                let nalType = (nalu[0] >> 1) & 0x3F
                switch nalType {
                case 32:
                    if cachedVps != nalu { cachedVps = nalu; paramsChanged = true }
                case 33:
                    if cachedSps != nalu { cachedSps = nalu; paramsChanged = true }
                case 34:
                    if cachedPps != nalu { cachedPps = nalu; paramsChanged = true }
                case 35, 39, 40:
                    continue // AUD / SEI
                default:
                    if nalType <= 31 {
                        vclNalus.append(nalu)
                    }
                }
            }
        } else {
            for nalu in nalus {
                guard !nalu.isEmpty else { continue }
                let nalType = nalu[0] & 0x1F
                switch nalType {
                case 7:
                    if cachedSps != nalu { cachedSps = nalu; paramsChanged = true }
                case 8:
                    if cachedPps != nalu { cachedPps = nalu; paramsChanged = true }
                case 6, 9:
                    continue // SEI / AUD
                default:
                    if nalType >= 1 && nalType <= 5 {
                        vclNalus.append(nalu)
                    }
                }
            }
        }

        if paramsChanged || formatDesc == nil || session == nil {
            if !updateFormatDescriptionIfNeeded() {
                return 0 // Still awaiting complete VPS/SPS/PPS before decoding
            }
        }

        guard let vt = session, let desc = formatDesc, !vclNalus.isEmpty else {
            return 0
        }

        // Convert Annex-B VCL NALUs to 4-byte length-prefixed AVCC/HVCC block buffer.
        var totalBytes = 0
        for nalu in vclNalus {
            totalBytes += 4 + nalu.count
        }
        var avcc = Data(capacity: totalBytes)
        for nalu in vclNalus {
            var beLen = UInt32(nalu.count).bigEndian
            withUnsafeBytes(of: &beLen) { avcc.append(contentsOf: $0) }
            avcc.append(nalu)
        }

        var blockBuffer: CMBlockBuffer?
        let createStatus = CMBlockBufferCreateWithMemoryBlock(
            allocator: kCFAllocatorDefault,
            memoryBlock: nil,
            blockLength: avcc.count,
            blockAllocator: kCFAllocatorDefault,
            customBlockSource: nil,
            offsetToData: 0,
            dataLength: avcc.count,
            flags: 0,
            blockBufferOut: &blockBuffer
        )
        guard createStatus == kCMBlockBufferNoErr, let block = blockBuffer else {
            return -10
        }

        let copyStatus = avcc.withUnsafeBytes { rawBuf -> OSStatus in
            guard let ptr = rawBuf.baseAddress else { return OSStatus(-11) }
            return CMBlockBufferReplaceDataBytes(
                with: ptr,
                blockBuffer: block,
                offsetIntoDestination: 0,
                dataLength: avcc.count
            )
        }
        guard copyStatus == kCMBlockBufferNoErr else {
            return -11
        }

        var timing = CMSampleTimingInfo(
            duration: .invalid,
            presentationTimeStamp: CMTime(value: Int64(timestampUs), timescale: 1_000_000),
            decodeTimeStamp: .invalid
        )
        var sampleSize = avcc.count
        var sampleBuffer: CMSampleBuffer?
        let sbStatus = CMSampleBufferCreateReady(
            allocator: kCFAllocatorDefault,
            dataBuffer: block,
            formatDescription: desc,
            sampleCount: 1,
            sampleTimingEntryCount: 1,
            sampleTimingArray: &timing,
            sampleSizeEntryCount: 1,
            sampleSizeArray: &sampleSize,
            sampleBufferOut: &sampleBuffer
        )
        guard sbStatus == noErr, let sb = sampleBuffer else {
            return -12
        }

        activeUserCtx = userCtx
        activeCallback = callback
        preferZeroCopy = zeroCopy
        zeroCopyPixelBuffer = nil
        zeroCopyWidth = 0
        zeroCopyHeight = 0
        zeroCopyIsP010 = 0
        decodedInCurrentCall = false
        defer {
            activeUserCtx = nil
            activeCallback = nil
            preferZeroCopy = false
            if let leftover = zeroCopyPixelBuffer {
                Unmanaged<CVPixelBuffer>.fromOpaque(leftover).release()
                zeroCopyPixelBuffer = nil
            }
        }

        var flagsOut = VTDecodeInfoFlags()
        let decStatus = VTDecompressionSessionDecodeFrame(
            vt,
            sampleBuffer: sb,
            flags: [],
            frameRefcon: nil,
            infoFlagsOut: &flagsOut
        )
        if decStatus != noErr {
            NSLog("[AetherMacBridge] VTDecompressionSessionDecodeFrame failed status=%d", decStatus)
            if decStatus == kVTInvalidSessionErr {
                invalidateSession()
            }
            return decStatus
        }
        if let cvpb = zeroCopyPixelBuffer {
            zeroCopyPixelBuffer = nil
            outCvpb?.pointee = cvpb
            outWidth?.pointee = zeroCopyWidth
            outHeight?.pointee = zeroCopyHeight
            outIsP010?.pointee = zeroCopyIsP010
            return 2
        }
        return decodedInCurrentCall ? 1 : 0
    }
}

@_cdecl("aether_mac_cvpb_release")
public func aether_mac_cvpb_release(ptr: UnsafeMutableRawPointer?) {
    guard let ptr = ptr else { return }
    Unmanaged<CVPixelBuffer>.fromOpaque(ptr).release()
}

@_cdecl("aether_mac_decoder_create")
public func aether_mac_decoder_create(codecIsHevc: UInt8, bitDepth: UInt8) -> UnsafeMutableRawPointer? {
    let bridge = MacVideoDecoderBridge(codecIsHevc: codecIsHevc != 0, preferredBitDepth: bitDepth)
    return Unmanaged.passRetained(bridge).toOpaque()
}

@_cdecl("aether_mac_decoder_decode")
public func aether_mac_decoder_decode(
    handle: UnsafeMutableRawPointer?,
    data: UnsafePointer<UInt8>?,
    len: Int,
    timestampUs: UInt64,
    userCtx: UnsafeMutableRawPointer?,
    callback: AetherMacDecodedFrameCallback
) -> Int32 {
    guard let handle = handle, let data = data, len > 0 else { return 0 }
    let bridge = Unmanaged<MacVideoDecoderBridge>.fromOpaque(handle).takeUnretainedValue()
    return bridge.decode(
        data: data,
        len: len,
        timestampUs: timestampUs,
        userCtx: userCtx,
        callback: callback,
        zeroCopy: false,
        outCvpb: nil,
        outWidth: nil,
        outHeight: nil,
        outIsP010: nil
    )
}

@_cdecl("aether_mac_decoder_decode_zero_copy")
public func aether_mac_decoder_decode_zero_copy(
    handle: UnsafeMutableRawPointer?,
    data: UnsafePointer<UInt8>?,
    len: Int,
    timestampUs: UInt64,
    userCtx: UnsafeMutableRawPointer?,
    fallbackCallback: AetherMacDecodedFrameCallback,
    outCvpb: UnsafeMutablePointer<UnsafeMutableRawPointer?>?,
    outWidth: UnsafeMutablePointer<UInt32>?,
    outHeight: UnsafeMutablePointer<UInt32>?,
    outIsP010: UnsafeMutablePointer<UInt8>?
) -> Int32 {
    guard let handle = handle, let data = data, len > 0 else { return 0 }
    let bridge = Unmanaged<MacVideoDecoderBridge>.fromOpaque(handle).takeUnretainedValue()
    return bridge.decode(
        data: data,
        len: len,
        timestampUs: timestampUs,
        userCtx: userCtx,
        callback: fallbackCallback,
        zeroCopy: true,
        outCvpb: outCvpb,
        outWidth: outWidth,
        outHeight: outHeight,
        outIsP010: outIsP010
    )
}

@_cdecl("aether_mac_decoder_destroy")
public func aether_mac_decoder_destroy(handle: UnsafeMutableRawPointer?) {
    guard let handle = handle else { return }
    Unmanaged<MacVideoDecoderBridge>.fromOpaque(handle).release()
}

// ============================================================================
// 6. Native System Cursor Shape Capture (NSCursor.currentSystem -> Straight RGBA8)
// ============================================================================

/// Captures the live global macOS system cursor (shape, proportional Retina physical pixel size,
/// hotspot, and straight RGBA8 bitmap) so remote Viewers can render the exact macOS cursor style
/// and size via native hardware cursors with zero video latency.
///
/// Returns `1` on success, `0` if unavailable.
@_cdecl("aether_mac_get_cursor_shape")
public func aether_mac_get_cursor_shape(
    outBuf: UnsafeMutablePointer<UInt8>?,
    bufCap: Int,
    outWidth: UnsafeMutablePointer<UInt16>?,
    outHeight: UnsafeMutablePointer<UInt16>?,
    outHotspotX: UnsafeMutablePointer<UInt16>?,
    outHotspotY: UnsafeMutablePointer<UInt16>?,
    outHash: UnsafeMutablePointer<UInt64>?
) -> Int32 {
    guard let outBuf = outBuf, bufCap >= 4 else { return 0 }
    return autoreleasepool {
    guard let cursor = NSCursor.currentSystem else { return 0 }
    let image = cursor.image
    let ptSize = image.size
    guard ptSize.width > 0.5, ptSize.height > 0.5 else { return 0 }

    let mainId = CGMainDisplayID()
    let bounds = CGDisplayBounds(mainId)
    var scale: Double = 2.0
    if let mode = CGDisplayCopyDisplayMode(mainId), bounds.width > 0 {
        let s = Double(mode.pixelWidth) / Double(bounds.width)
        if s >= 1.0 && s <= 4.0 {
            scale = s
        }
    }

    let rawW = max(1.0, Double(ptSize.width) * scale)
    let rawH = max(1.0, Double(ptSize.height) * scale)
    let capScale = min(1.0, 128.0 / max(rawW, rawH))
    let w = max(1, min(128, Int((rawW * capScale).rounded())))
    let h = max(1, min(128, Int((rawH * capScale).rounded())))
    let needed = w * h * 4
    guard needed <= bufCap else { return 0 }

    var proposed = NSRect(x: 0, y: 0, width: w, height: h)
    guard let cgImg = image.cgImage(forProposedRect: &proposed, context: nil, hints: nil) else {
        return 0
    }

    let hot = cursor.hotSpot
    let hx = max(0, min(w - 1, Int((Double(hot.x) * scale * capScale).rounded())))
    let hy = max(0, min(h - 1, Int((Double(hot.y) * scale * capScale).rounded())))

    var rgba = [UInt8](repeating: 0, count: needed)
    let colorSpace = CGColorSpaceCreateDeviceRGB()
    let bitmapInfo = CGBitmapInfo.byteOrder32Big.rawValue | CGImageAlphaInfo.premultipliedLast.rawValue
    let drawn: Bool = rgba.withUnsafeMutableBytes { rawPtr in
        guard let base = rawPtr.baseAddress,
              let ctx = CGContext(
                  data: base,
                  width: w,
                  height: h,
                  bitsPerComponent: 8,
                  bytesPerRow: w * 4,
                  space: colorSpace,
                  bitmapInfo: bitmapInfo
              ) else {
            return false
        }
        ctx.interpolationQuality = .high
        ctx.clear(CGRect(x: 0, y: 0, width: w, height: h))
        ctx.draw(cgImg, in: CGRect(x: 0, y: 0, width: w, height: h))
        return true
    }
    guard drawn else { return 0 }

    // Un-premultiply RGBA -> straight RGBA8 expected by `winit::window::CustomCursor::from_rgba`.
    var hash: UInt64 = 0xcbf29ce484222325
    let fnvPrime: UInt64 = 0x100000001b3
    for v in [UInt64(w), UInt64(h), UInt64(hx), UInt64(hy)] {
        hash ^= v
        hash = hash &* fnvPrime
    }
    var idx = 0
    while idx < needed {
        let a = Int(rgba[idx + 3])
        if a > 0 && a < 255 {
            rgba[idx] = UInt8(min(255, (Int(rgba[idx]) * 255 + a / 2) / a))
            rgba[idx + 1] = UInt8(min(255, (Int(rgba[idx + 1]) * 255 + a / 2) / a))
            rgba[idx + 2] = UInt8(min(255, (Int(rgba[idx + 2]) * 255 + a / 2) / a))
        } else if a == 0 {
            rgba[idx] = 0
            rgba[idx + 1] = 0
            rgba[idx + 2] = 0
        }
        let packed = UInt64(rgba[idx])
            | (UInt64(rgba[idx + 1]) << 8)
            | (UInt64(rgba[idx + 2]) << 16)
            | (UInt64(rgba[idx + 3]) << 24)
        hash ^= packed
        hash = hash &* fnvPrime
        idx += 4
    }

    rgba.withUnsafeBytes { src in
        if let base = src.baseAddress {
            memcpy(outBuf, base, needed)
        }
    }
    outWidth?.pointee = UInt16(w)
    outHeight?.pointee = UInt16(h)
    outHotspotX?.pointee = UInt16(hx)
    outHotspotY?.pointee = UInt16(hy)
    outHash?.pointee = hash
    return 1
    }
}

// ============================================================================
// 7. Native macOS Privacy Screen Curtain (Excluded from ScreenCaptureKit)
// ============================================================================

@available(macOS 13.0, *)
private final class AetherActivePipelineRegistry {
    static let shared = AetherActivePipelineRegistry()
    private let lock = NSLock()
    private var entries: [ObjectIdentifier: WeakBox] = [:]

    private final class WeakBox {
        weak var value: MacCaptureEncodePipeline?
        init(_ v: MacCaptureEncodePipeline) { self.value = v }
    }

    func register(_ p: MacCaptureEncodePipeline) {
        lock.lock()
        entries[ObjectIdentifier(p)] = WeakBox(p)
        lock.unlock()
    }

    func unregister(_ p: MacCaptureEncodePipeline) {
        lock.lock()
        entries.removeValue(forKey: ObjectIdentifier(p))
        lock.unlock()
    }

    func notifyPrivacyChanged() {
        lock.lock()
        let live = entries.values.compactMap { $0.value }
        entries = entries.filter { $0.value.value != nil }
        lock.unlock()
        for p in live {
            p.refreshPrivacyExclusion()
        }
    }
}

private enum PrivacyVisualSpec {
    case color(r: CGFloat, g: CGFloat, b: CGFloat)
    case text(title: String, subtitle: String, bg: NSColor, fg: NSColor)
    case image(cgImage: CGImage, fitCode: UInt8)
}

private final class PrivacyCurtainView: NSView {
    var spec: PrivacyVisualSpec = .color(r: 0, g: 0, b: 0) {
        didSet { needsDisplay = true }
    }

    override var isOpaque: Bool { true }

    override func draw(_ dirtyRect: NSRect) {
        let bounds = self.bounds
        switch spec {
        case .color(let r, let g, let b):
            NSColor(srgbRed: r, green: g, blue: b, alpha: 1.0).setFill()
            bounds.fill()
        case .text(let title, let subtitle, let bg, let fg):
            bg.setFill()
            bounds.fill()
            let paragraph = NSMutableParagraphStyle()
            paragraph.alignment = .center
            if !title.isEmpty {
                let titleAttrs: [NSAttributedString.Key: Any] = [
                    .font: NSFont.systemFont(ofSize: 44, weight: .semibold),
                    .foregroundColor: fg,
                    .paragraphStyle: paragraph,
                ]
                let titleRect = NSRect(
                    x: 80,
                    y: bounds.midY + 8,
                    width: max(100, bounds.width - 160),
                    height: 64
                )
                (title as NSString).draw(in: titleRect, withAttributes: titleAttrs)
            }
            if !subtitle.isEmpty {
                let subAttrs: [NSAttributedString.Key: Any] = [
                    .font: NSFont.systemFont(ofSize: 20, weight: .regular),
                    .foregroundColor: fg.withAlphaComponent(0.78),
                    .paragraphStyle: paragraph,
                ]
                let subRect = NSRect(
                    x: 80,
                    y: bounds.midY - 72,
                    width: max(100, bounds.width - 160),
                    height: 68
                )
                (subtitle as NSString).draw(in: subRect, withAttributes: subAttrs)
            }
        case .image(let cgImg, let fitCode):
            NSColor.black.setFill()
            bounds.fill()
            guard let ctx = NSGraphicsContext.current?.cgContext else { return }
            let iw = CGFloat(cgImg.width)
            let ih = CGFloat(cgImg.height)
            guard iw > 0, ih > 0 else { return }
            let dst: CGRect
            switch fitCode {
            case 2: // Stretch
                dst = bounds
            case 3: // Center
                dst = CGRect(x: (bounds.width - iw) * 0.5, y: (bounds.height - ih) * 0.5, width: iw, height: ih)
            case 1: // Contain
                let s = min(bounds.width / iw, bounds.height / ih)
                let dw = iw * s
                let dh = ih * s
                dst = CGRect(x: (bounds.width - dw) * 0.5, y: (bounds.height - dh) * 0.5, width: dw, height: dh)
            default: // Cover (0)
                let s = max(bounds.width / iw, bounds.height / ih)
                let dw = iw * s
                let dh = ih * s
                dst = CGRect(x: (bounds.width - dw) * 0.5, y: (bounds.height - dh) * 0.5, width: dw, height: dh)
            }
            ctx.interpolationQuality = .high
            ctx.draw(cgImg, in: dst)
        }
    }
}

private final class AetherMacPrivacyCurtain {
    static let shared = AetherMacPrivacyCurtain()
    private let lock = NSLock()
    private var windows: [NSWindow] = []
    private var windowIds: Set<CGWindowID> = []
    private var active: Bool = false
    private var pendingShows = 0
    private var globalKeyMonitor: Any?
    private var localKeyMonitor: Any?

    func isActive() -> Bool {
        lock.lock()
        let v = active
        lock.unlock()
        return v
    }

    func activeWindowIDs() -> Set<CGWindowID> {
        lock.lock()
        let ids = windowIds
        lock.unlock()
        return ids
    }

    private func runOnMainWithTimeout(_ block: @escaping () -> Bool) -> Bool {
        if Thread.isMainThread {
            return block()
        }
        let sem = DispatchSemaphore(value: 0)
        var result = false
        DispatchQueue.main.async {
            result = block()
            sem.signal()
        }
        if sem.wait(timeout: .now() + .milliseconds(1500)) == .timedOut {
            NSLog("[AetherMacBridge] privacy curtain requires active AppKit main loop (timed out on headless daemon)")
            return false
        }
        return result
    }

    func show(spec: PrivacyVisualSpec) -> Bool {
        // Count queued work until AppKit actually runs it, including a dispatch
        // whose caller already timed out. A concurrent hide must still queue.
        lock.lock()
        pendingShows += 1
        lock.unlock()
        let ok = runOnMainWithTimeout { [weak self] () -> Bool in
            guard let self = self else { return false }
            defer {
                self.lock.lock()
                self.pendingShows -= 1
                self.lock.unlock()
            }
            if NSApp == nil {
                _ = NSApplication.shared
            }
            let screens = NSScreen.screens
            if screens.isEmpty { return false }

            self.teardownWindowsOnMain()
            var created: [NSWindow] = []
            var ids = Set<CGWindowID>()

            for screen in screens {
                let win = NSWindow(
                    contentRect: screen.frame,
                    styleMask: [.borderless],
                    backing: .buffered,
                    defer: false,
                    screen: screen
                )
                win.setFrame(screen.frame, display: true)
                win.level = .screenSaver
                // Exclude from macOS WindowServer screen capture so remote viewer sees the desktop underneath.
                win.sharingType = .none
                win.ignoresMouseEvents = true
                win.isOpaque = true
                win.hasShadow = false
                win.isReleasedWhenClosed = false
                win.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary, .ignoresCycle]
                let view = PrivacyCurtainView(frame: NSRect(origin: .zero, size: screen.frame.size))
                view.spec = spec
                win.contentView = view
                win.orderFrontRegardless()
                created.append(win)
                if win.windowNumber > 0 {
                    ids.insert(CGWindowID(win.windowNumber))
                }
            }

            self.installEmergencyHotkeysOnMain()
            self.lock.lock()
            self.windows = created
            self.windowIds = ids
            self.active = true
            self.lock.unlock()
            return true
        }
        if ok {
            if #available(macOS 13.0, *) {
                AetherActivePipelineRegistry.shared.notifyPrivacyChanged()
            }
        }
        return ok
    }

    func hide() {
        // Ordinary headless sessions have no AppKit loop and no curtain. Do
        // not block a runtime worker for the 1.5s dispatch timeout on teardown.
        lock.lock()
        let needsTeardown = active || pendingShows > 0 || !windows.isEmpty
        lock.unlock()
        guard needsTeardown else { return }
        _ = runOnMainWithTimeout { [weak self] () -> Bool in
            guard let self = self else { return true }
            self.teardownWindowsOnMain()
            return true
        }
        if #available(macOS 13.0, *) {
            AetherActivePipelineRegistry.shared.notifyPrivacyChanged()
        }
    }

    private func teardownWindowsOnMain() {
        if let gm = globalKeyMonitor {
            NSEvent.removeMonitor(gm)
            globalKeyMonitor = nil
        }
        if let lm = localKeyMonitor {
            NSEvent.removeMonitor(lm)
            localKeyMonitor = nil
        }
        lock.lock()
        let oldWindows = windows
        windows = []
        windowIds = []
        active = false
        lock.unlock()
        for w in oldWindows {
            w.orderOut(nil)
            w.close()
        }
    }

    private func installEmergencyHotkeysOnMain() {
        // Emergency local unlock: Ctrl + Option + Cmd + Esc (keyCode 53).
        let matchesEmergency: (NSEvent) -> Bool = { ev in
            guard ev.keyCode == 53 else { return false }
            let mods = ev.modifierFlags.intersection([.control, .option, .command])
            return mods == [.control, .option, .command]
        }
        globalKeyMonitor = NSEvent.addGlobalMonitorForEvents(matching: .keyDown) { [weak self] ev in
            if matchesEmergency(ev) {
                self?.hide()
            }
        }
        localKeyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] ev in
            if matchesEmergency(ev) {
                self?.hide()
                return nil
            }
            return ev
        }
    }
}

@_cdecl("aether_mac_privacy_show_color")
public func aether_mac_privacy_show_color(r: UInt8, g: UInt8, b: UInt8, _blockInput: UInt8) -> Int32 {
    let ok = AetherMacPrivacyCurtain.shared.show(spec: .color(
        r: CGFloat(r) / 255.0,
        g: CGFloat(g) / 255.0,
        b: CGFloat(b) / 255.0
    ))
    return ok ? 1 : 0
}

@_cdecl("aether_mac_privacy_show_text")
public func aether_mac_privacy_show_text(
    titlePtr: UnsafePointer<UInt8>?,
    titleLen: Int,
    subPtr: UnsafePointer<UInt8>?,
    subLen: Int,
    bgR: UInt8,
    bgG: UInt8,
    bgB: UInt8,
    fgR: UInt8,
    fgG: UInt8,
    fgB: UInt8,
    _blockInput: UInt8
) -> Int32 {
    let title: String
    if let p = titlePtr, titleLen > 0 {
        title = String(decoding: UnsafeBufferPointer(start: p, count: titleLen), as: UTF8.self)
    } else {
        title = ""
    }
    let subtitle: String
    if let p = subPtr, subLen > 0 {
        subtitle = String(decoding: UnsafeBufferPointer(start: p, count: subLen), as: UTF8.self)
    } else {
        subtitle = ""
    }
    let bg = NSColor(srgbRed: CGFloat(bgR) / 255.0, green: CGFloat(bgG) / 255.0, blue: CGFloat(bgB) / 255.0, alpha: 1.0)
    let fg = NSColor(srgbRed: CGFloat(fgR) / 255.0, green: CGFloat(fgG) / 255.0, blue: CGFloat(fgB) / 255.0, alpha: 1.0)
    let ok = AetherMacPrivacyCurtain.shared.show(spec: .text(title: title, subtitle: subtitle, bg: bg, fg: fg))
    return ok ? 1 : 0
}

@_cdecl("aether_mac_privacy_show_image")
public func aether_mac_privacy_show_image(
    width: UInt32,
    height: UInt32,
    rgbaPtr: UnsafePointer<UInt8>?,
    rgbaLen: Int,
    fitCode: UInt8,
    _blockInput: UInt8
) -> Int32 {
    guard let ptr = rgbaPtr, width > 0, height > 0 else { return 0 }
    let expected = Int(width) * Int(height) * 4
    guard rgbaLen >= expected else { return 0 }
    let data = Data(bytes: ptr, count: expected)
    guard let provider = CGDataProvider(data: data as CFData) else { return 0 }
    let colorSpace = CGColorSpaceCreateDeviceRGB()
    let bitmapInfo = CGBitmapInfo.byteOrder32Big.rawValue | CGImageAlphaInfo.last.rawValue
    guard let cgImage = CGImage(
        width: Int(width),
        height: Int(height),
        bitsPerComponent: 8,
        bitsPerPixel: 32,
        bytesPerRow: Int(width) * 4,
        space: colorSpace,
        bitmapInfo: CGBitmapInfo(rawValue: bitmapInfo),
        provider: provider,
        decode: nil,
        shouldInterpolate: true,
        intent: .defaultIntent
    ) else {
        return 0
    }
    let ok = AetherMacPrivacyCurtain.shared.show(spec: .image(cgImage: cgImage, fitCode: fitCode))
    return ok ? 1 : 0
}

@_cdecl("aether_mac_privacy_hide")
public func aether_mac_privacy_hide() {
    AetherMacPrivacyCurtain.shared.hide()
}

@_cdecl("aether_mac_privacy_is_active")
public func aether_mac_privacy_is_active() -> UInt8 {
    AetherMacPrivacyCurtain.shared.isActive() ? 1 : 0
}
