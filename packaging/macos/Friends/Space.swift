import Foundation

// One private member space per host. The member roster and policy are
// published *inside* the space by its PDS. Never infer access from an invite.
struct Request: Decodable {
  let op: String
  var account: String?
  var owner: String?
  var subject: String?
  var revisions: [String: String]?
  var key: String?
  var payload: String?
}

struct Author: Codable {
  let did: String
  var handle: String?
}

struct Row: Codable {
  let key: String
  let payload: String
}

struct Writer: Codable {
  let did: String
  let revision: String
  var problem: String?
  // nil keeps the previous rows (current revision or failed fetch). [] clears them.
  let rows: [Row]?
}

struct Reply: Encodable {
  var error: String?
  var account: Author?
  var owner: String?
  var members: [Author]?
  var alreadyMember: Bool?
  var writers: [Writer]?
}

struct Policy: Codable, Sendable {
  let type: String
  let publicRead: Bool?
  let publicWrite: Bool?
  let publishPolicy: Bool?
  let publishMembers: Bool?
  enum CodingKeys: String, CodingKey {
    case type = "$type"
    case publicRead, publicWrite, publishPolicy, publishMembers
  }
  static let friends = Policy(
    type: Atproto.policy, publicRead: false, publicWrite: false,
    publishPolicy: true, publishMembers: true)
  var safe: Bool {
    type == Atproto.policy && publicRead != true && publicWrite != true
      && publishPolicy == true && publishMembers == true
  }
}

struct Record: Decodable {
  let collection: String
  let rkey: String
  struct Value: Decodable {
    let type: String?
    let policy: Policy?
    let read, write: Bool?
    let payload: String?
    enum CodingKeys: String, CodingKey {
      case type = "$type"
      case policy, read, write, payload
    }
  }
  let value: Value?
}

struct Circle {
  let session: AtprotoSession
  let host: String
  let space: String
  static let policy = "com.atproto.space.policy"
  static let member = "com.atproto.memberspace.member"

  init(_ session: AtprotoSession, host: String) throws {
    self.session = session
    self.host = host
    self.space = try Atproto.space(host)
  }

  func create() async throws {
    guard host == session.did else { throw Failure.access }
    struct Create: Encodable {
      let spaceType: String
      let skey: String
      let policy: Policy
    }
    let body = Create(spaceType: Atproto.type, skey: "self", policy: .friends)
    let (data, res) = try await session.xrpc(
      "com.atproto.space.createSpace", body: JSONEncoder().encode(body))
    if !(200..<300).contains(res.statusCode) {
      let e = XRPCError.from(res, data)
      // Never reconfigure an existing space. Check the policy on open.
      if e.error != "SpaceAlreadyExists" { throw AtprotoError.xrpc(e) }
    }
  }

  func records(_ collection: String, from repo: String) async throws -> [Record] {
    struct Page: Decodable {
      let records: [Record]
      let cursor: String?
    }
    var result = [Record]()
    var cursor: String?
    var bytes = 0
    repeat {
      let params: [(String, String?)] = [
        ("space", space), ("repo", repo), ("collection", collection),
        ("limit", "100"), ("cursor", cursor),
      ]
      let (data, res) = try await session.transport.send(space: space, repo: repo) {
        service, headers in
        XRPC.query(XRPC.url(service, "com.atproto.space.listRecords", params), headers: headers)
      }
      bytes += data.count
      guard bytes <= 12_000_000 else { throw Failure.oversized }
      let page = try XRPC.decode(Page.self, data, res)
      result += page.records.filter { $0.collection == collection && $0.value?.type == collection }
      if page.records.isEmpty || page.cursor == cursor { break }
      cursor = page.cursor
      guard result.count <= 10000 else { throw Failure.oversized }
    } while cursor != nil
    return result
  }

  // Refuse to open an invitation to a publicly readable space, even if its
  // type matches. Check again before every write, including a retry.
  func roster() async throws -> Set<String> {
    let policies = try await records(Self.policy, from: host)
    guard policies.first(where: { $0.rkey == "self" })?.value?.policy?.safe == true else {
      throw Failure.privacy
    }
    let records = try await records(Self.member, from: host)
    var ids: Set<String> = [host]
    for m in records where Atproto.isDID(m.rkey) && m.value?.read == true && m.value?.write == true
    {
      ids.insert(m.rkey)
    }
    guard ids.contains(session.did) else { throw Failure.access }
    return ids
  }

