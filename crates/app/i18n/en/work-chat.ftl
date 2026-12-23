# Work Chat's text, in English: the fallback for every other language.
# Each message's id names where it is shown; { $name } is filled in by the app.

# The product's name.
-app-name = Work Chat

## Common words and labels, the same wherever they are shown.

common-settings = Settings
common-name = Name
common-change-password = Change password
common-sign-out = Sign out
common-description = Description
common-save = Save
common-create = Create
common-optional = Optional
common-new-space = New space
common-video-call = Video call
common-voice-call = Voice call
common-decline = Decline
common-join = Join
common-back-up-keys = Back up your encryption keys
common-set-up = Set up
common-new-message = New message
common-open = Open
common-chats = Chats
common-people = People
common-new-group = New group
common-leave-title = Leave “{ $name }”?
common-withdraw-request = Withdraw request
common-unpin = Unpin
common-copy-link = Copy link
common-all-chats = All chats
common-ok = OK
common-members = Members
common-report = Report…
common-ban = Ban
common-ignore = Ignore
common-verified = Verified
common-not-verified = Not verified
common-verify = Verify
common-address = Address
common-encryption = Encryption
common-room-settings = Room settings
common-encrypted = End-to-end encrypted
common-not-encrypted = Not encrypted
common-joining = Joining…
common-ask-to-join = Ask to join
common-accept = Accept
common-loading = Loading…
reply-unavailable = The message isn’t available
common-cancel = Cancel
common-close = Close
common-password = Password
common-continue = Continue
common-hide = Hide
common-threads = Threads
common-search-chat = Search in this chat
common-jump-to-date = Jump to date
common-edit-history = Edit history
common-call = Call
common-delete = Delete
common-end-poll = End poll
common-discard = Discard
common-send = Send

## Settings window

settings-account = Account
settings-general = General
settings-appearance = Appearance
settings-language = Language
settings-notifications = Notifications
settings-privacy = Privacy and security
settings-devices = Devices
settings-agents = AI agents
settings-storage = Storage and cache
settings-downloads = Downloads
settings-downloads-folder = Downloads Folder
settings-downloads-change = Change…
settings-downloads-default = Use the System’s Downloads Folder
settings-downloads-pick = Choose
settings-downloads-note = Files you click in a chat are downloaded here, and “Show in folder” shows them in your file manager. Pictures and videos open in the app: right-click one to save it elsewhere.
settings-cache = Cache
settings-cache-messages = Messages
settings-cache-media = Pictures, videos and files
settings-cache-clear = Clear
settings-cache-limit = Limit
settings-cache-no-limit = No limit
settings-cache-cleared = Cache cleared
settings-cache-clear-failed = The cache could not be cleared
settings-cache-note = Messages, pictures, videos and files you have seen are kept on this computer, encrypted, so they open without downloading again. Past the limit, the pictures, videos and files unused longest are removed. Clearing removes them all; they download again when needed. Search finds cleared messages again once it has indexed them anew.
settings-updates = Updates
settings-advanced = Advanced
settings-fps = Frame rate meter
settings-fps-description = Shows frames per second, frame time, and the app’s CPU, GPU and memory use in the corner of every window. Clicks go through it.
settings-log = Log
settings-log-open = Open Log
settings-log-copy = Copy Log File to Clipboard
settings-log-copied = Copied the log: paste it into a bug report.
settings-log-missing = There is no log yet.
settings-log-note = The log records what you do in Work Chat and what goes wrong, for bug reports. It holds no messages, names, addresses or files: people and chats appear as short codes that change each time the app starts.

# The app's language: the system's, or one picked. Each language is listed
# by its own name, with its name in the current language beside it.
language-system = Same as the system
language-en = English
language-zh-CN = Chinese (Simplified)
language-hi = Hindi
language-es = Spanish
language-ar = Arabic
language-fr = French
language-bn = Bengali
language-pt-BR = Portuguese (Brazil)
language-ru = Russian
# Asked after another language is picked: the app shows it once restarted.
language-restart-title = Restart { -app-name }?
language-restart-description = { -app-name } shows the new language after it restarts.
language-restart = Restart
language-restart-later = Later
# Under the list, when the picked language isn't shown yet.
language-restart-pending = The new language shows after { -app-name } restarts.
language-restart-failed = Couldn’t restart { -app-name }. Quit it and open it again.

notify-sender = Chat and sender
notify-message = Chat, sender and message
notify-hidden = Only “New message”
notify-off = Off

theme-system = System
theme-day = Day
theme-night = Night

settings-status = Status
settings-name-placeholder = Your name
settings-status-placeholder = OOO, on leave, back Monday…
settings-name-empty = Your name can’t be empty.
settings-status-note = Your status shows after your name, everywhere people see it.
settings-change-photo = Change Photo…
settings-sign-out = Sign Out

settings-theme = Theme
settings-mention-chips = Mentions as blocks
settings-mention-chips-description = A person you pick after @ goes in as one block, deleted as a whole, instead of text you can edit.

settings-chat-events = Events in chats
settings-chat-events-note = Unchecked events are left out of your chats.
settings-event-joins = Joins and leaves
settings-event-invitations = Invitations and requests to join
settings-event-removals = Removals and bans
settings-event-profiles = Name and photo changes
settings-event-room-details = Room name, topic and photo
settings-event-pins = Pinned messages
settings-event-room-settings = Other room settings and encryption
settings-event-live-location = End of live location sharing

settings-show-in-notifications = Show in notifications
settings-keywords = Alert keywords
settings-keywords-placeholder = e.g. release, outage, my-team
settings-keywords-note = Messages containing any of these words, separated by commas, notify you like a mention, even in chats set to mentions only.

settings-link-previews = Link previews
settings-link-previews-description = Your server fetches every link to preview it, so it learns what was shared, even in encrypted chats.
settings-verified-only = Verified sessions only
settings-verified-only-description = Share keys only with verified sessions, and refuse messages from unverified ones. Applies after a restart.
settings-message-keys = Message keys
settings-export-keys = Export Message Keys…
settings-import-keys = Import Message Keys…
settings-change-password = Change Password…
settings-link-device = Link a New Device…
settings-device-linked = The new device is signed in and verified.

