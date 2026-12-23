<h1 align="center">Work Chat</h1>

<p align="center">
  <b>A native desktop messenger for <a href="https://matrix.org">Matrix</a>, built for work.</b><br>
  End-to-end encrypted team chat on your company's own server, built to keep
  company data on the computer, with AI agents you let in one at a time.
</p>

<p align="center">
  <a href="https://github.com/johnthecat/work-chat/releases/latest"><b>Download</b></a>
  for macOS, Linux and Windows
  · <a href="#features">Features</a>
  · <a href="#ai-agents">AI agents</a>
  · <a href="#security">Security</a>
  · <a href="#install">Install</a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/night-chat.png">
    <img src="docs/screenshots/day-chat.png" alt="Work Chat: a design team's group chat with a shared palette, reactions and a mention, beside the chat list">
  </picture>
</p>

## Why Work Chat

- **A messenger first.** The interface is native: written in Rust and drawn
  on the GPU with [gpui](https://www.gpui.rs), the toolkit behind the Zed
  editor. Threads, search, voice messages and calls are built in, with day
  and night looks, nine languages, and a layout that follows the window from
  wide to narrow.
- **Company data stays on the computer.** Secrets live only in the system
  keychain, everything else on disk is encrypted, and if your server signs
  the device out, the app wipes its data. See [Security](#security).
- **AI agents, on your terms.** A built-in MCP server lets agents such as
  Claude Code read and search your chats, open things in the app, and send
  messages where you allow it. You approve each agent in the app. See
  [AI agents](#ai-agents).
- **Your server, an open standard.** Work Chat speaks Matrix, so it runs
  against your company's own homeserver (one with sliding sync, such as a
  current Synapse). It is open source under Apache-2.0.

## Features

- **Messages:** threads, replies (on a Mac, swipe a message left with two
  fingers), reactions, edits with their history, pinned messages, polls,
  spoilers, forwarding, drafts and jump to date.
- **Search:** find messages on your device, in encrypted chats too. The
  index is built locally from the last few months of history and is
  encrypted on disk. It doesn't work on Windows yet.
- **Voice messages and calls:** record and play voice messages, with a
  waveform. Start or join [Element Call](https://github.com/element-hq/element-call)
  (MatrixRTC) calls in their own window. Incoming calls ring.
- **Files and media:** pictures open in the app, and on macOS videos play in
  it. Any other file goes to your downloads folder when you click it, and
  the app never opens or runs it. What you have seen is kept encrypted, up
  to 1 GB unless you change it in **Settings → Storage and cache**.
- **Live location:** share yours for 15 minutes, 1 hour or 8 hours, and see
  other people's.
- **Spaces and rooms:** create them, change their settings and roles, invite
  people, browse public rooms, and report messages or people to your server
  admins.
- **Sign-in and devices:** password, SSO, a QR code from a phone that's
  already signed in, or approval on any other device. Verify devices by QR
  code or emoji, with key backup and recovery.
- **Notifications:** show the chat, sender and message, less of that, or
  just "New message". Mute chats, and add keywords that alert you like a
  mention.
- **Looks and languages:** day, night or the system's look. English, Chinese
  (Simplified), Hindi, Spanish, Arabic, French, Bengali, Portuguese (Brazil)
  and Russian.

<table>
  <tr>
    <td width="50%"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/night-group.png"><img src="docs/screenshots/day-group.png" alt="An engineering chat with a pinned checklist, a thread, a reply and the unread marker"></picture></td>
    <td width="50%"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/night-poll.png"><img src="docs/screenshots/day-poll.png" alt="A launch chat with a press kit file and a poll"></picture></td>
  </tr>
  <tr>
    <td align="center">Threads, replies and pinned messages</td>
    <td align="center">Files and polls</td>
  </tr>
  <tr>
    <td><picture><source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/night-info.png"><img src="docs/screenshots/day-info.png" alt="A chat with its info panel open: description, encryption and members with their roles"></picture></td>
    <td><picture><source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/night-space.png"><img src="docs/screenshots/day-space.png" alt="A company space with its rooms, some to join"></picture></td>
  </tr>
  <tr>
    <td align="center">Chat info, members and roles</td>
    <td align="center">Spaces for the whole company</td>
  </tr>
</table>

The screenshots show a demo with made-up people and chats. Faces:
AI-generated, from [Personified](https://allsvgicons.com/personified-free-avatars/)
by All SVG Icons. What's planned next is in [docs/ROADMAP.md](docs/ROADMAP.md).

## AI agents

Work Chat has a [Model Context Protocol](https://modelcontextprotocol.io)
(MCP) server built in. Connect an AI agent to it, and the agent can work
with your chats:

- "What did I miss in Engineering since Friday?"
- "Find the thread where we agreed on the release date and open it."
- "Reply to Maya in that thread: the icons are signed off."

It is off by default, and each agent needs your approval in the app.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/night-agents.png">
    <img src="docs/screenshots/day-agents.png" width="640" alt="The AI agents settings: where agents may send messages, a chat hidden from them, the address to connect to, and two agents let in, each with Forget">
  </picture>
</p>

### What an agent can do

| An agent can | When |
| --- | --- |
| Read what you can read: rooms, messages, threads, pinned messages, members, spaces and your sessions | once you approve it |
| Search your messages, rooms and people, and your homeserver's public rooms | once you approve it |
| Open a room, a message or a profile in the app | once you approve it |
| Download files from messages: images, documents, voice messages | only with **Agents may download files** on (off by default) |
| Send messages, as replies and in threads too | only where you choose: all chats, personal chats only, group chats only, or nowhere (the default). Writing to someone new starts a personal chat with them |
| Call a person or a room | only with **Agents may start calls** on (off by default), and only once you agree to that call |

A message an agent sends is a notice, which notifies no one. It starts with
the agent's name, so every Matrix client shows who wrote it. All agents
together may send 10 messages a minute.

No tool joins a room or marks messages as read. When an agent opens a chat
in the app, that counts as you opening it, so a read receipt may follow.

### Turn it on and connect an agent

1. Open **Settings → AI agents** and turn it on. The app starts the server
   on `127.0.0.1`, on a port it keeps across restarts.
2. Click **Copy Prompt to Connect** and paste the prompt into your agent,
   which then sets itself up. Or add the server by hand in any MCP client
   that supports remote servers with OAuth. With Claude Code, using the
   address Settings shows under **Connections**:

   ```sh
   claude mcp add --transport http --scope user work-chat http://127.0.0.1:PORT/mcp
   ```

   Then run `/mcp` in Claude Code and authenticate.
3. Your browser opens and waits while Work Chat asks whether to let the
   agent in. Answer in the app.

The server speaks MCP revision 2026-07-28 only, over Streamable HTTP.

### What keeps it under your control

- **Local only.** The server listens on `127.0.0.1` and refuses requests
  that come from a website, so a web page can't reach it, even through DNS
  rebinding.
- **You approve each agent, in the app.** The question is asked in Work
  Chat's own window, not on the web page, so a program can't approve itself.
  No key answers it, and **Allow** works only after a moment on screen.
- **Hidden rooms are invisible.** Agents can't see, read or send to rooms
  you hide from them, nor the other rooms of the same conversation, before
  or after a room upgrade.
- **The limits live in the keychain.** The list of agents, the sending
  choice, the file switch and the hidden rooms are kept in the system
  keychain, not in the settings file, which an agent with a shell could
  edit. On macOS only Work Chat can change them. On Windows and Linux any
  program running as you can reach the keychain.
- **Lookups stay on your homeserver.** Rooms and people on other servers are
  found only if you share a room with them, so an agent can't pass what it
  read to a server of its choosing inside an address it asks about.
- **Access ends when you say.** **Forget** in Settings ends an agent's
  access at once, and one unused for 90 days has to ask again. An approval
  covers only the Matrix account signed in at the time. Agents sign in with
  OAuth 2.1 and PKCE: access tokens last an hour, and a refresh token used
  twice revokes the agent.
- **Every request is logged.** **Log** next to an agent opens what it asked
  for: the time, the method and its arguments. Answers and tokens are never
  written, nor is the text of a message it sends.

> [!IMPORTANT]
> What an agent reads leaves your computer: the agent sends it to the AI
> service behind it. Work Chat can't prevent that. Approve only agents your
> organization allows.

Every tool, result and error, and the sign-in flow, are described in
[crates/mcp/README.md](crates/mcp/README.md).

## Security

Work Chat's job is to keep your conversations, and the session behind them,
from leaving the computer by any path other than Matrix itself.

- **Secrets only in the system keychain.** The access and refresh tokens and
  the store passphrase are never written to a file.
- **Everything else on disk is encrypted:** keys, messages, the media cache
  and the search index.
- **Decrypted media stays in memory.** It is written out only when you open
  a picture or video in another app or copy it as a file, and on macOS while
  the viewer plays a video. Those files are deleted when the app starts,
  when you quit and when you sign out.
- **The log holds no content:** no message text, names, addresses, files or
  tokens.
- **Revocation wipes the device.** When your server signs this device out,
  the app deletes the store, the keychain entry, the opened files and the
  agents' logs.
- **A message can't make the app contact other sites.** Link previews are
  off by default, and remote images in messages are never loaded.
- **Nothing opens by surprise.** A link shows where it leads before it
  opens, unless the message shows that exact address. A click downloads a
  file and never runs it.
- **Updates are signed** with the project's release key, which is built into
  the app.

It doesn't protect against malware running as you (on Windows and Linux such
a program can read the keychain), someone at your unlocked computer, or what
you take out of the app yourself. [SECURITY.md](SECURITY.md) has the full
threat model and says how to report a vulnerability.

## Install

Download the file for your system from the
[latest release](https://github.com/johnthecat/work-chat/releases/latest).
The Linux and Windows builds are previews: CI builds and tests them, but
they haven't been tried by hand yet. Please
[open an issue](https://github.com/johnthecat/work-chat/issues) with what
works and what doesn't.

**Verify the download** (optional, but recommended). GitHub attests that
each file was built by this repository's release workflow and wasn't changed
afterwards. Check a file with the [GitHub CLI](https://cli.github.com):

```sh
gh attestation verify <downloaded file> --repo johnthecat/work-chat
```

The command should end with `✓ Verification succeeded!`.

### macOS

Requires macOS 12 or later, on an Apple silicon or Intel Mac. The app isn't
signed with an Apple Developer ID yet, and macOS blocks unsigned apps the
first time you open them, so you need to allow it once:

1. Download `WorkChat-<version>-macos-unsigned.dmg`, open it and drag
   **Work Chat** onto **Applications**.
2. Open Work Chat from Applications. macOS shows *“Work Chat” Not Opened*.
   Click **Done**, not *Move to Trash*.
3. Open **System Settings → Privacy & Security**, scroll down to
   **Security**, and click **Open Anyway** next to *“Work Chat” was blocked
   to protect your Mac*. Confirm with your password or Touch ID, then click
   **Open Anyway** once more. The button stays there for about an hour after
   step 2.

Or, in place of steps 2 and 3, remove the "downloaded from the Internet"
mark from the app in Terminal:

```sh
xattr -dr com.apple.quarantine "/Applications/Work Chat.app"
```

### Linux

Builds are made for x86_64 and ARM64 (aarch64), and need glibc 2.35 or
later. On Debian, Ubuntu 22.04 or later, and their derivatives:

```sh
sudo apt install ./work-chat_<version>_amd64.deb   # arm64 on ARM
```

On other distributions, extract the tarball into `~/.local`. This puts the
app in `~/.local/bin` and adds it to your app menu:

```sh
tar -xzf WorkChat-<version>-linux-x86_64.tar.gz --strip-components=1 -C ~/.local
```

If `~/.local/bin` didn't exist before, log out and back in, so the menu
entry can find `work-chat`.

The app needs these from your distribution: WebKitGTK 4.1 and GTK 3, Vulkan
drivers (Mesa), ALSA or PulseAudio, and a secret service to keep your
sign-in (GNOME Keyring, KWallet or KeePassXC). Live location needs GeoClue,
and copying a picture or the log as a file needs `wl-clipboard` or `xclip`.

### Windows

Requires 64-bit Windows 10 or 11.

1. Download `WorkChat-<version>-windows-x64.zip` and extract it to a folder
   of your own, such as `%LOCALAPPDATA%\Programs`. In `Program Files` the
   app can't update itself.
2. Run `work-chat.exe`. The app isn't code-signed yet, so SmartScreen shows
   *Windows protected your PC*. Click **More info**, then **Run anyway**.

To skip the SmartScreen question, before extracting right-click the zip →
**Properties** → check **Unblock** → **OK**.

## Updates

Work Chat checks for a new release when it starts and every few hours. When
there is one, it downloads it in the background and asks you to restart. It
installs only files signed with the project's release key. Turn the check
off, or check now, in **Settings → Updates** (on macOS, also
**Work Chat → Check for Updates…**).

The app updates itself where it can replace its own files: the macOS app in
Applications, the Linux tarball in `~/.local` (the program; the menu entry
and icons stay) and the Windows zip in a folder of your own. Anywhere else,
it tells you about the new version and links to its download page. That
includes a Linux `.deb`, which you update with `sudo apt install`, and an
app run from its DMG or from a folder you can't write to.

On macOS, the system can't tell that an unsigned new version comes from the
same developer. After an update it asks once for your **login keychain
password**, so Work Chat can read your saved session (choose **Always
Allow**), and may ask again for the microphone, camera or location. A
version you install by hand from its DMG needs the first-launch steps
again. Your chats and sign-in carry over.

## Reporting a bug

Open an [issue](https://github.com/johnthecat/work-chat/issues) and attach
the app's log: **Settings → Advanced → Copy Log File to Clipboard** copies
it, and **Open Log** shows it. The log records what you did in the app (sent
a message, changed a setting, joined a call) and every warning and error. It
holds no messages, names, addresses or files: people, chats and servers
appear as short codes that change each time the app starts.

To report a vulnerability, write privately instead: see
[SECURITY.md](SECURITY.md).

## Build from source

You need [rustup](https://rustup.rs). The toolchain is pinned in
`rust-toolchain.toml`, and rustup installs it on first use. On Linux,
install the system libraries first (Debian and Ubuntu package names):

```sh
sudo apt-get install libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
  libx11-xcb-dev libfontconfig-dev libfreetype-dev libvulkan-dev \
  libasound2-dev libwebkit2gtk-4.1-dev libgtk-3-dev cmake
```

Then build and run:

```sh
cargo run -p work-chat
```

On macOS, notifications and calls need an app bundle, so build and open one
instead:

```sh
scripts/dev-bundle.sh && open "target/debug/Work Chat (dev).app"
```

A debug build is Work Chat (dev). It keeps its own data and keychain entry,
so it runs beside an installed Work Chat and is signed in to separately.

Tests and lints, as CI runs them:

```sh
cargo fmt --check
CARGO_BUILD_WARNINGS=deny cargo clippy --all-targets
cargo test
```

The code is in `crates/`: `app` is the interface, `core` the Matrix logic on
the [matrix-rust-sdk](https://github.com/matrix-org/matrix-rust-sdk), `mcp`
the server for AI agents, `update-tools` signs releases, and `fps` is the
frame rate meter.

The screenshots come from a demo build (`--features demo`): made-up people
and chats on a fake homeserver that runs inside the app, with no real
account or data. `scripts/screenshots.sh` builds it and takes them again, on
macOS with the screen unlocked. The demo downloads the people's photos on
its first run: their license doesn't allow keeping the files in the
repository.

## More

- [SECURITY.md](SECURITY.md): the threat model, and how to report a vulnerability.
- [crates/mcp/README.md](crates/mcp/README.md): the MCP server's tools, types, errors and authorization.
- [docs/FILES.md](docs/FILES.md): where the app keeps its data, cache and logs, and how to remove it completely.
- [docs/ROADMAP.md](docs/ROADMAP.md): what's next and what's done.
- [docs/RELEASING.md](docs/RELEASING.md): how releases are built, attested and signed.

## License

Apache-2.0. Calls use [Element Call](https://github.com/element-hq/element-call)
(AGPL-3.0). It isn't bundled with the app: the app downloads it the first
time it's needed and checks it against a pinned SHA-512 hash.