  func change(_ did: String, add: Bool) async throws {
    guard host == session.did, did != host, Atproto.isDID(did) else { throw Failure.access }
    struct Member: Encodable {
      let did: String
      let read, write: Bool
    }
    struct Add: Encodable {
      let space: String
      let members: [Member]
    }
    struct Remove: Encodable {
      let space: String
      let dids: [String]
    }
    let body =
      try add
      ? JSONEncoder().encode(
        Add(space: space, members: [Member(did: did, read: true, write: true)]))
      : JSONEncoder().encode(Remove(space: space, dids: [did]))
    let op = add ? "putMembers" : "removeMembers"
    let (data, res) = try await session.xrpc("com.atproto.memberspace." + op, body: body)
    guard (200..<300).contains(res.statusCode) else {
      throw AtprotoError.xrpc(XRPCError.from(res, data))
    }
  }

  func send(_ req: Request) async throws {
    guard let key = req.key, key.range(of: #"^[0-9a-f]{32}\z"#, options: .regularExpression) != nil,
      let payload = req.payload, payload.utf8.count <= 90000
    else { throw Failure.invalid }
    struct Put: Encodable {
      let space, repo, collection, rkey: String
      let record: [String: String]
    }
    let body = Put(
      space: space, repo: session.did, collection: Atproto.post, rkey: key,
      record: ["$type": Atproto.post, "payload": payload])
    let (data, res) = try await session.xrpc(
      "com.atproto.space.putRecord", body: JSONEncoder().encode(body))
    guard (200..<300).contains(res.statusCode) else {
      throw AtprotoError.xrpc(XRPCError.from(res, data))
    }
  }

  func revisions() async throws -> [String: String] {
    struct Page: Decodable {
      struct Repo: Decodable {
        let repo: String
        let type: String
        let repoRev: String?
        enum CodingKeys: String, CodingKey {
          case repo, repoRev
          case type = "$type"
        }
      }
      let repos: [Repo]
      let cursor: String?
    }
    var cursor: String?
    var versions = [String: String]()
    for _ in 0..<20 {
      let params: [(String, String?)] = [("space", space), ("limit", "100"), ("cursor", cursor)]
      let (data, res) = try await session.transport.withCredential(space: space, audience: host) {
        service, headers in
        XRPC.query(XRPC.url(service, "com.atproto.space.listWriters", params), headers: headers)
      }
      let page = try XRPC.decode(Page.self, data, res)
      for r in page.repos {
        versions[r.repo] = r.type == "com.atproto.space.defs#repoWrite" ? r.repoRev : nil
      }
      guard let next = page.cursor, !page.repos.isEmpty, next != cursor else { return versions }
      cursor = next
    }
    throw Failure.oversized
  }

  func sync(members: Set<String>, known: [String: String]) async throws -> [Writer] {
    let versions = try await revisions()
    var writers = [Writer]()
    for did in members.sorted() {
      guard let revision = versions[did] else { continue }
      if known[did] == revision {
        writers.append(Writer(did: did, revision: revision, rows: nil))
        continue
      }
      let records: [Record]
      do {
        records = try await self.records(Atproto.post, from: did)
      } catch {
        // A writer can be offline or lack Spaces support. Keep the last
        // verified revision and retry without blocking the other members.
        let reason = Helper.message(error)
        guard did != host, did != session.did, reason != .login, reason != .keychain
        else { throw error }
        writers.append(
          Writer(did: did, revision: known[did] ?? "", problem: reason.rawValue, rows: nil))
        continue
      }
      let rows = records.compactMap { r -> Row? in
        guard let data = r.value?.payload, data.utf8.count <= 90000 else { return nil }
        return Row(key: r.rkey, payload: data)
      }
      writers.append(Writer(did: did, revision: revision, rows: rows))
    }
    return writers
  }
}
