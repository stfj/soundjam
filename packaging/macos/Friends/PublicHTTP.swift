import Foundation

// A DID or an OAuth discovery document can name an independently run server.
// Only the helper's own XRPC and OAuth code builds requests. No URLs from posts.
enum PublicHTTP {
  static func validHost(_ host: String) -> Bool {
    guard IdentityResolver.isHandle(host), let suffix = host.split(separator: ".").last else {
      return false
    }
    return !["local", "localhost", "internal", "arpa", "onion", "invalid", "test", "home", "lan"]
      .contains(suffix.lowercased())
  }

  static func allows(_ url: URL) -> Bool {
    guard url.scheme == "https", url.user == nil, url.password == nil, url.fragment == nil,
      url.port == nil || url.port == 443, let host = url.host(percentEncoded: true),
      validHost(host),
      url.absoluteString.hasPrefix(url.origin + "/") || url.absoluteString == url.origin
    else { return false }
    return true
  }

  static func isOrigin(_ url: URL) -> Bool {
    allows(url) && (url.absoluteString == url.origin || url.absoluteString == url.origin + "/")
  }

  static func fetch(_ req: URLRequest) async throws -> (Data, HTTPURLResponse) {
    try await withCheckedThrowingContinuation { continuation in
      DispatchQueue.global(qos: .userInitiated).async {
        continuation.resume(with: Result { try perform(req) })
      }
    }
  }

  private static func perform(_ req: URLRequest) throws -> (Data, HTTPURLResponse) {
    guard let url = req.url, allows(url),
      req.httpMethod == "GET" || (req.httpMethod == "POST" && req.httpBody?.isEmpty == false)
    else { throw AtprotoError.unsafeEndpoint }
    guard let curl = curl_easy_init() else { throw AtprotoError.network("HTTP unavailable") }
    var headers: UnsafeMutablePointer<curl_slist>?
    defer {
      curl_easy_cleanup(curl)
      curl_slist_free_all(headers)
    }
    for (name, value) in req.allHTTPHeaderFields ?? [:] {
      let field = name + ": " + value
      guard !field.utf8.contains(where: { $0 < 32 || $0 == 127 }),
        let list = curl_slist_append(headers, field)
      else { throw AtprotoError.invalid("invalid header") }
      headers = list
    }
    var bytes = Data()
    let receive: curl_write_callback = { buffer, size, count, context in
      guard let buffer, let context else { return 0 }
      let output = context.assumingMemoryBound(to: Data.self)
      let length = size * count
      guard length <= 12_000_000 - output.pointee.count else { return 0 }
      output.pointee.append(
        UnsafeRawPointer(buffer).assumingMemoryBound(to: UInt8.self), count: length)
      return length
    }
    let status = withUnsafeMutablePointer(to: &bytes) { output in
      (req.httpBody ?? Data()).withUnsafeBytes { raw in
        sj_fetch(
          curl, url.absoluteString, headers, raw.isEmpty ? nil : raw.baseAddress,
          raw.count, receive, output)
      }
    }
    if status == -1 || (300..<400).contains(status) { throw AtprotoError.unsafeEndpoint }
    guard status > 0 else { throw AtprotoError.network("request failed") }
    var fields = [String: String]()
    for key in ["DPoP-Nonce", "WWW-Authenticate", "Retry-After", "RateLimit-Reset"] {
      if let value = sj_header(curl, key) { fields[key] = String(cString: value) }
    }
    guard
      let response = HTTPURLResponse(
        url: url, statusCode: status, httpVersion: nil, headerFields: fields)
    else { throw AtprotoError.invalid("invalid response") }
    return (bytes, response)
  }
}
