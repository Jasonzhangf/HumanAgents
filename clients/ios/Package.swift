// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "HumanAgentIOS",
    platforms: [
        .iOS(.v16),
        .macOS(.v13)
    ],
    products: [
        .library(name: "HumanAgentIOSCore", targets: ["HumanAgentIOSCore"]),
        .library(name: "HumanAgentIOSApp", targets: ["HumanAgentIOSApp"])
    ],
    targets: [
        .target(
            name: "HumanAgentIOSCore",
            path: "Sources/HumanAgentIOSCore"
        ),
        .target(
            name: "HumanAgentIOSApp",
            dependencies: ["HumanAgentIOSCore"],
            path: "Sources/HumanAgentIOSApp",
            resources: [
                .copy("Resources/OfflineUI")
            ]
        ),
        .testTarget(
            name: "HumanAgentIOSTests",
            dependencies: ["HumanAgentIOSCore"],
            path: "Tests/HumanAgentIOSTests"
        )
    ]
)
