//! Authenticated, sequential tenant archives. No compression, paths or SQL.
pub mod restore;
pub mod snapshot;
use chrono::{DateTime, Utc};
use ring::{
    aead, hkdf,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
};
use uuid::Uuid;
use zeroize::Zeroizing;

const MAGIC: &[u8; 8] = b"WORMBK\0\x01";
const HEADER: usize = 8 + 32 + 32;
const TAG: usize = 16;
pub const MAX_BYTES: u64 = 8 << 30;
pub const MAX_RECORD: usize = 64 << 20;
pub const MAX_ROWS: u64 = 5_000_000;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("tenant recovery database operation failed")]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Gate(#[from] wormation_db::recovery::GateError),
    #[error("invalid or incompatible tenant archive")]
    Invalid,
    #[error("archive exceeds recovery limits")]
    Limit,
    #[error("matching recovery key required")]
    Key,
    #[error("archive I/O failed")]
    Io(#[from] std::io::Error),
}

type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub archive: Uuid,
    pub source: Uuid,
    pub slug: String,
    pub created: DateTime<Utc>,
    pub release: String,
    pub key_id: String,
    pub credential_keys: Vec<String>,
    pub entries: BTreeMap<String, Entry>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub count: u64,
    pub sha256: String,
}

#[derive(Default)]
struct Inventory(BTreeMap<String, (u64, Sha256)>);

impl Inventory {
    fn add(&mut self, name: &str, data: &[u8]) -> Result<()> {
        if name.is_empty()
            || name.len() > 128
            || !name
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        {
            return Err(Error::Invalid);
        }
        if self.0.len() >= 256 && !self.0.contains_key(name) {
            return Err(Error::Limit);
        }
        let (count, hash) = self.0.entry(name.to_owned()).or_default();
        *count += 1;
        hash.update((data.len() as u64).to_be_bytes());
        hash.update(data);
        Ok(())
    }

    fn finish(self) -> BTreeMap<String, Entry> {
        self.0
            .into_iter()
            .map(|(name, (count, hash))| {
                (
                    name,
                    Entry {
                        count,
                        sha256: hex::encode(hash.finalize()),
                    },
                )
            })
            .collect()
    }
}

// Each file has an independent HKDF subkey. The sequence number authenticates
// order, and the final encrypted manifest is mandatory even for empty tenants.
struct Stream {
    key: aead::LessSafeKey,
    header: [u8; HEADER],
    sequence: u64,
    bytes: u64,
    digest: Sha256,
    inventory: Inventory,
}

impl Stream {
    fn new(secret: &[u8; 32], header: [u8; HEADER]) -> Result<Self> {
        if &header[..8] != MAGIC {
            return Err(Error::Invalid);
        }
        if header[8..40] != Sha256::digest(secret)[..] {
            return Err(Error::Key);
        }
        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, &header[40..]);
        let prk = salt.extract(secret);
        let okm = prk
            .expand(&[MAGIC], &aead::AES_256_GCM)
            .map_err(|_| Error::Invalid)?;
        Ok(Self {
            key: aead::LessSafeKey::new(okm.into()),
            header,
            sequence: 0,
            bytes: HEADER as u64,
            digest: Sha256::new_with_prefix(header),
            inventory: Inventory::default(),
        })
    }

    fn next(&mut self, size: usize) -> Result<aead::Nonce> {
        if !(TAG + 1..=MAX_RECORD + TAG).contains(&size) || self.sequence > MAX_ROWS {
            return Err(Error::Limit);
        }
        self.bytes += 4 + size as u64;
        if self.bytes > MAX_BYTES {
            return Err(Error::Limit);
        }
        let mut nonce = [0; 12];
        nonce[4..].copy_from_slice(&self.sequence.to_be_bytes());
        self.sequence += 1;
        self.digest.update((size as u32).to_be_bytes());
        Ok(aead::Nonce::assume_unique_for_key(nonce))
    }
}

pub struct Archive<W> {
    output: W,
    stream: Stream,
}

impl<W: Write> Archive<W> {
    pub fn create(mut output: W, secret: &[u8; 32]) -> Result<Self> {
        let mut header = [0; HEADER];
        header[..8].copy_from_slice(MAGIC);
        header[8..40].copy_from_slice(&Sha256::digest(secret));
        SystemRandom::new()
            .fill(&mut header[40..])
            .map_err(|_| Error::Invalid)?;
        let stream = Stream::new(secret, header)?;
        output.write_all(&header)?;
        Ok(Self { output, stream })
    }

    fn frame(&mut self, name: &str, data: &[u8]) -> Result<()> {
        let size = 1 + name.len() + data.len() + TAG;
        let nonce = self.stream.next(size)?;
        let mut frame = Zeroizing::new(Vec::with_capacity(size));
        frame.push(name.len() as u8);
        frame.extend_from_slice(name.as_bytes());
        frame.extend_from_slice(data);
        self.stream
            .key
            .seal_in_place_append_tag(nonce, aead::Aad::from(self.stream.header), &mut *frame)
            .map_err(|_| Error::Invalid)?;
        self.stream.digest.update(&*frame);
        self.output.write_all(&(size as u32).to_be_bytes())?;
        self.output.write_all(&frame)?;
        Ok(())
    }

    pub fn row(&mut self, name: &str, data: &[u8]) -> Result<()> {
        self.stream.inventory.add(name, data)?;
        self.frame(name, data)
    }

    pub fn finish(mut self, mut manifest: Manifest) -> Result<(Manifest, [u8; 32])> {
        manifest.release = env!("CARGO_PKG_VERSION").into();
        manifest.key_id = hex::encode(&self.stream.header[8..40]);
        manifest.entries = std::mem::take(&mut self.stream.inventory).finish();
        self.frame(
            "",
            &serde_json::to_vec(&manifest).map_err(|_| Error::Invalid)?,
        )?;
        self.output.flush()?;
        Ok((manifest, self.stream.digest.finalize().into()))
    }
}

/// Consumers must stage rows transactionally until the final digest and
/// manifest have been checked. Never dispatch or commit from the visitor.
pub fn verify(
    mut input: impl Read,
    secret: &[u8; 32],
    mut visit: impl FnMut(&str, &[u8]) -> Result<()>,
) -> Result<(Manifest, [u8; 32])> {
    let mut header = [0; HEADER];
    input.read_exact(&mut header)?;
    let mut stream = Stream::new(secret, header)?;
    loop {
        let mut length = [0; 4];
        input.read_exact(&mut length)?;
        let size = u32::from_be_bytes(length) as usize;
        let nonce = stream.next(size)?;
        let mut frame = Zeroizing::new(vec![0; size]);
        input.read_exact(&mut frame)?;
        stream.digest.update(&*frame);
        let plain = stream
            .key
            .open_in_place(nonce, aead::Aad::from(header), &mut frame)
            .map_err(|_| Error::Invalid)?;
        let (name, data) = plain[1..]
            .split_at_checked(plain[0] as usize)
            .ok_or(Error::Invalid)?;
        if name.is_empty() {
            let manifest: Manifest = serde_json::from_slice(data).map_err(|_| Error::Invalid)?;
            if manifest.release != env!("CARGO_PKG_VERSION")
                || manifest.key_id != hex::encode(&header[8..40])
                || manifest.entries != stream.inventory.finish()
                || input.read(&mut [0])? != 0
            {
                return Err(Error::Invalid);
            }
            return Ok((manifest, stream.digest.finalize().into()));
        }
        let name = std::str::from_utf8(name).map_err(|_| Error::Invalid)?;
        stream.inventory.add(name, data)?;
        visit(name, data)?;
    }
}
