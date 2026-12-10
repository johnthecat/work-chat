### macOS: an unsigned build

This app isn't signed with an Apple Developer ID, so macOS blocks it the first time you open it. Here's how to install it:

1. Open `WorkChat-*-macos-unsigned.dmg` and drag **Work Chat** onto **Applications**.
2. Open Work Chat. macOS says *“Work Chat” Not Opened*. Click **Done**.
3. Go to **System Settings → Privacy & Security**, scroll down to **Security**, click **Open Anyway** next to *“Work Chat” was blocked*, and confirm with your password or Touch ID.

You need to do this again only when you install a new version by hand: updates the app installs itself (Settings → Updates) open straight away. More in the [README](https://github.com/{{REPO}}#macos).
