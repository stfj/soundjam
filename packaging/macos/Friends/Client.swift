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
    id.range(of: #"^did:plc:[a-z2-7]{24}\z"#, options: .regularExpression) != nil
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
    cancelled, invalidHandle, handleNotFound, unsupportedHost, unconfirmed
}

// Credentials are sent only to Bluesky's hosted services. A member's
// DID document cannot redirect requests to a private address or other PDS.
final class PrivateSession: NSObject, URLSessionTaskDelegate {
  func urlSession(
    _ session: URLSession, task: URLSessionTask,
    willPerformHTTPRedirection response: HTTPURLResponse,
    newRequest request: URLRequest,
    completionHandler: @escaping @Sendable (URLRequest?) -> Void
  ) {
    completionHandler(nil)
  }

  static func allows(_ url: URL) -> Bool {
    guard url.scheme == "https", url.user == nil, url.password == nil,
      url.port == nil || url.port == 443, let host = url.host?.lowercased()
    else { return false }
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
      guard let url = req.url, allows(url) else { throw AtprotoError.invalid("unsupported host") }
      let (bytes, res) = try await session.data(for: req)
      guard let http = res as? HTTPURLResponse, bytes.count <= 12_000_000 else {
        throw AtprotoError.invalid("invalid response")
      }
      return (bytes, http)
    })
  }
}

extension AtprotoAuth {
  @MainActor
  func browserLogin() async throws -> AtprotoSession {
    let listener = try await LoopbackServer.start()
    defer { listener.stop() }
    let request = try await authorize("https://bsky.social", redirectURI: listener.redirectURI)
    defer { cancel(request) }
    guard request.url.scheme == "https", request.url.host == "bsky.social",
      NSWorkspace.shared.open(request.url)
    else { throw Failure.unavailable }
    return try await complete(try await listener.next())
  }
}
