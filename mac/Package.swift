// swift-tools-version: 6.2
import PackageDescription

// `build.sh` makes the Rust library and the files in `Generated` first.
let package = Package(
    name: "InWatch",
    platforms: [.macOS("26.0")],
    dependencies: [.package(path: "../apple/ReadAloud")],
    targets: [
        .systemLibrary(name: "inwatch_bridgeFFI", path: "Generated/FFI"),
        .target(name: "Bridge", dependencies: ["inwatch_bridgeFFI"], path: "Generated/Bridge", swiftSettings: [.swiftLanguageMode(.v5)]),
        .executableTarget(
            name: "InWatch",
            dependencies: ["Bridge", "ReadAloud", .product(name: "KokoroVoice", package: "ReadAloud")],
            swiftSettings: [.defaultIsolation(MainActor.self)],
            linkerSettings: [.unsafeFlags(["-L", "Generated/Library", "-linwatch_bridge"]), .linkedFramework("Security"), .linkedFramework("SystemConfiguration")]
        ),
        .testTarget(name: "InWatchTests", dependencies: ["InWatch"], swiftSettings: [.defaultIsolation(MainActor.self)]),
    ]
)
