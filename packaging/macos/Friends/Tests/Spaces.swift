// Offline integration tests. Two account repositories and a space authority,
// with the live network, web browser and system Keychain all replaced.
import CryptoKit
import Foundation

let host = "did:plc:" + String(repeating: "a", count: 24)
let guest = "did:plc:" + String(repeating: "b", count: 24)

actor TestSpace {
  var member = false
  var writes = 0
  var ignoreWrite = false
  var dropReply = false
  var offline = false
  func disconnectWriter(_ value: Bool) { offline = value }
  let external: Bool
  var publicRead = false
  var records = [String: [String: String]]()
  var reads = 0
  init(external: Bool = false) { self.external = external }
  func ignoreNextWrite() { ignoreWrite = true }
  func dropNextReply() { dropReply = true }
  func seedWriters() { records = [host: ["one": "local"], guest: ["two": "remote"]] }
  func expose() { publicRead = true }

  func fetch(_ request: URLRequest) throws -> (Data, HTTPURLResponse) {
    let url = request.url!
    assert(PublicHTTP.allows(url))
    let method = url.lastPathComponent
    let params = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems ?? []
    func param(_ k: String) -> String? { params.first(where: { $0.name == k })?.value }
    let body =
      try request.httpBody.map { try JSONSerialization.jsonObject(with: $0) as! [String: Any] }
      ?? [:]
    let auth = request.value(forHTTPHeaderField: "Authorization") ?? ""
    if url.host == "independent.example.org" {
      assert(external)
      // Only the owner of the external account may send its login token.
      // A different member needs a signed credential for this exact audience.
      if auth.hasPrefix("DPoP ") {
        assert(auth == "DPoP " + guest)
      } else if method == "com.atproto.space.authorizeSpaceSync" {
        assert(auth.isEmpty && body["delegationToken"] as? String == "sample-delegation")
      } else {
        assert(auth.hasPrefix("Atproto-Space-Credential "))
        assert(request.value(forHTTPHeaderField: "Atproto-Space-Audience") == guest)
      }
    }
    var out: [String: Any] = [:]
    if auth.hasPrefix("Atproto-Space-Credential") {
      assert(request.value(forHTTPHeaderField: "Signature") != nil)
      assert(request.value(forHTTPHeaderField: "Atproto-Space-Audience") != nil)
    } else if !auth.isEmpty {
      assert(auth.hasPrefix("DPoP ") && request.value(forHTTPHeaderField: "DPoP") != nil)
    }
    switch method {
    case host, guest:
      let name = method == host ? "alex" : "bea"
      let independent = external && method == guest
      out = [
        "id": method,
        "alsoKnownAs": [independent ? "at://bea.example.org" : "at://\(name).bsky.social"],
        "service": [
          [
            "id": "#atproto_pds", "type": "AtprotoPersonalDataServer",
            "serviceEndpoint": independent
              ? "https://independent.example.org" : "https://\(name).bsky.network",
          ]
        ],
      ]
    case "com.atproto.identity.resolveHandle":
      switch param("handle") {
      case "offline.example.org": throw URLError(.notConnectedToInternet)
      case "missing.example.org", "busy.example.org":
        let status = param("handle") == "missing.example.org" ? 400 : 429
        return (
          Data(),
          HTTPURLResponse(url: url, statusCode: status, httpVersion: nil, headerFields: nil)!
        )
      default: break
      }
      out = ["did": param("handle") == "alex.bsky.social" ? host : guest]
    case "com.atproto.space.createSpace":
      let policy = body["policy"] as! [String: Any]
      assert(policy["publicRead"] as? Bool == false && policy["publicWrite"] as? Bool == false)
      assert(body["spaceType"] as? String == Atproto.type && body["skey"] as? String == "self")
    case "com.atproto.memberspace.putMembers":
      let m = (body["members"] as! [[String: Any]])[0]
      assert(
        m["did"] as? String == guest && m["read"] as? Bool == true && m["write"] as? Bool == true)
      writes += 1
      if !ignoreWrite { member = true }
      ignoreWrite = false
      if dropReply {
        dropReply = false
        throw URLError(.networkConnectionLost)
      }
    case "com.atproto.memberspace.removeMembers":
      assert(body["dids"] as? [String] == [guest])
      member = false
    case "com.atproto.space.getDelegationToken":
      out = ["token": "sample-delegation"]
    case "com.atproto.space.authorizeSpaceSync":
      let kid = body["credentialKey"] as! String
      let token = try JWT.sign(
        header: ["alg": "ES256"],
        payload: ["cnf": ["kid": kid], "exp": Date().timeIntervalSince1970 + 600],
        key: P256.Signing.PrivateKey())
      out = ["credential": token]
    case "com.atproto.space.listWriters":
      assert(auth.hasPrefix("Atproto-Space-Credential"))
      out = [
        "repos": records.map { id, posts in
          [
            "$type": "com.atproto.space.defs#repoWrite", "repo": id, "repoRev": "\(posts.count)",
            "spaceRev": "3lxyyy2222222",
          ]
        }
      ]
    case "com.atproto.space.listRecords":
      let c = param("collection")!
      let repo = param("repo")!
      func row(_ key: String, _ value: [String: Any]) -> [String: Any] {
        ["collection": c, "rkey": key, "value": value.merging(["$type": c]) { $1 }]
      }
      switch c {
      case Circle.policy:
        out = [
          "records": [
            row(
              "self",
              [
                "policy": [
                  "$type": Atproto.policy, "publishPolicy": true, "publishMembers": true,
                  "publicRead": publicRead,
                ]
              ])
          ]
        ]
      case Circle.member:
        let other = repo == host ? guest : host
        out = ["records": member ? [row(other, ["read": true, "write": true])] : []]
      case Atproto.post:
        if external && repo == guest {
          assert(url.host == "independent.example.org")
          if offline { throw URLError(.cannotConnectToHost) }
        }
        reads += 1
        out = ["records": records[repo, default: [:]].map { row($0.key, ["payload": $0.value]) }]
      default: fatalError(c)
      }
    case "com.atproto.space.putRecord":
      let repo = body["repo"] as! String
      assert(auth == "DPoP " + repo && body["collection"] as? String == Atproto.post)
      let fields = body["record"] as! [String: String]
      assert(fields["$type"] == Atproto.post)
      records[repo, default: [:]][body["rkey"] as! String] = fields["payload"]
    default: fatalError("Unexpected request " + method)
    }
    return (
      try JSONSerialization.data(withJSONObject: out),
      HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!
    )
  }
}

