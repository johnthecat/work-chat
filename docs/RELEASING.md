# Releasing

Pushing a tag `vX.Y.Z` runs `.github/workflows/release.yml`. It builds
every platform in parallel and runs the tests (`cargo test` on Linux, as CI
does). If the tests pass, it attests each file and publishes them all, with a
`SHA256SUMS`, in a GitHub release. GitHub writes its title and notes: the
changes since the last release.

| File | Built by | Runner |
| --- | --- | --- |
| `WorkChat-<v>-macos-unsigned.dmg` (or `-macos.dmg` once signed) | `scripts/release-macos.sh build`, then `package` in the `macos-sign` job | `macos-latest`, universal (arm64 + x86_64) |
| `work-chat_<v>_amd64.deb`, `WorkChat-<v>-linux-x86_64.tar.gz` | `scripts/release-linux.sh` | `ubuntu-22.04` |
| `work-chat_<v>_arm64.deb`, `WorkChat-<v>-linux-aarch64.tar.gz` | `scripts/release-linux.sh` | `ubuntu-22.04-arm` |
| `WorkChat-<v>-windows-x64.zip` | `scripts/release-windows.ps1` | `windows-latest` |
| `latest.json`, `WorkChat-<v>-macos.app.tar.gz`, `WorkChat-<v>-windows-x64.exe` and a `.minisig` for each update file | the `publish` job ([Updates](#updates)) | `ubuntu-24.04` |

The workflow stops if the tag doesn't match `version` in `[workspace.package]`
of `Cargo.toml`. Its build cache is saved only by runs on `main`, which a
tag run then restores; pull-request builds can't write it. Those runs start
by themselves: on a push to `main` that changes the dependencies, the
toolchain or the build, and weekly (caches unused for 7 days are dropped).
They build without publishing or keeping anything. A tag pushed while one is
still going builds from scratch: wait for it to finish.

**Try it without releasing:** Actions > Release > Run workflow, on a
branch. It builds everything and keeps the files as the run's artifacts.
It doesn't create a release or an attestation, and it builds macOS unsigned.
(Run on a tag, it releases: see [macOS built by hand](#macos-built-by-hand).)

## Secrets never meet a build

Compiling runs third-party code: every dependency's build script and proc
macros. What it starts can outlive its step, and it can change files the
later steps use (the release scripts, tools on `PATH`). So no job that
compiles has a secret, the `release` environment or write permissions, and
the jobs that hold secrets compile nothing. They get what was built as an
artifact, on a fresh runner:

| Job | Compiles | Holds |
| --- | --- | --- |
| `test`, `macos`, `linux`, `windows`, `update-tools` | yes | nothing (read-only token) |
| `macos-sign` | no: bundles, signs and notarizes the `macos` binary | the Developer ID certificate and the notarization key |
| `publish` | no: runs the `update-sign` that `update-tools` built | the update key, and permission to release and attest |

`macos-sign` and `publish` start only once the tests pass. Keep it this
way when adding a step: anything new that signs (such as Windows code
signing) goes in a job that only downloads and signs.

## Attestations

Every released file gets a **build provenance attestation**. Anyone can check
that a file came from this repository's workflow, at that tag:

```sh
gh attestation verify <file> --repo johnthecat/work-chat
```

Until there's a Developer ID (macOS) and a code-signing certificate (Windows),
this is the main protection the builds have. The README tells users to run
it. Attestations need a public repository (or GitHub Enterprise Cloud for a
private one).

## Updates

Installed copies update themselves from the latest **published** release
(`crates/core/src/update.rs`). Drafts and pre-releases are never offered.
The steps are electron-updater's:

1. **Check.** The app fetches
   `https://github.com/<repo>/releases/latest/download/latest.json`: shortly
   after it starts, then every 4 hours, if *Check for updates automatically*
   is on (the default), or whenever someone picks *Check for Updates…* in the
   app menu or the settings. This address isn't GitHub's REST API, so it has
   no per-address rate limit for a whole office behind one address to hit.
   `<repo>` is `repository` in `Cargo.toml`. Debug builds don't update.
2. **Download and verify.** If the version is newer, the app downloads this
   computer's file from `latest.json` and checks it against the update key
   built into it, as the file arrives. The signature's trusted comment names
   the version and the file, so an older release's validly signed file
   can't be passed off as a newer one. On macOS the unpacked app must also
   pass `codesign --verify`, and when the installed app has a Team ID, the
   new one must be signed by the same team.
3. **Stage.** The new version is unpacked next to the installed one:
   `.Work Chat.app.update`, or `work-chat.exe.new`. The chat list then
   shows *Restart to update*.
4. **Install.** On *Restart Now*, or when the app quits, macOS swaps the two
   bundles in one atomic rename. Windows moves the running exe aside and
   the new one in. Linux renames over the old one. A restart starts the new
   version, which waits for the old one to finish quitting.

| Platform | Update file | Updates itself when |
| --- | --- | --- |
| macOS | `WorkChat-<v>-macos.app.tar.gz` | the app is somewhere the user can write, such as `/Applications`, and not running from the disk image |
| Linux | `WorkChat-<v>-linux-<arch>.tar.gz` (only `bin/work-chat` is used) | installed from the tarball into a folder the user can write (`~/.local`). The `.deb` is updated by installing the new `.deb`. |
| Windows | `WorkChat-<v>-windows-x64.exe` | the exe's folder is writable (the portable zip's folder) |

Otherwise the app says that version X is available and links to the release
page.

### Setting up the update key

Do this once. Without the key, releases still build, but they carry no
`latest.json`, and installed copies see nothing new.

1. Make the key:

   ```sh
   cargo run --release -p work-chat-update-tools --bin update-keygen -- ~/work-chat-update.key
   ```

   It asks for a password and writes the encrypted secret key to the file
   you name. Keep that file in a password manager and nowhere near the
   repository. It also writes the public key to
   `packaging/update/minisign.pub`. **Commit that file:** every build reads
   it (`crates/core/build.rs`), and from then on the app accepts only
   updates signed with this key.
2. In the `release` environment, add two secrets:
   `UPDATE_SIGNING_KEY` (the secret key file's contents) and
   `UPDATE_SIGNING_PASSWORD`. The `publish` job uses that environment too,
   so a release asks for approval twice: once for macOS signing, once for
   publishing.

The `publish` job runs `update-sign` (`crates/update-tools`, built by the
`update-tools` job). It signs each update file,
checks each signature against `packaging/update/minisign.pub` (so a wrong
secret fails the release instead of reaching users), and writes
`latest.json`. Anyone can check a file by hand with
`minisign -Vm <file> -p packaging/update/minisign.pub`.

**Changing the key** breaks updates for every copy that has the old one
built in. Those copies have to be updated by hand. Treat the secret key like
the Developer ID certificate.

### Trying the updater locally

A debug build updates only from a feed you set while building:

```sh
WORK_CHAT_UPDATE_KEY=<test public key> \
WORK_CHAT_UPDATE_FEED=http://127.0.0.1:8765/latest.json \
  scripts/dev-bundle.sh
```

Then sign a copy of the bundle with `update-sign`
(`UPDATE_SIGNING_KEY_FILE=<test secret key>`, and the same
`WORK_CHAT_UPDATE_KEY` so it checks against the test key). Serve the folder
with `python3 -m http.server 8765 --bind 127.0.0.1`. Plain HTTP is accepted
only from this computer.

## Making a release

1. Set `version` in `[workspace.package]` of `Cargo.toml`, then commit and push.
2. `git tag v0.2.0 && git push origin v0.2.0`. A tag with a pre-release
   part, such as `v0.2.0-rc.1` (with that version in `Cargo.toml`), makes a
   pre-release. GitHub never makes a pre-release the latest release, so
   installed copies don't update to it.
3. Approve the `release` deployments in the Actions run, if the environment
   has reviewers: one for macOS signing (`macos-sign`, which asks once the
   macOS build and the tests are done), one for publishing (it signs the
   updates). With the cache (see above) only Work Chat itself is built;
   without it everything is, up to an hour, longest for macOS (two
   architectures).
4. The release is published when the run ends. Installed copies find the
   new version (`latest.json` is among its files) within about 4 hours. To
   try the files before anyone gets them, run Release by hand on the branch
   first: it builds the same files and keeps them as the run's artifacts.

### macOS built by hand

When GitHub has no macOS runner to spare (the job waits, then is cancelled
as "not acquired"), build macOS on a Mac instead:

1. Cancel the tag's run, then run Release by hand on the tag with "Build
   macOS" unticked (`gh workflow run release.yml --ref <tag> -f
   build_macos=false`). It releases like the tag push, without macOS.
2. On a Mac, check out the tag and run `MACOS_SIGN_IDENTITY=-
   scripts/release-macos.sh` (or with a Developer ID, [Building
   locally](#building-locally)).
3. `gh release upload <tag>` the `.dmg` and `.app.tar.gz` from
   `target/release-macos/`, then upload a `SHA256SUMS` that lists them too
   (`--clobber`).
4. Edit the release's notes to say that the macOS files were built outside
   the workflow: they have no attestation. `latest.json` has no macOS entry,
   so installed Macs get a link to the release page rather than the update.

## macOS

A signed release is a DMG with one universal app. The app is signed with a
**Developer ID** under the hardened runtime, **notarized** by Apple, and
**stapled**, and so is the DMG. It opens with a double-click on any Mac, even
offline.

**For now, macOS releases are unsigned.** Without the secrets below, the
workflow builds `WorkChat-<v>-macos-unsigned.dmg` with an ad hoc signature.
The README's *Install* section has the steps to get past Gatekeeper. Once
the secrets are added, the next tag is signed and notarized, and nothing
else needs to change.

### Why a paid Apple account is needed

Gatekeeper opens downloaded apps only if they are signed with a Developer ID
and notarized. Both require the Apple Developer Program ($99 a year). Being
open source makes no difference. The fee is waived only for nonprofits,
accredited schools and government bodies.

- The free **Apple Development** certificate (the one `scripts/sign-dev.sh`
  uses) only works on your own Macs. Gatekeeper rejects it everywhere else.
- With an unsigned build, every user has to get past Gatekeeper by hand.
  Since macOS 15, Control-click > Open no longer does it. They must go to
  System Settings > Privacy & Security > Open Anyway. For a corporate
  messenger that is the wrong habit to teach, so unsigned releases are meant
  only until the project has a Developer ID.

Enroll as an **organization** if you can (this needs a D-U-N-S number). The
name in the certificate is what users see, and the account then isn't tied to
one person.

### Setting up signing

1. **Developer ID certificate.** The Account Holder of the team does this:
   Xcode > Settings > Accounts > the team > Manage Certificates > + >
   **Developer ID Application**. Then, in Keychain Access > My Certificates,
   right-click "Developer ID Application: …" > Export, as a `.p12` with a
   strong password.
2. **Notarization key.** In App Store Connect > Users and Access >
   Integrations > App Store Connect API > Team Keys, generate a key with the
   **Developer** role. Download the `.p8`, which Apple lets you download only
   once, and note its Key ID and the Issuer ID.
3. **GitHub environment.** In the repository, go to Settings > Environments >
   New environment and name it `release`:
   - Required reviewers: you, so every release waits for your approval
     before the secrets are used.
   - Deployment branches and tags: **Selected**, with the tag rule `v*`.
   - Environment secrets (not repository secrets):

     | Secret | Value |
     | --- | --- |
     | `MACOS_CERTIFICATE_P12` | `base64 -i DeveloperID.p12 \| pbcopy` |
     | `MACOS_CERTIFICATE_PASSWORD` | the `.p12` password |
     | `APPLE_API_KEY_P8` | `base64 -i AuthKey_XXXXXXXXXX.p8 \| pbcopy` |
     | `APPLE_API_KEY_ID` | the Key ID |
     | `APPLE_API_ISSUER_ID` | the Issuer ID |

   Then delete the `.p12` and `.p8` from disk, or keep them in a password
   manager.
4. Protect `v*` tags (Settings > Rules > Rulesets > tag ruleset) so only
   maintainers can create them.

### Building locally

```sh
MACOS_SIGN_IDENTITY=- scripts/release-macos.sh     # unsigned, as CI builds it today

# Signed: store the notarization key in the keychain once, then
xcrun notarytool store-credentials work-chat-notary \
  --key AuthKey_XXXXXXXXXX.p8 --key-id XXXXXXXXXX --issuer <issuer-id>
NOTARY_PROFILE=work-chat-notary scripts/release-macos.sh
```

Without an argument the script runs both of its phases: `build` (compile
the universal binary) and `package` (bundle, sign, notarize, make the DMG).
CI runs them in separate jobs, `macos` and `macos-sign` (see [Secrets
never meet a build](#secrets-never-meet-a-build)).

Publish only builds made by CI, which carry the attestation.

The script checks that the binary contains both arm64 and x86_64
(`lipo -verify_arch`) and that the signature is valid (`codesign --verify
--strict`). When signed, it also checks that Gatekeeper accepts the app and
the DMG (`spctl --assess`).

### The hardened runtime

Notarization requires the hardened runtime. Under it, the app gets only what
`packaging/macos/WorkChat.entitlements` grants: the microphone, the camera and
location. It gets no JIT, no unsigned code and no third-party libraries. The
binary links only system libraries (`otool -L`). If a dependency ever adds a
non-system dylib, it has to be bundled and signed, or the app won't start.

### Keychain

macOS ties a saved session in the keychain to the app's signer. Signed
updates from the same team read it without asking. Unsigned builds have no
team, so after each update macOS asks once for the login keychain password.
A development build signed with your personal Apple Development team is
another signer again.

## Linux

`scripts/release-linux.sh` builds on the oldest Ubuntu LTS runner, so the
binary needs only glibc 2.35 (Ubuntu 22.04, Debian 12 and newer). It makes:

- a **`.deb`**. Its `Depends` come from `dpkg-shlibdeps` (the libraries the
  binary links), plus the ones gpui loads at run time: Vulkan, Wayland and
  xkbcommon. It recommends Mesa Vulkan drivers, a secret service and GeoClue.
- a **tarball** with the same `/usr` layout (`bin/`,
  `share/applications/`, `share/icons/hicolor/`), to extract into `~/.local`
  or `/usr/local`.

Neither is signed. The attestation covers them. A signed apt repository,
Flatpak or AppImage could come later. WebKitGTK makes AppImage hard to do
well.

## Windows

`scripts/release-windows.ps1` builds a portable zip with `work-chat.exe`
for x64. The C runtime is linked statically (`+crt-static`), so no Visual C++
Redistributable is needed. The script fails if the exe still imports it.
Calls use the WebView2 runtime, which Windows 10 and 11 include.

The exe isn't code-signed, so SmartScreen asks users to click *More info >
Run anyway*. Free code signing for open-source projects is offered by the
[SignPath Foundation](https://signpath.org). The paid option is
Microsoft's Azure Trusted Signing. Either one would be a new job that
downloads the `windows` job's files and signs them, not a step in that job
(see [Secrets never meet a build](#secrets-never-meet-a-build)).
There's no ARM64 Windows build yet.
