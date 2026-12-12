# AetherClientSDK (Apple Unified Swift Package)

Zero-UI-lock-in Swift SDK for **iOS 16+**, **iPadOS 16+**, **macOS 13+**, and **visionOS 1+**.

## Building the Multi-Platform XCFramework (on macOS)

From the repository root on macOS (with Rust + Xcode installed):

```bash
./scripts/apple-build-sdk.sh
```

This cross-compiles `crates/aether-mobile-ffi` for iOS (`aarch64-apple-ios`, `aarch64-apple-ios-sim`) and macOS (`aarch64-apple-darwin`, optionally `x86_64-apple-darwin`), regenerates UniFFI Swift bindings into `Sources/AetherClientFFI/`, and packages `Frameworks/AetherMobileFFI.xcframework`.

## Modules

- `AetherClientSDK`: Pure Swift client facade (`AetherMultiWindowClient`, `AetherStreamSlot`, `AetherConnectTarget` with primary + backup relay failover, `VideoToolboxStreamRenderer` using `AVSampleBufferDisplayLayer`, and `AppleKeyToHidMapper`) with zero UIKit / AppKit / SwiftUI dependencies.
- `AetherClientSDKSwiftUI`: Optional thin `AetherVideoLayerView` adapter supporting both UIKit (iOS/iPadOS/visionOS) and AppKit (macOS).
