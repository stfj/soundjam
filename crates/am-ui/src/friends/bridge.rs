//! The bundled macOS helper owns all tokens. There is no shell, listening
//! service, environment credential, or path supplied by a shared post.
use super::{Author, Writer};
use serde::Deserialize;
use serde_json::Value;
use std::{process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdout, Command},
    sync::{oneshot, Mutex},
};

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Response {
    pub error: Option<String>,
    pub account: Option<Author>,
    pub owner: Option<String>,
    pub members: Option<Vec<Author>>,
    #[serde(rename = "alreadyMember")]
    pub already_member: bool,
    pub writers: Option<Vec<Writer>>,
}

pub fn explain(code: &str) -> &'static str {
    match code {
        "login" => "Your Bluesky session expired. Sign in again.",
        "keychain" => "Couldn’t update the Bluesky session in Keychain. Check Keychain access.",
        "offline" => "Couldn’t reach the server. Check your connection and try again.",
        "rate" => "The server is busy. Please try again in a few minutes.",
        "access" => "Check the host’s handle and ask them to add your Bluesky account.",
        "invalidHandle" => "Enter the full Bluesky handle, like @name.bsky.social or @name.com.",
        "handleNotFound" => "Bluesky couldn’t find that handle. Check the spelling and domain.",
        "identity" => {
            "Bluesky couldn’t verify that handle against the account. Ask for their current handle."
        }
        "unsupportedHost" => "Soundjam needs a public HTTPS server on port 443 with no redirects.",
        "accountMismatch" => "The account you signed in with doesn’t match the handle you entered.",
        "unavailable" => {
            "The server couldn’t complete the request. Check that it supports Bluesky Spaces."
        }
        "privacy" => "This space could not be verified as members-only. Sharing is disabled.",
        "oversized" => "The group or post exceeds Soundjam’s size limit.",
        "helper" => "Friends requires the packaged Soundjam app on macOS 14 or later.",
        "timeout" => "The request timed out. Sync again to check for changes.",
        "cancelled" => "Sign-in cancelled.",
        _ => "Bluesky couldn’t complete this request. Check your account’s Spaces access.",
    }
}

pub fn writer_error(code: &str) -> &'static str {
    match code {
        "unsupportedHost" | "rate" => explain(code),
        "offline" => "Their server is unreachable. Soundjam will retry on the next sync.",
        "access" => "Their server denied access to these posts.",
        _ => "Their server couldn’t return posts. It may not support Spaces yet.",
    }
}

pub fn add_error(handle: &str, code: &str) -> String {
    match code {
        "invalidHandle" => format!("No one was added. {}", explain(code)),
        "timeout" => format!(
            "The request timed out. Try Add Friend again to check whether @{handle} was added."
        ),
        "unconfirmed" => format!(
            "Couldn’t confirm whether @{handle} was added. Try Add Friend again to check the member list."
        ),
        "access" => format!(
            "Bluesky denied the request to add @{handle}. Check that you’re signed in as the group host."
        ),
        _ => format!("Couldn’t add @{handle}. {}", explain(code)),
    }
}

struct Pipe {
    child: Child,
    out: BufReader<ChildStdout>,
}

impl Pipe {
    fn open() -> std::io::Result<Self> {
        let exe = std::env::current_exe()?;
        let path = exe
            .parent()
            .and_then(|p| p.parent())
            .ok_or_else(|| std::io::Error::other("bundle"))?
            .join("Helpers/SoundjamSpaces");
        let mut child = Command::new(path)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let out = BufReader::new(child.stdout.take().unwrap());
        Ok(Self { child, out })
    }

    async fn exchange(&mut self, request: Value) -> std::io::Result<Response> {
        let mut bytes = serde_json::to_vec(&request)?;
        bytes.push(b'\n');
        self.child.stdin.as_mut().unwrap().write_all(&bytes).await?;
        let mut line = Vec::new();
        (&mut self.out)
            .take(24_000_001)
            .read_until(b'\n', &mut line)
            .await?;
        if line.last() != Some(&b'\n') {
            return Err(std::io::Error::other("incomplete reply"));
        }
        Ok(serde_json::from_slice(&line)?)
    }
}

#[derive(Clone, Default)]
pub struct Bridge(Arc<Mutex<Option<Pipe>>>);

impl Bridge {
    pub async fn call(
        &self,
        request: Value,
        mut cancel: oneshot::Receiver<()>,
    ) -> Result<Response, String> {
        let mut slot = self.0.lock().await;
        let login = request["op"] == "login";
        let mut pipe = match slot.take() {
            Some(p) => p,
            None => Pipe::open().map_err(|_| "helper")?,
        };
        // A cancelled or interrupted pipe must never hand a stale response
        // to the next request. Dropping it terminates the child.
        let answer = tokio::select! {
            _=&mut cancel=>return Err("cancelled".into()),
            result=tokio::time::timeout(Duration::from_secs(if login {240}else{90}),pipe.exchange(request))=>
                result.map_err(|_|"timeout")?.map_err(|_|"helper")?,
        };
        *slot = Some(pipe);
        if let Some(e) = answer.error {
            return Err(e);
        }
        Ok(answer)
    }
}
