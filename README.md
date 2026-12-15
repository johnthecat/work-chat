<h1 align="center">Work Chat</h1>

<p align="center">
  <b>Team chat that stays inside your company.</b><br>
  A fast, native desktop app for <a href="https://matrix.org">Matrix</a>, encrypted end to end.
</p>

<p align="center">
  <a href="https://github.com/johnthecat/work-chat/releases/latest"><b>Download</b></a>
  for macOS, Linux and Windows
  · <a href="#features">Features</a>
  · <a href="#build-from-source">Build from source</a>
</p>

<p align="center">
  <img src="docs/screenshots/night-chat.png" alt="Work Chat: a design team's group chat with a shared palette, reactions and a mention, beside the chat list">
</p>

## Why Work Chat

**Your conversations stay yours.** Messages are end-to-end encrypted. Sign-in
secrets live in the system keychain, everything else on disk is in an
encrypted store, and decrypted media stays in memory. A picture or video you
open in another app is written to a private folder and deleted when you quit
or sign out (on macOS, a video the viewer plays goes as soon as you leave
it). The app never opens or unpacks any other file: one you click goes to
your downloads folder, and what to do with it there is up to you. If your
server signs a device out, the app wipes that device's data.
[SECURITY.md](SECURITY.md) has the threat model: what this protects, from
whom, and what it doesn't.

**Quiet by default.** Nothing is sent or changed on your account unless you
ask for it. Link previews are off and remote images in messages are blocked,
so a message can't make the app contact other websites.