settings-keys-export-title = Export message keys
settings-keys-export-description = Every message key on this device goes into the file, locked with this passphrase (at least 12 characters). Anyone with the file and the passphrase can read your encrypted messages: keep both safe, and delete the file once you’ve used it.
settings-keys-export = Export
settings-keys-import-title = Import message keys
settings-keys-import-description = The passphrase the file was exported with. Keys this device already has are skipped.
settings-keys-import = Import
settings-passphrase = Passphrase
settings-passphrase-again = Repeat passphrase
settings-passphrases-differ = the passphrases differ
settings-keys-exported = Keys exported to { $file }
settings-keys-imported = Imported { $new } new { $new ->
        [one] key
       *[other] keys
    } of { $total }

settings-password-description = At least 8 characters. Your other sessions stay signed in.
settings-password-current = Current password
settings-password-new = New password
settings-password-new-again = New password again
settings-passwords-differ = the new passwords differ
settings-password-changed = Password changed
settings-password-in-browser = Change your password on your account page, opened in the browser.

settings-agents-description = Lets AI apps that support MCP, once you approve each, read your chats, messages and files, and open them here. The server runs on this computer only. What they read may go to the AI service behind them.
settings-agents-security = Security
settings-agents-connections = Connections

update-version = { -app-name } { $version }
update-restart = Restart to Update
update-open-page = Open Release Page
update-check-now = Check Now
update-automatically = Check for updates automatically
update-automatically-description = Downloads new versions in the background, checks they are signed by the project, and installs them when you restart.

## The rail's quick settings menu

quick-edit-name = Edit name…
quick-devices = Devices…
quick-all-settings = All settings…

## Main window

main-back = Back
main-no-chat = Select a chat to start messaging
main-signing-out = Signing out…
main-signed-out-by-server = This device was signed out by the server. All local data was deleted.
main-sign-out-title = Sign out?
main-sign-out-backed-up = Messages and keys stored on this device are deleted. Your key backup lets you read your encrypted messages after signing in again.
main-sign-out-no-backup = Messages and keys stored on this device are deleted. Key backup isn’t set up, so encrypted messages may become unreadable after signing in again.
main-sign-out-incomplete = Signed out, but some local data could not be deleted: { $error }

main-report = Report
main-report-reason = Reason
main-edit-chat-title = Edit chat
main-edit-profile-title = Edit profile
main-report-message-title = Report message
main-report-message-description = Your server’s admins get a link to the message and your reason. In an encrypted chat they can’t read the message itself. The sender isn’t told.
main-report-person-title = Report person
main-report-person-description = Your server’s admins get their Matrix ID and your reason. They aren’t told.
main-new-space-description = A space lists rooms together. It starts invite-only; add rooms and invite people from its page.

main-invitations-sent = Invitations sent
main-invite-failed = Could not invite { $names }
main-forwarded = Forwarded to { $name }
main-forward-failed = Could not forward: { $error }
main-start-chat-failed = Could not start the chat: { $error }

main-calling = { $name } is calling

main-recovery-placeholder = Recovery key or passphrase
main-verify-title = Verify this device
main-unlock-title = Unlock encrypted message history
main-verify-or-unlock-description = Confirm it's you from another signed-in device, or with the recovery key you saved when you set up secure backup.
main-verify-description = Confirm it's you from another signed-in device, so others can trust this one.
main-backup-description = Without a backup, losing this device means losing your encrypted message history.
main-unlock-description = Enter the recovery key you saved when you set up secure backup.
main-verify-with-device = Use another device
main-unlock = Unlock
main-lost-key = Lost the key?
main-backup-on = Key backup is on.

## Desktop notifications

notification-new-invitation = New invitation
notification-invited-you = Invited you
notification-mentioned-you = Mentioned you
notification-incoming-call = Incoming call
notification-verification-title = Verification request
notification-verification-own-device = Another of your devices asks to verify this one.
notification-verification-someone = Someone asks to verify each other.
notification-verification-user = { $user } asks to verify each other.

## Chat list

list-search = Search
list-search-placeholder = Search chats, people, messages
list-offline = Waiting for network…
list-search-public-rooms = Public rooms
list-search-messages = Messages
list-nothing-found = Nothing found
list-loading = Loading chats…
list-empty = No chats here
list-new-chat = New chat
list-you = You
list-you-wrote = You: { $text }
list-draft = Draft: { $draft }
list-request-sent = Request to join sent
list-other-rooms = Other rooms in this space
list-other-rooms-count = { $count ->
        [one] { $count } room you haven’t joined
       *[other] { $count } rooms you haven’t joined
    }
list-space-loading = Loading the space’s rooms…
list-space-failed = Could not load the space’s rooms
list-link-copied = Link copied
list-leave-invite = The invitation will be declined.
list-leave-knock = Your request to join will be withdrawn.
list-leave-direct = You will leave this conversation. The other person can invite you again.
list-leave-room = You will stop receiving its messages. You may need a new invitation to come back.
list-leave = Leave

## A room's and a folder's right-click menus

room-menu-accept = Accept invitation
room-menu-view-profile = View profile
room-menu-room-info = Room info
room-menu-mark-read = Mark as read
room-menu-mark-unread = Mark as unread
room-menu-pin = Pin to top
room-menu-mute = Mute
room-menu-unmute = Unmute
room-menu-all-messages = Notify for all messages
room-menu-mentions-only = Notify for mentions only
room-menu-low-priority = Move to low priority
room-menu-normal-priority = Remove from low priority
room-menu-leave-chat = Leave chat
room-menu-leave-room = Leave room
room-menu-mark-all-read = Mark all as read
room-menu-leave-space = Leave space…
room-menu-info-failed = Could not open room info: { $error }
room-menu-mark-read-failed = Could not mark as read: { $error }
room-menu-mark-unread-failed = Could not mark as unread: { $error }
room-menu-pin-failed = Could not pin: { $error }
room-menu-unpin-failed = Could not unpin: { $error }
room-menu-mute-failed = Could not mute: { $error }
room-menu-unmute-failed = Could not unmute: { $error }
room-menu-notifications-failed = Could not change notifications: { $error }
room-menu-priority-failed = Could not change priority: { $error }
room-menu-copy-link-failed = Could not copy link: { $error }
room-menu-accept-failed = Could not accept invitation: { $error }
room-menu-decline-failed = Could not decline invitation: { $error }
room-menu-leave-failed = Could not leave: { $error }

