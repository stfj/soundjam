import CryptoKit
import Foundation

enum HTTPSignature {
    /// The signature base (RFC 9421 §2.5) for `components`, whose values are
    /// given in order, under the serialized `signatureParams`.
    static func base(_ components: [SFItem], _ values: [String], _ signatureParams: String) -> Data {
        var lines = zip(components, values).map { component, value in
            "\(SF.serialize(component)): \(value.trimmingCharacters(in: .whitespacesAndNewlines))"
        }
        lines.append("\"@signature-params\": \(signatureParams)")
        return Data(lines.joined(separator: "\n").utf8)
    }
}

/// A space credential use: the credential, its audience DID, and a signature
/// over both with the credential's key.
enum CredentialSignature {
    static let tag = "atproto-space-credential"
    static let components = [SFItem(value: .string("authorization")), SFItem(value: .string("atproto-space-audience"))]

    static func headers(credential: String, audience: String, key: P256.Signing.PrivateKey) throws -> [String: String] {
        let authorization = "Atproto-Space-Credential \(credential)"
        let params = SF.serialize(SFInnerList(items: components, params: [("tag", .string(tag))]))
        let base = HTTPSignature.base(components, [authorization, audience], params)
        let signature = try key.signature(for: base).rawRepresentation
        return [
            "Authorization": authorization,
            "Atproto-Space-Audience": audience,
            "Signature-Input": "sig=\(params)",
            "Signature": "sig=:\(signature.base64EncodedString()):",
        ]
    }
}
