// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "ResonateWrapper",
    platforms: [.iOS(.v16)],
    products: [
        .library(name: "ResonateWrapper", targets: ["ResonateWrapper"]),
    ],
    targets: [
        .target(
            name: "CResonateEmbedding",
            path: "Sources/CResonateEmbedding",
            publicHeadersPath: "include"
        ),
        .target(
            name: "ResonateWrapper",
            dependencies: ["CResonateEmbedding"],
            path: "Sources/ResonateWrapper"
        ),
    ]
)
