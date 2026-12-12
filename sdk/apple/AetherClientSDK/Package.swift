// swift-tools-version: 5.10
import PackageDescription

let package = Package(
    name: "AetherClientSDK",
    platforms: [
        .iOS(.v16),
        .macOS(.v13),
        .visionOS(.v1),
    ],
    products: [
        .library(
            name: "AetherClientSDK",
            targets: ["AetherClientSDK"]
        ),
        .library(
            name: "AetherClientSDKSwiftUI",
            targets: ["AetherClientSDKSwiftUI"]
        ),
    ],
    targets: [
        .binaryTarget(
            name: "AetherMobileFFI",
            path: "Frameworks/AetherMobileFFI.xcframework"
        ),
        .target(
            name: "AetherClientFFI",
            dependencies: ["AetherMobileFFI"],
            path: "Sources/AetherClientFFI",
            linkerSettings: [
                .linkedLibrary("c++"),
                .linkedFramework("SystemConfiguration"),
                .linkedLibrary("resolv"),
            ]
        ),
        .target(
            name: "AetherClientSDK",
            dependencies: ["AetherClientFFI"],
            path: "Sources/AetherClientSDK",
            linkerSettings: [
                .linkedFramework("AVFoundation"),
                .linkedFramework("CoreMedia"),
                .linkedFramework("CoreGraphics"),
                .linkedFramework("VideoToolbox"),
            ]
        ),
        .target(
            name: "AetherClientSDKSwiftUI",
            dependencies: ["AetherClientSDK"],
            path: "Sources/AetherClientSDKSwiftUI"
        ),
        .testTarget(
            name: "AetherClientSDKTests",
            dependencies: ["AetherClientSDK"],
            path: "Tests/AetherClientSDKTests"
        ),
    ]
)
