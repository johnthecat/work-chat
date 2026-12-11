# Roadmap

What the client does not do yet, in the order it will be built. Tick an item
when it ships, and note anything left over under it.

Ground rules for every item:

- Corporate messenger: no message content, key or token on disk unencrypted.
  Anything new that is stored goes in the account's encrypted store folder.
- Nothing is sent or changed on the account without the user asking for it.
- Built on matrix-sdk / matrix-sdk-ui 0.20 where they offer the feature.

## Done recently

- [x] Renamed to Work Chat (the Matrix.org Foundation’s trademark policy asks
  clients for a name of their own). Data, keychain entry and store path move
  over by themselves; the old cache is deleted. App icon: `packaging/icons`,
  a master SVG plus macOS (.icns), Windows (.ico, embedded in the .exe) and
  Linux (hicolor) variants, drawn in the Night palette with Inter Display.
- [x] Local message search: SDK search index (tantivy), encrypted with a key
  derived from the store passphrase, filled with ~3 months of history in the
  background; search in the sidebar and in a chat (Cmd+F, n of m, ↑/↓).

## 1. Sign-in and devices

- [x] **Sign in with a QR code** (MSC4108). The login screen shows a code; an
  already signed-in app (Element X) scans it, the user types the two-digit
  check code it shows, and the new session arrives verified, with the key
  backup. Needs an OAuth (MAS) homeserver with the rendezvous endpoint;
  explain plainly when the server lacks it.
  *Not yet tried end to end: the test homeserver has MSC4108 turned off.*
- [x] **Link a new device** from Settings: this app shows a code for a phone
  to scan, takes the check code the phone shows, and confirms in the browser when the server
  asks.
- [x] **Verify with a QR code** (device and user verification), alongside the
  emoji comparison. Desktop only shows codes; scanning is the other side's job.
  *Needs a test with Element X scanning.*
- [x] **Set up key backup** when the account has none: create the recovery
  key, show it once with Copy, and ask the user to store it.
- [x] **Reset identity** when the recovery key is lost (with a clear warning
  that old encrypted history becomes unreadable).

## 2. Live location

- [x] Show other people's live locations (MSC3489 beacons): a card with the
  last position, who and until when, "Show on map" on click only.
- [x] Share own live location for 15 min / 1 h / 8 h, with Stop. Location
  comes from the OS (CoreLocation on macOS) and is asked for only when the
  user starts sharing.

## 3. Voice messages

- [x] Play received voice messages inline (waveform, duration, speed),
  decrypted in memory. Apple's own Opus codec decodes; the Ogg wrapper is
  read in Rust.
- [x] Record and send voice messages (click to record, discard, stop and
  listen, send). Audio is kept in memory, never in a temp file.

## 4. Calls

- [x] Show call events (going with Join, ended, declined) in the timeline.
- [x] Join Element Call (MatrixRTC) calls in a room. Decision: embed it.
  Opening Element Call in a browser can't use this app's session, so the
  call runs in its own window (WKWebView via wry) through the SDK's widget
  API. Element Call `0.30.1` (embedded package, AGPL-3.0) is downloaded
  once, checked against a pinned SHA-512 every time, and served from memory
  over `ec://` with a strict CSP; the web view keeps nothing on disk.
  Calls need the app bundle (`scripts/dev-bundle.sh`): WebKit hides the
  camera and microphone from apps that don't declare them.
- [x] Ring for incoming calls (desktop notification and a Join / Decline
  card; Decline sends `m.rtc.decline`).
- [ ] Try a real call end to end. Not done: starting one rings real people.
  The test homeserver's well-known lists no `rtc_foci`, so the server may lack
  a LiveKit backend; Element Call will say so if it does.
- [ ] Screen sharing (Element Call supports it; macOS needs the screen
  recording permission).

## 5. Rooms and people

- [x] Change a member's role (admin / moderator / member) in their profile.
- [x] Room settings: who can join (invite, knock, space members, public),
  history visibility, turn on encryption (one-way, with a warning), address.
