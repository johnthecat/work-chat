# Roadmap

Ground rules for everything here:

- No message content, key or token on disk unencrypted.
- Nothing is sent or changed on the account unless the user asks.
- Use matrix-sdk / matrix-sdk-ui where they offer the feature.

## Next

- [ ] **Message search on Windows:** matrix-sdk-search keeps each room's
  index in a folder named after the room ID, and Windows doesn't allow the
  colon every room ID has, so nothing is indexed. Fix the folder name in the
  SDK (upstream still has it); `message_cache.rs`'s test then checks search
  on Windows too.
- [ ] **Screen readers:** give every control a role and a name through
  gpui's AccessKit support (gpui-component's buttons set none), keyboard
  access to a message's actions, then try it with VoiceOver and NVDA.
  Contrast (APCA and WCAG AA, tested) and reduced motion are done.
- [ ] **Try on Linux and Windows by hand:** sign in, a voice message, a call,
  live location. CI builds and tests both. Known gaps: video opens in the
  system player, no swipe to reply, Windows keeps notifications until
  cleared.
- [ ] **Delete expired messages here too:** rooms can limit how long
  messages are kept (MSC1763). The SDK finds the expired ones in the local
  store (`find_expired_events`) but can't yet delete them, or take them out
  of the search index.
- [ ] **Try a real call end to end**, then **screen sharing** (Element Call
  has it; macOS needs the screen recording permission).
- [ ] **Try QR sign-in and QR verification with Element X**, and signing in
  by approving on another device. The test server has MSC4108 turned off.
- [ ] **Sign the apps:** an Apple Developer ID (signed and notarized DMG) and
  Windows code signing. Until then the macOS updater can only check that an
  update's seal is intact, not who signed it.

## Done

- **Sign-in and devices:** QR sign-in, approving a sign-in on another
  device, linking a new device, QR and emoji verification, key backup
  setup, identity reset, room key export/import.
- **Messages:** local encrypted full-text search with highlights, spoilers,
  link previews (off by default, through the homeserver), polls with
  multiple choice and hidden results, avatars in threads, room events folded
  ("5 people joined") or hidden by kind.
- **Voice messages:** playback with a waveform and recording, in memory.
- **Calls:** Element Call in its own window (pinned and hash-checked), call
  events in the timeline, ringing for incoming calls.
- **Live location:** show others', share your own for a set time.
- **Rooms and people:** roles, room settings, spaces, reporting, presence,
  chats in common.
- **Platforms:** Linux and Windows versions of every macOS-only part.
- **Languages:** English, Chinese (Simplified), Hindi, Spanish, Arabic,
  French, Bengali, Portuguese (Brazil) and Russian, picked in Settings or
  from the system (Fluent files; Arabic is laid out left to right).
- **Releases and updates:** a tag builds, attests and publishes every
  platform; the app updates itself from signed releases.
- **AI agents:** an MCP server with OAuth and per-agent logs, off by default;
  agents may send labelled notices where the user allows, ask to start
  calls, never touch rooms hidden from them, and look things up only on the
  user's homeserver.
- **Hardening:** a threat model ([SECURITY.md](../SECURITY.md)); links
  trusted only when they show their address, failing closed; files handed
  to other apps only as pictures or videos named for their content; decode
  limits on images and voice; sync that restarts itself and an offline
  strip; dependency checks (`cargo deny`) in CI; release secrets only in
  the jobs that sign.
