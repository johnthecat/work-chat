//! The messages kept on this computer: the SDK's event cache (encrypted with
//! the store passphrase) and the search index built from it (encrypted too).
//! Both fill as chats are read and as the search backfill pages through the
//! last three months; neither has a size limit in the SDK.

use std::path::Path;

use anyhow::Result;
use matrix_sdk::Client;
use matrix_sdk_base::cross_process_lock::MappedCrossProcessLockState;

use crate::Session;

impl Session {
    /// How much room the kept messages and their search index take on disk,
    /// in bytes.
    pub async fn message_cache_size(&self) -> Result<u64> {
        message_cache_size(self.client(), self.search_index_dir()).await
    }

    /// Forget every kept message and empty the search index. Open chats
    /// load their messages again from the server; search finds them again
    /// once the backfill has indexed them anew (from the next start).
    pub async fn clear_message_cache(&self) -> Result<()> {
        clear_message_cache(self.client()).await
    }
}

async fn message_cache_size(client: &Client, search_index: &Path) -> Result<u64> {
    let events = match client.event_cache_store().lock().await? {
        MappedCrossProcessLockState::Clean(store) | MappedCrossProcessLockState::Dirty(store) => {
            store.get_size().await?.unwrap_or_default() as u64
        }
    };
    let dir = search_index.to_owned();
    let index = tokio::task::spawn_blocking(move || dir_size(&dir)).await??;
    Ok(events + index)
}

async fn clear_message_cache(client: &Client) -> Result<()> {
    if let Some(cache) = client.event_cache() {
        cache.clear_all_rooms().await?;
    }
    client.search_index().clear().await?;
    match client.event_cache_store().lock().await? {
        // Deleted rows only free pages; compacting gives the room back. It
        // needs some free disk space itself, so on a full disk it can fail:
        // the messages are gone all the same, and the next start gives back
        // what it can.
        MappedCrossProcessLockState::Clean(store) | MappedCrossProcessLockState::Dirty(store) => {
            if let Err(error) = store.optimize().await {
                tracing::warn!("could not compact the message store: {error}");
            }
        }
    }
    Ok(())
}

/// The size of the files under `dir`, none when it doesn't exist.
fn dir_size(dir: &Path) -> std::io::Result<u64> {
    let entries = match std::fs::read_dir(dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        entries => entries?,
    };
    let mut size = 0;
    for entry in entries {
        let entry = entry?;
        let metadata = entry.metadata()?;
        size += if metadata.is_dir() { dir_size(&entry.path())? } else { metadata.len() };
    }
    Ok(size)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use matrix_sdk::{
        Client, Room,
        ruma::{EventId, RoomId, room_id, user_id},
        search_index::SearchIndexStoreKind,
        test_utils::mocks::MatrixMockServer,
    };
    use matrix_sdk_base::cross_process_lock::MappedCrossProcessLockState;
    use matrix_sdk_test::{JoinedRoomBuilder, event_factory::EventFactory};

    use super::{clear_message_cache, message_cache_size};

    async fn found(room: &Room) -> usize {
        room.search("+deployment", 10, None).await.unwrap().events.len()
    }

    /// Whether the message store holds this event.
    async fn stored(client: &Client, room_id: &RoomId, event_id: &EventId) -> bool {
        match client.event_cache_store().lock().await.unwrap() {
            MappedCrossProcessLockState::Clean(store) | MappedCrossProcessLockState::Dirty(store) => {
                store.find_event(room_id, event_id).await.unwrap().is_some()
            }
        }
    }

    /// Whether the on-disk search index works here. On Windows it doesn't:
    /// matrix-sdk-search 0.21 keeps each room's index in a folder named after
    /// the room ID, and the colon every room ID has is not allowed in a
    /// Windows folder name, so nothing is ever indexed (and search finds
    /// nothing). Remove this once the SDK names those folders safely.
    const SEARCH_INDEX_WORKS: bool = !cfg!(windows);

    /// The messages are indexed in the background after the sync, sooner on
    /// some machines than others.
    async fn indexed(room: &Room) -> usize {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let found = found(room).await;
            if found > 0 || tokio::time::Instant::now() >= deadline {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    #[tokio::test]
    async fn clearing_the_kept_messages_empties_them_and_their_index() {
        let dir = std::env::temp_dir().join(format!("work-chat-messages-test-{}", std::process::id()));
        let (store, index) = (dir.join("store"), dir.join("search-index"));
        let server = MatrixMockServer::new().await;
        let client = server
            .client_builder()
            .on_builder({
                let index = index.clone();
                move |b| {
                    b.sqlite_store(store, None)
                        .search_index_store(SearchIndexStoreKind::EncryptedDirectory(index, "secret".to_owned()))
                }
            })
            .build()
            .await;
        let room_id = room_id!("!room:localhost");
        server.sync_joined_room(&client, room_id).await;
        let f = EventFactory::new().room(room_id).sender(user_id!("@alice:localhost"));
        let body = format!("The deployment finished at noon {}", "with a long note ".repeat(200));
        let id = |n: u32| EventId::parse(format!("$m{n}")).unwrap();
        let mut timeline = JoinedRoomBuilder::new(room_id);
        for n in 0..200 {
            timeline = timeline.add_timeline_event(f.text_msg(&body).event_id(id(n)));
        }
        server.sync_room(&client, timeline).await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        while !stored(&client, room_id, &id(199)).await {
            assert!(tokio::time::Instant::now() < deadline, "the synced messages were never stored");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let room = client.get_room(room_id).unwrap();
        if SEARCH_INDEX_WORKS {
            assert_eq!(indexed(&room).await, 10);
        }
        let full = message_cache_size(&client, &index).await.unwrap();
        assert!(full >= 200 * body.len() as u64, "{full} bytes kept");

        clear_message_cache(&client).await.unwrap();

        assert!(!stored(&client, room_id, &id(7)).await);
        if SEARCH_INDEX_WORKS {
            assert_eq!(found(&room).await, 0);
        }
        let cleared = message_cache_size(&client, &index).await.unwrap();
        assert!(cleared < full / 4, "{full} bytes before, {cleared} after");
        std::fs::remove_dir_all(dir).ok();
    }
}
