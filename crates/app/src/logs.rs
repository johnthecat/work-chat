//! The app's log, for bug reports: what the user did (core's activity.rs),
//! every warning and error, and panics, in a file that rotates.
//!
//! Nothing personal goes in. The code logs kinds, counts, sizes and IDs,
//! never message text, names or file names; and every line, to the file and
//! to the terminal, is scrubbed on its way out (`scrub`): Matrix IDs, hosts
//! and IP addresses become short pseudonyms, the same within a run so lines
//! can be matched up, unlinkable across runs; email addresses, tokens,
//! secrets, the home folder and quoted words (a message or a name in an
//! error) are cut.
//!
//! The file keeps this app's info lines and everyone's warnings and errors,
//! whatever RUST_LOG says: the SDK's debug lines carry message content.

use std::{
    fs::File,
    hash::BuildHasher as _,
    io::{IsTerminal as _, Write as _},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex, OnceLock, PoisonError},
};

use regex::{Captures, Regex};
use tracing_subscriber::{
    EnvFilter, Layer as _, fmt::MakeWriter, layer::SubscriberExt as _, util::SubscriberInitExt as _,
};

/// What the file keeps; the terminal shows the same unless RUST_LOG says
/// otherwise.
const FILTER: &str = "warn,tantivy=error,work_chat=info,work_chat_core=info,work_chat_mcp=info,action=info";

const NAME: &str = "work-chat";
/// A file is moved aside once it would grow past this.
const MAX_SIZE: u64 = 5 * 1024 * 1024;
/// How many files moved aside are kept: `work-chat.1.log` (the newest) to
/// `work-chat.4.log`.
const KEPT: usize = 4;

static FILE: OnceLock<LogFile> = OnceLock::new();

/// Start logging, to the file and to the terminal. Call first thing.
pub fn init() {
    let dir = work_chat_core::logs_dir();
    let file = dir.as_ref().ok().map(|dir| {
        FILE.get_or_init(|| LogFile::new(dir));
        tracing_subscriber::fmt::layer().with_ansi(false).with_writer(Sink::File).with_filter(EnvFilter::new(FILTER))
    });
    let terminal = tracing_subscriber::fmt::layer()
        .with_ansi(std::io::stderr().is_terminal())
        .with_writer(Sink::Terminal)
        .with_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(FILTER)));
    tracing_subscriber::registry().with(terminal).with(file).init();

    std::panic::set_hook(Box::new(|panic| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        tracing::error!("panic {panic}\n{backtrace}");
    }));

    if let Err(error) = dir {
        tracing::warn!("no log file: {error:#}");
    }
    tracing::info!(
        "{} {} on {} {}",
        crate::APP_NAME,
        crate::update::VERSION,
        std::env::consts::OS,
        std::env::consts::ARCH
    );
}

/// The file being written now.
pub fn path() -> Option<PathBuf> {
    FILE.get().map(|file| file.path(0))
}

/// Open the log in the system's viewer for it.
pub fn open() {
    tracing::info!(target: work_chat_core::activity::TARGET, "open the log");
    match path() {
        Some(path) => crate::external::open_file(&path),
        None => tracing::warn!("there is no log file to open"),
    }
}

/// Put the log file on the clipboard, to paste into a bug report or a
/// message. Elsewhere than on macOS, where gpui can't put files on the
/// clipboard, its text. False if there is no log to copy.
pub fn copy(cx: &mut gpui::App) -> bool {
    tracing::info!(target: work_chat_core::activity::TARGET, "copy the log");
    let Some(path) = path().filter(|path| path.exists()) else { return false };
    #[cfg(target_os = "macos")]
    {
        let _ = cx;
        copy_file(&path)
    }
    #[cfg(not(target_os = "macos"))]
    match std::fs::read(&path) {
        Ok(bytes) => {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::from_utf8_lossy_owned(bytes)));
            true
        }
        Err(error) => {
            tracing::warn!("could not read the log: {:?}", error.kind());
            false
        }
    }
}

#[cfg(target_os = "macos")]
fn copy_file(path: &Path) -> bool {
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{NSPasteboard, NSPasteboardWriting};
    use objc2_foundation::{NSArray, NSString, NSURL};

    let Some(path) = path.to_str() else { return false };
    let url = NSURL::fileURLWithPath(&NSString::from_str(path));
    let objects: objc2::rc::Retained<NSArray<ProtocolObject<dyn NSPasteboardWriting>>> =
        NSArray::from_retained_slice(&[ProtocolObject::from_retained(url)]);
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    pasteboard.writeObjects(&objects)
}

