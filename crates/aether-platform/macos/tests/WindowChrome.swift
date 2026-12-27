// Run from crates/aether-platform with
// swiftc -parse-as-library macos/AetherMacBridge.swift macos/tests/WindowChrome.swift -o <test>
import AppKit

/// Check a non-visible title bar using AppKit's real standard buttons. No
/// input synthesis, screen access or foreground activation is required.
@main
struct WindowChromeTest {
    @MainActor static func main() {
        NSApplication.shared.setActivationPolicy(.prohibited)
        let window = NSWindow(
            contentRect: NSMakeRect(20, 20, 1240, 800),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered, defer: false)
        window.titleVisibility = .hidden
        window.titlebarAppearsTransparent = true
        let types = [NSWindow.ButtonType.closeButton, .miniaturizeButton, .zoomButton]
        let buttons = types.map { window.standardWindowButton($0)! }
        let old = buttons.map { $0.frame }
        aether_mac_install_window_chrome(Unmanaged.passUnretained(window).toOpaque())
        var measurements = 0
        func verify() {
            RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.02))
            precondition(!window.isVisible)
            for (i, button) in buttons.enumerated() {
                let actual = button.convert(button.bounds, to: nil)
                let x = 14 + old[i].minX - old[0].minX
                precondition(abs(actual.minX - x) < 0.5)
                precondition(abs(window.frame.height - actual.midY - 18) < 0.5)
                precondition(actual.size == old[i].size)
                precondition(button.superview!.bounds.contains(button.frame))
                measurements += 1
            }
        }
        verify()
        for i in 0..<20 {
            for size in [NSMakeSize(1920, 976), NSMakeSize(960, 640), NSMakeSize(1240, 800)] {
                window.setContentSize(size)
                NotificationCenter.default.post(name: NSWindow.didResizeNotification, object: window)
                verify()
            }
            for (index, button) in buttons.enumerated() { button.setFrameOrigin(old[index].origin) }
            let name = i % 2 == 0 ? NSWindow.didBecomeKeyNotification : NSWindow.didResignKeyNotification
            NotificationCenter.default.post(name: name, object: window)
            verify()
            // A sharing-related layout pass may arrive without a key event.
            for (index, button) in buttons.enumerated() { button.setFrameOrigin(old[index].origin) }
            verify()
        }
        print("\(measurements) native button measurements passed")
    }
}
