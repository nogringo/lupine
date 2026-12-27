//! Signing in: the user's key opens a drive or creates one, then this
//! device keeps only the drive's keys.

use std::sync::{Arc, Mutex};

use lupine_core::account::{Account, Discovery};
use lupine_core::descriptor::FoundDrive;
use lupine_core::identity::{NOSTR_CONNECT_RELAYS, OpenUrl, UserKey};
use lupine_core::rotation;
use lupine_core::store::{DescriptorRecord, DriveRecord};
use nostr::nips::nip19::ToBech32;
use nostr::types::RelayUrl;

use crate::CoreError;
use crate::local::{ImportedDrive, LocalDrive, set_up};
use crate::reader::Cancellation;

#[uniffi::export(callback_interface)]
pub trait SignerApproval: Send + Sync {
    /// The remote signer asks the user to approve Lupine on this page.
    fn open_url(&self, url: String);
}

fn opener(approval: Box<dyn SignerApproval>) -> OpenUrl {
    let approval: Arc<dyn SignerApproval> = Arc::from(approval);
    Arc::new(move |url| approval.open_url(url.to_string()))
}

#[derive(Debug, uniffi::Record)]
pub struct RemoteDrive {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Default, uniffi::Record)]
pub struct DriveLists {
    pub relays: Vec<String>,
    pub servers: Vec<String>,
}

/// The user, signed in until [`close`](Self::close).
#[derive(uniffi::Object)]
pub struct SignIn {
    account: Account<UserKey>,
    found: tokio::sync::Mutex<Vec<FoundDrive>>,
}

/// Signs in with an nsec or a `bunker://` link, whose signer may wait for
/// the user until `cancellation`.
#[uniffi::export(async_runtime = "tokio")]
pub async fn sign_in(
    key: String,
    approval: Box<dyn SignerApproval>,
    cancellation: Arc<Cancellation>,
) -> Result<Arc<SignIn>, CoreError> {
    SignIn::new(UserKey::parse(&key, Some(opener(approval)))?, &cancellation).await
}

/// A `nostrconnect://` link for a signer app to scan or open.
#[derive(uniffi::Object)]
pub struct SignerPairing {
    link: String,
    key: Mutex<Option<UserKey>>,
    cancel: Cancellation,
}

#[uniffi::export]
pub fn pair_signer(approval: Box<dyn SignerApproval>) -> Result<Arc<SignerPairing>, CoreError> {
    let relays = NOSTR_CONNECT_RELAYS
        .iter()
        .map(|url| RelayUrl::parse(url).expect("a valid relay URL"))
        .collect();
    let (link, key) = UserKey::pair(relays, Some(opener(approval)))?;
    Ok(Arc::new(SignerPairing {
        link,
        key: Mutex::new(Some(key)),
        cancel: Cancellation::default(),
    }))
}

#[uniffi::export(async_runtime = "tokio")]
impl SignerPairing {
    pub fn link(&self) -> String {
        self.link.clone()
    }

    /// Waits for the user to accept in the signer, then signs in. Once
    /// only, until [`cancel`](Self::cancel).
    pub async fn accepted(&self) -> Result<Arc<SignIn>, CoreError> {
        let key = self
            .key
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .ok_or(CoreError::Cancelled)?;
        SignIn::new(key, &self.cancel).await
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
    }
}

impl SignIn {
    pub(crate) fn account(&self) -> &Account<UserKey> {
        &self.account
    }

    async fn new(key: UserKey, cancellation: &Cancellation) -> Result<Arc<Self>, CoreError> {
        let key = Arc::new(key);
        let discovery = Discovery::default();
        let signed_in = tokio::select! {
            () = cancellation.cancelled() => Err(CoreError::Cancelled),
            account = Account::sign_in(Arc::clone(&key), &discovery) => {
                account.map_err(CoreError::from)
            }
        };
        match signed_in {
            Ok(account) => Ok(Arc::new(Self {
                account,
                found: tokio::sync::Mutex::default(),
            })),
            Err(e) => {
                key.shutdown().await;
                Err(e)
            }
        }
    }

