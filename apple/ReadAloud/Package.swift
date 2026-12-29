// swift-tools-version: 6.2
import PackageDescription

// Reading aloud for the Mac app, and for iOS later. `ReadAloud` needs nothing but the system.
let package = Package(
    name: "ReadAloud",
    platforms: [.macOS("26.0"), .iOS("26.0")],
    products: [
        .library(name: "ReadAloud", targets: ["ReadAloud"]),
        .library(name: "KokoroVoice", targets: ["KokoroVoice"]),
    ],
    dependencies: [
        // Only its speech part. The number reader it can bundle is left out: the core does that, word by word.
        .package(url: "https://github.com/FluidInference/FluidAudio", exact: "0.18.8", traits: ["TTS"]),
    ],
    targets: [
        .target(name: "ReadAloud"),
        .target(name: "KokoroVoice", dependencies: ["ReadAloud", .product(name: "FluidAudio", package: "FluidAudio")]),
        .testTarget(name: "ReadAloudTests", dependencies: ["ReadAloud", "KokoroVoice"]),
    ]
)
