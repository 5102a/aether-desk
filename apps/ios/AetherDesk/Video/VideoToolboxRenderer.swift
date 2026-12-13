import AVFoundation
import CoreMedia
import SwiftUI
import UIKit

/// Hardware-accelerated low-latency H.264 / HEVC Annex-B VideoToolbox renderer backed by
/// `AVSampleBufferDisplayLayer`. Automatically extracts SPS/PPS (H.264) or VPS/SPS/PPS (HEVC),
/// converts Annex-B start codes to 4-byte length-prefixed AVCC/HVCC NALUs, and displays frames
/// immediately with zero CPU copy.
final class VideoToolboxStreamRenderer: @unchecked Sendable {
    let displayLayer = AVSampleBufferDisplayLayer()

    private let lock = NSLock()
    private var formatDescription: CMVideoFormatDescription?
    private var activeCodec: String = ""
    private var vps: Data?
    private var sps: Data?
    private var pps: Data?

    init() {
        displayLayer.videoGravity = .resizeAspect
        displayLayer.backgroundColor = UIColor(red: 0.02, green: 0.03, blue: 0.05, alpha: 1.0).cgColor
    }

    func reset() {
        lock.lock()
        defer { lock.unlock() }
        formatDescription = nil
        activeCodec = ""
        vps = nil
        sps = nil
        pps = nil
        DispatchQueue.main.async { [weak self] in
            self?.displayLayer.flushAndRemoveImage()
        }
    }

    func enqueueAnnexBFrame(codec: String, isKeyframe: Bool, timestampUs: UInt64, data: Data) {
        guard !data.isEmpty else { return }
        lock.lock()
        defer { lock.unlock() }

        let isHevc = codec.lowercased() == "hevc" || codec.lowercased() == "h265"
        if activeCodec != codec.lowercased() {
            activeCodec = codec.lowercased()
            formatDescription = nil
            vps = nil
            sps = nil
            pps = nil
        }

        let nalus = splitAnnexBNalus(data)
        var slicePayload = Data()
        var paramsUpdated = false

        for nalu in nalus {
            guard let firstByte = nalu.first else { continue }
            if isHevc {
                let naluType = (firstByte >> 1) & 0x3F
                switch naluType {
                case 32: vps = nalu; paramsUpdated = true; continue
                case 33: sps = nalu; paramsUpdated = true; continue
                case 34: pps = nalu; paramsUpdated = true; continue
                default: break
                }
            } else {
                let naluType = firstByte & 0x1F
                switch naluType {
                case 7: sps = nalu; paramsUpdated = true; continue
                case 8: pps = nalu; paramsUpdated = true; continue
                default: break
                }
            }
            var lengthBE = UInt32(nalu.count).bigEndian
            withUnsafeBytes(of: &lengthBE) { slicePayload.append(contentsOf: $0) }
            slicePayload.append(nalu)
        }

        if paramsUpdated || formatDescription == nil {
            formatDescription = buildFormatDescription(isHevc: isHevc)
        }

        guard let fmt = formatDescription, !slicePayload.isEmpty else { return }
        guard let sampleBuffer = createSampleBuffer(payload: slicePayload, format: fmt, timestampUs: timestampUs, isKeyframe: isKeyframe) else {
            return
        }

        DispatchQueue.main.async { [weak self] in
            guard let layer = self?.displayLayer else { return }
            if layer.status == .failed {
                layer.flush()
            }
            if layer.isReadyForMoreMediaData {
                layer.enqueue(sampleBuffer)
            }
        }
    }

