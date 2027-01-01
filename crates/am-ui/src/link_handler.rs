//! Tells Windows that this app can open the links of Apple Music. Who opens
//! them is chosen by the user, in the settings of Windows.

#[cfg(windows)]
mod native {
    use windows_sys::Win32::System::Registry::{
        RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ,
    };

    const NAME: &str = "Soundjam";
    const CLASS: &str = "AppleMusicRust.Link";
    const APP: &str = r"Software\AppleMusicRust\Capabilities";
    /// Those the links of Apple Music come with.
    const SCHEMES: [&str; 4] = ["music", "musics", "itms", "itmss"];

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn write(key: &str, name: &str, value: &str) -> std::io::Result<()> {
        let (key, name, value) = (wide(key), wide(name), wide(value));
        let bytes = (value.len() * 2) as u32;
        // SAFETY: the strings end with a zero and live until the call returns.
        let code = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                REG_SZ,
                value.as_ptr().cast(),
                bytes,
            )
        };
        match code {
            0 => Ok(()),
            code => Err(std::io::Error::from_raw_os_error(code as i32)),
        }
    }

    fn read(key: &str, name: &str) -> Option<String> {
        let (key, name) = (wide(key), wide(name));
        let mut value = [0u16; 256];
        let mut bytes = std::mem::size_of_val(&value) as u32;
        // SAFETY: `value` has room for `bytes` bytes.
        let code = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                value.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        let length = (bytes as usize / 2).saturating_sub(1);
        (code == 0).then(|| String::from_utf16_lossy(&value[..length.min(value.len())]))
    }

    /// Adds the app to those Windows lets choose from.
    pub fn register() -> std::io::Result<()> {
        let program = std::env::current_exe()?.display().to_string();
        let class = format!(r"Software\Classes\{CLASS}");
        write(&class, "", NAME)?;
        write(&class, "URL Protocol", "")?;
        let icon = format!("\"{program}\",0");
        write(&format!(r"{class}\DefaultIcon"), "", &icon)?;
        let command = format!("\"{program}\" --open \"%1\"");
        write(&format!(r"{class}\shell\open\command"), "", &command)?;
        write(APP, "ApplicationName", NAME)?;
        write(APP, "ApplicationDescription", NAME)?;
        for scheme in SCHEMES {
            write(&format!(r"{APP}\URLAssociations"), scheme, CLASS)?;
        }
        write(r"Software\RegisteredApplications", NAME, APP)
    }

    /// Whether the links of Apple Music open here.
    pub fn chosen() -> bool {
        let key = r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations";
        let key = format!(r"{key}\musics\UserChoice");
        read(&key, "ProgId").as_deref() == Some(CLASS)
    }

    pub const CHOICE: &str = "ms-settings:defaultapps?registeredAppUser=Apple%20Music%20Rust";
}

/// Adds the app to the choices of Windows and opens the page to choose it.
#[cfg(windows)]
pub fn ask() -> Result<(), String> {
    native::register().map_err(|e| e.to_string())?;
    am_platform::open_url(native::CHOICE).map_err(|e| e.to_string())
}

#[cfg(windows)]
pub use native::chosen;

#[cfg(not(windows))]
pub fn ask() -> Result<(), String> {
    Err("not supported on this system".into())
}

#[cfg(not(windows))]
pub fn chosen() -> bool {
    false
}

/// How a second copy of the app passes a link to the one already open.
#[cfg(windows)]
fn pipe_name() -> String {
    let user: String = std::env::var("USERNAME")
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect();
    format!(r"\\.\pipe\apple-music-rust-{user}")
}

/// Longer than any link of Apple Music.
#[cfg(windows)]
const LONGEST: usize = 2048;

/// Gives `link` to the copy of the app already open. False when there is none.
#[cfg(windows)]
pub fn hand_over(link: &str) -> bool {
    use std::io::Write;
    use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};

    if link.len() > LONGEST {
        return false;
    }
    let Ok(mut pipe) = std::fs::OpenOptions::new().write(true).open(pipe_name()) else {
        return false;
    };
    // The click gave this process the right to come to the front.
    // SAFETY: it takes no pointers.
    unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    pipe.write_all(link.as_bytes()).is_ok()
}

