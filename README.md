# Work Chat

A desktop [Matrix](https://matrix.org) client for work, written in Rust with
[gpui](https://www.gpui.rs) and the
[matrix-rust-sdk](https://github.com/matrix-org/matrix-rust-sdk).

It's built to keep company conversations on the company's devices and server:

- Messages are end-to-end encrypted. Sign-in secrets are kept in the system
  keychain, and everything else on disk is in the SDK's encrypted store.
  Decrypted media stays in memory.
- Nothing is sent or changed on your account unless you ask for it. Link
  previews are off by default, and remote images in messages are blocked.
- If the server signs this device out, its local data is wiped.

## Features

- **Sign-in and devices:** password, SSO or a QR code from a signed-in phone.
  You can link new devices, verify them by QR code or emoji, and set up key
  backup and recovery.
- **Chats:** threads, replies (swipe left), reactions, edits, polls, spoilers,
  files and media, and local full-text search across your encrypted history.
- **Voice messages:** recording and playback with a waveform.
- **Calls:** you can join Element Call (MatrixRTC) calls, and incoming calls ring.
- **Live location:** share yours for a set time, and see other people's.
- **Rooms and spaces:** create them, change their settings and roles, and
  report messages or people to server admins.
- **AI agents:** an optional MCP server lets agents you approve, such as
  Claude Code, read your chats, messages and files and open them in the app
  (see [below](#ai-agents-mcp)).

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

### AI agents (MCP)

AI agents, such as Claude Code, can use Work Chat through the
[Model Context Protocol](https://modelcontextprotocol.io) (revision
2026-07-28). They can read everything you can in Work Chat: your rooms,
messages, threads and files, people, spaces and sessions. They can also
open a room, a message or a profile in the app. They can't send messages,
join rooms or mark anything as read.

What an agent reads can leave your computer: an agent sends what it reads
to the AI service behind it. Approve only agents your organization allows.

This is off by default. Turn it on in **Settings → Privacy and security →
AI agents**. The app then runs an MCP server (Streamable HTTP) on
`127.0.0.1`, which only programs on your computer can reach. It keeps the
same port across restarts. Settings shows its address, and **Copy prompt to
connect** copies instructions you can paste into an agent so it connects
itself. With Claude Code:

```sh
claude mcp add --transport http --scope user work-chat http://127.0.0.1:PORT/mcp
```

Then run `/mcp` in Claude Code and authenticate.

Agents sign in with OAuth 2.1, following the MCP authorization spec, and
Work Chat is the authorization server:

- The first time an agent connects, your browser opens and Work Chat asks
  whether to let it in. You answer in the app, not on the web page, so a
  program can't approve itself. The dialog shows the website that vouches
  for the agent's name, when one does, and where its access goes.
- Agents register with a Client ID Metadata Document or by dynamic
  registration. PKCE is required, and tokens are bound to this server.
- Access tokens last an hour. Refresh tokens change on every use, and if an
  old one comes back (it was copied), the agent is let go.
- Settings lists the agents you let in. **Forget** ends an agent's access
  at once. An agent unused for 90 days has to ask again.
- The list is kept in the OS keychain, as hashes of the tokens only.
- Every request an agent sends is written to its own log, which **Log**
  next to the agent in Settings opens. Each line has the time, the method
  and the parameters (such as the tool and its arguments). What the app
  answered and tokens are never written. The logs are in `agent-logs` in
  the app’s data folder, readable only by you, and are kept after you
  forget an agent.
- The server answers only requests addressed to `127.0.0.1` or
  `localhost` that don't come from another website, so a web page can't
  reach it, even through DNS rebinding.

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

Releases for all three systems are built by the release workflow, from
`scripts/release-*`; see [docs/RELEASING.md](docs/RELEASING.md).

## License

Apache-2.0. Calls use [Element Call](https://github.com/element-hq/element-call)
(AGPL-3.0). It isn't bundled with the app: the app downloads it the first time
it's needed and checks it against a pinned SHA-512 hash.