@main struct Test {
  static func main() async throws {
    // The authorization server will accept a bare grant initially, then fail
    // when it tries to look up the space declaration on the consent page.
    let scopes = Atproto.scope.split(separator: " ").map(String.init)
    assert(scopes.count == 3 && scopes.first == "atproto")
    for grant in scopes.dropFirst() {
      let url = URLComponents(string: grant)
      assert(url?.scheme == "space" && url?.path == Atproto.type)
      let params = url?.queryItems ?? []
      assert(params.filter { $0.name == "collection" }.compactMap(\.value) == [Atproto.post])
      assert(params.contains(URLQueryItem(name: "skey", value: "self")))
      if params.contains(where: { $0.name == "manage" }) {
        assert(!params.contains(where: { $0.name == "authority" && $0.value != "self" }))
      }
    }
    let mock = TestSpace()
    let network = AtprotoNetwork(fetch: { r in try await mock.fetch(r) })
    func helper(_ id: String, using network: AtprotoNetwork) throws -> Helper {
      let store = MemorySessionStore()
      let auth = AtprotoAuth(client: .loopback(), store: store, network: network)
      let stored = StoredSession(
        did: id,
        pds: URL(string: id == host ? "https://alex.bsky.network" : "https://bea.bsky.network")!,
        clientID: auth.client.clientID,
        server: AuthorizationServerMetadata(
          issuer: "https://bsky.social", authorization_endpoint: "", token_endpoint: ""),
        dpopKey: P256.Signing.PrivateKey().rawRepresentation, accessToken: id, scope: Atproto.scope)
      try store.save(JSONEncoder().encode(stored))
      return Helper(auth: auth)
    }
    var a = try helper(host, using: network)
    var b = try helper(guest, using: network)
    let join = Request(op: "join", account: guest, subject: "alex.bsky.social")
    _ = try await a.handle(Request(op: "create", account: host))
    do {
      _ = try await b.handle(join)
      fatalError("unexpected admission")
    } catch Failure.access {}
    _ = try await a.handle(
      Request(op: "add", account: host, owner: host, subject: "@bea.bsky.social"))
    let joined = try await b.handle(join)
    assert(joined.members?.count == 2 && joined.owner == host)
    let post = Request(
      op: "post", account: guest, owner: host, key: String(repeating: "0", count: 32),
      payload: "synthetic post")
    _ = try await b.handle(post)
    _ = try await b.handle(post)
    let sync = Request(op: "sync", account: host, owner: host)
    let first = try await a.handle(sync)
    assert(first.writers?.first?.rows?.first?.payload == "synthetic post")
    let second = try await a.handle(
      Request(op: "sync", account: host, owner: host, revisions: [guest: "1"]))
    let readCount = await mock.reads
    assert(second.writers?.first?.rows == nil && readCount == 1)
    _ = try await a.handle(Request(op: "remove", account: host, owner: host, subject: guest))
    do {
      _ = try await b.handle(post)
      fatalError("removed member could post")
    } catch Failure.access {}
    await mock.expose()
    do {
      _ = try await a.handle(sync)
      fatalError("public space accepted")
    } catch Failure.privacy {}
    do {
      _ = try await b.handle(post)
      fatalError("post to public space")
    } catch Failure.privacy {}
    assert(!PrivateSession.isBluesky(URL(string: "https://bsky.social.example.org")!))

    let other = TestSpace(external: true)
    var owner = try helper(host, using: AtprotoNetwork(fetch: { try await other.fetch($0) }))
    func add(_ handle: String) -> Request {
      Request(op: "add", account: host, owner: host, subject: handle)
    }
    for (input, expected) in [
      ("@bea", Failure.invalidHandle), ("@missing.example.org", .handleNotFound),
      ("@wrong.example.org", .identity), ("offline.example.org", .offline),
      ("@busy.example.org", .rate),
    ] {
      do {
        _ = try await owner.handle(add(input))
        fatalError("accepted \(input)")
      } catch { assert(Helper.message(error) == expected) }
    }
    let person = "  @Bea.Example.org\n"
    await other.ignoreNextWrite()
    do {
      _ = try await owner.handle(add(person))
      fatalError("confirmed a write missing from the roster")
    } catch Failure.unconfirmed {}
    let added = try await owner.handle(add(person))
    let friend = added.members?.first { $0.did == guest }
    assert(added.alreadyMember == false && friend?.handle == "bea.example.org")
    let duplicate = try await owner.handle(add("bea.example.org"))
    let writes = await other.writes
    assert(duplicate.alreadyMember == true && duplicate.members?.count == 2 && writes == 2)
    await other.seedWriters()
    var reopened = try helper(host, using: AtprotoNetwork(fetch: { try await other.fetch($0) }))
    let refreshed = try await reopened.handle(sync)
    assert(refreshed.members?.contains { $0.did == guest } == true)
    assert(refreshed.writers?.map(\.did) == [host, guest])
    assert(refreshed.writers?.last?.rows?.first?.payload == "remote")
    await other.disconnectWriter(true)
    let partial = try await reopened.handle(sync)
    assert(partial.writers?.first?.rows?.first?.payload == "local")
    assert(partial.writers?.last?.problem == "offline" && partial.writers?.last?.rows == nil)
    await other.disconnectWriter(false)
    try await testServers(other)
    let recovered = try await reopened.handle(sync)
    assert(recovered.writers?.last?.rows?.contains { $0.payload == "cross-server post" } == true)
    let externalGroup = try await reopened.handle(
      Request(op: "join", account: host, subject: person))
    assert(externalGroup.owner == guest)
    _ = try await owner.handle(Request(op: "remove", account: host, owner: host, subject: guest))
    await other.dropNextReply()
    do {
      _ = try await owner.handle(add(person))
      fatalError("unexpected confirmation without a reply")
    } catch Failure.unconfirmed {}
    let retry = try await owner.handle(add(person))
    let attempts = await other.writes
    assert(retry.alreadyMember == true && attempts == 3)
    print(
      "Passed private spaces, independent login and hosting, cross-server posts, recovery and privacy checks"
    )
  }
}