/// Here only a hidden window comes back: otherwise a second one opens.
#[cfg(target_os = "linux")]
pub fn hand_over(link: &str) -> bool {
    link.is_empty() && crate::media_session::bring_back()
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn hand_over(_link: &str) -> bool {
    false
}

#[cfg(windows)]
mod pipe_security {
    use std::io;
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
        TOKEN_USER,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    struct HandleGuard(HANDLE);

    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` is an open Win32 token handle owned by this guard.
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    pub struct OwnerSecurityDescriptor {
        sd: PSECURITY_DESCRIPTOR,
    }

    // SAFETY: The security descriptor buffer allocated by
    // `ConvertStringSecurityDescriptorToSecurityDescriptorW` is immutable after creation
    // and only freed on Drop.
    unsafe impl Send for OwnerSecurityDescriptor {}
    unsafe impl Sync for OwnerSecurityDescriptor {}

    impl Drop for OwnerSecurityDescriptor {
        fn drop(&mut self) {
            if !self.sd.is_null() {
                // SAFETY: `self.sd` was allocated by
                // `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
                unsafe {
                    LocalFree(self.sd);
                }
            }
        }
    }

    impl OwnerSecurityDescriptor {
        pub fn current_user() -> io::Result<Self> {
            let mut raw_token: HANDLE = null_mut();
            // SAFETY: `GetCurrentProcess()` returns a pseudo-handle; `raw_token` receives
            // the opened process token handle.
            let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            let token = HandleGuard(raw_token);

            let mut needed = 0u32;
            // SAFETY: Querying required buffer size for `TokenUser`.
            unsafe {
                GetTokenInformation(token.0, TokenUser, null_mut(), 0, &mut needed);
            }
            if needed == 0 {
                return Err(io::Error::last_os_error());
            }
            let word_count = (needed as usize).div_ceil(std::mem::size_of::<usize>());
            let mut buf = vec![0usize; word_count];
            // SAFETY: `buf` is aligned for `TOKEN_USER` and at least `needed` bytes long.
            let ok = unsafe {
                GetTokenInformation(
                    token.0,
                    TokenUser,
                    buf.as_mut_ptr().cast(),
                    needed,
                    &mut needed,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }

            // SAFETY: `GetTokenInformation` populated `TOKEN_USER` at the start of `buf`.
            let sid = unsafe { (*(buf.as_ptr().cast::<TOKEN_USER>())).User.Sid };
            let mut sid_wide: *mut u16 = null_mut();
            // SAFETY: `sid` is valid for the lifetime of `buf`; `sid_wide` is freed via `LocalFree`.
            let ok = unsafe { ConvertSidToStringSidW(sid, &mut sid_wide) };
            if ok == 0 || sid_wide.is_null() {
                return Err(io::Error::last_os_error());
            }
            let sid_str = unsafe {
                let mut len = 0usize;
                while *sid_wide.add(len) != 0 {
                    len += 1;
                }
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(sid_wide, len));
                LocalFree(sid_wide.cast());
                s
            };

            let sddl: Vec<u16> = format!("D:P(A;;GA;;;{sid_str})\0").encode_utf16().collect();
            let mut sd: PSECURITY_DESCRIPTOR = null_mut();
            // SAFETY: `sddl` is NUL-terminated UTF-16; `sd` is freed on `Drop`.
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    null_mut(),
                )
            };
            if ok == 0 || sd.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { sd })
        }

        pub fn security_attributes(&self) -> SECURITY_ATTRIBUTES {
            SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: self.sd,
                bInheritHandle: 0,
            }
        }
    }
}

/// Receives the links of later copies, for as long as the app is open.
#[cfg(windows)]
pub async fn receive(open: impl Fn(&str) + Send + Sync + 'static) {
    use std::sync::Arc;
    use tokio::io::AsyncReadExt;
    use tokio::net::windows::named_pipe::ServerOptions;
    use tokio::sync::Semaphore;

    let sd = match pipe_security::OwnerSecurityDescriptor::current_user() {
        Ok(sd) => sd,
        Err(error) => {
            tracing::warn!(%error, "cannot build owner-only pipe security descriptor");
            return;
        }
    };

    let make = |first: bool| {
        let mut options = ServerOptions::new();
        options
            .access_outbound(false)
            .first_pipe_instance(first)
            .reject_remote_clients(true);
        let mut sa = sd.security_attributes();
        // SAFETY: `sa` points to `sd` which outlives the pipe creation call.
        unsafe {
            options.create_with_security_attributes_raw(
                pipe_name(),
                std::ptr::from_mut(&mut sa).cast(),
            )
        }
    };
    // Another copy is already receiving them.
    let Ok(mut pipe) = make(true) else {
        return;
    };
    let open = Arc::new(open);
    let permits = Arc::new(Semaphore::new(16));
    while pipe.connect().await.is_ok() {
        let Ok(next) = make(false) else {
            return;
        };
        let client = std::mem::replace(&mut pipe, next);
        let Ok(permit) = permits.clone().try_acquire_owned() else {
            continue;
        };
        let open = open.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let mut link = Vec::new();
            let mut client = client.take(LONGEST as u64);
            let read = client.read_to_end(&mut link);
            let read = tokio::time::timeout(std::time::Duration::from_secs(2), read).await;
            // The end of a pipe closed by its writer may come as an error.
            if read.is_err() {
                return;
            }
            if let Ok(link) = std::str::from_utf8(&link) {
                open(link.trim());
            }
        });
    }
}

#[cfg(not(windows))]
pub async fn receive(_open: impl Fn(&str) + Send + Sync + 'static) {}

#[cfg(all(test, windows))]
mod tests {
    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_copy_passes_its_link() {
        std::env::set_var("USERNAME", format!("test{}", std::process::id()));
        assert!(!super::hand_over("musics://music.apple.com/it/album/x/1"));
        let (sender, mut links) = tokio::sync::mpsc::unbounded_channel();
        let server = tokio::spawn(super::receive(move |link| {
            let _ = sender.send(link.to_string());
        }));
        for number in 1..=2 {
            let link = format!("musics://music.apple.com/it/album/x/{number}");
            let sent = link.clone();
            let passed = tokio::task::spawn_blocking(move || {
                (0..100).any(|_| {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    super::hand_over(&sent)
                })
            });
            assert!(passed.await.expect("client"));
            assert_eq!(links.recv().await.as_deref(), Some(link.as_str()));
        }
        server.abort();
    }
}
