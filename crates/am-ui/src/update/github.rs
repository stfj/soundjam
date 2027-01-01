//! Read private release metadata through an existing GitHub CLI login.
//! No token is passed in either direction. Use a fixed query and host, and
//! never use the current checkout, PATH, or a release's text to select a command.
use super::{offer, release_notes, Release, ReleaseJson, VERSION};
use serde::Deserialize;
use std::{path::Path, process::Stdio, time::Duration};
use tokio::process::Command;

pub(super) fn executable() -> Option<&'static Path> {
    let paths: &[&str] = &[
        #[cfg(target_os = "macos")]
        "/opt/homebrew/bin/gh",
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        "/usr/local/bin/gh",
        #[cfg(target_os = "linux")]
        "/usr/bin/gh",
        #[cfg(windows)]
        r"C:\Program Files\GitHub CLI\gh.exe",
    ];
    paths.iter().copied().map(Path::new).find(|p| p.is_file())
}

// Unlike REST /latest, a successful query can distinguish an empty private
// repository from one the user can't read. Ask for notes in the same request.
const QUERY: &str = r#"query($owner: String!, $name: String!) {
  repository(owner: $owner, name: $name) {
    nameWithOwner
    latestRelease { ...ReleaseInfo }
    releases(first: 30, orderBy: {field: CREATED_AT, direction: DESC}) {
      nodes { ...ReleaseInfo }
    }
  }
}
fragment ReleaseInfo on Release {
  tag_name: tagName html_url: url body: description draft: isDraft prerelease: isPrerelease
}"#;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    name_with_owner: String,
    latest_release: Option<ReleaseJson>,
    releases: Releases,
}

#[derive(Deserialize)]
struct Releases {
    nodes: Vec<ReleaseJson>,
}

fn parse(bytes: &[u8], expected: &str) -> Result<Option<Release>, ()> {
    let repo: Repository = serde_json::from_slice(bytes).map_err(|_| ())?;
    if repo.name_with_owner != expected {
        return Err(());
    }
    let Some(latest) = repo.latest_release else {
        return Ok(None);
    };
    // A private asset needs a signed-in browser. Never hand its URL to
    // the anonymous Windows downloader.
    let Some(mut release) = offer(latest, VERSION, None).map_err(|_| ())? else {
        return Ok(None);
    };
    let notes = release_notes(repo.releases.nodes, VERSION, &release.version);
    if notes.iter().any(|note| note.version == release.version) {
        release.notes = notes;
    } else {
        release.notes.extend(notes);
    }
    Ok(Some(release))
}

pub(super) async fn check(gh: &Path, repository: &str) -> Result<Option<Release>, ()> {
    let (owner, name) = repository.split_once('/').ok_or(())?;
    let mut cmd = Command::new(gh);
    cmd.env_clear()
        .current_dir(gh.parent().ok_or(())?)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GH_TELEMETRY", "0")
        .args(["api", "--hostname", "github.com", "graphql"])
        .args(["-f", &format!("query={QUERY}")])
        .args(["-f", &format!("owner={owner}")])
        .args(["-f", &format!("name={name}")])
        .args(["--jq", ".data.repository"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    #[cfg(unix)]
    cmd.env("PATH", "/usr/bin:/bin");
    for key in [
        "HOME",
        "XDG_CONFIG_HOME",
        "GH_CONFIG_DIR",
        "APPDATA",
        "USERPROFILE",
        "SystemRoot",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    let output = tokio::time::timeout(Duration::from_secs(25), cmd.output())
        .await
        .map_err(|_| ())?
        .map_err(|_| ())?;
    if !output.status.success() {
        return Err(());
    }
    parse(&output.stdout, repository)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const REPO: &str = "stfj/soundjam";

    fn entry(version: &str) -> serde_json::Value {
        json!({
            "html_url":format!("https://github.com/{REPO}/releases/tag/v{version}"),
            "tag_name":format!("v{version}"), "body":"- Better playback",
            "draft":false,"prerelease":false
        })
    }

    #[test]
    fn private_releases_are_scoped_and_open_in_the_browser() {
        let latest = entry("99.0.0");
        let mut draft = entry("98.9.0");
        draft["draft"] = json!(true);
        let mut repo = json!({
            "nameWithOwner":REPO, "latestRelease":latest,
            "releases":{"nodes":[latest,draft,entry("98.0.0")]}
        });
        let parse_repo = |repo: &serde_json::Value| parse(repo.to_string().as_bytes(), REPO);
        let found = parse_repo(&repo).unwrap().unwrap();
        assert_eq!(found.version, "99.0.0");
        assert_eq!(
            found.page,
            "https://github.com/stfj/soundjam/releases/tag/v99.0.0"
        );
        assert!(!found.installs_itself());
        assert_eq!(found.notes.len(), 2);
        assert_eq!(found.notes[1].version, "98.0.0");

        for flag in ["draft", "prerelease"] {
            repo["latestRelease"][flag] = json!(true);
            assert_eq!(parse_repo(&repo), Ok(None));
            repo["latestRelease"][flag] = json!(false);
        }
        repo["latestRelease"]["html_url"] =
            json!("https://github.com/other/fork/releases/tag/v99.0.0");
        assert!(parse_repo(&repo).is_err());
        repo["latestRelease"] = entry(VERSION);
        assert_eq!(parse_repo(&repo), Ok(None));
        repo["latestRelease"] = json!(null);
        assert_eq!(parse_repo(&repo), Ok(None));
        repo["nameWithOwner"] = json!("other/fork");
        assert!(parse_repo(&repo).is_err());
        assert!(parse(b"null", REPO).is_err());
    }

    #[tokio::test]
    #[ignore = "Read-only live check requires gh signed into an account with stfj/soundjam access"]
    async fn check_private_github_releases() {
        let gh = executable().expect("GitHub CLI");
        let result = check(gh, REPO).await.expect("Read Soundjam releases");
        if let Some(release) = result {
            assert!(release
                .page
                .starts_with("https://github.com/stfj/soundjam/releases/tag/"));
        }
    }
}
