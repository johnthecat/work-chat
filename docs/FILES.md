# Where Work Chat keeps things

What the app writes on your computer, and how to remove it. What protects
each part is in [SECURITY.md](../SECURITY.md).

## Folders

| | macOS | Linux | Windows |
| --- | --- | --- | --- |
| Data | `~/Library/Application Support/work-chat` | `~/.local/share/work-chat` | `%LOCALAPPDATA%\work-chat` |
| Cache | `~/Library/Caches/work-chat` | `~/.cache/work-chat` | `%LOCALAPPDATA%\work-chat` |
| Log | `~/Library/Logs/work-chat` | `~/.local/state/work-chat/logs` | `%LOCALAPPDATA%\work-chat\logs` |

On Linux these follow `XDG_DATA_HOME`, `XDG_CACHE_HOME` and `XDG_STATE_HOME`
when they are set. A development build uses `work-chat-dev` in place of
`work-chat`, and the demo build `work-chat-demo`, so neither touches an
installed copy's data.

On macOS and Linux the app makes its folders and files readable only by you.
On Windows they are in your profile's local app data, which isn't copied to
a domain's servers.

### Data

| Path | What it is |
| --- | --- |
| `stores/<random>/` | Your account: keys, messages and the media cache, encrypted with a passphrase kept in the keychain. The message search index is in `search-index/` inside it, encrypted too |
| `session.json` | Which homeserver and which store folder. No secrets |
| `settings.json` | Your settings |
| `agent-logs/` | What each AI agent asked for, one file per agent. A log moves aside at 10 MiB. Logs are kept after you forget an agent |
| `updates/` | An update that was downloaded and not installed yet |
| `webview/` | Windows only: working files of the call window |
| `icon.ico` | Windows only: the icon shown with notifications |

### Cache

| Path | What it is |
| --- | --- |
| `open/` | Decrypted pictures and videos you opened in another app or copied as files, and on macOS a video the viewer plays. Emptied when the app starts, when you quit and when you sign out |
| `call/` | Element Call, downloaded the first time you make a call |

### Log

`work-chat.log`. It is moved aside at 5 MB, and the last four old files are
kept (`work-chat.1.log` to `work-chat.4.log`). It holds no messages, names,
addresses or files. It is outside the data folder, so signing out keeps it.

## Outside those folders

- **The system keychain** (Keychain on macOS, the Secret Service on Linux,
  Credential Manager on Windows), under the service `work-chat`: `session`
  holds the store passphrase and the access and refresh tokens, and
  `ai-agents` holds the agents you let in and what they may do. On Windows
  a long list is split across `ai-agents-1`, `ai-agents-2` and so on.
- **Your downloads folder**, or the one you chose in
  **Settings → Storage and cache**: files you downloaded from chats. They
  are decrypted, and yours from then on.
- **Windows only:** the registry key
  `HKEY_CURRENT_USER\Software\Classes\AppUserModelId\dev.workchat.WorkChat`,
  so that notifications show the app's name and icon.

## Removing Work Chat completely

1. Sign out in **Settings → Account**. That deletes the encrypted store, the
   `session` keychain entry, the opened files and the agents' logs. If your
   server signs the device out, the app deletes the same things itself.
2. Delete the app, then the data, cache and log folders above.
3. Delete what is left under `work-chat` in the system keychain.
4. On Windows, delete the registry key above.
