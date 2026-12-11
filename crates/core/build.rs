//! The update key: the public half of the project's minisign key, from
//! `packaging/update/minisign.pub`, built into the app (update.rs). A
//! `WORK_CHAT_UPDATE_KEY` set for the build wins (a fork's own key, tests).

fn main() {
    println!("cargo::rerun-if-env-changed=WORK_CHAT_UPDATE_KEY");
    // The folder, not the file: it may not exist yet, and cargo reruns
    // every build for a missing file.
    println!("cargo::rerun-if-changed=../../packaging/update");
    if std::env::var_os("WORK_CHAT_UPDATE_KEY").is_some() {
        return;
    }
    let Ok(file) = std::fs::read_to_string("../../packaging/update/minisign.pub") else { return };
    // The key is the last line; the first is minisign's comment.
    if let Some(key) =
        file.lines().map(str::trim).rfind(|line| !line.is_empty() && !line.starts_with("untrusted comment:"))
    {
        println!("cargo::rustc-env=WORK_CHAT_UPDATE_KEY={key}");
    }
}
