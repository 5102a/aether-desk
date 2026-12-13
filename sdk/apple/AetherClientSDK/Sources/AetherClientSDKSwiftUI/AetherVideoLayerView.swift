import AVFoundation
import SwiftUI
import AetherClientSDK

#if canImport(UIKit)
import UIKit

/// Cross-platform SwiftUI video view hosting a slot's `AVSampleBufferDisplayLayer` on iOS, iPadOS,
/// and visionOS. Moving the same `AetherStreamSlot` into another window cleanly re-parents its layer.
public struct AetherVideoLayerView: UIViewRepresentable {
    public let slot: AetherStreamSlot

    public init(slot: AetherStreamSlot) {
        self.slot = slot
    }

    public func makeUIView(context: Context) -> LayerContainerView {
        let view = LayerContainerView()
        view.attach(layer: slot.displayLayer)
        return view
    }

    public func updateUIView(_ uiView: LayerContainerView, context: Context) {
        uiView.attach(layer: slot.displayLayer)
        uiView.setNeedsLayout()
    }

    public final class LayerContainerView: UIView {
        private weak var attachedLayer: AVSampleBufferDisplayLayer?

        public func attach(layer: AVSampleBufferDisplayLayer) {
            if attachedLayer !== layer || layer.superlayer !== self.layer {
                if let prev = attachedLayer, prev !== layer, prev.superlayer === self.layer {
                    prev.removeFromSuperlayer()
                }
                if layer.superlayer !== self.layer {
                    layer.removeFromSuperlayer()
                    self.layer.addSublayer(layer)
                }
                attachedLayer = layer
            }
            if layer.superlayer === self.layer {
                layer.frame = bounds
            }
        }

        public override func layoutSubviews() {
            super.layoutSubviews()
            if let attached = attachedLayer, attached.superlayer === self.layer {
                attached.frame = bounds
            }
        }
    }
}
#elseif canImport(AppKit)
import AppKit

/// Cross-platform SwiftUI video view hosting a slot's `AVSampleBufferDisplayLayer` on macOS.
public struct AetherVideoLayerView: NSViewRepresentable {
    public let slot: AetherStreamSlot

    public init(slot: AetherStreamSlot) {
        self.slot = slot
    }

    public func makeNSView(context: Context) -> LayerContainerView {
        let view = LayerContainerView()
        view.attach(layer: slot.displayLayer)
        return view
    }

    public func updateNSView(_ nsView: LayerContainerView, context: Context) {
        nsView.attach(layer: slot.displayLayer)
        nsView.needsLayout = true
    }

    public final class LayerContainerView: NSView {
        private weak var attachedLayer: AVSampleBufferDisplayLayer?

        public override init(frame frameRect: NSRect) {
            super.init(frame: frameRect)
            wantsLayer = true
        }

        required init?(coder: NSCoder) {
            super.init(coder: coder)
            wantsLayer = true
        }

        public func attach(layer: AVSampleBufferDisplayLayer) {
            wantsLayer = true
            guard let hostLayer = self.layer else { return }
            if attachedLayer !== layer || layer.superlayer !== hostLayer {
                if let prev = attachedLayer, prev !== layer, prev.superlayer === hostLayer {
                    prev.removeFromSuperlayer()
                }
                if layer.superlayer !== hostLayer {
                    layer.removeFromSuperlayer()
                    hostLayer.addSublayer(layer)
                }
                attachedLayer = layer
            }
            if layer.superlayer === hostLayer {
                layer.frame = bounds
            }
        }

        public override func layout() {
            super.layout()
            if let hostLayer = self.layer, let attached = attachedLayer, attached.superlayer === hostLayer {
                attached.frame = bounds
            }
        }
    }
}
#endif