**Native, not a web page in a box.** Written in Rust and drawn on the GPU
with [gpui](https://www.gpui.rs), the UI toolkit behind the Zed editor, on
top of the [matrix-rust-sdk](https://github.com/matrix-org/matrix-rust-sdk).

**Your server, an open standard.** Work Chat speaks Matrix, so it runs
against your company's own homeserver (one with sliding sync, such as a
current Synapse), and it's open source under Apache-2.0.

## Features

- **Everything a team chat needs:** threads, replies (swipe left),
  reactions, edits, pinned messages, polls, spoilers, files and media.
  Mentions go in as text, or as blocks deleted whole (Settings → Appearance).
- **Search your whole history**, encrypted chats included, right on your
  device.
- **Voice messages** with a waveform, and **calls**: join Element Call
  (MatrixRTC) calls and hear incoming ones ring.
- **Live location:** share yours for a set time, and see other people's.
- **Spaces and rooms:** create them, change their settings and roles, and report
  messages or people to your server admins.
- **Easy sign-in:** password, SSO or a QR code from a phone that's already
  signed in. Verify new devices by QR code or emoji, with key backup and
  recovery.
- **AI agents, if you want them:** an optional MCP server lets any AI app
  that supports MCP, once you approve it, read your chats and open them in the app
  (see [below](#ai-agents-mcp)). Off by default.

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/night-group.png" alt="An engineering chat with a pinned checklist, a thread and code"></td>
    <td width="50%"><img src="docs/screenshots/night-poll.png" alt="A launch chat with a press kit file and a poll"></td>
  </tr>
  <tr>
    <td align="center">Threads, pinned messages and code</td>
    <td align="center">Files and polls</td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/night-voice.png" alt="A direct chat with a voice message"></td>
    <td><img src="docs/screenshots/night-info.png" alt="A chat with its info panel open: description, encryption and members with their roles"></td>
  </tr>
  <tr>
    <td align="center">Voice messages</td>
    <td align="center">Chat info, members and roles</td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/night-space.png" alt="A company space with its rooms, some to join"></td>
    <td><img src="docs/screenshots/day-chat.png" alt="The same chat in the day look"></td>
  </tr>
  <tr>
    <td align="center">Spaces for the whole company</td>
    <td align="center">Night or day, or follow the system</td>
  </tr>
</table>

Faces: AI-generated, from [Personified](https://allsvgicons.com/personified-free-avatars/) by All SVG Icons.

What's planned next is in [docs/ROADMAP.md](docs/ROADMAP.md).

## Install

Download the file for your system from the
[latest release](https://github.com/johnthecat/work-chat/releases/latest).

### Verify the download

*Optional, but recommended.* GitHub attests that each file was built by this
repository's release workflow and wasn't modified afterwards. To check a file
before installing it, use the [GitHub CLI](https://cli.github.com):

```sh
gh attestation verify <downloaded file> --repo johnthecat/work-chat
```

The command should end with `✓ Verification succeeded!`.

### macOS

Requires macOS 12 or later, on an Apple silicon or Intel Mac.

> [!IMPORTANT]
> The macOS app is **not signed with an Apple Developer ID** yet. Signing
> costs $99 a year. macOS blocks unsigned apps the first time you open them,
> so you need to allow it once, using the steps below.

1. Download `WorkChat-<version>-macos-unsigned.dmg`.
2. Open the DMG and drag **Work Chat** onto **Applications**.
3. Open Work Chat from Applications. macOS shows *“Work Chat” Not Opened*.
   Click **Done**, not *Move to Trash*.
4. Open **System Settings → Privacy & Security**, scroll down to
   **Security**, and click **Open Anyway** next to *“Work Chat” was blocked to
   protect your Mac*. Confirm with your password or Touch ID, then click
   **Open Anyway** once more. The button appears there for about an hour after
   step 3.

After that, Work Chat opens normally.

<details>
<summary>Or allow it from Terminal</summary>

This replaces steps 3 and 4. It removes the "downloaded from the Internet"
mark from this one app:

```sh
xattr -dr com.apple.quarantine "/Applications/Work Chat.app"
```

</details>

**After an update**, because the app is unsigned, macOS can't tell the new
version comes from the same developer:

- macOS asks once for your **login keychain password** so Work Chat can read
  your saved session. Choose **Always Allow**.
- It may ask again for the microphone, camera or location the next time a
  feature needs them.
- If you installed the new version by hand from its DMG, steps 3 and 4 are
  needed again. Updates the app installs itself don't need them.

Your chats and sign-in carry over.

### Linux

> [!NOTE]
> Preview: the Linux build is made and tested by CI, but hasn't been tried by
> hand yet. Please [open an issue](https://github.com/johnthecat/work-chat/issues)
> with what works and what doesn't.

Builds are made for x86_64 and ARM64 (aarch64), and need glibc 2.35 or later.

**Debian, Ubuntu 22.04 or later, and their derivatives:**

```sh
sudo apt install ./work-chat_<version>_amd64.deb   # arm64 on ARM
```

**Other distributions:** extract the tarball into `~/.local`. This puts the
app in `~/.local/bin` and adds it to your app menu:

```sh
tar -xzf WorkChat-<version>-linux-x86_64.tar.gz --strip-components=1 -C ~/.local
```

If `~/.local/bin` didn't exist before, log out and back in, so the app menu
entry can find `work-chat`.

The app needs these from your distribution:
- WebKitGTK 4.1 and GTK 3
- Vulkan drivers (Mesa)
- ALSA or PulseAudio
- a secret service to keep your sign-in: GNOME Keyring, KWallet or KeePassXC
- GeoClue, for live location

### Windows

> [!NOTE]
> Preview: the Windows build is made and tested by CI, but hasn't been tried
> by hand yet. Please [open an issue](https://github.com/johnthecat/work-chat/issues)
> with what works and what doesn't.

Requires 64-bit Windows 10 or 11.

1. Download `WorkChat-<version>-windows-x64.zip` and extract it to a folder
   of your own, such as `%LOCALAPPDATA%\Programs`. In `Program Files` the
   app can't update itself.
2. Run `work-chat.exe`. The app isn't code-signed yet, so SmartScreen shows
   *Windows protected your PC*. Click **More info**, then **Run anyway**.

Alternatively, before extracting, right-click the zip → **Properties** →
check **Unblock** → **OK**. Then SmartScreen won't ask.

So that its notifications show its own name and icon, the app registers
itself under `HKEY_CURRENT_USER\Software\Classes\AppUserModelId\dev.workchat.WorkChat`
and keeps a copy of its icon in `%LOCALAPPDATA%\work-chat`. To remove the
app completely, delete that key and folder along with the app's own.

### Updates

Work Chat checks for a new release when it starts and every few hours. You
can turn that off, or check now, in **Settings → Updates** or, on macOS,
with **Work Chat → Check for Updates…**. When there is a new version, the
app downloads it in the background and asks you to restart. It installs
only files signed with the project's release key, which is built into the
app.

The app updates itself where it can replace its own files:

| Installed as | Updates |
| --- | --- |
| macOS app in Applications | by itself |
| Linux tarball in `~/.local` | by itself (the program; the menu entry and icons stay) |
| Linux `.deb` | install the new `.deb` with `sudo apt install`: the app tells you when there is one, and links to it |
| Windows zip in a folder of your own | by itself |

Anywhere else, such as running from the DMG or a folder you can't write
to, the app tells you about the new version and links to its download page.

### Files

Pictures and videos open in the app; right-click one to copy it or to save
it where you choose. Any other file is downloaded into your downloads folder
when you click it (**Settings → Storage and cache** changes the folder).
Once it is there, the message shows **Show in folder**, which opens your
file manager at it. A file already in the folder under its name counts only
if it is the same file: for an encrypted one, its content is checked against
what the sender uploaded. Copying on Linux needs `wl-clipboard` or `xclip`.

Pictures, videos and files you have seen are kept in the encrypted store,
so they open again without downloading. The same settings page shows how
much room they take, sets the limit (1 GB unless you change it; past it,
those unused longest go) and clears them.

### Reporting a bug

Attach the app's log to the [issue](https://github.com/johnthecat/work-chat/issues):
**Settings → Advanced → Copy Log File to Clipboard** copies it (as a file;
on Linux that needs `wl-clipboard` or `xclip`, else its text), and **Open Log** shows it. It records what you
did in the app (sent a message, changed a setting, joined a call) and every
warning and error, but no messages, names, addresses or files. People,
chats and servers appear as short codes that change each time the app
starts.

The log is readable only by you. It is moved aside at 5 MB, and the last
four old files are kept. It lives in `~/Library/Logs/work-chat` on macOS,
`~/.local/state/work-chat/logs` on Linux and `%LOCALAPPDATA%\work-chat\logs`
on Windows.

### AI agents (MCP)

Any AI agent that supports MCP can use Work Chat through the
[Model Context Protocol](https://modelcontextprotocol.io) (revision
2026-07-28). They can read everything you can in Work Chat: your rooms,
messages, threads, people, spaces and sessions. The files in messages,
such as images and screenshots, only if you turn on **Agents may download
files** (off by default). They can also
open a room, a message or a profile in the app. They can't join rooms or
mark anything as read. They send messages only where you allow: all
chats, personal chats only, group chats only, or nowhere (the default).
Each one is a notice (it notifies no one) that starts with the agent's
name, so every Matrix client shows who wrote it, and Work Chat shows the
name as a chip. Agents together may send 10 a minute.

Rooms you hide from agents are out of their reach: they can't see them,
read them or send to them, nor the other rooms of the same conversation
(before or after the room was upgraded). These settings are kept in the OS keychain, so
an agent can't change them by editing the settings file.

Agents' lookups go only to your homeserver: rooms and people on other
servers are found only when you share a room with them. So an agent can't
pass what it read to a server of its choosing in a room address or user ID
it asks about.

What an agent reads can leave your computer: an agent sends what it reads
to the AI service behind it. Approve only agents your organization allows.

This is off by default. Turn it on in **Settings → AI agents**. The app
then runs an MCP server (Streamable HTTP) on `127.0.0.1`, which only
programs on your computer can reach. It keeps the same port across
restarts. Settings shows its address under **Connections**, and **Copy
Prompt to Connect** copies instructions you can paste into any agent so it
connects itself. Any MCP client that supports remote servers with OAuth
can also add it by hand; for example, with Claude Code:

```sh
claude mcp add --transport http --scope user work-chat http://127.0.0.1:PORT/mcp
```

Then run `/mcp` in Claude Code and authenticate.

Agents sign in with OAuth 2.1, following the MCP authorization spec, and
Work Chat is the authorization server:

- The first time an agent connects, your browser opens and Work Chat asks
  whether to let it in. You answer in the app, not on the web page, so a
  program can't approve itself. The dialog shows the website that vouches
  for the agent's name, when one does, and where its access goes. No key
  answers it, and **Allow** works only after a moment on screen, so a
  keypress meant for another window can't let an agent in.
- An approval is for the Matrix account signed in at the time: signed in
  to another, the agent gets nothing.
- Agents register with a Client ID Metadata Document or by dynamic
  registration. PKCE is required, and tokens are bound to this server.
- Access tokens last an hour. Refresh tokens change on every use, and if an
  old one comes back (it was copied), the agent is let go.
- Settings lists the agents you let in. **Forget** ends an agent's access
  at once. An agent unused for 90 days has to ask again.
- The list is kept in the OS keychain, as hashes of the tokens only. On
  Windows and Linux, other programs running as you can read and change
  the keychain, the Matrix session in it included; on macOS the items are
  Work Chat's own.
- Every request an agent sends is written to its own log, which **Log**
  next to the agent in Settings opens. Each line has the time, the method
  and the parameters (such as the tool and its arguments). What the app
  answered and tokens are never written. The logs are in `agent-logs` in
  the app’s data folder, readable only by you. They are kept after you
  forget an agent, and deleted when you sign out.
- The server answers only requests addressed to `127.0.0.1` or
  `localhost` that don't come from another website, so a web page can't
  reach it, even through DNS rebinding. A website can't open the approval
  dialog either. It keeps few connections, and each only briefly, so no
  program can take them all.

Rooms, people and messages are identified by the same Matrix links people
share (`https://matrix.to/#/…` or `matrix:` URIs). Search results include
one for each item, and `open` accepts them.

Every call, result, error and the sign-in flow are described in
[crates/mcp/README.md](crates/mcp/README.md).

## Build from source

You need [rustup](https://rustup.rs). The toolchain version is pinned in
`rust-toolchain.toml`, and rustup installs it on first use.

```sh
cargo run
```

On macOS, notifications and calls need an app bundle:

```sh
scripts/dev-bundle.sh && open "target/debug/Work Chat (dev).app"
```

A debug build is Work Chat (dev): it keeps its own data and keychain entry,
so it runs beside an installed Work Chat and is signed in to separately.

On Linux, install the system libraries first (Debian and Ubuntu package names):

```sh
sudo apt-get install libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
  libx11-xcb-dev libfontconfig-dev libfreetype-dev libvulkan-dev \
  libasound2-dev libwebkit2gtk-4.1-dev libgtk-3-dev cmake
```

Tests and lints, as CI runs them:

```sh
cargo fmt --check
CARGO_BUILD_WARNINGS=deny cargo clippy --all-targets
cargo test
```

### Screenshots

The screenshots in this README come from a demo build: made-up people and
chats on a fake homeserver that runs inside the app (`--features demo`),
with no real account or data. The first run downloads the people's photos
(AI-generated faces, not real people) into the demo's cache folder; their
license doesn't allow sharing the files, so they aren't in the repository.
To take them again after a design change, on macOS with the screen
unlocked:

```sh
scripts/screenshots.sh
```

It builds the demo, opens a fixed series of screens in the day and night
looks, and saves them to `docs/screenshots`. To use the demo yourself, with
people typing and writing for a couple of minutes, open
`target/demo/debug/Work Chat (demo).app` after the script has built it.

Releases for all three systems are built by the release workflow, from
`scripts/release-*`; see [docs/RELEASING.md](docs/RELEASING.md).

## License

Apache-2.0. Calls use [Element Call](https://github.com/element-hq/element-call)
(AGPL-3.0). It isn't bundled with the app: the app downloads it the first time
it's needed and checks it against a pinned SHA-512 hash.
