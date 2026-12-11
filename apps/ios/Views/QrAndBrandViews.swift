import AVFoundation
import SwiftUI

/// Official AetherDesk Spatial Portal Prism Brand Logo (SwiftUI Vector).
struct AetherBrandLogo: View {
    var size: CGFloat = 32

    var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: size * 0.24, style: .continuous)
                .fill(
                    LinearGradient(
                        colors: [Color(red: 0.047, green: 0.078, blue: 0.157), Color(red: 0.114, green: 0.306, blue: 0.847)],
                        startPoint: .topLeading,
                        endPoint: .bottomTrailing
                    )
                )
                .overlay(
                    RoundedRectangle(cornerRadius: size * 0.24, style: .continuous)
                        .stroke(Color(red: 0.73, green: 0.90, blue: 0.99).opacity(0.35), lineWidth: max(1, size * 0.025))
                )

            GeometryReader { geo in
                let w = geo.size.width
                let h = geo.size.height
                Path { p in
                    p.move(to: CGPoint(x: w * 0.50, y: h * 0.20))
                    p.addLine(to: CGPoint(x: w * 0.24, y: h * 0.78))
                    p.addLine(to: CGPoint(x: w * 0.37, y: h * 0.78))
                    p.addLine(to: CGPoint(x: w * 0.50, y: h * 0.47))
                    p.closeSubpath()
                }
                .fill(Color(red: 0.77, green: 0.93, blue: 1.0))

                Path { p in
                    p.move(to: CGPoint(x: w * 0.50, y: h * 0.20))
                    p.addLine(to: CGPoint(x: w * 0.76, y: h * 0.78))
                    p.addLine(to: CGPoint(x: w * 0.63, y: h * 0.78))
                    p.addLine(to: CGPoint(x: w * 0.50, y: h * 0.47))
                    p.closeSubpath()
                }
                .fill(Color(red: 0.22, green: 0.74, blue: 0.97))

                Capsule()
                    .fill(Color(red: 0.91, green: 0.96, blue: 1.0))
                    .frame(width: w * 0.24, height: h * 0.088)
                    .position(x: w * 0.50, y: h * 0.625)

                Circle()
                    .fill(Color(red: 0.008, green: 0.518, blue: 0.78))
                    .frame(width: max(3, min(w, h) * 0.056), height: max(3, min(w, h) * 0.056))
                    .position(x: w * 0.50, y: h * 0.625)
            }
        }
        .frame(width: size, height: size)
    }
}

/// Vector QR code renderer backed by pure-Rust `generateQrMatrix(...)` with centered Brand Logo.
struct QrMatrixView: View {
    let matrix: MobileQrMatrix
    var size: CGFloat = 220

    var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: 16, style: .continuous)
                .fill(Color.white)
            Canvas { ctx, sz in
                let n = Int(matrix.size)
                guard n > 0, matrix.modules.count >= n * n else { return }
                let pad: CGFloat = 14
                let cell = (min(sz.width, sz.height) - pad * 2) / CGFloat(n)
                let cMin = CGFloat(n) * 0.415
                let cMax = CGFloat(n) * 0.585
                let dark = Color(red: 0.04, green: 0.06, blue: 0.12)
                for r in 0..<n {
                    for c in 0..<n where matrix.modules[r * n + c] == 1 {
                        if CGFloat(r) >= cMin && CGFloat(r) <= cMax && CGFloat(c) >= cMin && CGFloat(c) <= cMax {
                            continue
                        }
                        let rect = CGRect(
                            x: pad + CGFloat(c) * cell,
                            y: pad + CGFloat(r) * cell,
                            width: cell + 0.4,
                            height: cell + 0.4
                        )
                        ctx.fill(Path(rect), with: .color(dark))
                    }
                }
            }
            AetherBrandLogo(size: 32)
                .padding(3)
                .background(Color.white, in: RoundedRectangle(cornerRadius: 8))
        }
        .frame(width: size, height: size)
    }
}

/// Native AVFoundation QR Scanner sheet for iOS / iPadOS.
struct QrScannerSheet: UIViewControllerRepresentable {
    let onScanned: (String) -> Void

    func makeUIViewController(context: Context) -> ScannerVC {
        let vc = ScannerVC()
        vc.onScanned = onScanned
        return vc
    }

    func updateUIViewController(_ uiViewController: ScannerVC, context: Context) {}

    final class ScannerVC: UIViewController, AVCaptureMetadataOutputObjectsDelegate {
        var onScanned: ((String) -> Void)?
        private let session = AVCaptureSession()
        private var delivered = false

        override func viewDidLoad() {
            super.viewDidLoad()
            view.backgroundColor = .black
            guard let dev = AVCaptureDevice.default(for: .video),
                  let input = try? AVCaptureDeviceInput(device: dev),
                  session.canAddInput(input) else { return }
            session.addInput(input)
            let output = AVCaptureMetadataOutput()
            if session.canAddOutput(output) {
                session.addOutput(output)
                output.setMetadataObjectsDelegate(self, queue: .main)
                output.metadataObjectTypes = [.qr]
            }
            let preview = AVCaptureVideoPreviewLayer(session: session)
            preview.videoGravity = .resizeAspectFill
            preview.frame = view.bounds
            view.layer.addSublayer(preview)
            DispatchQueue.global(qos: .userInitiated).async { [weak self] in
                self?.session.startRunning()
            }
        }

        override func viewWillDisappear(_ animated: Bool) {
            super.viewWillDisappear(animated)
            if session.isRunning { session.stopRunning() }
        }

        func metadataOutput(
            _ output: AVCaptureMetadataOutput,
            didOutput metadataObjects: [AVMetadataObject],
            from connection: AVCaptureConnection
        ) {
            guard !delivered,
                  let obj = metadataObjects.first as? AVMetadataMachineReadableCodeObject,
                  let val = obj.stringValue, !val.isEmpty else { return }
            delivered = true
            session.stopRunning()
            onScanned?(val)
        }
    }
}