## Folder rail

rail-account = Your account

## App menu and app-wide text

menu-check-for-updates = Check for Updates…
menu-settings = Settings…
menu-services = Services
menu-hide = Hide { $app }
menu-hide-others = Hide Others
menu-show-all = Show All
menu-quit = Quit { $app }
app-already-open = { $app } is already open.
app-use-as-photo = Use as photo
app-photo-changed = Photo changed
app-photo-failed = Could not change the photo: { $error }

## Dates and counts

format-today = Today
format-yesterday = Yesterday
# Dates, as chrono strftime patterns: %B the month's name, %-d the day,
# %Y the year, %a the weekday's short name, %d/%m/%y the day, month and
# year in two digits. The names come in the language; a translation sets
# the order and the words around them.
# A day this year, in date dividers: "March 3".
format-date = %B %-d
# A day in another year: "March 3, 2024".
format-date-year = %B %-d, %Y
# A day this week, in the chat list: "Mon".
format-weekday = %a
# An older day, in the chat list: "03/03/24".
format-date-short = %d/%m/%y
format-members = { $count ->
        [one] { $count } member
       *[other] { $count } members
    }

## Profile panel

profile-title-user = User info
profile-title-chat = Chat info
profile-remove-from-chat = Remove from chat
profile-stop-ignoring = Stop ignoring
profile-remove-title = Remove { $name } from this chat?
profile-remove-description = They can join again if the chat allows it.
profile-remove-ok = Remove
profile-ban-title = Ban { $name }?
profile-ban-description = They will be removed and can’t come back until unbanned.
profile-ignore-title = Ignore { $name }?
profile-ignore-description = You won’t see their messages or invitations anywhere. They are not told.
profile-unignore-title = Show { $name } again?
profile-unignore-description = Their messages and invitations will show again.
profile-unignore-ok = Show again
profile-change-role = Change role…
profile-role-lasting = They’ll have as much power as you, so you won’t be able to change their role back.
profile-role-lower = They’ll lose the powers of their current role.
profile-role-higher = Everyone in the chat will see the change.
profile-role-title = Make { $name } { $role ->
        [admin] admin
        [moderator] moderator
       *[member] member
    }?
profile-change-role-ok = Change role
profile-role = { $role ->
        [admin] Admin
        [moderator] Moderator
       *[member] Member
    }
profile-role-with-level = { $role } ({ $level })
profile-show-all = Show all ({ $count } more)
profile-matrix-id = Matrix ID
profile-role-in-chat = Role in this chat
profile-identity = Identity
profile-identity-unknown = Unknown (no cross-signing keys)
profile-chat = Chat
profile-chats-in-common = Chats in common
profile-send-message = Send message
profile-room-id = Room ID
profile-invite-people = Invite people
profile-change-photo = Change photo
profile-edit-room = Edit name and description

## Room settings

room-settings-done = Done
room-alias-placeholder = team-chat
room-public-confirm-title = Let anyone join?
room-public-confirm-description = Anyone who finds the room can join and read what members can read. Think twice for work chats.
room-history-confirm-title = Let anyone read the history?
room-history-confirm-description = People who aren’t members will be able to read messages without joining.
room-encrypt-confirm-title = Turn on encryption?
room-encrypt-confirm-description = Messages from now on are end-to-end encrypted. Encryption can’t be turned off again, and bots or bridges that can’t decrypt will stop working here.
room-change-ok = Change
room-who-can-join = Who can join
room-access-invite = Only invited people
room-access-invite-detail = Members invite whoever should be here.
room-access-knock = Anyone can ask to join
room-access-knock-detail = Members with the right to invite let them in.
room-access-space = Members of the space
room-access-space-detail = People in the room’s spaces join without an invitation.
room-access-space-detail-named = People in { $spaces } join without an invitation.
room-access-public = Anyone
room-access-public-detail = Anyone who finds the room can join.
room-access-other = Now: “{ $rule }”, set by another app.
room-who-can-read = Who can read the history
room-history-invited = Members, since they were invited
room-history-invited-detail = New members don’t see what came before.
room-history-joined = Members, since they joined
room-history-joined-detail = Invited people see nothing until they join.
room-history-shared = Members, all of it
room-history-shared-detail = New members can scroll back to the start.
room-history-anyone = Anyone
room-history-anyone-detail = Readable without joining.
room-encryption-on = On. Only members’ devices can read messages.
room-encryption-off = Off. The server can read messages.
room-encryption-turn-on = Turn on
room-address-hint = Leave it empty to remove the address. An address only makes the room easier to share; who can join is set above.

## Space home

space-summary = { $members ->
        [one] { $members } member
       *[other] { $members } members
    } · { $rooms ->
        [one] { $rooms } room
       *[other] { $rooms } rooms
    } · you are in { $joined }
space-view-invitation = View invitation
space-request-sent = Request sent
space-invite-only = Invite only
space-join-failed = Could not join “{ $name }”: { $error }
space-add-room = Add a room
space-no-rooms-to-add = No other rooms to add
space-take-out-tip = Take out of the space
space-take-out-title = Take { $name } out of the space?
space-take-out-description = The room stays as it is, with its members; it just won’t be listed here.
space-take-out-ok = Take out
space-loading = Loading the space…
space-load-failed = Could not load the space: { $error }
space-try-again = Try again
space-rooms = Rooms
space-no-rooms = This space has no rooms you can see.

## Room preview

preview-sending-request = Sending request…
preview-request-sent = Request sent. A member of the room has to let you in.
preview-invite-only = Invite only: ask a member to invite you
preview-load-failed = Could not show this room: { $error }
preview-kind-space = Space
preview-kind-public = Public room
preview-kind-knock = Room you can ask to join
preview-kind-private = Private room
preview-invited-by = { $name } invited you to join

## Leaving a space

