import CryptoKit
import Foundation

/// Send requests to the writer's PDS with the appropriate credential.
public struct SpaceTransport: Sendable {
    public let session: AtprotoSession
    private var me: String { session.did }

    /// Sends a request about `repo`: to the account's own PDS with its
    /// session, or to the repo's PDS with the space credential.
    func send(space: String, repo: String, _ make: @escaping @Sendable (URL, [String: String]) -> URLRequest) async throws -> (Data, HTTPURLResponse) {
        if repo == me { return try await session.send { make($0, [:]) } }
        return try await withCredential(space: space, audience: repo, make)
    }

    /// Sends a request with the space credential to `audience`'s PDS, and once
    /// more with a new credential if it's refused.
    func withCredential(space: String, audience: String, _ make: @Sendable (URL, [String: String]) -> URLRequest) async throws -> (Data, HTTPURLResponse) {
        for renew in [false, true] {
            // The host first, so no credential is asked for if it can't be found.
            guard let host = try await session.resolver.document(audience, fresh: renew).pds else { throw AtprotoError.invalid("\(audience) has no PDS") }
            let credential = try await credential(space, renew: renew)
            let headers = try CredentialSignature.headers(credential: credential.token, audience: audience, key: credential.key)
            let (data, response) = try await session.network.send(make(host, headers))
            if response.statusCode == 401 && !renew { continue }
            return (data, response)
        }
        fatalError("unreachable")
    }

    func credential(_ space: String, renew: Bool) async throws -> SpaceCredentials.Credential {
        let session = session
        return try await session.credentials.get(space, renew: renew) {
            let authority = try Atproto.authority(of: space)
            guard let spaceHost = try await session.resolver.document(authority, fresh: renew).pds else { throw AtprotoError.invalid("\(authority) has no PDS") }
            struct Token: Decodable { var token: String }
            let (tokenData, tokenResponse) = try await session.xrpc("com.atproto.space.getDelegationToken", [("space", space)])
            let delegation = try XRPC.decode(Token.self, tokenData, tokenResponse).token

            let key = P256.Signing.PrivateKey()
            let keyID = DidKey.format(key.publicKey)
            struct Ask: Encodable {
                var space: String
                var credentialKey: String
                var delegationToken: String
            }
            struct Answer: Decodable {
                var credential: String
                var spaceRev: String?
            }
            let body = try JSONEncoder().encode(Ask(space: space, credentialKey: keyID, delegationToken: delegation))
            let (data, response) = try await session.network.send(XRPC.procedure(XRPC.url(spaceHost, "com.atproto.space.authorizeSpaceSync"), body: body))
            let answer = try XRPC.decode(Answer.self, data, response)
            return try SpaceCredentials.Credential(token: answer.credential, key: key, keyID: keyID)
        }
    }
}

/// Space credentials, by space: obtained on first use, kept in memory only
/// (they hold a private key), and renewed a minute before they expire.
/// Concurrent requests for one share a single request.
actor SpaceCredentials {
    struct Credential: Sendable {
        let token: String
        let key: P256.Signing.PrivateKey
        let renewAt: Date

        init(token: String, key: P256.Signing.PrivateKey, keyID: String) throws {
            guard let payload = JWT.payload(token) else { throw AtprotoError.invalid("a space credential that isn't a JWT") }
            guard (payload["cnf"] as? [String: Any])?["kid"] as? String == keyID else {
                throw AtprotoError.invalid("a space credential bound to another key")
            }
            guard let exp = (payload["exp"] as? NSNumber)?.doubleValue else { throw AtprotoError.invalid("a space credential with no expiry") }
            let iat = (payload["iat"] as? NSNumber)?.doubleValue ?? exp - 600
            self.token = token
            self.key = key
            renewAt = Date(timeIntervalSince1970: exp - min(60, (exp - iat) / 2))
        }
    }

    private var cache: [String: Credential] = [:]
    private var minting: [String: Task<Credential, Error>] = [:]

    func get(_ space: String, renew: Bool, mint: @escaping @Sendable () async throws -> Credential) async throws -> Credential {
        if !renew, let c = cache[space], c.renewAt > Date() { return c }
        if let task = minting[space] { return try await task.value }
        let task = Task { try await mint() }
        minting[space] = task
        defer { minting[space] = nil }
        do {
            let c = try await task.value
            cache[space] = c
            return c
        } catch {
            cache[space] = nil
            throw error
        }
    }
}