    private func buildFormatDescription(isHevc: Bool) -> CMVideoFormatDescription? {
        if isHevc {
            guard let vps, let sps, let pps else { return nil }
            var desc: CMVideoFormatDescription?
            let status: OSStatus = vps.withUnsafeBytes { vBuf in
                sps.withUnsafeBytes { sBuf in
                    pps.withUnsafeBytes { pBuf in
                        guard let vPtr = vBuf.baseAddress?.assumingMemoryBound(to: UInt8.self),
                              let sPtr = sBuf.baseAddress?.assumingMemoryBound(to: UInt8.self),
                              let pPtr = pBuf.baseAddress?.assumingMemoryBound(to: UInt8.self) else {
                            return -1
                        }
                        let ptrs: [UnsafePointer<UInt8>] = [vPtr, sPtr, pPtr]
                        let sizes: [Int] = [vps.count, sps.count, pps.count]
                        return ptrs.withUnsafeBufferPointer { pArr in
                            sizes.withUnsafeBufferPointer { sArr in
                                CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                                    allocator: kCFAllocatorDefault,
                                    parameterSetCount: 3,
                                    parameterSetPointers: pArr.baseAddress!,
                                    parameterSetSizes: sArr.baseAddress!,
                                    nalUnitHeaderLength: 4,
                                    extensions: nil,
                                    formatDescriptionOut: &desc
                                )
                            }
                        }
                    }
                }
            }
            return status == noErr ? desc : nil
        } else {
            guard let sps, let pps else { return nil }
            var desc: CMVideoFormatDescription?
            let status: OSStatus = sps.withUnsafeBytes { sBuf in
                pps.withUnsafeBytes { pBuf in
                    guard let sPtr = sBuf.baseAddress?.assumingMemoryBound(to: UInt8.self),
                          let pPtr = pBuf.baseAddress?.assumingMemoryBound(to: UInt8.self) else {
                        return -1
                    }
                    let ptrs: [UnsafePointer<UInt8>] = [sPtr, pPtr]
                    let sizes: [Int] = [sps.count, pps.count]
                    return ptrs.withUnsafeBufferPointer { pArr in
                        sizes.withUnsafeBufferPointer { sArr in
                            CMVideoFormatDescriptionCreateFromH264ParameterSets(
                                allocator: kCFAllocatorDefault,
                                parameterSetCount: 2,
                                parameterSetPointers: pArr.baseAddress!,
                                parameterSetSizes: sArr.baseAddress!,
                                nalUnitHeaderLength: 4,
                                formatDescriptionOut: &desc
                            )
                        }
                    }
                }
            }
            return status == noErr ? desc : nil
        }
    }

    private func createSampleBuffer(
        payload: Data,
        format: CMVideoFormatDescription,
        timestampUs: UInt64,
        isKeyframe: Bool
    ) -> CMSampleBuffer? {
        var blockBuffer: CMBlockBuffer?
        let count = payload.count
        let allocStatus = CMBlockBufferCreateWithMemoryBlock(
            allocator: kCFAllocatorDefault,
            memoryBlock: nil,
            blockLength: count,
            blockAllocator: kCFAllocatorDefault,
            customBlockSource: nil,
            offsetToData: 0,
            dataLength: count,
            flags: 0,
            blockBufferOut: &blockBuffer
        )
        guard allocStatus == kCMBlockBufferNoErr, let block = blockBuffer else { return nil }

        let copyStatus = payload.withUnsafeBytes { rawBuf in
            CMBlockBufferReplaceDataBytes(
                with: rawBuf.baseAddress!,
                blockBuffer: block,
                offsetIntoDestination: 0,
                dataLength: count
            )
        }
        guard copyStatus == kCMBlockBufferNoErr else { return nil }

        var timing = CMSampleTimingInfo(
            duration: .invalid,
            presentationTimeStamp: CMTime(value: CMTimeValue(timestampUs), timescale: 1_000_000),
            decodeTimeStamp: .invalid
        )
        var sampleSize = count
        var sampleBuffer: CMSampleBuffer?
        let sbStatus = CMSampleBufferCreateReady(
            allocator: kCFAllocatorDefault,
            dataBuffer: block,
            formatDescription: format,
            sampleCount: 1,
            sampleTimingEntryCount: 1,
            sampleTimingArray: &timing,
            sampleSizeEntryCount: 1,
            sampleSizeArray: &sampleSize,
            sampleBufferOut: &sampleBuffer
        )
        guard sbStatus == noErr, let sb = sampleBuffer else { return nil }

        if let attachments = CMSampleBufferGetSampleAttachmentsArray(sb, createIfNecessary: true) {
            let dict = unsafeBitCast(CFArrayGetValueAtIndex(attachments, 0), to: CFMutableDictionary.self)
            CFDictionarySetValue(
                dict,
                Unmanaged.passUnretained(kCMSampleAttachmentKey_DisplayImmediately).toOpaque(),
                Unmanaged.passUnretained(kCFBooleanTrue).toOpaque()
            )
            if !isKeyframe {
                CFDictionarySetValue(
                    dict,
                    Unmanaged.passUnretained(kCMSampleAttachmentKey_NotSync).toOpaque(),
                    Unmanaged.passUnretained(kCFBooleanTrue).toOpaque()
                )
            }
        }
        return sb
    }

    private func splitAnnexBNalus(_ data: Data) -> [Data] {
        var nalus: [Data] = []
        let bytes = [UInt8](data)
        let n = bytes.count
        var i = 0
        var naluStart = -1

        while i < n {
            let is4Byte = i + 3 < n && bytes[i] == 0 && bytes[i + 1] == 0 && bytes[i + 2] == 0 && bytes[i + 3] == 1
            let is3Byte = !is4Byte && i + 2 < n && bytes[i] == 0 && bytes[i + 1] == 0 && bytes[i + 2] == 1
            if is4Byte || is3Byte {
                if naluStart >= 0 && i > naluStart {
                    nalus.append(Data(bytes[naluStart..<i]))
                }
                i += is4Byte ? 4 : 3
                naluStart = i
            } else {
                i += 1
            }
        }
        if naluStart >= 0 && n > naluStart {
            nalus.append(Data(bytes[naluStart..<n]))
        }
        return nalus
    }
}

struct VideoToolboxSurfaceView: UIViewRepresentable {
    let renderer: VideoToolboxStreamRenderer

    func makeUIView(context: Context) -> VideoLayerContainerView {
        let view = VideoLayerContainerView()
        view.attach(layer: renderer.displayLayer)
        return view
    }

    func updateUIView(_ uiView: VideoLayerContainerView, context: Context) {
        uiView.setNeedsLayout()
    }

    final class VideoLayerContainerView: UIView {
        private weak var attachedLayer: AVSampleBufferDisplayLayer?

        func attach(layer: AVSampleBufferDisplayLayer) {
            attachedLayer?.removeFromSuperlayer()
            self.layer.addSublayer(layer)
            attachedLayer = layer
            layer.frame = bounds
        }

        override func layoutSubviews() {
            super.layoutSubviews()
            attachedLayer?.frame = bounds
        }
    }
}