leave-space-room = { $name } (space)
leave-room-last-admin = You are its only admin: nobody will be able to manage it.
leave-space-last-admin = You are the space's only admin: nobody will be able to manage it.
leave-also-rooms = Also leave these rooms:
leave-keep-all = Keep all
leave-pick-all = Pick all
leave-no-rooms = You are in none of its rooms.
leave-confirm = { $count ->
        [0] Leave space
        [one] Leave space and { $count } room
       *[other] Leave space and { $count } rooms
    }

## Media viewer

viewer-video-cannot-load = This video can't be loaded
viewer-image-failed = Could not load this image
viewer-open-default-app = Open in default app
viewer-playing-elsewhere = Playing in your default app
viewer-open-again = Open again
viewer-counter = { $index } of { $total }

## Live location sharing

live-access-off = Location access is off for this app. { $turn_on }
live-unavailable = Location isn’t available, so live location sharing stopped. { $turn_on }
live-no-answer = No answer to the location permission question, so sharing stopped.

## Call window

call-window-title = Call — { $room }
call-starting = Starting the call…
call-view-failed = The call view didn’t start: { $error }
call-needs-bundle = Calls need the app to run from its bundle (scripts/dev-bundle.sh), which tells macOS what the camera and microphone are for.

## Verification

verify-title-self = Verify device
verify-title = Verify { $name }
verify-preparing = Preparing the comparison…
verify-scan-self = On your other device, scan this code.
verify-scan = Ask { $name } to scan this code with their app.
verify-scanned-self = Does your other device say the code was scanned and verified?
verify-scanned = Does { $name }’s app say the code was scanned and verified?
verify-waiting-self = Open the app on another device signed in to this account and accept the request there.
verify-waiting = Waiting for { $name } to accept…
verify-incoming-self = Another device signed in to your account asks to verify this one. Accept only if you started this on that device.
verify-incoming = { $name } asks to verify each other. Accept only if you expect it.
verify-compare = Check that the other side shows the same emoji in the same order.
verify-confirming = Waiting for the other side to confirm…
verify-done-self = This device is verified. Your other devices can now share encryption keys with it.
verify-done = { $name } is verified.
verify-cancelled = Verification was cancelled.
verify-cancelled-by-them = The other side cancelled the verification.
verify-mismatch = They don't match
verify-match = They match
verify-use-emoji = Compare emoji instead
verify-no = No
verify-yes = Yes

## Key backup and recovery

recovery-backing-up = Backing up your keys…
recovery-resetting = Resetting…
recovery-password-empty = Enter your password.
recovery-confirming = Confirming…
recovery-key-title = Your recovery key
recovery-reset-title = Reset your encryption identity
recovery-set-up-description = Your encryption keys are kept on the server, locked with a recovery key that only you have. With it you can read your message history on a new device, or if you lose this one.
recovery-reset-description = Do this only if you have no other signed-in device and lost your recovery key.
recovery-reset-warning = Messages you can’t read on this device now will stay unreadable. Your other devices and the people you verified will have to verify you again.
recovery-password-prompt = Enter your account password to confirm.
recovery-approve-in-browser = Approve the reset on the page that opened in your browser.
recovery-key-description = Save this key somewhere safe, such as a password manager. It is shown only once, and nobody can recover it for you.
recovery-copied = Copied. Clear your clipboard once it’s saved.
recovery-reset = Reset
recovery-confirm = Confirm reset
recovery-copy = Copy
recovery-saved = I saved it

## Sign-in

login-homeserver = Homeserver
login-username = Username or @user:server
login-empty = Enter your username and password.
login-signing-in = Signing in…
login-in-browser = Finish signing in in your browser, or cancel.
login-cancelling = Cancelling…
login-title = Sign in to Matrix
login-description = Use your organisation's homeserver account.
restore-failed-title = Couldn’t open your account
restore-failed-description = Your messages are still on this computer. If you’re offline or the server is down, try again in a moment.
common-try-again = Try again
chat-open-failed = This chat couldn’t be opened.
restore-failed-sign-in = Sign in again
restore-failed-sign-in-note = Signing in again starts over on this computer: history that isn’t in key backup can’t be read any more.
login-sign-in = Sign in
login-browser = Sign in with browser (SSO)
login-qr = Sign in with QR code
login-elsewhere = Sign in on another device

## Signing in and linking a device with a QR code

qr-check-code-invalid = Type the two digits shown on the other device.
qr-sign-in-title = Scan with a signed-in device
qr-sign-in-hint = On your phone, open Element, go to Settings → Link new device, and scan this code.
qr-link-title = Link a new device
qr-link-hint = On the new device, choose “Sign in with QR code” and scan this code. It will get your messages and keys, and will be verified.
qr-elsewhere-title = Approve on another device
qr-elsewhere-hint = Scan this with your phone, or open the address in any browser. Approve only if the page shows this code.
qr-preparing = Getting a code…
qr-check-code-prompt = The other device shows a two-digit code. Type it here.
qr-approve-on-other-device = Approve the sign-in on your other device.
qr-approve-in-browser = Approve the new device on the page that opened in your browser.
qr-syncing-secrets = Handing over encryption keys…

## Devices

devices-password = Your account password
devices-unknown = Unknown
devices-last-active = last active { $time }
devices-this-device = This device
devices-sign-out-password = Enter your password to sign out “{ $name }”.
devices-sign-out-browser = Confirm in the browser window that opened, then press Continue to sign out “{ $name }”.
devices-sign-out-account-page = Your account is managed by your sign-in provider. Finish signing the session out on the page that opened, then press Continue.
devices-description = Everywhere your account is signed in. Sign out any session you don’t recognise.
devices-unverified = { $count ->
        [one] { $count } session is not verified.
       *[other] { $count } sessions are not verified.
    }

## Software updates

