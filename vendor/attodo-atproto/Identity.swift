import Foundation

/// A DID document, as far as atproto reads one.
public struct DIDDocument: Decodable, Sendable, Hashable {
    public var id: String
    public var alsoKnownAs: [String]?
    public var verificationMethod: [VerificationMethod]?
    public var service: [Service]?

    public struct VerificationMethod: Decodable, Sendable, Hashable {
        public var id: String
        public var type: String
        public var publicKeyMultibase: String?
    }

    public struct Service: Decodable, Sendable, Hashable {
        public var id: String
        public var type: String
        public var serviceEndpoint: ServiceEndpoint?
    }

    /// A service endpoint: atproto's are strings, though DID documents allow more.
    public struct ServiceEndpoint: Decodable, Sendable, Hashable {
        public var url: String?

        public init(from decoder: Decoder) throws {
            url = try? decoder.singleValueContainer().decode(String.self)
        }
    }

    /// Whether an id names this document's `#fragment`, relative or absolute.
    private func names(_ id: String, _ fragment: String) -> Bool {
        id == "#" + fragment || id == self.id + "#" + fragment
    }

    /// The account's PDS: its `#atproto_pds` service.
    public var pds: URL? {
        guard let s = service?.first(where: { names($0.id, "atproto_pds") && $0.type == "AtprotoPersonalDataServer" }),
            let url = s.serviceEndpoint?.url.flatMap(URL.init(string:)), PublicHTTP.isOrigin(url)
        else { return nil }
        return url
    }

    /// The `#atproto_kem` key, which space MACs are keyed against, as a `did:key`.
    public var kemKey: String? {
        guard let m = verificationMethod?.first(where: { names($0.id, "atproto_kem") }), let multibase = m.publicKeyMultibase else { return nil }
        return try? DidKey.fromVerificationMethod(type: m.type, publicKeyMultibase: multibase)
    }

    /// The handle the document claims, unverified.
    public var claimedHandle: String? {
        alsoKnownAs?.first { $0.hasPrefix("at://") }.map { String($0.dropFirst("at://".count)) }
    }
}

/// Resolves DIDs to their documents, and handles to DIDs, with a cache.
public actor IdentityResolver {
    private let network: AtprotoNetwork
    private var documents: [String: (document: DIDDocument, at: Date)] = [:]
    private let ttl: TimeInterval = 3600

    public init(network: AtprotoNetwork = .default) {
        self.network = network
    }

    /// A DID's document, from the cache unless `fresh`.
    public func document(_ did: String, fresh: Bool = false) async throws -> DIDDocument {
        if !fresh, let cached = documents[did], Date().timeIntervalSince(cached.at) < ttl { return cached.document }
        let url: URL
        guard Atproto.isDID(did) else { throw AtprotoError.invalid("unsupported DID method") }
        if did.hasPrefix("did:web:") {
            let domain = did.dropFirst("did:web:".count)
            guard let service = URL(string: "https://\(domain)/.well-known/did.json") else { throw AtprotoError.unsafeEndpoint }
            url = service
        } else {
            url = network.plcDirectory.appendingPathComponent(did)
        }
        let document = try await network.getJSON(DIDDocument.self, url)
        guard document.id == did else { throw AtprotoError.invalid("the document for \(did) is for \(document.id)") }
        documents[did] = (document, Date())
        return document
    }

    /// Resolve with Bluesky rather than connecting to a writer-supplied domain.
    public func did(forHandle handle: String) async throws -> String {
        guard Self.isHandle(handle) else { throw AtprotoError.invalid("invalid handle") }
        struct Answer: Decodable { let did: String }
        let url = XRPC.url(URL(string: "https://public.api.bsky.app")!,
                           "com.atproto.identity.resolveHandle", [("handle", handle.lowercased())])
        let did = try await network.getJSON(Answer.self, url).did
        guard Atproto.isDID(did) else { throw AtprotoError.invalid("invalid identity") }
        return did
    }

    /// A handle or DID's account: its DID, document, and its handle if the
    /// document and the handle agree on each other.
    public func resolve(_ identifier: String) async throws -> (did: String, document: DIDDocument, handle: String?) {
        var input = identifier.trimmingCharacters(in: .whitespacesAndNewlines)
        if input.hasPrefix("@") { input.removeFirst() }
        if input.hasPrefix("at://") { input.removeFirst(5) }
        if input.hasPrefix("did:") {
            let document = try await document(input)
            var handle: String? = nil
            if let claimed = document.claimedHandle, (try? await did(forHandle: claimed)) == input { handle = claimed }
            return (input, document, handle)
        }
        guard Self.isHandle(input) else { throw AtprotoError.invalid("\(identifier) isn't a handle") }
        let did = try await did(forHandle: input)
        let document = try await document(did)
        guard document.claimedHandle?.lowercased() == input.lowercased() else {
            throw AtprotoError.invalid("@\(input) points to \(did), whose document doesn't name it back")
        }
        return (did, document, input.lowercased())
    }

    static func isHandle(_ s: String) -> Bool {
        let labels = s.split(separator: ".", omittingEmptySubsequences: false)
        guard labels.count >= 2, s.count <= 253 else { return false }
        return labels.allSatisfy { label in
            !label.isEmpty && label.count <= 63 && label.first != "-" && label.last != "-"
                && label.allSatisfy { $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "-") }
        } && labels.last!.first!.isLetter
    }
}
