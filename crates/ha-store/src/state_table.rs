// @evolution:slow-bedrock
//! Unified strongly-typed JSON state table backed by `ha-store` per-path locking and atomic writes.
//! Eliminates scattered `std::fs::{read_to_string, write}` + `serde_json` + ad-hoc lock boilerplate
//! across `ha-runtime` sidecar state files.

use std::marker::PhantomData;
use std::path::{Path, PathBuf};

/// Strongly-typed handle to a single JSON state document on disk.
pub struct TypedStateTable<T> {
    path: PathBuf,
    _marker: PhantomData<fn() -> T>,
}

impl<T> std::fmt::Debug for TypedStateTable<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TypedStateTable")
            .field("path", &self.path)
            .finish()
    }
}

impl<T> Clone for TypedStateTable<T> {
    fn clone(&self) -> Self {
        Self::new(self.path.clone())
    }
}

impl<T> TypedStateTable<T> {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            _marker: PhantomData,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl<T: serde::de::DeserializeOwned> TypedStateTable<T> {
    /// Reads and deserializes the JSON document, returning `Ok(None)` when missing.
    pub fn read_optional(&self) -> Result<Option<T>, String> {
        crate::document::read_json_document(&self.path)
            .map_err(|e| format!("read {}: {e}", self.path.display()))
    }
}

impl<T: serde::de::DeserializeOwned + Default> TypedStateTable<T> {
    /// Reads and deserializes the JSON document, returning `T::default()` when missing.
    pub fn read_or_default(&self) -> Result<T, String> {
        Ok(self.read_optional()?.unwrap_or_default())
    }
}

impl<T: serde::Serialize> TypedStateTable<T> {
    /// Atomically serializes and persists `value` under the per-path lock.
    pub fn write(&self, value: &T) -> Result<(), String> {
        crate::document::write_json_document(&self.path, value)
            .map_err(|e| format!("write {}: {e}", self.path.display()))
    }
}

impl<T: serde::Serialize + serde::de::DeserializeOwned + Default> TypedStateTable<T> {
    /// Atomically reads (or defaults when missing), mutates, and persists the document
    /// under a single per-path lock to prevent concurrent lost updates.
    pub fn update<R>(&self, f: impl FnOnce(&mut T) -> Result<R, String>) -> Result<R, String> {
        crate::document::with_path_lock(&self.path, || {
            let mut state = crate::document::read_json_document_unlocked::<T>(&self.path)
                .map_err(|e| format!("read {}: {e}", self.path.display()))?
                .unwrap_or_default();
            let out = f(&mut state)?;
            let raw = serde_json::to_string_pretty(&state)
                .map_err(|e| format!("serialize {}: {e}", self.path.display()))?;
            crate::document::write_file_atomic_unlocked(&self.path, &raw)
                .map_err(|e| format!("write {}: {e}", self.path.display()))?;
            Ok(out)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::TypedStateTable;
    use serde::{Deserialize, Serialize};
    use std::sync::Arc;

    #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
    struct SampleState {
        counter: u64,
        items: Vec<String>,
    }

    #[test]
    fn read_optional_returns_none_when_missing_and_some_after_write() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("nested").join("sample.json");
        let table = TypedStateTable::<SampleState>::new(&path);

        assert_eq!(table.path(), path.as_path());
        assert_eq!(table.read_optional().expect("read missing"), None);

        let initial = SampleState {
            counter: 42,
            items: vec!["alpha".into(), "beta".into()],
        };
        table.write(&initial).expect("write");
        assert_eq!(
            table.read_optional().expect("read written"),
            Some(initial)
        );
    }

    #[test]
    fn read_or_default_returns_default_when_missing_and_surfaces_corrupt_json() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("state.json");
        let table = TypedStateTable::<SampleState>::new(&path);

        assert_eq!(
            table.read_or_default().expect("default on missing"),
            SampleState::default()
        );

        std::fs::write(&path, "{not-valid-json").expect("write corrupt");
        let err = table
            .read_or_default()
            .expect_err("corrupt json must fail");
        assert!(err.contains("read "), "unexpected err: {err}");
    }

    #[test]
    fn write_replaces_existing_document_atomically_without_leaving_tmp_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("atomic.json");
        let table = TypedStateTable::<SampleState>::new(&path);

        table
            .write(&SampleState {
                counter: 1,
                items: vec!["first".into()],
            })
            .expect("first write");
        table
            .write(&SampleState {
                counter: 2,
                items: vec!["second".into()],
            })
            .expect("second write");

        let loaded = table.read_or_default().expect("read");
        assert_eq!(loaded.counter, 2);
        assert_eq!(loaded.items, vec!["second".to_string()]);

        let entries: Vec<_> = std::fs::read_dir(dir.path())
            .expect("read_dir")
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["atomic.json".to_string()]);
    }

    #[test]
    fn update_is_atomic_under_concurrent_threads_and_skips_write_on_err() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("concurrent.json");
        let table = Arc::new(TypedStateTable::<SampleState>::new(&path));

        let mut handles = Vec::new();
        for tid in 0..8usize {
            let t = Arc::clone(&table);
            handles.push(std::thread::spawn(move || {
                for step in 0..10usize {
                    t.update(|st| {
                        st.counter += 1;
                        st.items.push(format!("t{tid}-{step}"));
                        Ok(())
                    })
                    .expect("concurrent update");
                }
            }));
        }
        for h in handles {
            h.join().expect("join");
        }

        let final_state = table.read_or_default().expect("read final");
        assert_eq!(final_state.counter, 80);
        assert_eq!(final_state.items.len(), 80);

        let err = table
            .update(|st| {
                st.counter = 999;
                Err::<(), String>("abort mutation".into())
            })
            .expect_err("closure err must propagate");
        assert_eq!(err, "abort mutation");

        let after_err = table.read_or_default().expect("read after err");
        assert_eq!(after_err.counter, 80);
    }
}