update-title = Software Update
update-megabytes = { $size } MB
update-off = This build doesn’t update itself
update-off-description = Development builds get no updates. Release builds check the project’s GitHub releases.
update-checking = Checking for updates…
update-up-to-date = { -app-name } { $version } is the latest version
update-available = { -app-name } { $version } is available
update-available-description = You have { $current }. { $why } Download it from the release page.
update-downloading = Downloading { -app-name } { $version }…
update-downloaded-of = { $received } of { $total }
update-ready = { -app-name } { $version } is ready to install
update-ready-description = Restart to finish updating, or it installs when you next quit.
update-whats-new = What’s new
update-later = Later
update-download = Download…
update-restart-now = Restart Now
update-try-again = Try Again
update-banner-ready = Restart to update to { $version }
update-check-failed = Couldn’t check for updates: { $error }
update-no-download = This release has no download for this computer.
update-failed = The update failed: { $error }
update-status-off = Development build: no updates
update-status-idle = Not checked yet
update-status-up-to-date-at = Up to date · checked at { $time }
update-status-up-to-date = Up to date
update-status-available = Version { $version } is available
update-status-downloading = Downloading version { $version } · { $percent }%
update-status-ready = Version { $version } is ready: restart to install
update-status-failed = The last check failed

## AI agents

agents-start-failed = Could not start: { $error }
agents-consent-title = Let an AI agent in?
# What every AI agent asking for access may do, after its name.
-agent-access = wants to read your chats, messages, files and people, and open them in { -app-name }. What it reads may go to the AI service behind it. It can send messages, marked as its own, only where Settings allow, and can't touch the rooms you hide from agents there.
agents-consent-verified = “{ $name }”, as { $host } names it, { -agent-access }

    Its access goes to { $redirect }.
agents-consent-verified-local = “{ $name }”, as { $host } names it, { -agent-access } Any program on this computer can use that name: allow it only if you are connecting it yourself right now.

    Its access goes to { $redirect }.
agents-consent-unverified = An app calling itself “{ $name }” { -agent-access } Its name is not verified: allow it only if you are connecting it yourself right now.

    Its access goes to { $redirect }.
agents-consent-allow = Allow
agents-consent-deny = Deny
agents-send-direct = Personal chats only
agents-send-groups = Group chats only
agents-send-nowhere = Nowhere
agents-files-title = Agents may download files
agents-files-description = Images, screenshots, documents and voice messages from messages. What an agent opens goes to its AI service, like the messages it reads.
agents-send-title = Agents may send messages to
agents-send-description = As you, marked as written by the agent. They go out as notices, which notify no one. Up to 10 a minute. A message to someone you have no chat with starts one.
agents-calls-title = Agents may start calls
agents-calls-description = You’re asked each time: a call opens only if you agree.
agents-call-join-title = Join the call in { $name }?
# { $agent } is the AI agent's name.
agents-call-direct = “{ $agent }” wants to start this call for you. They’ll be notified, and your microphone and camera may turn on.
agents-call-group = “{ $agent }” wants to start this call for you. Everyone in this chat will be notified, and your microphone and camera may turn on.
agents-call-join = “{ $agent }” wants you to join it. Your microphone and camera may turn on.
agents-hide-rooms = Hide Rooms…
agents-hide-title = Hide from AI agents
agents-hidden-title = Rooms hidden from agents
agents-hidden-description = Agents can’t see these rooms, read them or send to them.
agents-show-room = Show to Agents
agents-save-failed = { $error }. Changes here are lost when { -app-name } quits.
agents-server-address = Server address
agents-copy-prompt = Copy Prompt to Connect
agents-copy-prompt-note = Paste the prompt into any AI app that supports MCP: it sets itself up, then asks you to allow it here.
agents-port-moved = Another program took port { $old }, where agents set up before connect: set them up again on { $new }, and don't connect them to that program.
agents-list-title = Agents let in
agents-list-empty = None yet. An agent asks here the first time it connects.
agents-list-description = Forget one to end its access: it has to ask again.
agents-name-not-verified = name not verified
agents-last-used = { $who } · last used { $time }
agents-log = Log
agents-forget = Forget

## Voice messages

audio-turn-on-macos = Turn it on in System Settings → Privacy & Security → Microphone.
audio-turn-on-windows = Check Settings → Privacy & security → Microphone.
audio-turn-on-linux = Check that a microphone is connected and not muted in the sound settings.
audio-opus-unavailable = the Opus format is not available
audio-format-unavailable = the audio format is not available
audio-nothing-recorded = nothing was recorded
audio-recording-too-long = the recording is too long
audio-encoding-unavailable = Opus encoding is not available
audio-decoding-unavailable = Opus decoding is not available
audio-allocating = allocating audio
audio-encoding-failed = encoding failed: { $error }
audio-decoding-failed = decoding failed: { $error }
audio-bad-packet = a bad packet
audio-channels-unsupported = voice messages with { $channels } channels aren’t supported
audio-no-microphone = no microphone is available
audio-no-microphone-turn-on = { audio-no-microphone }. { $turn_on }
audio-microphone-failed = the microphone didn’t start: { $error }
audio-microphone-failed-turn-on = { audio-microphone-failed }. { $turn_on }
audio-microphone-unusable = the microphone can’t be used
audio-microphone-format-unsupported = the microphone’s format ({ $format }) isn’t supported
audio-cannot-play = can’t play this: { $error }
audio-not-app-wav = can’t play this: not a WAV file this app wrote
audio-setting-bitrate = setting the bitrate
audio-reading-encoder-delay = reading the encoder delay
audio-encoding = encoding the recording
audio-damaged = this voice message is damaged
audio-too-long = this voice message is too long
audio-no-speakers = no speakers are available
audio-speakers-unusable = the speakers can’t be used
audio-speakers-format-unsupported = the speakers’ format ({ $format }) isn’t supported

## Live location

location-turn-on-macos = Turn it on in System Settings → Privacy & Security → Location Services.
location-turn-on-windows = Turn it on in Settings → Privacy & security → Location.
location-turn-on-linux = Turn on location services in the system’s privacy settings. It needs GeoClue.

## Video

video-cannot-play = This video can't be played

## Chat

chat-room-not-open = the room is not open
chat-not-open = the chat is not open
chat-composer-placeholder = Write a message…
chat-latest-messages = Latest messages
chat-load-older-failed = Couldn’t load older messages. Check the connection and try again.
chat-no-messages-since = No messages since that date.
chat-history-too-short = History doesn’t go back that far here; showing the oldest loaded.
chat-message-too-far = That message is too far back to show here.
chat-thread-replies = { $count ->
        [one] { $count } reply
       *[other] { $count } replies
    }
