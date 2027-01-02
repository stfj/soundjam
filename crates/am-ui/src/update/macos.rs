//! Install the complete signed Mac bundle. Never write into a running .app.
use super::{client, download, Asset, Installation, UpdateMessage, LARGEST};
use crate::lang::{fill, tr};
use std::ffi::CString;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const APP: &str = "Soundjam.app";
const EXECUTABLE: &str = "Contents/MacOS/Soundjam";
const ID: &str = "dev.apple-music-rust.AppleMusicRust";

pub(super) fn bundle(program: &Path) -> Option<&Path> {
    let app = program.ancestors().nth(3)?;
    (program.is_absolute()
        && program.ends_with(EXECUTABLE)
        && app.extension()? == "app"
        && !app
            .components()
            .any(|c| c.as_os_str() == "AppTranslocation"))
    .then_some(app)
}

pub(super) async fn install(
    from: String,
    asset: Asset,
    program: PathBuf,
    cancel: Arc<AtomicBool>,
    progress: tokio::sync::mpsc::UnboundedSender<UpdateMessage>,
) -> Result<Installation, String> {
    let app = bundle(&program)
        .ok_or_else(|| tr("Move Soundjam to Applications and try again.").to_string())?;
    // A private directory on the same volume permits one atomic exchange.
    let work = tempfile::Builder::new()
        .prefix(".Soundjam-update-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(app.parent().unwrap())
        .map_err(write_error)?;
    let archive = work.path().join("update.zip");
    let http = client(reqwest::redirect::Policy::limited(5))?;
    download(&http, &asset, &archive, &cancel, &progress).await?;
    tokio::task::spawn_blocking(move || {
        let app = bundle(&program).unwrap();
        let next = work.path().join(APP);
        unpack(&archive, work.path(), &cancel).map_err(|e| {
            if cancel.load(Ordering::Relaxed) {
                String::new()
            } else {
                e.to_string()
            }
        })?;
        fs::remove_file(archive).map_err(write_error)?;
        verify_and_swap(app, &next, &from, &asset.version, &cancel)?;
        // Keep the running app's files available until normal quit or Restart.
        Ok(Installation {
            program,
            previous: Some(Arc::new(work)),
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

fn write_error(error: io::Error) -> String {
    fill("the app’s folder can’t be written to ({0})", &[&error])
}

fn unpack(archive: &Path, directory: &Path, cancel: &AtomicBool) -> io::Result<()> {
    let mut zip = zip::ZipArchive::new(File::open(archive)?)?;
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            tr("the downloaded file is damaged"),
        )
    };
    let mut remaining = LARGEST;
    if zip.len() > 4096 {
        return Err(invalid());
    }
    for index in 0..zip.len() {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let entry = zip.by_index(index)?;
        let relative = entry.enclosed_name().ok_or_else(invalid)?;
        if !relative.starts_with(APP)
            || relative
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
            || entry.is_symlink()
        {
            return Err(invalid());
        }
        // ditto writes AppleDouble metadata alongside the actual signed files.
        if relative
            .file_name()
            .is_some_and(|s| s.as_bytes().starts_with(b"._"))
        {
            continue;
        }
        let path = directory.join(relative);
        if entry.is_dir() {
            fs::create_dir_all(path)?;
            continue;
        }
        let size = entry.size();
        remaining = remaining.checked_sub(size).ok_or_else(invalid)?;
        let mode = if entry.unix_mode().unwrap_or(0) & 0o111 != 0 {
            0o755
        } else {
            0o644
        };
        fs::create_dir_all(path.parent().unwrap())?;
        let mut file = File::create_new(&path)?;
        // Bound actual output too, even if the central directory lies.
        if io::copy(&mut entry.take(size + 1), &mut file)? != size {
            return Err(invalid());
        }
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.sync_all()?;
    }
    Ok(())
}

fn signing_team(app: &Path) -> Option<String> {
    // The trusted team comes from this installation, never GitHub or the ZIP.
    let info = Command::new("/usr/bin/codesign")
        .arg("-dv")
        .arg(app)
        .output()
        .ok()?;
    if !info.status.success() {
        return None;
    }
    String::from_utf8_lossy(&info.stderr)
        .lines()
        .find_map(|s| s.strip_prefix("TeamIdentifier="))
        .filter(|s| {
            s.len() == 10
                && s.bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        })
        .map(str::to_owned)
}

fn verified(app: &Path, team: &str, version: &str) -> bool {
    if !fs::metadata(app.join(EXECUTABLE))
        .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
    {
        return false;
    }
    let requirement = format!(
        r#"anchor apple generic and identifier "{ID}" and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = "{team}" and notarized"#
    );
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    if !Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict", "--deep", "--architecture", arch])
        .arg(format!("-R={requirement}"))
        .arg(app)
        .output()
        .is_ok_and(|output| output.status.success())
    {
        return false;
    }
    let Ok(plist::Value::Dictionary(info)) =
        plist::Value::from_file(app.join("Contents/Info.plist"))
    else {
        return false;
    };
    let string = |key: &str| info.get(key).and_then(plist::Value::as_string);
    string("CFBundleIdentifier") == Some(ID)
        && string("CFBundleExecutable") == Some("Soundjam")
        && string("CFBundleShortVersionString") == Some(version)
        && string("CFBundleVersion") == Some(version)
}

fn verify_and_swap(
    current: &Path,
    next: &Path,
    from: &str,
    to: &str,
    cancel: &AtomicBool,
) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        return Err(String::new());
    }
    let team = signing_team(current)
        .ok_or_else(|| tr("Soundjam couldn’t verify the app signature or version.").to_string())?;
    if !super::newer(to, from) || !verified(next, &team, to) || !verified(current, &team, from) {
        return Err(tr("Soundjam couldn’t verify the app signature or version.").to_string());
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(String::new());
    }
    swap(current, next).map_err(write_error)
}

fn swap(current: &Path, next: &Path) -> io::Result<()> {
    let current = CString::new(current.as_os_str().as_bytes())?;
    let next = CString::new(next.as_os_str().as_bytes())?;
    // SAFETY: both C strings are NUL-terminated and live across this call.
    // On failure the original app remains at its original location.
    if unsafe { libc::renamex_np(current.as_ptr(), next.as_ptr(), libc::RENAME_SWAP) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(super) fn rollback(install: &Installation) -> io::Result<()> {
    let previous = install.previous.as_ref().ok_or(io::ErrorKind::NotFound)?;
    let app = bundle(&install.program).ok_or(io::ErrorKind::InvalidInput)?;
    swap(app, &previous.path().join(APP))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn only_mac_app_executables_can_be_replaced() {
        let path = Path::new("/Applications/My Soundjam.app");
        assert_eq!(bundle(&path.join(EXECUTABLE)), Some(path));
        assert_eq!(
            bundle(Path::new("/tmp/target/release/apple-music-rust")),
            None
        );
        assert_eq!(
            bundle(Path::new(
                "/private/AppTranslocation/a/Soundjam.app/Contents/MacOS/Soundjam"
            )),
            None
        );
        assert_eq!(bundle(&path.join("Contents/Helpers/SoundjamSpaces")), None);
    }

    #[test]
    fn archive_contents_are_confined_to_a_single_bundle() {
        for name in [
            "../escape",
            "Other.app/Contents/Info.plist",
            "Soundjam.app/../unexpected",
            "Soundjam.app/link",
        ] {
            let temp = tempfile::tempdir().unwrap();
            let archive = temp.path().join("test.zip");
            let mut zip = zip::ZipWriter::new(File::create(&archive).unwrap());
            let options = zip::write::SimpleFileOptions::default();
            if name.ends_with("link") {
                zip.add_symlink(name, "../../outside", options).unwrap();
            } else {
                zip.start_file(name, options).unwrap();
                zip.write_all(b"no").unwrap();
            }
            zip.finish().unwrap();
            assert!(
                unpack(&archive, &temp.path().join("work"), &AtomicBool::new(false)).is_err(),
                "{name}"
            );
            assert!(!temp.path().join("escape").exists());
        }
    }

    #[test]
    fn swap_is_atomic_and_reversible() {
        let folder = tempfile::tempdir().unwrap();
        let old = folder.path().join("Soundjam.app");
        let new = folder.path().join("Next.app");
        fs::create_dir(&old).unwrap();
        fs::write(old.join("old"), "").unwrap();
        assert!(swap(&old, &new).is_err());
        assert!(old.join("old").exists());
        fs::create_dir(&new).unwrap();
        fs::write(new.join("new"), "").unwrap();
        assert!(
            verify_and_swap(&old, &new, "1", "2", &AtomicBool::new(true))
                .unwrap_err()
                .is_empty()
        );
        assert!(old.join("old").exists());
        swap(&old, &new).unwrap();
        assert!(old.join("new").exists() && new.join("old").exists());
        swap(&old, &new).unwrap();
        assert!(old.join("old").exists() && new.join("new").exists());
    }

    // Exercise the production downloader and installer without touching Applications.
    #[tokio::test]
    #[ignore = "Requires a signed older Soundjam.app and network access to GitHub"]
    async fn signed_mac_upgrade() {
        use crate::update::{asset_name, read_release, RELEASE_REPOSITORY};
        let root = tempfile::tempdir().unwrap();
        let app = root.path().join(APP);
        let source = std::env::var_os("SOUNDJAM_TEST_OLD_APP").unwrap();
        assert!(Command::new("/usr/bin/ditto")
            .arg(source)
            .arg(&app)
            .status()
            .unwrap()
            .success());
        let program = app.join(EXECUTABLE);
        let version = || {
            let result = Command::new(&program).arg("--version").output().unwrap();
            assert!(result.status.success());
            String::from_utf8(result.stdout)
                .unwrap()
                .trim()
                .strip_prefix("Soundjam ")
                .unwrap()
                .to_owned()
        };
        let old = version();
        let http = client(reqwest::redirect::Policy::none()).unwrap();
        let body = http
            .get(format!(
                "https://api.github.com/repos/{}/releases/latest",
                RELEASE_REPOSITORY.unwrap()
            ))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let release = read_release(&body, &old, asset_name("macos", std::env::consts::ARCH))
            .unwrap()
            .unwrap();
        let team = signing_team(&app).unwrap();
        assert!(!verified(&app, &team, &release.version));
        assert!(!verified(&app, "AAAAAAAAAA", &old));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let installed = install(
            old.clone(),
            release.asset.unwrap(),
            program.clone(),
            Arc::default(),
            tx,
        )
        .await
        .unwrap();
        assert_eq!(version(), release.version);
        assert!(std::iter::from_fn(|| rx.try_recv().ok())
            .any(|m| matches!(m, UpdateMessage::Progress(100))));
        rollback(&installed).unwrap();
        assert_eq!(version(), old);
        println!(
            "Verified download, swap, launch and rollback {old} -> {} -> {old}",
            release.version
        );
        drop(installed);
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }
}
