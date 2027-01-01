//! The connection and its queue form a single private, atomic file. No
//! credentials or track names in config.toml, ui-state.json or diagnostics.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use zeroize::Zeroizing;

use super::Profile;

pub(super) fn read(path: &Path) -> io::Result<Option<Profile>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let legacy = bytes.starts_with(b"{");
    let bytes = Zeroizing::new(if legacy {
        bytes
    } else {
        am_platform::secret::unprotect(bytes)?
    });
    let mut profile: Profile = serde_json::from_slice(&bytes)?;
    if path.with_extension("off").try_exists()? {
        profile.session.clear();
    }
    if legacy {
        save(path, &profile)?;
    }
    Ok(Some(profile))
}

pub(super) fn save(path: &Path, profile: &Profile) -> io::Result<()> {
    let dir = match path.parent() {
        Some(dir) if dir.as_os_str().is_empty() => Path::new("."),
        Some(dir) => dir,
        None => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "lastfm store path has no parent directory",
            ));
        }
    };
    fs::create_dir_all(dir)?;
    let bytes = Zeroizing::new(serde_json::to_vec(profile)?);
    let bytes = am_platform::secret::protect(bytes.to_vec())?;
    // A new, random file with mode 0600 on Unix, even before the first write.
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(&bytes)?;
    tmp.persist(path)?;
    remove_if_present(&path.with_extension("off"))
}

/// Even if a damaged connection file becomes readable after signing out,
/// a future launch must not send the old queue without fresh approval.
pub(super) fn require_reconnect(path: &Path) {
    let _ = fs::File::create_new(path.with_extension("off"));
}

pub(super) fn remove(path: &Path) -> io::Result<()> {
    if let Err(error) = remove_if_present(path) {
        require_reconnect(path);
        return Err(error);
    }
    remove_if_present(&path.with_extension("off"))
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_a_legacy_profile_migrates_it() {
        am_platform::secret::use_test_keyring();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lastfm.dat");
        let profile = Profile::new(
            crate::lastfm::Keys::default(),
            "listener".into(),
            "secret".into(),
        );
        fs::write(&path, serde_json::to_vec(&profile).unwrap()).unwrap();
        assert_eq!(read(&path).unwrap().unwrap().session, "secret");
        assert!(am_platform::secret::is_protected(&fs::read(&path).unwrap()));
        assert_eq!(read(&path).unwrap().unwrap().session, "secret");
    }

    #[test]
    fn save_rejects_paths_without_a_parent_directory() {
        let profile = Profile::new(crate::lastfm::Keys::default(), String::new(), String::new());
        for invalid in [Path::new("/"), Path::new("")] {
            let err = save(invalid, &profile).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        }
    }
}
