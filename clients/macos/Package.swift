// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "HumanAgentMac",
    platforms: [
        .macOS(.v13)
    ],
    products: [
        .executable(name: "HumanAgentMac", targets: ["HumanAgentMac"])
    ],
    targets: [
        .executableTarget(
            name: "HumanAgentMac",
            path: "Sources/HumanAgentMac",
            linkerSettings: [
                .linkedFramework("Carbon"),
                .linkedFramework("ServiceManagement")
            ]
        ),
        .testTarget(
            name: "HumanAgentMacTests",
            dependencies: ["HumanAgentMac"],
            path: "Tests/HumanAgentMacTests"
        )
    ]
)
