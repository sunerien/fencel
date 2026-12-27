use crate::domain::{Code, Sandbox, Settings, is_object};
use rustix::fs::{AtFlags, Mode, OFlags, open, openat, renameat, unlinkat};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};

pub struct Store {
    root: PathBuf,
    pub owner: u32,
    directory: File,
}

impl Drop for Store {
    fn drop(&mut self) {
        // A duplicate descriptor can outlive us briefly during process startup.
        // Release our lock explicitly instead of waiting for the last close.
        let _ = self.directory.unlock();
    }
}

fn unavailable(_operation: &str, _error: io::Error) -> Code {
    #[cfg(test)]
    eprintln!("Store::open {} failed ({:?})", _operation, _error.kind());
    Code::Unavailable
}

fn storage_error(e: io::Error) -> Code {
    if matches!(
        e.kind(),
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
    ) {
        Code::StorageFull
    } else {
        Code::Unavailable
    }
}

impl Store {
    #[cfg(feature = "local-runtime")]
    pub(crate) fn target(&self, id: u64) -> Result<PathBuf, Code> {
        self.verify_directory().map_err(|_| Code::Denied)?;
        Ok(self.root.join(format!("host-{id:016x}")))
    }

    pub fn open(root: &Path) -> Result<Self, Code> {
        let owner = rustix::process::geteuid().as_raw();
        if !root.is_absolute() {
            return Err(Code::Denied);
        }
        match fs::DirBuilder::new().mode(0o700).create(root) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => {
                return Err(unavailable("mkdir", e));
            }
            _ => {}
        }
        let meta = fs::symlink_metadata(root).map_err(|e| unavailable("metadata", e))?;
        if !meta.is_dir() || meta.uid() != owner || meta.mode() & 0o077 != 0 {
            return Err(Code::Denied);
        }
        let lock = File::from(
            open(
                root,
                OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::RDONLY,
                Mode::empty(),
            )
            .map_err(|_| Code::Denied)?,
        );
        lock.try_lock()
            .map_err(|e| unavailable("directory lock", e.into()))?;
        Ok(Self {
            owner,
            root: root.to_owned(),
            directory: lock,
        })
    }

    fn verify_directory(&self) -> io::Result<()> {
        let held = self.directory.metadata()?;
        let current = fs::symlink_metadata(&self.root)?;
        if held.dev() != current.dev()
            || held.ino() != current.ino()
            || held.uid() != self.owner
            || held.mode() & 0o077 != 0
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }

    fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        self.read_bounded(name, 4096)
    }

    pub(crate) fn read_bounded(&self, name: &str, limit: u64) -> io::Result<Option<Vec<u8>>> {
        self.verify_directory()?;
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let file = match openat(&self.directory, name, flags, Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(rustix::io::Errno::NOENT) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let meta = file.metadata()?;
        if !meta.is_file()
            || meta.nlink() != 1
            || meta.uid() != self.owner
            || meta.mode() & 0o022 != 0
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut bytes = vec![];
        file.take(limit + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Some(bytes))
    }

    // API response content is private, separate from lifecycle and audit records.
    // Only generated numeric names are accepted. Never truncate an existing session.
    #[cfg(feature = "local-runtime")]
    pub(crate) fn response_file(&self, id: u64, slot: u8, create: bool) -> io::Result<File> {
        self.verify_directory()?;
        let mut flags = OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        if create {
            flags |= OFlags::CREATE | OFlags::EXCL;
        }
        let file = File::from(openat(
            &self.directory,
            format!("response-{id:016x}-{slot}.data"),
            flags,
            Mode::RUSR | Mode::WUSR,
        )?);
        let m = file.metadata()?;
        if !m.is_file() || m.nlink() != 1 || m.uid() != self.owner || m.mode() & 0o077 != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if create {
            self.directory.sync_all()?
        }
        Ok(file)
    }

    #[cfg(feature = "local-runtime")]
    pub(crate) fn remove_response(&self, id: u64, slot: u8) -> Result<(), Code> {
        let file = self
            .response_file(id, slot, false)
            .map_err(|_| Code::Denied)?;
        file.try_lock().map_err(|_| Code::Conflict)?;
        unlinkat(
            &self.directory,
            format!("response-{id:016x}-{slot}.data"),
            AtFlags::empty(),
        )
        .map_err(|_| Code::Unavailable)?;
        self.directory.sync_all().map_err(|_| Code::Unavailable)
    }

    pub fn settings(&self) -> Result<Settings, Code> {
        self.read("settings.json")
            .map_err(|_| Code::InvalidConfig)?
            .as_deref()
            .map(Settings::parse)
            .transpose()
            .map(Option::unwrap_or_default)
    }

    pub fn load(&self) -> Result<Option<Sandbox>, Code> {
        let Some(bytes) = self.read("sandbox.json").map_err(|_| Code::InvalidState)? else {
            return Ok(None);
        };
        if !is_object(&bytes) {
            return Err(Code::InvalidState);
        }
        let sandbox: Sandbox = serde_json::from_slice(&bytes).map_err(|_| Code::InvalidState)?;
        sandbox.validate(self.owner)?;
        Ok(Some(sandbox))
    }

    pub fn save(&self, sandbox: &Sandbox) -> Result<(), Code> {
        sandbox.validate(self.owner)?;
        self.write_json("sandbox.json", sandbox, 4096)
    }

    pub(crate) fn write_json(
        &self,
        dest: &str,
        data: &impl serde::Serialize,
        limit: u64,
    ) -> Result<(), Code> {
        self.verify_directory().map_err(|_| Code::Denied)?;
        // Resolve both paths relative to the locked directory, even across renames.
        let bytes = serde_json::to_vec(data).map_err(|_| Code::InvalidState)?;
        if bytes.len() as u64 > limit {
            return Err(Code::InvalidState);
        }
        let name = format!(
            "pending-{:016x}",
            getrandom::u64().map_err(|_| Code::Unavailable)?
        );
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
        let dir = &self.directory;
        let mut temp = File::from(
            openat(dir, &name, flags, Mode::RUSR | Mode::WUSR)
                .map_err(|e| storage_error(e.into()))?,
        );
        let result = temp
            .write_all(&bytes)
            .and_then(|_| temp.sync_all())
            .and_then(|_| Ok(renameat(dir, &name, dir, dest)?));
        if result.is_err() {
            let _ = unlinkat(dir, &name, AtFlags::empty());
        }
        result
            .and_then(|_| self.directory.sync_all())
            .map_err(storage_error)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn directory_lock_follows_the_store_lifetime() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state");
        let store = Store::open(&path).unwrap();
        // Model a descriptor temporarily held across process creation.
        let inherited = store.directory.try_clone().unwrap();
        assert!(matches!(Store::open(&path), Err(Code::Unavailable)));
        drop(store);

        let reopened = Store::open(&path).expect("a dropped store must release its lock");
        drop(inherited);
        assert!(matches!(Store::open(&path), Err(Code::Unavailable)));
        drop(reopened);
        Store::open(&path).unwrap();
    }

    #[test]
    fn settings_recovery_preserves_unknown_and_corrupt_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("private");
        let store = Store::open(&path).unwrap();
        assert_eq!(store.settings().unwrap(), Settings::default());
        let file = path.join("settings.json");
        for raw in ["broken", r#"{"version":7,"unknown":42}"#] {
            std::fs::write(&file, raw).unwrap();
            assert!(store.settings().is_err());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), raw);
        }
        std::fs::rename(&file, path.join("backup")).unwrap();
        assert_eq!(store.settings().unwrap(), Settings::default());
        symlink("backup", &file).unwrap();
        assert_eq!(store.settings(), Err(Code::InvalidConfig));
        assert!(Store::open(&path).is_err());
    }

    #[test]
    fn snapshot_survives_restart_and_does_not_follow_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("private");
        let store = Store::open(&path).unwrap();
        let sandbox = Sandbox::new(store.owner, Settings::default());
        store.save(&sandbox).unwrap();
        drop(store);
        std::fs::write(
            path.join("settings.json"),
            r#"{"version":1,"workspace":"scratch"}"#,
        )
        .unwrap();
        let store = Store::open(&path).unwrap();
        assert_eq!(store.load().unwrap().unwrap(), sandbox);
        assert_ne!(store.settings().unwrap(), sandbox.settings);
        std::fs::write(path.join("sandbox.json"), b"{").unwrap();
        assert_eq!(store.load(), Err(Code::InvalidState));
    }
}

#[cfg(test)]
#[test]
fn replacing_private_directory_cannot_redirect_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("private");
    let store = Store::open(&path).unwrap();
    std::fs::rename(&path, dir.path().join("previous")).unwrap();
    let other = dir.path().join("other");
    std::fs::create_dir(&other).unwrap();
    std::os::unix::fs::symlink(&other, &path).unwrap();
    assert_eq!(
        store.save(&Sandbox::new(store.owner, Settings::default())),
        Err(Code::Denied)
    );
    assert!(!other.join("sandbox.json").exists());
}
