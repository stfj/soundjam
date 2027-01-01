# AT Protocol client for Soundjam

These files are adapted from Orta Therox’s [AttodoAtproto Swift client](https://github.com/orta/todos.at/tree/503b031696370fd543369cf15de45d1be7675951/swift/Sources/AttodoAtproto) under the [MIT license](LICENSE). The macOS packaging script includes a copy of that license with Soundjam.

Soundjam uses the OAuth, Keychain, identity and signed space transport code. The app supplies its own client scope, network restrictions, login flow, member space and music records in [packaging/macos/Friends](../../packaging/macos/Friends). The upstream task, list and group models are omitted.

Friends accepts a full handle at sign-in to discover the account's server. Leaving it blank uses Bluesky's sign-in page. Hosts and members can use different servers. Each needs AT Protocol Spaces and OAuth on public HTTPS with port 443. The helper checks the account and issuer during login and uses a signed space credential when reading another member's posts.

The helper uses macOS libcurl for independently hosted services. It checks destination addresses when opening each socket, rejects redirects and limits response size. A writer outage leaves the previous posts in memory and the next sync retries. The group privacy and membership checks still have to succeed before reading posts.

To run the two-server simulation offline from the project root on macOS 14 or later, use the following commands.

```sh
work=$(mktemp -d)
xcrun swiftc -swift-version 6 -parse-as-library -DFRIENDS_TEST \
  -import-objc-header packaging/macos/Friends/PublicHTTP.h -lcurl \
  -target "$(uname -m)-apple-macos14.0" vendor/attodo-atproto/*.swift \
  packaging/macos/Friends/*.swift packaging/macos/Friends/Tests/*.swift \
  -o "$work/FriendsTests" && "$work/FriendsTests"
```