chat-no-threads = No threads in this chat yet.
chat-older-threads = Show older threads
chat-pinned = Pinned message
chat-pinned-of = Pinned message { $index } of { $count }

chat-poll-title = New poll
chat-poll-question = Question
chat-poll-option = Option { $number }
chat-poll-multiple = Allow several answers
chat-poll-hidden = Hide results until I end the poll
chat-poll-create = Create poll
chat-poll-not-loaded = The chat hasn’t loaded yet. Try again in a moment.

chat-find-searching = Searching…
chat-find-position = { $index } of { $count }
chat-find-position-more = { $index } of { $count }+
chat-find-none = No results
chat-find-older = Older match (Enter)
chat-find-newer = Newer match (Shift+Enter)
chat-find-close = Close (Esc)

chat-edit-original = Original
chat-edit-current = Current
chat-edit-number = Edit { $number }

chat-call-direct-title = Call { $name }?
chat-call-direct-description = They’ll be notified and can join.
chat-call-group-title = Start a call in { $name }?
chat-call-group-description = Everyone in this chat will be notified and can join. If a call is already going, you’ll join it.

chat-live-15m = 15 minutes
chat-live-1h = 1 hour
chat-live-8h = 8 hours
chat-live-menu = Live location for { $duration }
chat-live-share-title = Share your live location for { $duration }?
chat-live-share-description = Everyone in this chat will see where you are until you stop or the time runs out. macOS may ask whether this app can use your location.
chat-live-share = Share
chat-live-sharing-until = You’re sharing your live location until { $time }
chat-live-stop = Stop

chat-join-request = { $others ->
        [0] { $name } asks to join
        [one] { $name } and 1 other ask to join
       *[other] { $name } and { $others } others ask to join
    }
chat-join-admit = Let in

# " (3 more people too)", when others changed too.
chat-identity-more-people = { $more ->
        [0] {""}
        [one] {" "}(and { $more } more person)
       *[other] {" "}(and { $more } more people)
    }
chat-identity-changed-verified = { $name }’s verified identity has changed. Verify them again before sharing anything sensitive.{ chat-identity-more-people }
chat-identity-changed = { $name }’s identity has changed. Make sure it is really them before sharing anything sensitive.{ chat-identity-more-people }
chat-identity-withdraw = Withdraw verification

chat-delete-confirm-title = Delete message?
chat-delete-confirm-description = It will be removed for everyone in the chat.
chat-end-poll-confirm-title = End poll?
chat-end-poll-confirm-description = Nobody can vote after this, and everyone sees the results.

chat-microphone-off = Microphone access is off for this app. { $turn_on }
chat-voice-too-short = Too short to send
chat-voice-pause = Pause
chat-voice-listen = Listen
chat-voice-limit = Limit reached
chat-voice-stop = Stop and listen

chat-attach-prompt = Attach
chat-attach-fallback-name = file
chat-pasted-image = Pasted image.{ $extension }
chat-attach-file = Photo or file…
chat-attach-poll = Poll…

chat-reply-to = Reply to { $name }
chat-edit-message = Edit message
chat-reply-to-in-thread = Reply to { $name } in thread
chat-reply-in-thread-of = Reply in { $name }'s thread

chat-more = More
chat-menu-jump-to-date = Jump to date…

chat-typing-direct = typing…
chat-typing-one = { $name } is typing…
chat-typing-two = { $first } and { $second } are typing…
chat-typing-many = { $name } and { $others } others are typing…
chat-online = online
chat-away = away
chat-direct = direct chat
chat-group = group
chat-members-not-encrypted = { $members } · not encrypted
chat-last-seen-now = last seen just now
chat-last-seen-minutes = last seen { $minutes } min ago
chat-last-seen-hours = last seen { $hours } h ago
chat-last-seen-yesterday = last seen yesterday
chat-last-seen-days = last seen { $days } days ago
chat-last-seen-long-ago = last seen a long time ago


chat-replaced = This room has been replaced and is no longer active.
chat-open-successor = Go to the new room

chat-record-voice-tip = Record a voice message

## Messages in the timeline

message-unread = Unread messages
message-timeline-start = Beginning of the conversation
message-hide-room-changes = Hide { $count } room changes
message-more-count = +{ $count } more
message-people-joined = { $count ->
        [one] { $count } person joined
       *[other] { $count } people joined
    }
message-people-left = { $count ->
        [one] { $count } person left
       *[other] { $count } people left
    }
message-show-on-map = { $place } · Show on map

message-open-link = Open link
message-send-again = Send again
message-reply = Reply
message-reply-in-thread = Reply in thread
message-copy-text = Copy text
message-copy-image = Copy image
message-save-image = Save image as…
message-copy-video = Copy video
message-save-video = Save video as…
message-media-copied = Copied to the clipboard.
message-media-saved = Saved.
file-show-in-folder = Show in folder
file-downloading = Downloading… { $received }
file-downloading-of = { $received } of { $total }
file-download-failed = Couldn’t download. Click to try again.
message-forward = Forward
message-copy-message-link = Copy message link
message-edit = Edit
message-pin = Pin

message-seen = { $all } seen
message-reacted-all = { $all } reacted
message-reacted = { $reacted }/{ $all } reacted
message-and-more = and { $count } more

message-thread = { $count ->
        [0] Thread
        [one] Thread · { $count } reply
       *[other] Thread · { $count } replies
    }
message-write-in-thread = Reply in thread…
message-edited = edited
message-not-sent = ⚠ not sent

message-poll-ended = { $count ->
        [one] Poll ended · { $count } vote
       *[other] Poll ended · { $count } votes
    }
message-poll-results-hidden = Results will show when the poll ends
message-poll-votes = { $count ->
        [one] { $count } vote
       *[other] { $count } votes
    }
message-poll-choose-up-to = Choose up to { $count }

message-location = Location
message-call-video-ended = Video call ended
message-call-ended = Call ended
message-call-unsupported = This kind of call isn’t supported here
message-call-joined = You’re in this call
message-call-members = { $count ->
        [one] { $count } person in the call
       *[other] { $count } people in the call
    }
message-call-declined = You declined
message-call-started-by-you = You started it
message-call-started-by = Started by { $name }

