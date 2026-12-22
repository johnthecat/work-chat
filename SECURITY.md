# Security

## Reporting a vulnerability

Please report it privately through GitHub: **Security → Report a
vulnerability** on this repository. Don't open a public issue for it. You
will get an answer within a few days. A fix ships as an update that every
installed copy picks up (see [Updates](README.md#updates)).

## What Work Chat protects, and from whom

Work Chat is a Matrix client for work. Its job is to keep the user's
conversations and the session behind them from leaving the computer by any
path other than the Matrix protocol itself. The sections below say what each
defence is, so that a claim can be checked against the code.

### Someone who gets a copy of the disk

A stolen backup, a synced home folder, a laptop sold without wiping it.

- Secrets are only in the OS credential store: the store passphrase and
  the access and refresh tokens (`crates/core/src/store.rs` has the map).
  They never touch a file.
- Everything else of the account is in the SDK's SQLite store, encrypted
  with that passphrase: the crypto keys, messages and the media cache. The
  search index is encrypted with a key derived from it. Folders are `0700`,
  files `0600`.
- Decrypted media stays in memory. A picture or video shown in the app is
  never written out decrypted. Three cases do write one:
  - a picture or video you open in another app;
  - a picture or video you copy as a file;
  - on macOS, a video the viewer plays.

  These files go to a private folder in the cache directory and are named
  for what they hold. They are deleted at start, sign-out and quit; on macOS
  a played video goes as soon as the viewer leaves it.

  A video plays while it downloads. Nothing past its first bytes is written
  unless they show a video the player can play. An encrypted file's hash
  covers all of it, so what plays before the end is not yet checked against
  the sender's upload. If the check fails at the end, playback stops, the
  file is deleted and the viewer says it can't play the video. Once a video
  is all there and checked, it goes into the media cache, inside the
  encrypted store. From then on it plays from memory and is never written
  out decrypted.
- A file you download (**any** file other than a picture or video) is saved
  in your downloads folder, decrypted, because that is what you asked for.
  It is yours from then on.
- The app's log records what you did and every error, never message text,
  names, addresses, files or tokens.
- The agents' log (below) does record what agents asked for. That includes
  search terms and the text of messages an agent sent. It is `0600`, and
  sign-out deletes it.

### The server, or the people in a room

Hostile messages, hostile files, a homeserver that ends the session.

- **Links.** A link shows its target before it opens, unless the message
  shows that exact address as the link's own text. The parser that decides
  this fails closed: if anything in the message's HTML is irregular, no link
  in it is trusted, so none skips the check. Those cases are a nested or
  unclosed anchor, an unknown entity, or an invisible or bidi character in
  an address (`trusted_links` in `crates/app/src/views/message.rs`, and its
  tests).
- **No contact with other sites.** Link previews are off by default.
  Remote images in messages are always blocked, so a message can't make
  the app fetch a URL.
- **Files are never run.** A click downloads; it doesn't open. Only a
  picture or video can be handed to another app. It is recognised by its
  content, not by the name it was sent under, and named for what it is, so
  a "video" sent as `invoice.pdf.exe` opens as `media.mp4` or not at all.
- **Download names can't mislead.** Invisible and bidi-override
  characters and path separators are replaced. Leading dots go, so a file
  can't hide itself. A Windows device name (`CON`, `COM1`, `LPT²`, …)
  gets a `_` in front. A file already in the folder under that name counts
  only if its content matches what the sender uploaded.
- **Decoders have limits.** Images over 120 megapixels are refused before
  decoding. A voice message is measured from its Opus packet headers and
  refused before decoding if it is longer than 20 minutes or malformed.
  Downloads time out when stalled, and a call bundle is capped at 100 MiB.
- **Revocation wipes the device.** When the server signs this device out,
  the store, the opened-files folder and the agents' logs are deleted.
  So are the credential-store entries.
- **Senders are checked.** Messages from unverified devices carry a
  warning. Two people with the same display name are shown with their
  Matrix IDs.

### AI agents (MCP)

Off by default. When it is on:

- The server listens on `127.0.0.1` only. It refuses requests whose `Host`
  isn't loopback or that carry a browser `Origin`, so a web page can't
  reach it, even through DNS rebinding.
- Each agent signs in with OAuth 2.1 and PKCE. Approval happens in the
  app's own window, not in the browser, so a program can't approve itself.
  **Allow** is disabled for a moment and no key answers it.
- Tokens are bound to this server and to the Matrix account signed in when
  the agent was approved. Refresh tokens rotate, and a reused one revokes
  the agent. Only token hashes are stored, in the credential store.
- Rooms the user hid from agents are invisible to them. So is every other
  room of the same conversation, before or after an upgrade.
- Agents can't join rooms or mark anything read. Sending is off unless the
  user allows it, and is then limited to 10 messages a minute, each one
  labelled with the agent's name. A message to someone the user has no chat
  with creates one, only with a person on the user's own server or in a
  room with the user.
- Calls are off unless the user allows them. Even then the app asks about
  each one, in the same guarded dialog, before the microphone turns on or
  anyone is notified.
- Lookups go only to the user's homeserver, so an agent can't smuggle what
  it read to a server of its choosing inside a room address or user ID.

What an agent reads goes to the AI service behind it. Work Chat can't
prevent that; approving the agent is the decision to allow it.

### Updates

- Every update is signed with minisign. The public key is built into the
  app, and the signature is checked as the file arrives. A wrong file is
  never installed (`docs/RELEASING.md`).
- On macOS the new app's code signature must be valid. It is checked when
  the update is staged, and again just before the swap, because the staged
  copy sits where other programs of the user could change it. For a
  Developer ID build, the new app must also be signed by the same team.
  Today's releases are signed ad hoc, so for them this second check only
  catches a broken seal, not a re-signed app: that would take a program
  running as you (next section).

## What it does not protect against

- **Malware running as you.** On macOS, the keychain items belong to Work
  Chat's code signature, so other programs must ask you to read them. **On
  Windows and Linux they don't:** the Credential Manager and the Secret
  Service give every program running as you the session tokens and the
  store passphrase. Such a program can also edit `settings.json`. That file
  holds the switches for link previews, verified-sessions-only and the
  agents' server. Turning the agents' server on still lets no agent in
  without your approval in the app. The agents' grants and hidden rooms are
  in the credential store, so on macOS a program can't change them.
- **Someone at your unlocked computer.** They can read what you can.
- **A hostile homeserver, for metadata.** End-to-end encryption hides
  message content in encrypted rooms. It doesn't hide who talks to whom
  and when. Unencrypted rooms are readable by the server.
- **What you take out of the app.** Downloaded files, copied text and
  copied pictures are outside its care.

## Building and dependencies

- `cargo deny` checks advisories, licences, bans and sources on every
  push and weekly (`deny.toml`, `.github/workflows/dependencies.yml`).
  Each advisory that is ignored has its reason next to it.
- CI builds with `--locked` and denies warnings, including clippy's, on
  macOS, Linux and Windows. Every `unsafe` block states why it is sound
  (`clippy::undocumented_unsafe_blocks`).
- Release secrets are confined to the two jobs that sign. Those jobs don't
  compile code.
