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
    let author = Author(did: did, handle: result?.handle)
    names[did] = (Date(), author)
    return author
  }

  func resolve(_ req: Request, session: AtprotoSession) async throws -> String {
    var name = req.subject?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() ?? ""
    if name.first == "@" { name.removeFirst() }
    guard IdentityResolver.isHandle(name), let user = try? await session.resolver.resolve(name),
      user.handle == name, let pds = user.document.pds, PrivateSession.allows(pds)
    else { throw Failure.identity }
    return user.did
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
    switch req.op {
    case "post":
      try await circle.send(req)
      return Reply(account: account, owner: host)
    case "add":
      let did = try await resolve(req, session: session)
      try await circle.change(did, add: true)
      members.insert(did)
    case "remove":
      guard let did = req.subject, members.contains(did) else { throw Failure.invalid }
      try await circle.change(did, add: false)
      members.remove(did)
    case "sync", "create", "join": break
    default: throw Failure.invalid
    }
    var people = [Author]()
    for did in members.sorted() { people.append(await author(did, session: session)) }
    var reply = Reply(account: account, owner: host, members: people)
    if req.op == "sync" {
      reply.writers = try await circle.sync(members: members, known: req.revisions ?? [:])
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
