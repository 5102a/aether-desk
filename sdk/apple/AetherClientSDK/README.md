# AetherClientSDK (Apple Unified Swift Package)

Zero-UI-lock-in Swift SDK for **iOS 16+**, **iPadOS 16+**, and **macOS 13+**.

## Building the Multi-Platform XCFramework (on macOS)

From the repository root on macOS (with Rust + Xcode installed):

```bash
./scripts/apple-build-sdk.sh
```

This cross-compiles `crates/aether-mobile-ffi` for iOS (`aarch64-apple-ios`, `aarch64-apple-ios-sim`) and macOS (`aarch64-apple-darwin`, optionally `x86_64-apple-darwin`), regenerates UniFFI Swift bindings into `Sources/AetherClientFFI/`, and packages `Frameworks/AetherMobileFFI.xcframework`.

The Swift FFI file is a build output. Run the script again after changing the native API. It generates the bindings and library from the same revision.

Build the XCFramework before opening the package or running `swift test --package-path sdk/apple/AetherClientSDK`. The build currently packages arm64 device and simulator slices for iOS and an arm64 slice for macOS. Use `--universal` to include Intel Macs. The UIKit adapter can be reused on visionOS once matching Rust and XCFramework slices are available.

## Modules

- `AetherClientSDK`: Pure Swift client facade (`AetherMultiWindowClient`, `AetherStreamSlot`, `AetherConnectTarget` with primary + backup relay failover, `VideoToolboxStreamRenderer` using `AVSampleBufferDisplayLayer`, and `AppleKeyToHidMapper`) with zero UIKit / AppKit / SwiftUI dependencies.
- `AetherClientSDKSwiftUI`: Optional thin `AetherVideoLayerView` adapter supporting both UIKit (iOS/iPadOS) and AppKit (macOS).

## Relay credentials

Use a single `relayToken` to share a credential across primary URLs. It also applies to backups if a primary URL exists and `backupRelayTokens` is empty. Supplying a backup token array makes each backup slot independent, including empty or missing slots.

For positional credentials, separate URLs and tokens with commas, semicolons, or line breaks. A CRLF pair counts as one separator. For example, `relayUrl: "https://a,https://b,https://c"` with `relayToken: "first,,third"` leaves the second relay unauthenticated. Missing entries also stay empty. The SDK pairs entries before dropping blank addresses and duplicates, keeping the first address and its credential. Each backup array element must hold a single field.

Build the XCFramework with the Rust transport that supports positional relay credentials. Rebuild it when updating the transport.
