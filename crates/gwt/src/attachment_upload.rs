use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use uuid::Uuid;

/// An upload nobody attached within a day belongs to a message that was
/// cancelled. A draft can hold one for hours before it is sent.
const UNCLAIMED_UPLOAD_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);
const UPLOAD_EXTENSION: &str = "upload";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UploadedAttachment {
    pub(crate) path: PathBuf,
    pub(crate) filename: String,
    pub(crate) mime_type: Option<String>,
    pub(crate) size: u64,
}

#[derive(Clone)]
pub(crate) struct AttachmentUploadStore {
    root: Arc<PathBuf>,
    uploads: Arc<Mutex<HashMap<String, UploadedAttachment>>>,
}

impl AttachmentUploadStore {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self {
            root: Arc::new(root),
            uploads: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub(crate) fn in_system_temp() -> Self {
        Self::new(system_temp_uploads().join(Uuid::new_v4().to_string()))
    }

    /// Remove what earlier gwt processes left behind. Each process has its own
    /// folder and forgets it at exit, so nothing else would.
    pub(crate) fn remove_abandoned_in_system_temp() {
        remove_abandoned_uploads(&system_temp_uploads(), SystemTime::now());
    }

    pub(crate) fn root(&self) -> &Path {
        self.root.as_ref().as_path()
    }

    pub(crate) fn allocate_path(&self) -> (String, PathBuf) {
        let upload_id = Uuid::new_v4().to_string();
        let path = self.root().join(format!("{upload_id}.{UPLOAD_EXTENSION}"));
        (upload_id, path)
    }

    pub(crate) fn insert(
        &self,
        upload_id: String,
        attachment: UploadedAttachment,
    ) -> Result<(), String> {
        let mut uploads = self
            .uploads
            .lock()
            .map_err(|error| format!("attachment upload store lock poisoned: {error}"))?;
        let now = SystemTime::now();
        uploads.retain(|_, upload| {
            let expired = upload_expired(&upload.path, now);
            if expired {
                let _ = std::fs::remove_file(&upload.path);
            }
            !expired
        });
        uploads.insert(upload_id, attachment);
        Ok(())
    }

    pub(crate) fn take(&self, upload_id: &str) -> Result<Option<UploadedAttachment>, String> {
        let mut uploads = self
            .uploads
            .lock()
            .map_err(|error| format!("attachment upload store lock poisoned: {error}"))?;
        Ok(uploads.remove(upload_id))
    }
}

impl UploadedAttachment {
    /// Drop an upload that was taken but turned out not to be usable.
    pub(crate) fn discard(&self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn system_temp_uploads() -> PathBuf {
    std::env::temp_dir().join("gwt-attachment-uploads")
}

fn upload_expired(path: &Path, now: SystemTime) -> bool {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| now.duration_since(modified).ok())
        .is_some_and(|age| age >= UNCLAIMED_UPLOAD_LIFETIME)
}

/// Another gwt may be running with a folder of its own here, so only uploads
/// past their lifetime go. `remove_dir` leaves a folder that still holds one.
fn remove_abandoned_uploads(base: &Path, now: SystemTime) {
    let Ok(stores) = std::fs::read_dir(base) else {
        return;
    };
    for store in stores.flatten() {
        if !store.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let Ok(uploads) = std::fs::read_dir(store.path()) else {
            continue;
        };
        let mut removed = false;
        for upload in uploads.flatten().map(|entry| entry.path()) {
            if upload
                .extension()
                .is_some_and(|ext| ext == UPLOAD_EXTENSION)
                && upload_expired(&upload, now)
            {
                removed |= std::fs::remove_file(&upload).is_ok();
            }
        }
        if removed {
            let _ = std::fs::remove_dir(store.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upload(store: &AttachmentUploadStore, age: Duration) -> (String, PathBuf) {
        let (id, path) = store.allocate_path();
        std::fs::create_dir_all(store.root()).unwrap();
        let file = std::fs::File::create(&path).unwrap();
        file.set_modified(SystemTime::now() - age).unwrap();
        store
            .insert(
                id.clone(),
                UploadedAttachment {
                    path: path.clone(),
                    filename: "note.txt".to_string(),
                    mime_type: None,
                    size: 0,
                },
            )
            .unwrap();
        (id, path)
    }

    #[test]
    fn an_upload_nobody_attached_goes_after_a_day() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let store = AttachmentUploadStore::new(temp.path().join("store"));
        let (cancelled, cancelled_path) = upload(&store, UNCLAIMED_UPLOAD_LIFETIME);
        let (draft, draft_path) = upload(&store, UNCLAIMED_UPLOAD_LIFETIME / 2);
        upload(&store, Duration::ZERO);

        assert!(store.take(&cancelled).unwrap().is_none());
        assert!(!cancelled_path.exists());
        assert!(store.take(&draft).unwrap().is_some());
        assert!(draft_path.exists());
    }

    #[test]
    fn uploads_of_an_earlier_process_go_after_a_day() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let old = AttachmentUploadStore::new(temp.path().join("old"));
        let running = AttachmentUploadStore::new(temp.path().join("running"));
        upload(&old, UNCLAIMED_UPLOAD_LIFETIME);
        let (_, kept) = upload(&running, Duration::ZERO);
        let foreign = temp.path().join("old-notes");
        std::fs::create_dir(&foreign).unwrap();
        std::fs::write(foreign.join("notes.txt"), "keep").unwrap();

        remove_abandoned_uploads(temp.path(), SystemTime::now());

        assert!(!old.root().exists());
        assert!(kept.exists());
        assert!(foreign.join("notes.txt").exists());
    }
}
