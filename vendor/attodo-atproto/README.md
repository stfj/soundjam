# AT Protocol client for Soundjam

These files are adapted from Orta Therox’s [AttodoAtproto Swift client](https://github.com/orta/todos.at/tree/503b031696370fd543369cf15de45d1be7675951/swift/Sources/AttodoAtproto) under the [MIT license](LICENSE). The macOS packaging script includes a copy of that license with Soundjam.

Soundjam uses the OAuth, Keychain, identity and signed space transport code. The app supplies its own client scope, network restrictions, login flow, member space and music records in [packaging/macos/Friends](../../packaging/macos/Friends). The upstream task, list and group models are omitted.

To run the two-account simulation offline from the project root on macOS 14 or later, use the following commands.

```sh
work=$(mktemp -d)
xcrun swiftc -swift-version 6 -parse-as-library -DFRIENDS_TEST \
  -target "$(uname -m)-apple-macos14.0" vendor/attodo-atproto/*.swift \
  packaging/macos/Friends/*.swift packaging/macos/Friends/Tests/*.swift \
  -o "$work/FriendsTests" && "$work/FriendsTests"
```
