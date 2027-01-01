import Foundation

// An app-private, line-oriented pipe. The Rust UI never sees an OAuth
// credential. One serial helper also avoids races when rotating refresh tokens.
#if !FRIENDS_TEST
  @main
#endif
struct Helper {
  let auth: AtprotoAuth
  var session: AtprotoSession?
  var names = [String: (Date, Author)]()

  mutating func author(_ did: String, session: AtprotoSession) async -> Author {
    if let (at, value) = names[did], Date().timeIntervalSince(at) < 600 { return value }
    let result = try? await session.resolver.resolve(did)
    let author = Author(
      did: did, handle: result?.handle,
      external: result?.document.pds.map { !PrivateSession.allows($0) })
    if author.handle != nil { names[did] = (Date(), author) }
    return author
  }

  mutating func resolve(_ req: Request, session: AtprotoSession) async throws -> String {
    var name = req.subject?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() ?? ""
    if name.first == "@" { name.removeFirst() }
    guard IdentityResolver.isHandle(name) else { throw Failure.invalidHandle }
    do {
      let user = try await session.resolver.resolve(name)
      guard user.handle == name, let pds = user.document.pds else { throw Failure.identity }
      // Membership is granted by DID on our own server. Only joining a
      // group requires sending a credential to the other account's server.
      let external = !PrivateSession.allows(pds)
      if req.op == "join" && external { throw Failure.unsupportedHost }
      names[user.did] = (Date(), Author(did: user.did, handle: name, external: external))
      return user.did
    } catch AtprotoError.xrpc(let e)
      where e.method == "com.atproto.identity.resolveHandle"
      && (e.status == 400 || e.status == 404)
    {
      throw Failure.handleNotFound
    } catch AtprotoError.invalid {
      throw Failure.identity
    }
  }

  mutating func handle(_ req: Request) async throws -> Reply {
    if req.op == "login" {
      session = try await auth.browserLogin()
    } else if session == nil {
      session = auth.restore()
    }
    if req.op == "logout" {
      if let session, session.did == req.account { await session.signOut() }
      try auth.store.clear()
      session = nil
      names.removeAll()
      return Reply()
    }
    guard let session, Atproto.isDID(session.did),
      req.op == "login" || session.did == req.account
    else { throw Failure.login }
    let account = Author(did: session.did, handle: session.handle)
    if req.op == "login" { return Reply(account: account) }
    let host: String
    switch req.op {
    case "create": host = session.did
    case "join": host = try await resolve(req, session: session)
    default: host = req.owner ?? ""
    }
    let circle = try Circle(session, host: host)
    if req.op == "create" { try await circle.create() }
    var members = try await circle.roster()
    var alreadyMember: Bool?
    switch req.op {
    case "post":
      try await circle.send(req)
      return Reply(account: account, owner: host)
    case "add":
      let did = try await resolve(req, session: session)
      let existing = members.contains(did)
      alreadyMember = existing
      if !existing {
        do {
          try await circle.change(did, add: true)
        } catch AtprotoError.network {
          // A dropped reply doesn't tell us whether the write took effect.
          throw Failure.unconfirmed
        }
        do {
          members = try await circle.roster()
        } catch AtprotoError.sessionEnded {
          throw Failure.login
        } catch {
          // The write succeeded, but we couldn't verify the new permissions.
          throw Failure.unconfirmed
        }
        guard members.contains(did) else { throw Failure.unconfirmed }
      }
    case "remove":
      guard let did = req.subject, members.contains(did) else { throw Failure.invalid }
      try await circle.change(did, add: false)
      members.remove(did)
    case "sync", "create", "join": break
    default: throw Failure.invalid
    }
    var people = [Author]()
    for did in members.sorted() { people.append(await author(did, session: session)) }
    var reply = Reply(account: account, owner: host, members: people, alreadyMember: alreadyMember)
    if req.op == "sync" {
      // Don't send space credentials to an external writer, or let one
      // unsupported server prevent everyone else's posts from syncing.
      let readable = Set(people.filter { $0.external != true }.map(\.did))
      reply.writers = try await circle.sync(members: readable, known: req.revisions ?? [:])
    }
    return reply
  }

  static func message(_ error: Error) -> Failure {
    switch error {
    case let e as Failure: return e
    case is KeychainError: return .keychain
    case AtprotoError.sessionEnded: return .login
    case AtprotoError.cancelled: return .cancelled
    case AtprotoError.network: return .offline
    case AtprotoError.xrpc(let e):
      if e.status == 429 { return .rate }
      if e.error == "MethodNotImplemented" || e.error == "XRPCNotSupported" { return .unavailable }
      if e.status == 401 || e.status == 403
        || ["SpaceNotFound", "NotAuthorized", "PermissionDenied"].contains(e.error)
      {
        return .access
      }
      return .unavailable
    default: return .invalid
    }
  }

  static func main() async {
    let store = KeychainSessionStore(service: "io.github.stfj.soundjam.spaces")
    var helper = Helper(
      auth: AtprotoAuth(client: .loopback(), store: store, network: PrivateSession.network()))
    while let line = readLine() {
      do {
        let req = try JSONDecoder().decode(Request.self, from: Data(line.utf8))
        let reply = try await helper.handle(req)
        let bytes = try JSONEncoder().encode(reply)
        guard bytes.count < 24_000_000 else { throw Failure.oversized }
        FileHandle.standardOutput.write(bytes + Data([10]))
      } catch {
        let err = message(error)
        if err == .login { helper.session = nil }
        FileHandle.standardOutput.write(Data("{\"error\":\"\(err.rawValue)\"}\n".utf8))
      }
    }
  }
}