message-live-until = Live until { $time }
message-live-ended = Live location ended
message-live-location = Live location
message-live-waiting = Waiting for the first position…
message-live-none = No position was shared

message-spoiler = Spoiler: click to show
message-link-confirm-title = Open this link?
message-link-confirm-description =
    The link’s text doesn’t match where it goes:
    { $url }

message-video = Video
message-image-unavailable = Image unavailable
message-voice = Voice message

message-undecryptable-waiting = 🔒 Waiting for the key to decrypt this message
message-undecryptable-before-joined = 🔒 Sent before you joined
message-undecryptable-unverified-sender = 🔒 Hidden: sent from a session its owner did not verify
message-undecryptable-identity-changed = 🔒 Hidden: the sender’s identity changed
message-undecryptable-session-unverified = 🔒 Verify this session to read this message
message-undecryptable-no-backup = 🔒 Sent before this session; no key backup to restore it from

## Forwarding

forward-title = Forward to…
forward-search = Search chats
forward-encrypted-only = This chat is encrypted, so only encrypted chats are shown.
forward-none = No chats found
forward-confirm-count = { $label } { $count }

## Form dialogs


## New message, new group, invite

people-invite-to = Invite to { $room }
people-group-name = Group name
people-search = Search by name or @user:server
people-pick-someone = pick someone
people-invite = Invite
people-group-note = Groups are private and end-to-end encrypted.
people-recent = Recent
people-none = Nobody found

## Summaries of messages: the chat list, replies, threads, pins and
## notifications.

summary-photo = 🖼 Photo
summary-video = 🎬 Video
summary-voice = 🎤 Voice message
summary-audio = 🎵 Audio
summary-file = 📎 { $name }
summary-location = 📍 Location
summary-live-location = 📍 Live location
summary-live-location-ended = 📍 Live location ended
summary-sticker = Sticker
summary-poll = 📊 Poll
summary-call = 📞 Call
summary-encrypted = 🔒 Encrypted message
summary-deleted = Message deleted
summary-invitation = Invitation
summary-unsupported-message = Unsupported message
summary-unsupported-event = Unsupported event
summary-unavailable = Message not available
summary-message = Message
# An action ("/me waves"): $text is what follows the sender's name.
summary-emote = * { $text }
# Stands in for hidden spoiler text.
summary-spoiler = [Spoiler]

## Room changes, in the timeline and the chat list. $you is "yes" when the
## user did it ($who is then empty). With two people, $by_you and $whom_you
## say the same for $by and $whom.

change-joined =
    { $you ->
        [yes] You joined
       *[no] { $who } joined
    }

change-left =
    { $you ->
        [yes] You left
       *[no] { $who } left
    }

change-invited =
    { $by_you ->
        [yes] You invited { $whom }
       *[no]
            { $whom_you ->
                [yes] { $by } invited you
               *[no] { $by } invited { $whom }
            }
    }

change-removed =
    { $by_you ->
        [yes] You removed { $whom }
       *[no]
            { $whom_you ->
                [yes] { $by } removed you
               *[no] { $by } removed { $whom }
            }
    }

change-banned =
    { $by_you ->
        [yes] You banned { $whom }
       *[no]
            { $whom_you ->
                [yes] { $by } banned you
               *[no] { $by } banned { $whom }
            }
    }

change-unbanned =
    { $by_you ->
        [yes] You unbanned { $whom }
       *[no]
            { $whom_you ->
                [yes] { $by } unbanned you
               *[no] { $by } unbanned { $whom }
            }
    }

change-declined-invitation =
    { $you ->
        [yes] You declined the invitation
       *[no] { $who } declined the invitation
    }

change-withdrew-invitation =
    { $by_you ->
        [yes] You withdrew { $whom }’s invitation
       *[no]
            { $whom_you ->
                [yes] { $by } withdrew your invitation
               *[no] { $by } withdrew { $whom }’s invitation
            }
    }

change-asked-to-join =
    { $you ->
        [yes] You asked to join
       *[no] { $who } asked to join
    }

change-let-in =
    { $by_you ->
        [yes] You let { $whom } in
       *[no]
            { $whom_you ->
                [yes] { $by } let you in
               *[no] { $by } let { $whom } in
            }
    }

change-no-longer-asks =
    { $you ->
        [yes] You no longer ask to join
       *[no] { $who } no longer asks to join
    }

change-declined-request =
    { $by_you ->
        [yes] You declined { $whom }’s request to join
       *[no]
            { $whom_you ->
                [yes] { $by } declined your request to join
               *[no] { $by } declined { $whom }’s request to join
            }
    }

# $who is the old name.
change-new-name =
    { $you ->
        [yes] You are now known as { $name }
       *[no] { $who } is now known as { $name }
    }

change-removed-name =
    { $you ->
        [yes] You removed your display name
       *[no] { $who } removed their display name
    }

change-removed-photo =
    { $you ->
        [yes] You removed your photo
       *[no] { $who } removed their photo
    }

change-changed-photo =
    { $you ->
        [yes] You changed your photo
       *[no] { $who } changed their photo
    }

change-stopped-sharing-location =
    { $you ->
        [yes] You stopped sharing your live location
       *[no] { $who } stopped sharing their live location
    }

change-encrypted = Messages are end-to-end encrypted

change-room-created =
    { $you ->
        [yes] You created the room
       *[no] { $who } created the room
    }

change-room-removed-name =
    { $you ->
        [yes] You removed the room name
       *[no] { $who } removed the room name
    }

change-room-renamed =
    { $you ->
        [yes] You renamed the room to “{ $name }”
       *[no] { $who } renamed the room to “{ $name }”
    }

change-room-changed-name =
    { $you ->
        [yes] You changed the room name
       *[no] { $who } changed the room name
    }

change-room-removed-topic =
    { $you ->
        [yes] You removed the topic
       *[no] { $who } removed the topic
    }

change-room-changed-topic =
    { $you ->
        [yes] You changed the topic
       *[no] { $who } changed the topic
    }

change-room-removed-photo =
    { $you ->
        [yes] You removed the room photo
       *[no] { $who } removed the room photo
    }