/// The log's files: written one at a time, moved aside when full.
struct LogFile {
    dir: PathBuf,
    /// The file open now and how big it is; opened on the first write.
    open: Mutex<Option<(File, u64)>>,
}

impl LogFile {
    fn new(dir: &Path) -> Self {
        Self { dir: dir.to_owned(), open: Mutex::new(None) }
    }

    /// The file being written (0), or one moved aside (1 is the newest).
    fn path(&self, index: usize) -> PathBuf {
        match index {
            0 => self.dir.join(format!("{NAME}.log")),
            index => self.dir.join(format!("{NAME}.{index}.log")),
        }
    }

    fn write(&self, bytes: &[u8]) {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        let full = |size: u64| size > 0 && size + bytes.len() as u64 > MAX_SIZE;
        if open.as_ref().is_some_and(|(_, size)| full(*size)) {
            *open = None;
            self.rotate();
        }
        if open.is_none() {
            *open = self.open_file().ok();
            if open.as_ref().is_some_and(|(_, size)| full(*size)) {
                *open = None;
                self.rotate();
                *open = self.open_file().ok();
            }
        }
        if let Some((file, size)) = open.as_mut()
            && file.write_all(bytes).is_ok()
        {
            *size += bytes.len() as u64;
        }
    }

    /// The current file, for appending; only this user can read it.
    fn open_file(&self) -> std::io::Result<(File, u64)> {
        let mut options = std::fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options.open(self.path(0))?;
        let size = file.metadata()?.len();
        Ok((file, size))
    }

    /// Move each file one down, dropping the oldest.
    fn rotate(&self) {
        for index in (0..KEPT).rev() {
            // A missing one is fine: the log is younger than that.
            let _ = std::fs::rename(self.path(index), self.path(index + 1));
        }
    }
}

/// Where a formatted line goes, scrubbed.
#[derive(Clone, Copy)]
enum Sink {
    File,
    Terminal,
}

impl<'a> MakeWriter<'a> for Sink {
    type Writer = Line;

    fn make_writer(&'a self) -> Line {
        Line { sink: *self, bytes: Vec::new() }
    }
}

/// One event's text, gathered whole and scrubbed when dropped.
struct Line {
    sink: Sink,
    bytes: Vec<u8>,
}

impl std::io::Write for Line {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        if self.bytes.is_empty() {
            return;
        }
        let text = scrub(&String::from_utf8_lossy(&self.bytes));
        match self.sink {
            Sink::File => {
                if let Some(file) = FILE.get() {
                    file.write(text.as_bytes());
                }
            }
            Sink::Terminal => {
                let _ = std::io::stderr().write_all(text.as_bytes());
            }
        }
    }
}

/// A short stand-in for `text`: the same for the same text within a run,
/// unrelated across runs (the key is random each launch).
fn pseudonym(text: &str) -> String {
    static KEY: LazyLock<std::hash::RandomState> = LazyLock::new(std::hash::RandomState::new);
    format!("{:06x}", KEY.hash_one(text) & 0xff_ffff)
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a valid pattern")
}

