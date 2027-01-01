import Foundation

// Simulate OAuth discovery, the user's browser callback and a token exchange.
// Only synthetic credentials ever reach the in-memory space.
actor LoginServer {
  let space: TestSpace
  let issuer = "https://independent.example.org"
  var state: String?
  var tokenAccount = guest
  var badEndpoint = false

  init(space: TestSpace) { self.space = space }
  func changeAccount() { tokenAccount = host }
  func changeEndpoint() { badEndpoint = true }

  func callback() -> URL {
    URL(string: "http://127.0.0.1:4000/callback?code=sample&iss=\(issuer)&state=\(state!)")!
  }

  func fetch(_ request: URLRequest) async throws -> (Data, HTTPURLResponse) {
    let url = request.url!
    let result: [String: Any]
    switch url.path {
    case "/.well-known/oauth-protected-resource":
      result = ["resource": issuer, "authorization_servers": [issuer]]
    case "/.well-known/oauth-authorization-server":
      result = [
        "issuer": issuer, "authorization_endpoint": issuer + "/authorize",
        "pushed_authorization_request_endpoint": issuer + "/par",
        "token_endpoint": badEndpoint ? "https://other.example.org/token" : issuer + "/token",
        "authorization_response_iss_parameter_supported": true,
      ]
    case "/par":
      assert(!badEndpoint && request.httpMethod == "POST")
      var parts = URLComponents()
      parts.percentEncodedQuery = String(decoding: request.httpBody!, as: UTF8.self)
      let items = parts.queryItems!
      assert(items.contains(URLQueryItem(name: "login_hint", value: "bea.example.org")))
      state = items.first { $0.name == "state" }!.value
      result = ["request_uri": "urn:test:authorization"]
    case "/token":
      assert(request.value(forHTTPHeaderField: "DPoP") != nil)
      result = [
        "sub": tokenAccount, "access_token": tokenAccount, "token_type": "DPoP",
        "scope": Atproto.scope,
      ]
    case "/.well-known/did.json":
      assert(url.host == "web.example.org")
      return (
        Data(#"{"id":"did:web:web.example.org"}"#.utf8),
        HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!
      )
    default: return try await space.fetch(request)
    }
    assert(url.origin == issuer && request.value(forHTTPHeaderField: "Authorization") == nil)
    return (
      try JSONSerialization.data(withJSONObject: result),
      HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!
    )
  }
}

func testServers(_ space: TestSpace) async throws {
  for name in [
    "http://example.org", "https://localhost", "https://server.local",
    "https://user@example.org", "https://example.org:444", "https://example.org/path",
    "https://example.org?x", "https://127.0.0.1", "https://[::1]",
  ] {
    assert(!PublicHTTP.isOrigin(URL(string: name)!))
  }
  assert(PublicHTTP.isOrigin(URL(string: "https://independent.example.org")!))
  assert(!Atproto.isDID("did:web:server.local") && !Atproto.isDID("did:web:foo.org:path"))
  for ip in [
    "127.0.0.1", "10.1.1.1", "192.168.44.5", "100.64.0.2", "169.254.169.254",
    "0.0.0.0", "172.31.8.7", "198.18.1.1", "224.0.0.1",
  ] {
    assert(!sj_public_ipv4(inet_addr(ip)))
  }
  assert(sj_public_ipv4(inet_addr("1.1.1.1")))
  func publicV6(_ ip: String) -> Bool {
    var addr = in6_addr()
    precondition(inet_pton(AF_INET6, ip, &addr) == 1)
    return sj_public_ipv6(addr)
  }
  for ip in ["::1", "fe80::1", "fc00::1", "::ffff:127.0.0.1", "2001:db8::1", "2002::1"] {
    assert(!publicV6(ip))
  }
  assert(publicV6("2606:4700:4700::1111"))

  let server = LoginServer(space: space)
  let network = AtprotoNetwork(fetch: { try await server.fetch($0) })
  let auth = AtprotoAuth(client: .loopback(), store: MemorySessionStore(), network: network)
  let web = try await auth.resolver.document("did:web:web.example.org")
  assert(web.id == "did:web:web.example.org")
  let redirect = "http://127.0.0.1:4000/callback"
  do {
    _ = try await auth.signInRequest(handle: "https://other.example.org", redirectURI: redirect)
    fatalError("login accepted a raw URL")
  } catch Failure.invalidHandle {}

  let request = try await auth.signInRequest(handle: " @Bea.Example.org ", redirectURI: redirect)
  assert(request.url.host == "independent.example.org")
  let session = try await auth.complete(await server.callback())
  assert(session.did == guest && session.handle == "bea.example.org")
  var signedIn = Helper(auth: auth)
  let reply = try await signedIn.handle(
    Request(op: "join", account: guest, subject: "alex.bsky.social"))
  assert(reply.owner == host)
  _ = try await signedIn.handle(
    Request(
      op: "post", account: guest, owner: host,
      key: String(repeating: "a", count: 32), payload: "cross-server post"))

  await server.changeAccount()
  _ = try await auth.signInRequest(handle: "bea.example.org", redirectURI: redirect)
  do {
    _ = try await auth.complete(await server.callback())
    fatalError("switched accounts")
  } catch Failure.accountMismatch {}
  assert(auth.restore()?.did == guest)
  await server.changeEndpoint()
  do {
    _ = try await auth.signInRequest(handle: "bea.example.org", redirectURI: redirect)
    fatalError("accepted a token endpoint on another origin")
  } catch AtprotoError.unsafeEndpoint {}
}