change-room-changed-photo =
    { $you ->
        [yes] You changed the room photo
       *[no] { $who } changed the room photo
    }

change-room-pinned =
    { $you ->
        [yes] You pinned a message
       *[no] { $who } pinned a message
    }

change-room-unpinned =
    { $you ->
        [yes] You unpinned a message
       *[no] { $who } unpinned a message
    }

change-room-changed-pins =
    { $you ->
        [yes] You changed the pinned messages
       *[no] { $who } changed the pinned messages
    }

change-room-changed-permissions =
    { $you ->
        [yes] You changed permissions
       *[no] { $who } changed permissions
    }

change-room-made-public =
    { $you ->
        [yes] You made the room public
       *[no] { $who } made the room public
    }

change-room-made-invite-only =
    { $you ->
        [yes] You made the room invite-only
       *[no] { $who } made the room invite-only
    }

change-room-let-ask =
    { $you ->
        [yes] You let people ask to join
       *[no] { $who } let people ask to join
    }

change-room-let-space-members =
    { $you ->
        [yes] You let members of the space join
       *[no] { $who } let members of the space join
    }

change-room-let-space-members-and-ask =
    { $you ->
        [yes] You let members of the space join and others ask to
       *[no] { $who } let members of the space join and others ask to
    }

change-room-changed-join-rule =
    { $you ->
        [yes] You changed who can join
       *[no] { $who } changed who can join
    }

change-room-history-to-members =
    { $you ->
        [yes] You made the history visible to all members
       *[no] { $who } made the history visible to all members
    }

change-room-history-since-invited =
    { $you ->
        [yes] You made new messages visible to members from when they were invited
       *[no] { $who } made new messages visible to members from when they were invited
    }

change-room-history-since-joined =
    { $you ->
        [yes] You made new messages visible to members from when they joined
       *[no] { $who } made new messages visible to members from when they joined
    }

change-room-history-to-anyone =
    { $you ->
        [yes] You made the history visible to anyone
       *[no] { $who } made the history visible to anyone
    }

change-room-changed-history =
    { $you ->
        [yes] You changed who can see the history
       *[no] { $who } changed who can see the history
    }

change-room-let-guests =
    { $you ->
        [yes] You let guests join
       *[no] { $who } let guests join
    }

change-room-stopped-guests =
    { $you ->
        [yes] You stopped guests from joining
       *[no] { $who } stopped guests from joining
    }

change-room-changed-guests =
    { $you ->
        [yes] You changed guest access
       *[no] { $who } changed guest access
    }

change-room-set-address =
    { $you ->
        [yes] You set the room address to { $address }
       *[no] { $who } set the room address to { $address }
    }

change-room-removed-address =
    { $you ->
        [yes] You removed the room address
       *[no] { $who } removed the room address
    }

change-room-changed-address =
    { $you ->
        [yes] You changed the room address
       *[no] { $who } changed the room address
    }

change-room-changed-servers =
    { $you ->
        [yes] You changed which servers may take part
       *[no] { $who } changed which servers may take part
    }

change-room-upgraded =
    { $you ->
        [yes] You upgraded the room
       *[no] { $who } upgraded the room
    }

change-room-invited-by-name =
    { $you ->
        [yes] You invited { $name }
       *[no] { $who } invited { $name }
    }

change-room-changed-invitation =
    { $you ->
        [yes] You changed an invitation
       *[no] { $who } changed an invitation
    }

change-room-removed-room-from-space =
    { $you ->
        [yes] You removed a room from the space
       *[no] { $who } removed a room from the space
    }

change-room-added-room-to-space =
    { $you ->
        [yes] You added a room to the space
       *[no] { $who } added a room to the space
    }

change-room-removed-from-space =
    { $you ->
        [yes] You removed the room from a space
       *[no] { $who } removed the room from a space
    }

change-room-added-to-space =
    { $you ->
        [yes] You added the room to a space
       *[no] { $who } added the room to a space
    }

change-room-changed-ban-list =
    { $you ->
        [yes] You changed a ban list rule
       *[no] { $who } changed a ban list rule
    }

change-room-changed-settings =
    { $you ->
        [yes] You changed the room settings
       *[no] { $who } changed the room settings
    }

## Warnings on messages in encrypted chats: a label, and what it means.

shield-sent-in-clear-detail = This message was sent unencrypted in an encrypted chat.
shield-mismatched-sender = Sender not confirmed
shield-mismatched-sender-detail = The session that sent this message doesn’t belong to the person shown as its sender.
shield-identity-changed = Sender’s identity changed
shield-identity-changed-detail = The sender was verified before, but their identity has changed since. Verify them again.
shield-unverified-identity = Sender not verified
shield-unverified-identity-detail = You haven’t verified the sender.
shield-unsigned-device = Unverified session
shield-unsigned-device-detail = The sender hasn’t verified the session they sent this from.
shield-unknown-device = Unknown session
shield-unknown-device-detail = This message was sent from a session that is unknown or deleted.
shield-from-backup = Authenticity not guaranteed
shield-from-backup-detail = This message’s key came from the key backup, which can’t confirm who sent it. Usual for messages sent before this session signed in.
# The label and its meaning, as a tooltip.
shield-tip = { $label }. { $detail }

## Why a verification stopped, under "Verification cancelled".

verify-reason-timed-out = It took too long. Start again when you’re both ready.
verify-reason-mismatch = Something didn’t match. Someone may be listening in: don’t trust this session until it is verified.
verify-reason-accepted-elsewhere = Another of your sessions answered the request.
verify-reason-failed = The other app sent something unexpected. Try again.

## Why this copy can't update itself, in the update dialog.

update-cannot-unknown = Couldn’t find where the app is installed ({ $error }).
update-cannot-not-installed = This copy isn’t an installed app.
update-cannot-not-moved = Move { -app-name } to the Applications folder to get updates.
update-cannot-read-only = { -app-name } can’t write to “{ $folder }”, where it is installed.

## Rooms in a space or room directory.

format-unnamed-room = Unnamed room

## A message from someone, in a line: the pinned bar, thread previews,
## search results and notifications.

sender-line = { $name }: { $text }

## A moment: a day ("Today", "March 3") and a time.

format-day-time = { $day } at { $time }
