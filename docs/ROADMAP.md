# Roadmap

Ground rules for everything here:

- No message content, key or token on disk unencrypted.
- Nothing is sent or changed on the account unless the user asks.
- Use matrix-sdk / matrix-sdk-ui where they offer the feature.

## Next

- [ ] **Try on Linux and Windows by hand:** sign in, a voice message, a call,
  live location. CI builds and tests both. Known gaps: video opens in the
  system player, no swipe to reply, Windows keeps notifications until
  cleared.
- [ ] **Try a real call end to end**, then **screen sharing** (Element Call
  has it; macOS needs the screen recording permission).
- [ ] **Try QR sign-in and QR verification with Element X.** The test server
  has MSC4108 turned off.
- [ ] **Sign the apps:** an Apple Developer ID (signed and notarized DMG) and
  Windows code signing.
- [ ] **Save refreshed tokens on their own.** Each refresh reloads and saves
  the whole session (`session.rs`), and `SavedSession::load()` deletes the
  store when the keychain entry is missing. Add `update_auth` that touches
  only the keychain secrets.
- [ ] **Decrypt videos once off macOS.** The viewer decrypts a video only to
  hand it to the system player, which decrypts a second copy. Open the first.
- [ ] **Members list in big rooms:** draw only the rows on screen ("Show all"
  in the profile panel builds every row).
- [ ] **One summary wording:** notifications (`alerts.rs`) and pins
  (`pins.rs`) say "🎵 Audio" for a voice message; use `content_summary`.
- [ ] **Typing indicator:** add the user ID when two members share a name
  (`member_name`), so nobody can pass as someone else.
- [ ] **AI agents, what the security review left:**
  - Sending is all or nothing: let the user pick which agents may send,
    and where (an agent misled by what it reads could post it anywhere).
  - `preview_room`, `get_space`, `get_user` and `open` make the homeserver
    ask any server an agent names, even with sending off.
  - The server has no cap on connections and no header timeout.
  - `get_attachment` trusts the sender's file size: cap the download
    while it streams.
  - Off macOS, other programs can change the keychain's agent list.
  - "Last used" is saved only at the agent's next refresh (up to an hour).
  - Make every `Backend` method take its input type and return its result
    type, so `tools::call` needs no wrappers.

## Done

- **Sign-in and devices:** QR sign-in, linking a new device, QR and emoji
  verification, key backup setup, identity reset, room key export/import.
- **Messages:** local encrypted full-text search with highlights, spoilers,
  link previews (off by default, through the homeserver), polls with
  multiple choice and hidden results, avatars in threads.
- **Voice messages:** playback with a waveform and recording, in memory.
- **Calls:** Element Call in its own window (pinned and hash-checked), call
  events in the timeline, ringing for incoming calls.
- **Live location:** show others', share your own for a set time.
- **Rooms and people:** roles, room settings, spaces, reporting, presence.
- **Platforms:** Linux and Windows versions of every macOS-only part.
- **Releases and updates:** a tag builds, attests and publishes every
  platform; the app updates itself from signed releases.
- **AI agents:** an MCP server with OAuth and per-agent logs, off by default;
  agents may send labelled notices when the user allows it.