- [x] Create a space, and add or remove rooms in it.
- [x] Report a message or a person to the server admins.
- [x] Presence: online / away / last seen in direct chats, if the server shares it
  (asked every minute while the chat is open; nothing shown when it doesn't).
- [ ] Members list in big rooms: draw only the rows on screen. "Show all" in
  the profile panel builds every member's row on each render, which gets slow
  with thousands of members (gpui's `list()`; the panel's single scroll area
  has to change to fit it).

## 6. Messages

- [x] Highlight the searched words in the matched message.
- [x] Spoilers: render and send (`||text||`); hidden in previews and notifications too.
- [x] Link previews, off by default (they tell the linked site you read the
  link); when on, fetched through the homeserver only, pictures only as the
  server's own copy, kept in memory only.
- [x] Multi-choice and hidden-results polls when creating a poll, and ending
  your own poll.
- [x] Avatars in the threads list.
- [x] Export / import room keys to an encrypted file (passphrase of 12+
  characters, typed twice; the file is readable only by its owner).
- [ ] One wording for a message's one-line summary. The chat list, reply
  quotes and threads use `content_summary`; notifications (`alerts.rs`) and
  pins (`pins.rs`) have copies of their own, which call a voice message
  "🎵 Audio" instead of "🎤 Voice message".
- [ ] Typing indicator: add the user ID when two members share a name, as
  message senders already do (`member_name`), so nobody can pass as someone
  else there.

## 7. Engineering

- [x] Check "change room photo" against the room-avatar permission itself.
- [x] Sign development builds with one fixed certificate, so macOS keeps
  "Always Allow" for the keychain across rebuilds (`scripts/sign-dev.sh`, with
  the free Apple Development certificate; `cargo run` and the dev bundle use it).
- [x] Linux and Windows versions of the macOS-only parts, written from the
  code and type-checked for each target where it could be done on a Mac:
  - voice messages with cpal and libopus (`audio/portable.rs`; its tests,
    including Mac ↔ libopus messages, run on macOS with `--features portable`);
  - live location with GeoClue on Linux and the Geolocator on Windows;
  - calls: WebView2 at `https://ec.localhost` with its own data folder on
    Windows; WebKitGTK in a GTK window of its own on Linux;
  - a title bar with the window buttons, since only macOS draws them over the
    content; ctrl shortcuts where macOS has cmd;
  - notifications that open their chat when clicked (and are withdrawn on
    Linux);
  - a single-instance lock (a second copy would share the store and wipe the
    first one’s opened files);
  - Windows-safe names for opened files; local, not roaming, app data.
- [ ] Build and smoke-test on Linux and Windows. CI builds, lints and tests
  both, and passes. Still to do: launch the app on each, sign in, and try a
  voice message, a call and a live location. Known gaps: in-app video opens the system player
  instead; swipe to reply needs macOS (gpui reports no gesture phases
  elsewhere); Windows keeps notifications until the user clears them.
- [ ] Releases: a `v*` tag builds every platform on GitHub Actions, attests
  each file and publishes a GitHub release (`.github/workflows/release.yml`,
  `scripts/release-*`, `docs/RELEASING.md`). macOS: a universal DMG, signed
  with a Developer ID and notarized once the secrets exist, unsigned until
  then (the README explains Open Anyway). Linux: `.deb` and tarball for
  x86_64 and arm64, built against glibc 2.35. Windows: a portable x64 zip with
  the C runtime linked in. Still to do: see a run pass (Run workflow first);
  later, a Developer ID and Windows code signing.
- [x] Updates from GitHub releases, in electron-updater's steps: check
  `latest.json` (at start and every 4 hours, or *Check for Updates…* in the
  macOS app menu and the settings), download, verify the minisign signature
  against the key built into the app (version and file in the signed
  comment; on macOS also `codesign`, by the same team), stage the new version
  beside the installed one, and install it on *Restart Now* or at quit (an
  atomic bundle swap on macOS). Where the app can't replace itself, it links
  to the release page (`crates/core/src/update.rs`, `crates/app/src/update.rs`,
  `docs/RELEASING.md`, "Updates"). Tried end to end on macOS against a local
  feed. Still to do: make the update key (`update-keygen`), commit
  `packaging/update/minisign.pub`, add the two secrets; see it on Linux and
  Windows.
- [ ] Save refreshed tokens without reloading the whole saved session. Each
  refresh calls `SavedSession::load()` and `save()` (`session.rs`); only the
  keychain secrets changed. Worse, `load()` deletes the store when the
  keychain entry is missing, so that can happen to the running session. Add
  `SavedSession::update_auth` that reads and writes only the keychain secrets
  (and derive `Clone` on `SavedAuth`).
- [ ] Videos off macOS are decrypted twice: the viewer decrypts one into the
  private temp folder only to learn it can't play it, then opening it in the
  system player decrypts another copy. Open the first copy instead, so only
  one decrypted file exists (both are wiped at sign-out and quit).
- [x] Put the project under git, with CI running `cargo test` and clippy
  (`.github/workflows/ci.yml`, macOS, actions pinned by commit; also
  `cargo fmt --check`). Runs once the repo is pushed to GitHub.
