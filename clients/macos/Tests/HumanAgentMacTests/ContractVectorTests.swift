import XCTest
@testable import HumanAgentMac

final class ContractVectorTests: XCTestCase {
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

    func testEndpointNormalizationMatchesSharedVectors() throws {
        let url = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .appendingPathComponent("../../../shared-bridge/contract-vectors.v1.json")
        let vectors = try JSONDecoder().decode(Vectors.self, from: Data(contentsOf: url))
        XCTAssertEqual(vectors.protocolVersion, 1)
        for row in vectors.endpointNormalization {
            if let expected = row.expected {
                XCTAssertEqual(EndpointNormalizer.normalize(row.input), expected, row.input)
            } else {
                XCTAssertNil(EndpointNormalizer.normalize(row.input), row.input)
            }
        }
        let script = NativeBridge.bootstrapScript(activeEndpoint: EndpointNormalizer.defaultLocal)
        let js = script.source
        for key in vectors.bootstrapV1.requiredKeys {
            XCTAssertTrue(js.contains("\"\(key)\""), key)
        }
        for cap in vectors.bootstrapV1.capabilities {
            XCTAssertTrue(js.contains(cap), cap)
        }
        XCTAssertTrue(js.contains("\"platform\":\"macos\""))
        XCTAssertTrue(vectors.bootstrapV1.platforms.contains("macos"))
    }
}