    async fn set_up(
        &self,
        path: &str,
        found: &FoundDrive,
        lists: lupine_core::account::DriveLists,
        current: Option<&str>,
    ) -> Result<ImportedDrive, CoreError> {
        let descriptor = &found.descriptor;
        let record = DriveRecord {
            id: descriptor.id,
            pubkey: descriptor.keys().public_key(),
            epoch: descriptor.epoch,
            relays: lists.relays,
            servers: lists.servers,
        };
        let kept = DescriptorRecord {
            event: found.event.clone(),
            name: descriptor.name.clone(),
            user_relays: self.account.relays().urls().to_vec(),
        };
        let keys = descriptor.keys();
        set_up(path, &record, Some(&kept), &keys, current).await?;
        Ok(ImportedDrive {
            id: descriptor.id.to_hex(),
            secret: descriptor.secret.to_secret_hex(),
            recovery_key: descriptor.recovery_key(&record.relays).encode(),
        })
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl SignIn {
    /// The user's npub.
    pub fn user(&self) -> String {
        npub(&self.account.public_key())
    }

    pub fn uses_remote_signer(&self) -> bool {
        self.account.signer().is_remote()
    }

    /// The user's drives, by name.
    pub async fn drives(&self) -> Result<Vec<RemoteDrive>, CoreError> {
        let found = self.account.drives().await?;
        let drives = found
            .iter()
            .map(|drive| RemoteDrive {
                id: drive.descriptor.id.to_hex(),
                name: drive.descriptor.name.clone(),
            })
            .collect();
        *self.found.lock().await = found;
        Ok(drives)
    }

    /// The user's own inbox relays and Blossom servers, to suggest for a
    /// new drive. Empty when the user lists none.
    pub async fn suggested_lists(&self) -> DriveLists {
        let lists = self.account.suggestions().await.unwrap_or_default();
        DriveLists {
            relays: lists.relays.iter().map(ToString::to_string).collect(),
            servers: lists.servers,
        }
    }

    /// Sets up the database at `path` for drive `id` of [`drives`](Self::drives).
    /// `current` is the secret the database is on, which a key rotation
    /// made elsewhere needs to keep what only this device holds.
    pub async fn open_drive(
        &self,
        path: String,
        id: String,
        current: Option<String>,
    ) -> Result<ImportedDrive, CoreError> {
        let found = self
            .found
            .lock()
            .await
            .iter()
            .find(|drive| drive.descriptor.id.to_hex() == id)
            .cloned()
            .ok_or(CoreError::NoSuchItem)?;
        let lists = self.account.open(&found).await?;
        self.set_up(&path, &found, lists, current.as_deref()).await
    }

    /// Creates a drive and sets up the database at `path` for it. Relay and
    /// server addresses may leave out their scheme.
    pub async fn create_drive(
        &self,
        path: String,
        name: String,
        relays: Vec<String>,
        servers: Vec<String>,
    ) -> Result<ImportedDrive, CoreError> {
        let (relays, servers) = (relay_urls(&relays)?, server_urls(&servers));
        let name = match name.trim() {
            "" => "Lupine",
            name => name,
        };
        let (found, lists) = self.account.create_drive(name, &relays, &servers).await?;
        self.set_up(&path, &found, lists, None).await
    }

    /// Starts a key rotation of `drive`, whose secret is `secret`: signs
    /// the new key's descriptor. Returns the new secret, to keep before
    /// [`rotate_drive_key`](crate::rotation::rotate_drive_key). Nothing is
    /// started when cancelled.
    pub async fn prepare_rotation(
        &self,
        drive: Arc<LocalDrive>,
        secret: String,
        cancellation: Arc<Cancellation>,
    ) -> Result<String, CoreError> {
        let keys = drive.keys(&secret)?;
        let next = tokio::select! {
            () = cancellation.cancelled() => return Err(CoreError::Cancelled),
            next = rotation::prepare(&drive.store, &keys, &self.account) => next?,
        };
        Ok(next.to_secret_hex())
    }

    /// Ends the requests that wait for the signer.
    pub async fn close(&self) {
        self.account.shutdown().await;
        self.account.signer().shutdown().await;
    }
}

/// Addresses typed one per line, which may leave out their scheme.
pub(crate) fn relay_urls(relays: &[String]) -> Result<Vec<RelayUrl>, CoreError> {
    relays
        .iter()
        .filter_map(|url| with_scheme(url, "wss://"))
        .map(|url| {
            RelayUrl::parse(&url).map_err(|_| CoreError::Check(format!("invalid relay: {url}")))
        })
        .collect()
}

pub(crate) fn server_urls(servers: &[String]) -> Vec<String> {
    servers
        .iter()
        .filter_map(|url| with_scheme(url, "https://"))
        .collect()
}

fn with_scheme(url: &str, scheme: &str) -> Option<String> {
    match url.trim() {
        "" => None,
        url if url.contains("://") => Some(url.to_owned()),
        url => Some(format!("{scheme}{url}")),
    }
}

pub(crate) fn npub(key: &nostr::key::PublicKey) -> String {
    key.to_bech32().expect("a public key encodes")
}
