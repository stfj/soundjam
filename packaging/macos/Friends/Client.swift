// Soundjam's private AT Protocol space. The helper deals only in this
// namespace. It never needs permission to post to a public repository.
import AppKit
import Foundation

public enum Atproto {
  static let type = "io.github.stfj.soundjam.circle"
  static let post = "io.github.stfj.soundjam.post"
  static let policy = "com.atproto.memberspace.policy"
  // Every grant needs an explicit collection, including the host's management
  // grant. Otherwise consent requires a published space type declaration.
  public static let scope = [
    "atproto",
    "space:\(type)?authority=*&skey=self&collection=\(post)&action=read&action=create&action=update",
    "space:\(type)?skey=self&collection=\(post)&action=read_self&manage=create&manage=update",
  ].joined(separator: " ")

  static func isDID(_ id: String) -> Bool {
    if id.hasPrefix("did:web:") {
      return PublicHTTP.validHost(String(id.dropFirst("did:web:".count)))
    }
    return id.range(of: #"^did:plc:[a-z2-7]{24}\z"#, options: .regularExpression) != nil
  }

  static func space(_ id: String) throws -> String {
    guard isDID(id) else { throw Failure.invalid }
    return "at:space/\(id)/\(type)/self"
  }

  static func authority(of space: String) throws -> String {
    let parts = space.split(separator: "/")
    guard parts.count == 4, try self.space(String(parts[1])) == space else { throw Failure.invalid }
    return String(parts[1])
  }
}

enum Failure: String, Error {
  case invalid, unavailable, access, login, keychain, identity, privacy, oversized, offline, rate,
    cancelled, invalidHandle, handleNotFound, unsupportedHost, unconfirmed, accountMismatch
}

// Keep connection reuse for the fixed directory and Bluesky services.
// Independently operated servers need an address check at connection time.
final class PrivateSession: NSObject, URLSessionTaskDelegate {
  func urlSession(
    _ session: URLSession, task: URLSessionTask,
    willPerformHTTPRedirection response: HTTPURLResponse,
    newRequest request: URLRequest,
    completionHandler: @escaping @Sendable (URLRequest?) -> Void
  ) {
    completionHandler(nil)
  }

  static func isBluesky(_ url: URL) -> Bool {
    guard let host = url.host?.lowercased() else { return false }
    return ["plc.directory", "public.api.bsky.app", "bsky.social"].contains(host)
      || host.hasSuffix(".bsky.network")
  }

  static func network() -> AtprotoNetwork {
    let cfg = URLSessionConfiguration.ephemeral
    cfg.httpCookieStorage = nil
    cfg.urlCredentialStorage = nil
    cfg.urlCache = nil
    cfg.timeoutIntervalForRequest = 15
    cfg.timeoutIntervalForResource = 25
    let session = URLSession(configuration: cfg, delegate: PrivateSession(), delegateQueue: nil)
    return AtprotoNetwork(fetch: { req in
      guard let url = req.url, PublicHTTP.allows(url) else { throw AtprotoError.unsafeEndpoint }
      if !isBluesky(url) { return try await PublicHTTP.fetch(req) }
      let (bytes, res) = try await session.data(for: req)
      guard let http = res as? HTTPURLResponse, bytes.count <= 12_000_000 else {
        throw AtprotoError.invalid("invalid response")
      }
      return (bytes, http)
    })
  }
}

extension AtprotoAuth {
  func signInRequest(handle: String, redirectURI: String) async throws -> SignInRequest {
    let name = handle.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
    if name.isEmpty {
      return try await authorize("https://bsky.social", redirectURI: redirectURI)
    }
    let value = name.hasPrefix("@") ? String(name.dropFirst()) : name
    guard IdentityResolver.isHandle(value) else { throw Failure.invalidHandle }
    return try await authorize(value, redirectURI: redirectURI)
  }

  @MainActor
  func browserLogin(handle: String) async throws -> AtprotoSession {
    let listener = try await LoopbackServer.start()
    defer { listener.stop() }
    let request = try await signInRequest(handle: handle, redirectURI: listener.redirectURI)
    defer { cancel(request) }
    guard PublicHTTP.allows(request.url), NSWorkspace.shared.open(request.url)
    else { throw Failure.unavailable }
    return try await complete(try await listener.next())
  }
}
