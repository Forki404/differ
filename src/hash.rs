use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

const BUFFER_SIZE: usize = 64 * 1024;

/// Caches SHA-256 hashes for the duration of one command.
#[derive(Debug, Default)]
pub struct HashCache {
    cache: HashMap<PathBuf, Option<String>>,
}

impl HashCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Compute or fetch a streaming SHA-256 hash.
    pub fn hash_file(&mut self, path: &Path) -> Result<String> {
        let key = path.to_path_buf();
        if let Some(cached) = self.cache.get(&key) {
            return match cached {
                Some(hash) => Ok(hash.clone()),
                None => anyhow::bail!("failed to hash {}: previous read error", path.display()),
            };
        }
        match hash_file_uncached(path) {
            Ok(hash) => {
                self.cache.insert(key, Some(hash.clone()));
                Ok(hash)
            }
            Err(error) => {
                self.cache.insert(key, None);
                Err(error)
            }
        }
    }

    pub fn content_equal(&mut self, left: &Path, right: &Path) -> Result<bool> {
        Ok(self.hash_file(left)? == self.hash_file(right)?)
    }
}

pub fn hash_file_uncached(path: &Path) -> Result<String> {
    let file = File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let mut reader = BufReader::with_capacity(BUFFER_SIZE, file);
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; BUFFER_SIZE];
    loop {
        let read = reader
            .read(&mut buffer)
            .with_context(|| format!("cannot read {}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest.iter() {
        use std::fmt::Write as _;
        write!(&mut hex, "{byte:02x}").expect("writing to a String cannot fail");
    }
    Ok(hex)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_known_values_and_empty_file() {
        let root = std::env::temp_dir().join(format!("differ-hash-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let empty = root.join("empty");
        let hello = root.join("hello");
        std::fs::write(&empty, b"").unwrap();
        std::fs::write(&hello, b"hello").unwrap();

        assert_eq!(
            hash_file_uncached(&empty).unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hash_file_uncached(&hello).unwrap(),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );

        let mut cache = HashCache::new();
        assert_eq!(
            cache.hash_file(&hello).unwrap(),
            cache.hash_file(&hello).unwrap()
        );

        std::fs::remove_dir_all(&root).unwrap();
    }
}
