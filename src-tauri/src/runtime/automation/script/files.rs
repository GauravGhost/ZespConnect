//! Files a script run leaves behind: a rotating log and the persistent store.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

use serde_json::Value;

use crate::error::Result;
use crate::util::{ensure_dir, read_json, write_json};

const MAX_FILE_BYTES: u64 = 1_048_576;
/// Files kept besides the live one: `x.1` (newest) to `x.4` (oldest).
const ROTATED_FILES: u32 = 4;

/// An append-only text file that rotates once it reaches [`MAX_FILE_BYTES`], so disk use stays
/// bounded.
pub struct RotatingFile {
    path: PathBuf,
    file: File,
    size: u64,
}

impl RotatingFile {
    pub fn open(path: PathBuf) -> Result<Self> {
        if let Some(parent) = path.parent() {
            ensure_dir(parent.to_path_buf())?;
        }
        let (file, size) = Self::open_for_append(&path)?;
        Ok(Self { path, file, size })
    }

    pub fn append_line(&mut self, line: &str) -> Result<()> {
        if self.size >= MAX_FILE_BYTES {
            self.rotate()?;
        }
        writeln!(self.file, "{line}")?;
        self.size += line.len() as u64 + 1;
        Ok(())
    }

    fn rotate(&mut self) -> Result<()> {
        let oldest = self.rotated_path(ROTATED_FILES);
        if oldest.exists() {
            std::fs::remove_file(oldest)?;
        }
        for index in (1..ROTATED_FILES).rev() {
            let from = self.rotated_path(index);
            if from.exists() {
                std::fs::rename(from, self.rotated_path(index + 1))?;
            }
        }
        std::fs::rename(&self.path, self.rotated_path(1))?;
        (self.file, self.size) = Self::open_for_append(&self.path)?;
        Ok(())
    }

    fn rotated_path(&self, index: u32) -> PathBuf {
        let mut name = self.path.clone().into_os_string();
        name.push(format!(".{index}"));
        PathBuf::from(name)
    }

    fn open_for_append(path: &PathBuf) -> Result<(File, u64)> {
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        let size = file.metadata()?.len();
        Ok((file, size))
    }
}

/// A script's persistent key-value state, written to disk after every change.
pub struct Store {
    path: PathBuf,
    values: HashMap<String, Value>,
}

impl Store {
    /// A missing file is an empty store.
    pub fn open(path: PathBuf) -> Result<Self> {
        let values = read_json(&path)?.unwrap_or_default();
        Ok(Self { path, values })
    }

    pub fn get(&self, key: &str) -> Option<Value> {
        self.values.get(key).cloned()
    }

    pub fn set(&mut self, key: &str, value: Value) -> Result<()> {
        self.values.insert(key.to_string(), value);
        write_json(&self.path, &self.values)
    }

    pub fn clear(&mut self) -> Result<()> {
        self.values.clear();
        match std::fs::remove_file(&self.path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir() -> PathBuf {
        std::env::temp_dir().join(format!("zesp-script-files-{}", uuid::Uuid::new_v4()))
    }

    #[test]
    fn rotates_at_one_megabyte_and_keeps_five_files() {
        let dir = temp_dir();
        let path = dir.join("run.log");
        let mut log = RotatingFile::open(path.clone()).unwrap();
        let line = "x".repeat(1023);

        for _ in 0..(6 * 1024) {
            log.append_line(&line).unwrap();
        }

        assert!(path.exists());
        for index in 1..=4 {
            assert!(
                dir.join(format!("run.log.{index}")).exists(),
                "run.log.{index}"
            );
        }
        assert!(!dir.join("run.log.5").exists());
        assert!(std::fs::metadata(&path).unwrap().len() <= MAX_FILE_BYTES + 1024);
    }

    #[test]
    fn appends_lines_in_order_across_reopen() {
        let path = temp_dir().join("run.log");
        RotatingFile::open(path.clone())
            .unwrap()
            .append_line("one")
            .unwrap();
        RotatingFile::open(path.clone())
            .unwrap()
            .append_line("two")
            .unwrap();

        assert_eq!(std::fs::read_to_string(path).unwrap(), "one\ntwo\n");
    }

    #[test]
    fn store_survives_reopen() {
        let path = temp_dir().join("state.json");
        let mut store = Store::open(path.clone()).unwrap();
        assert_eq!(store.get("done"), None);

        store.set("done", json!(7)).unwrap();

        assert_eq!(Store::open(path).unwrap().get("done"), Some(json!(7)));
    }

    #[test]
    fn clear_removes_state() {
        let path = temp_dir().join("state.json");
        let mut store = Store::open(path.clone()).unwrap();
        store.set("done", json!(7)).unwrap();

        store.clear().unwrap();

        assert!(!path.exists());
        assert_eq!(store.get("done"), None);
        assert_eq!(Store::open(path).unwrap().get("done"), None);
    }

    #[test]
    fn clearing_an_empty_store_is_fine() {
        let mut store = Store::open(temp_dir().join("state.json")).unwrap();
        store.clear().unwrap();
    }
}
