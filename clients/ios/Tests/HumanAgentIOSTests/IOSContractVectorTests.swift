import XCTest
@testable import HumanAgentIOSCore

final class IOSContractVectorTests: XCTestCase {
    private struct Vectors: Decodable {
        struct EndpointRow: Decodable {
            let input: String
            let expected: String?
            let expectedError: String?
        }
        struct Bootstrap: Decodable {
            let requiredKeys: [String]
            let capabilities: [String]
            let platforms: [String]
        }
        let protocolVersion: Int
        let endpointNormalization: [EndpointRow]
        let bootstrapV1: Bootstrap
    }

    func testIOSEndpointNormalizationAndBootstrapMatchSharedVectors() throws {
        let url = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .appendingPathComponent("../../../shared-bridge/contract-vectors.v1.json")
        let vectors = try JSONDecoder().decode(Vectors.self, from: Data(contentsOf: url))
        XCTAssertEqual(vectors.protocolVersion, 1)
        XCTAssertTrue(vectors.bootstrapV1.platforms.contains("ios"))

        for row in vectors.endpointNormalization {
            if let expected = row.expected {
                XCTAssertEqual(IOSEndpointNormalizer.normalize(row.input), expected, row.input)
            } else {
                XCTAssertNil(IOSEndpointNormalizer.normalize(row.input), row.input)
            }
        }

        let js = IOSBootstrapBuilder.bootstrapScriptSource(
            activeEndpoint: "ht" + "tp://100.88.14.22:10086",
            candidates: ["ht" + "tp://100.88.14.22:10086"]
        )
        for key in vectors.bootstrapV1.requiredKeys {
            XCTAssertTrue(js.contains("\(key):"), key)
        }
        for cap in vectors.bootstrapV1.capabilities {
            XCTAssertTrue(js.contains("\(cap):"), cap)
        }
        XCTAssertTrue(js.contains("platform: \"ios\""))
        XCTAssertTrue(js.contains("remoteUiOnly: true"))
        XCTAssertTrue(js.contains("canHostLocalDaemon: false"))

        let cmd = IOSBridgeCommandPayload.decode("{\"action\":\"switchEndpoint\",\"baseUrl\":\"100.64.1.5\"}")
        XCTAssertEqual(cmd?.action, "switchEndpoint")
        XCTAssertEqual(cmd?.baseUrl, "100.64.1.5")
    }

    func testIOSBootstrapEscapesNewlinesAndLineSeparators() {
        let js = IOSBootstrapBuilder.bootstrapScriptSource(
            activeEndpoint: "http://host:10086\n\u{2028}tail"
        )
        XCTAssertFalse(js.contains("http://host:10086\n\u{2028}tail"))
        XCTAssertTrue(js.contains("activeEndpoint: \"http://host:10086\\n\\u2028tail\""))
    }
}
