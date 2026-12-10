### Linux (preview)

The Linux build hasn't been tried by hand yet. Please report what works and what doesn't.

- **Debian and Ubuntu (22.04 or later):** `sudo apt install ./work-chat_*_amd64.deb` (`arm64` on ARM).
- **Other distributions:** extract the tarball into your home folder with `tar -xzf WorkChat-*-linux-x86_64.tar.gz --strip-components=1 -C ~/.local`. It needs glibc 2.35 or later, WebKitGTK 4.1, GTK 3, Vulkan, and a secret service (GNOME Keyring, KWallet or KeePassXC).
