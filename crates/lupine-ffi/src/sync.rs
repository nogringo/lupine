//! The app's side: keeping the local database up to date with the relays,
//! and sending what the File Provider extension wrote.

use std::sync::Arc;

use lupine_core::account;
use lupine_core::drive::DriveKeys;
use lupine_core::lists;
use lupine_core::session::{DriveSession, Followed};
use lupine_core::store::Store;
use tokio::sync::{Mutex, Notify};

use crate::CoreError;
use crate::local::LocalDrive;
use crate::reader::Cancellation;

#[uniffi::export(callback_interface)]
pub trait SyncObserver: Send + Sync {
    fn syncing(&self);
    /// `failed` holds each relay that could not be synced, with the reason.
    fn synced(&self, failed: Vec<String>);
    /// A compaction deleted `wraps` wraps from the relays.
    fn compacted(&self, wraps: u64);
    /// Another device changed the drive's relays or servers: open the drive
    /// again.
    fn lists_changed(&self);
    /// The File Provider extension should enumerate changes.
    fn items_changed(&self);
    /// A key rotation made elsewhere retired the drive key: following
    /// stopped, and the drive needs the user's key, or a new recovery key,
    /// to open again.
    fn retired(&self);
}

#[derive(uniffi::Object)]
pub struct DriveSync {
    session: Mutex<DriveSession>,
    store: Arc<Store>,
    keys: DriveKeys,
    stop: Cancellation,
    written: Notify,
}

#[uniffi::export(async_runtime = "tokio")]
pub async fn open_drive_sync(
    drive: Arc<LocalDrive>,
    secret: String,
) -> Result<Arc<DriveSync>, CoreError> {
    let session = DriveSession::open(Arc::clone(&drive.store), drive.keys(&secret)?).await?;
    Ok(Arc::new(DriveSync {
        session: Mutex::new(session),
        store: Arc::clone(&drive.store),
        keys: drive.keys(&secret)?,
        stop: Cancellation::default(),
        written: Notify::new(),
    }))
}

#[uniffi::export(async_runtime = "tokio")]
impl DriveSync {
    /// Keeps the local database up to date until [`stop`](Self::stop).
    pub async fn run(&self, observer: Box<dyn SyncObserver>) -> Result<(), CoreError> {
        let mut session = self.session.lock().await;
        let followed = session
            .follow(self.stop.cancelled(), &self.written, |event| match event {
                Followed::Syncing => observer.syncing(),
                Followed::Synced(report) => observer.synced(
                    report
                        .failed
                        .iter()
                        .map(|(relay, e)| format!("{relay}: {e}"))
                        .collect(),
                ),
                Followed::Compacted(wraps) => observer.compacted(wraps as u64),
                Followed::ListsChanged => observer.lists_changed(),
                Followed::ItemsChanged => observer.items_changed(),
                Followed::Retired => observer.retired(),
            })
            .await;
        session.shutdown().await;
        Ok(followed?)
    }

    pub fn stop(&self) {
        self.stop.cancel();
    }

    /// Republishes the descriptor this device signed in with, and the drive's
    /// lists, to the relays that lack them. Returns how many took one.
    pub async fn keep_descriptor(&self) -> Result<u32, CoreError> {
        let descriptor = account::keep_descriptor(&self.store, &self.keys).await?;
        let lists = lists::keep(&self.store, &self.keys).await?;
        Ok((descriptor + lists) as u32)
    }

    /// The File Provider extension wrote to the local database: take it in
    /// and send it.
    pub fn written(&self) {
        self.written.notify_one();
    }
}
