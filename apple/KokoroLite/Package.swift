// swift-tools-version: 6.2
import PackageDescription

// Kokoro for the iPhone app, without Core ML. See docs/read-aloud.md. Run onnxruntime/build.sh first.
// Apart from ReadAloud, so that the Mac app does not need the engine.
let package = Package(
    name: "KokoroLite",
    platforms: [.macOS("26.0"), .iOS("26.0")],
    products: [.library(name: "KokoroLite", targets: ["KokoroLite"])],
    dependencies: [.package(path: "../ReadAloud")],
    targets: [
        .target(name: "KokoroLite", dependencies: ["ReadAloud", "COnnx"], resources: [.copy("Notices")]),
        .target(name: "COnnx", dependencies: ["onnxruntime"], linkerSettings: [.linkedLibrary("c++"), .linkedFramework("Foundation")]),
        .binaryTarget(name: "onnxruntime", path: "onnxruntime/build/onnxruntime.xcframework"),
        .testTarget(name: "KokoroLiteTests", dependencies: ["KokoroLite", "ReadAloud"]),
    ]
)