/// `line` without personal details (see the module's doc).
fn scrub(line: &str) -> String {
    static URL: LazyLock<Regex> =
        LazyLock::new(|| regex(r#"\b([a-zA-Z][a-zA-Z0-9+.\-]*)://([^/\s"'<>()\[\]]*)([^\s"'<>()\[\]]*)"#));
    static EMAIL: LazyLock<Regex> =
        LazyLock::new(|| regex(r"[A-Za-z0-9._%+\-]+@[A-Za-z0-9\-]+(?:\.[A-Za-z0-9\-]+)*\.[A-Za-z]{2,}"));
    // A user, room, alias or event, with its server: `@name:acme.com`.
    static MATRIX_ID: LazyLock<Regex> = LazyLock::new(|| {
        regex(r#"([@!#$])[^\s:'"<>,;()\[\]{}@!#$]+:[A-Za-z0-9\-]+(?:\.[A-Za-z0-9\-]+)*(?::[0-9]{1,5})?"#)
    });
    // Rooms and events whose IDs have no server, hashes of 43 characters.
    static OPAQUE_ID: LazyLock<Regex> = LazyLock::new(|| regex(r"([!$])[A-Za-z0-9_\-+/]{40,}"));
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| regex(r"\b(?:syt|syr|mat|mct|mas)_[A-Za-z0-9_\-]+"));
    static BEARER: LazyLock<Regex> = LazyLock::new(|| regex(r#"(?i)\bbearer\s+[^\s,;"']+"#));
    static SECRET: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r#"(?i)\b(access_token|refresh_token|token|password|passphrase|secret|recovery_key|code)(["']?\s*[=:]\s*["']?)[^\s&,;"')]+"#,
        )
    });
    // Fields of events that people wrote, as JSON in an error.
    static WRITTEN: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r#""(body|formatted_body|displayname|display_name|name|topic|filename|reason|question|text|alt)"\s*:\s*"(?:[^"\\]|\\.)*""#,
        )
    });
    // Anything else in quotes of more than one word: a message, a name.
    // Not the server's own error text (the SDK's `message: "…"`, JSON's
    // `"error": "…"`), which says what went wrong.
    static PROSE: LazyLock<Regex> = LazyLock::new(|| regex(r#"(message: |"error"\s*:\s*)?"((?:[^"\\]|\\.)*)""#));
    static IP: LazyLock<Regex> = LazyLock::new(|| regex(r"\b(?:[0-9]{1,3}\.){3}[0-9]{1,3}\b"));
    static BLOB: LazyLock<Regex> = LazyLock::new(|| regex(r"[A-Za-z0-9+_\-]{32,}={0,2}"));
    static HOME: LazyLock<Option<String>> = LazyLock::new(|| {
        dirs::home_dir().and_then(|home| home.to_str().map(str::to_owned)).filter(|home| home.len() > 1)
    });

    let mut line = match HOME.as_deref() {
        Some(home) => line.replace(home, "~"),
        None => line.to_owned(),
    };
    line = URL.replace_all(&line, |found: &Captures| scrub_url(&found[1], &found[2], &found[3])).into_owned();
    line = EMAIL.replace_all(&line, "<email>").into_owned();
    line =
        MATRIX_ID.replace_all(&line, |found: &Captures| format!("{}{}", &found[1], pseudonym(&found[0]))).into_owned();
    line =
        OPAQUE_ID.replace_all(&line, |found: &Captures| format!("{}{}", &found[1], pseudonym(&found[0]))).into_owned();
    line = TOKEN.replace_all(&line, "<token>").into_owned();
    line = BEARER.replace_all(&line, "Bearer <token>").into_owned();
    line = SECRET.replace_all(&line, "$1$2<secret>").into_owned();
    line = WRITTEN.replace_all(&line, r#""$1":"<…>""#).into_owned();
    line = PROSE
        .replace_all(&line, |found: &Captures| {
            match found.get(1).is_none() && found[2].split_whitespace().count() >= 2 {
                true => format!("\"<{} characters>\"", found[2].chars().count()),
                false => found[0].to_owned(),
            }
        })
        .into_owned();
    line = IP
        .replace_all(&line, |found: &Captures| match &found[0] {
            local @ ("127.0.0.1" | "0.0.0.0") => local.to_owned(),
            ip => format!("ip-{}", pseudonym(ip)),
        })
        .into_owned();
    // Keys, hashes and such: long, and with digits, unlike words and names
    // in code.
    BLOB.replace_all(&line, |found: &Captures| match found[0].bytes().any(|byte| byte.is_ascii_digit()) {
        true => "<…>".to_owned(),
        false => found[0].to_owned(),
    })
    .into_owned()
}

/// A web address, keeping what says which request it was: the scheme, the
/// host as a pseudonym (this computer's as is), and the path's plain words
/// (`_matrix`, `client`, `v3`, `sync`, `m.room.message`); IDs, names and the
/// query are cut.
fn scrub_url(scheme: &str, host: &str, rest: &str) -> String {
    let host = match host {
        "" => String::new(),
        // The home folder, cut already, in a `file://` address.
        "~" | "localhost" | "127.0.0.1" => host.to_owned(),
        _ if host.starts_with("localhost:") || host.starts_with("127.0.0.1:") => host.to_owned(),
        _ => format!("host-{}", pseudonym(host.rsplit('@').next().unwrap_or(host))),
    };
    let path = rest.split(['?', '#']).next().unwrap_or_default();
    let plain = |segment: &str| {
        segment.len() <= 32
            && (segment.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
                || (segment.starts_with("m.") && segment.bytes().all(|byte| byte.is_ascii_lowercase() || byte == b'.')))
    };
    let path: Vec<&str> =
        path.split('/').map(|segment| if segment.is_empty() || plain(segment) { segment } else { "…" }).collect();
    let cut = if rest.contains(['?', '#']) { "?…" } else { "" };
    format!("{scheme}://{host}{}{cut}", path.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrix_ids_become_pseudonyms() {
        let line = scrub("could not join !abcDEF:acme.com as @jane.doe:acme.com (#general:acme.com, $ev1:acme.com)");
        assert!(!line.contains("acme") && !line.contains("jane") && !line.contains("general"), "{line}");
        let same = scrub("@jane.doe:acme.com");
        assert!(line.contains(&same), "the same ID gets the same pseudonym: {line} / {same}");
        assert_ne!(scrub("@jane:acme.com"), scrub("@john:acme.com"));
        let opaque =
            scrub("event $Rqnc-F-dvnEYJTyHq_iKxU2bZ1CI92-kuZq3kHVMdEz in !Ab12345678901234567890123456789012345678901");
        assert!(!opaque.contains("Rqnc") && !opaque.contains("Ab1234"), "{opaque}");
    }

    #[test]
    fn addresses_and_secrets_are_cut() {
        let line = scrub(
            "error sending request for url (https://matrix.acme.com/_matrix/client/v3/rooms/%21abc%3Aacme.com/send/m.room.message/txn1?access_token=syt_abc): \
             mail jane@acme.com, from 10.1.2.3, Authorization: Bearer eyJhbGciOi, password=hunter2 token: \"abc123\"",
        );
        for personal in ["acme", "jane", "10.1.2.3", "eyJhbGciOi", "hunter2", "abc123", "syt_abc", "%21abc"] {
            assert!(!line.contains(personal), "{personal} in {line}");
        }
        assert!(line.contains("/_matrix/client/v3/rooms/…/send/m.room.message/txn1?…"), "{line}");
        assert_eq!(scrub("http://127.0.0.1:8123/mcp"), "http://127.0.0.1:8123/mcp");
    }

    #[test]
    fn written_text_is_cut() {
        let line = scrub(r#"bad event {"type":"m.room.message","content":{"body":"hi","displayname":"Jane"}}"#);
        assert_eq!(line, r#"bad event {"type":"m.room.message","content":{"body":"<…>","displayname":"<…>"}}"#);
        let line = scrub(r#"invalid type: string "meet me at the office at 5", expected u64; key "m.relates_to""#);
        assert_eq!(line, r#"invalid type: string "<26 characters>", expected u64; key "m.relates_to""#);
        // The server's words stay.
        for line in [
            r#"StandardErrorBody { kind: Unrecognized, message: "Unrecognized request" }"#,
            r#"{"errcode":"M_FORBIDDEN","error":"You are not invited to this room."}"#,
        ] {
            assert_eq!(scrub(line), line);
        }
    }

    #[test]
    fn the_home_folder_and_long_keys_are_cut() {
        let home = dirs::home_dir().unwrap();
        let line = scrub(&format!("reading {}/Documents/report.pdf", home.display()));
        assert_eq!(line, "reading ~/Documents/report.pdf");
        assert_eq!(scrub("key AbCdEf0123456789AbCdEf0123456789xyz"), "key <…>");
        // Code's long names stay: they carry no digits.
        let name = "matrix_sdk_base::sliding_sync::compute_heroes_and_room_name";
        assert_eq!(scrub(name), name);
    }

    #[test]
    fn plain_lines_stay_as_they_are() {
        let line = "2026-12-14T10:00:00.123Z  INFO action: send message: 12 characters, 0 mentions, reply false";
        assert_eq!(scrub(line), line);
    }

    #[test]
    fn files_rotate_and_old_ones_go() {
        let dir = std::env::temp_dir().join(format!("work-chat-log-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = LogFile::new(&dir);
        let line = vec![b'x'; 1024 * 1024];
        for _ in 0..(5 * (KEPT + 2)) {
            log.write(&line);
        }
        let sizes: Vec<_> =
            (0..=KEPT + 1).map(|index| std::fs::metadata(log.path(index)).map(|meta| meta.len()).ok()).collect();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(sizes[..=KEPT].iter().all(|size| size.is_some_and(|size| size <= MAX_SIZE)), "{sizes:?}");
        assert_eq!(sizes[KEPT + 1], None, "only {KEPT} old files are kept");
    }
}
