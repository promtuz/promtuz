//! Seals core's key material with a key held by the system's key store.

use std::fs::File;
use std::io::Write as _;
use std::path::Path;

use anyhow::Context as _;
use anyhow::Result;
use anyhow::bail;
use chacha20poly1305::KeyInit;
use chacha20poly1305::XChaCha20Poly1305;
use chacha20poly1305::XNonce;
use chacha20poly1305::aead::Aead;
use gpui::AsyncApp;
use pz::platform::CoreError;
use pz::platform::SecureStore;
use zeroize::Zeroizing;

use crate::ID;
use crate::erase;

const NONCE: usize = 24;

pub struct Secrets {
    cipher: XChaCha20Poly1305,
    pub database_key: Zeroizing<[u8; 32]>,
}

impl Secrets {
    /// Only an empty `dir` may get a new key. With data already there, a new one could never open it.
    pub async fn load(dir: &Path, cx: &AsyncApp) -> Result<Self> {
        erase::forget_key(dir, cx).await?;
        let empty = !dir.join("identity.db").try_exists()?;
        // Every rebuild is a new program to macOS, which would ask for the login password each time.
        if cfg!(debug_assertions) {
            return Self::from_file(&dir.join("dev-key"), empty);
        }
        let saved = cx.update(|cx| cx.read_credentials(ID)).await;
        match saved.context("The system's key store couldn't be opened")? {
            Some((_, saved)) => cx.background_executor().spawn(async move { Self::unwrap(&saved) }).await,
            None if empty => {
                let (secrets, saved) = cx.background_executor().spawn(async { Self::create() }).await?;
                let written = cx.update(|cx| platform::save_key(ID, &saved, cx)).await;
                if !written.context("The system's key store couldn't save a key")? {
                    bail!("Another copy of Promtuz was starting. Open it again");
                }
                Ok(secrets)
            },
            None => bail!(LOST),
        }
    }

    fn from_file(path: &Path, empty: bool) -> Result<Self> {
        if path.try_exists()? {
            return Self::unwrap(&std::fs::read(path)?);
        }
        if !empty {
            bail!(LOST);
        }
        let (secrets, saved) = Self::create()?;
        let part = path.with_extension("part");
        let mut file = File::create(&part)?;
        file.write_all(&saved)?;
        file.sync_all()?;
        std::fs::rename(part, path)?;
        Ok(secrets)
    }

    /// A new key, and the form to save: sealed by the machine's security chip when it has one.
    fn create() -> Result<(Self, Vec<u8>)> {
        let key = Zeroizing::new(rand::random::<[u8; 32]>());
        let saved = match platform::hardware_seal(&*key)? {
            Some(sealed) => [&[CHIP], &*sealed].concat(),
            None => [&[PLAIN], &key[..]].concat(),
        };
        // Proves the saved form opens before anything is sealed with it.
        Ok((Self::unwrap(&saved)?, saved))
    }

    fn unwrap(saved: &[u8]) -> Result<Self> {
        let key = Zeroizing::new(match saved {
            [CHIP, sealed @ ..] => platform::hardware_open(sealed)
                .ok()
                .flatten()
                .context("This computer's security chip can't open the saved key")?,
            [PLAIN, key @ ..] => key.to_vec(),
            _ => bail!("The saved key is damaged"),
        });
        Ok(Self {
            cipher: XChaCha20Poly1305::new_from_slice(&key).context("The saved key is damaged")?,
            database_key: blake3::derive_key("com.promtuz.Desktop databases 2026-12", &key).into(),
        })
    }
}

const PLAIN: u8 = 0;
const CHIP: u8 = 1;

const LOST: &str = "The key that opens your chats is missing from the system's key store";

impl SecureStore for Secrets {
    fn seal(&self, plaintext: Vec<u8>) -> Result<Vec<u8>, CoreError> {
        let nonce: [u8; NONCE] = rand::random();
        let sealed = self.cipher.encrypt(&XNonce::from(nonce), &*plaintext);
        let sealed = sealed.map_err(|_| anyhow::anyhow!("seal failed"))?;
        Ok([&nonce[..], &sealed].concat())
    }

    fn open(&self, ciphertext: Vec<u8>) -> Result<Vec<u8>, CoreError> {
        let (nonce, sealed) =
            ciphertext.split_first_chunk::<NONCE>().context("sealed value is too short")?;
        let plain = self.cipher.decrypt(&XNonce::from(*nonce), sealed);
        Ok(plain.map_err(|_| anyhow::anyhow!("sealed with another key"))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_key_blocks_restart_until_confirmed_erasure() {
        let dir = std::env::temp_dir().join(format!("promtuz-damaged-{}", rand::random::<u64>()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("dev-key");
        std::fs::write(&path, [PLAIN, 0]).unwrap();
        std::fs::write(dir.join("identity.db"), "account").unwrap();
        erase::finish(&dir).unwrap();
        assert!(Secrets::from_file(&path, false).is_err());
        assert!(dir.join("identity.db").exists());
        std::fs::write(dir.join("erase"), "").unwrap();
        erase::finish(&dir).unwrap();
        assert!(!dir.join("identity.db").exists() && !path.exists());
        let saved = Secrets::from_file(&path, true).unwrap().seal(b"test".to_vec()).unwrap();
        assert_eq!(Secrets::from_file(&path, false).unwrap().open(saved).unwrap(), b"test");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_missing_key_is_never_replaced() {
        let path = std::env::temp_dir().join(format!("promtuz-key-{}", rand::random::<u64>()));
        assert!(Secrets::from_file(&path, false).is_err());
        assert!(!path.exists());

        let sealed = Secrets::from_file(&path, true).unwrap().seal(b"secret".to_vec()).unwrap();
        let again = Secrets::from_file(&path, false).unwrap();
        assert_eq!(again.open(sealed.clone()).unwrap(), b"secret");

        std::fs::remove_file(&path).unwrap();
        assert!(Secrets::from_file(&path, true).unwrap().open(sealed).is_err());
        std::fs::remove_file(&path).unwrap();
    }
}
