use super::*;
use crate::glass::preview_tests::{services, track};
fn person(s: &str) -> Author {
    Author {
        did: s.into(),
        handle: Some(format!("{s}.bsky.social")),
        external: false,
    }
}
fn key(n: usize) -> String {
    format!("{n:032x}")
}
fn sent(did: &str, n: usize) -> String {
    format!("{did}/{}", key(n))
}
fn share(n: usize) -> Row {
    let song = track(n);
    let m = match n {
        2 => Music::collection(
            Kind::Album,
            "Chromatic Studies",
            "Studio Aurora",
            Some("321".into()),
            &[],
        ),
        3 => Music::collection(
            Kind::Playlist,
            "Last train home",
            "",
            None,
            &[track(0), track(1), track(2)],
        ),
        _ => Music::song(&song),
    };
    let post = Post {
        time: 1770000000000 + n as i64 * 1000,
        note: match n {
            2 => "Put this on from the start. The transition into track three is so good.",
            3 => "Made this for the trip back. What would you add?",
            _ => "That bass line at the end! Thought of you right away.",
        }
        .into(),
        music: Some(m),
        thread: None,
        parent: None,
    };
    Row {
        key: key(n),
        payload: serde_json::to_string(&post).unwrap(),
    }
}
fn reply(n: usize, parent: Option<String>) -> Row {
    let post = Post {
        time: 1770000200000 + n as i64 * 1000,
        note: if parent.is_some() {
            "Yes! Let’s add it to the driving mix."
        } else {
            "Can we play this next weekend?"
        }
        .into(),
        music: None,
        thread: Some(sent("bea", 1)),
        parent,
    };
    Row {
        key: key(n),
        payload: serde_json::to_string(&post).unwrap(),
    }
}
fn writer(did: &str, rows: Vec<Row>) -> Writer {
    Writer {
        did: did.into(),
        revision: rows.len().to_string(),
        rows: Some(rows),
    }
}
fn group(dir: &Path) -> Friends {
    let mut f = Friends::load(dir);
    f.prefs.account = Some(person("alex"));
    f.prefs.owner = Some("alex".into());
    f.members = vec![person("alex"), person("bea"), person("cam")];
    f.status = "Synced just now".into();
    f.next = Some(Instant::now() + Duration::from_secs(900));
    f
}

#[test]
fn add_friend_confirms_membership_and_preserves_the_result_across_sync() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = group(dir.path());
    f.page(Page::Settings);
    let mut res: Response = serde_json::from_value(json!({
        "account": {"did": "alex"}, "owner": "alex",
        "members": [{"did": "alex"}, {"did": "dee", "handle": "dee.example.org", "external": true}]
    }))
    .unwrap();
    f.handle = "  @Dee.Example.ORG  ".into();
    drop(f.request(Op::Add));
    f.done(Op::Add, Ok(res.clone()), true);
    assert!(f.handle.is_empty());
    assert_eq!(f.members.len(), 2);
    assert!(f.members[1].external);
    assert_eq!(f.name("dee"), "@dee.example.org");
    drop(f.poll().unwrap());
    f.done(Op::Sync, Ok(res.clone()), true);
    assert_eq!(
        f.add_result,
        Some(Ok("Added @dee.example.org to the group.".into()))
    );
    res.already_member = true;
    f.handle = "dee.example.org".into();
    drop(f.request(Op::Add));
    f.done(Op::Add, Ok(res), true);
    assert_eq!(
        f.add_result,
        Some(Ok("@dee.example.org is already in the group.".into()))
    );
}

#[test]
fn add_friend_keeps_the_input_and_distinguishes_failures_from_unconfirmed_writes() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = group(dir.path());
    f.page(Page::Settings);
    let original = f.members.clone();
    let sync = Response {
        account: f.account().cloned(),
        owner: f.owner().map(String::from),
        members: Some(original.clone()),
        ..Default::default()
    };
    f.handle = "@dee.example.org".into();
    for (result, detail) in [
        (Err("handleNotFound".into()), "find that handle"),
        (Err("identity".into()), "verify"),
        (Err("offline".into()), "connection"),
        (Err("access".into()), "group host"),
        (Err("timeout".into()), "timed out"),
        (Ok(sync.clone()), "confirm"),
    ] {
        drop(f.request(Op::Add));
        assert!(f.add_result.is_none());
        f.done(Op::Add, result, true);
        drop(f.request(Op::Sync));
        f.done(Op::Sync, Ok(sync.clone()), true);
        let message = f.add_result.as_ref().unwrap().as_ref().unwrap_err();
        assert!(message.contains(detail) && message.contains("@dee.example.org"));
        assert_eq!(f.handle, "@dee.example.org");
        assert_eq!(f.members, original);
    }
    let mut updated = sync;
    updated.members.as_mut().unwrap().push(Author {
        did: "dee".into(),
        handle: Some("dee.example.org".into()),
        external: true,
    });
    drop(f.request(Op::Sync));
    f.done(Op::Sync, Ok(updated), true);
    assert_eq!(
        f.add_result,
        Some(Ok("@dee.example.org is in the group.".into()))
    );
    assert!(f.handle.is_empty());
}

#[test]
fn unread_is_per_thread_persistent_and_recovers_out_of_order_replies() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = group(dir.path());
    let thread = sent("bea", 1);
    f.merge(vec![writer("cam", vec![reply(4, None)])], false);
    assert!(f.threads.is_empty());
    let batch = vec![
        writer("cam", vec![reply(4, None)]),
        writer("bea", vec![share(1)]),
        writer("alex", vec![share(2)]),
    ];
    f.merge(batch.clone(), false);
    assert_eq!(f.threads, [thread.clone(), sent("alex", 2)]);
    assert_eq!(f.unread.len(), 1);
    f.page(Page::Thread(thread.clone()));
    assert!(f.unread.is_empty());
    let saved = std::fs::read_to_string(&f.path).unwrap();
    assert!(!saved.contains("bass line"));
    let mut f = group(dir.path());
    f.merge(batch, false);
    assert!(f.unread.is_empty());
    f.page(Page::Thread(thread.clone()));
    f.merge(
        vec![
            writer("cam", vec![reply(4, None)]),
            writer("bea", vec![reply(5, Some(sent("cam", 4))), share(1)]),
        ],
        false,
    );
    assert!(f.unread.contains(&thread));
    assert_eq!(f.comments[&thread], [sent("cam", 4), sent("bea", 5)]);
    f.page(Page::Thread(thread.clone()));
    f.parent = Some(sent("bea", 5));
    f.reply = "Definitely.".into();
    let p = f.make_post().unwrap();
    assert_eq!(p.thread, Some(thread));
    assert_eq!(p.parent, Some(sent("bea", 5)));
}

#[test]
fn projection_and_import_exclude_private_sources_and_forged_authors() {
    let mut local = track(1);
    local.id = am_core::Id::new("local:some/private/file");
    local.artwork.as_mut().unwrap().url_template = "file:///private/cover".into();
    let music = Music::song(&local);
    assert!(!serde_json::to_string(&music).unwrap().contains("private"));
    let mut p = share(1);
    let mut v: serde_json::Value = serde_json::from_str(&p.payload).unwrap();
    v["music"]["catalog"] = json!("file:///private");
    p.payload = v.to_string();
    assert!(Entry::read("bea", p.clone()).is_none());
    v["music"]["catalog"] = json!("123");
    v["did"] = json!("alex");
    p.payload = v.to_string();
    assert!(Entry::read("bea", p).is_none());
    let dir = tempfile::tempdir().unwrap();
    let mut f = group(dir.path());
    f.merge(
        vec![
            writer("outsider", vec![share(1)]),
            writer("bea", vec![share(1)]),
        ],
        false,
    );
    assert_eq!(f.entries.len(), 1);
    f.members.retain(|m| m.did != "bea");
    f.merge(vec![writer("bea", vec![share(1)])], false);
    assert!(f.entries.is_empty());
}
#[test]
fn post_retries_reuse_a_key_and_only_appear_after_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = group(dir.path());
    f.draft = Some(Music::song(&track(0)));
    f.note = "Listen".into();
    f.page(Page::Compose);
    drop(f.request(Op::Post));
    let key = f.pending.as_ref().unwrap().id.clone();
    f.done(Op::Post, Err("offline".into()), true);
    assert!(f.threads.is_empty());
    drop(f.request(Op::Post));
    assert_eq!(f.pending.as_ref().unwrap().id, key);
    let res = Response {
        account: Some(person("alex")),
        owner: Some("alex".into()),
        ..Default::default()
    };
    f.done(Op::Post, Ok(res), true);
    assert_eq!(f.threads.as_slice(), std::slice::from_ref(&key));
    assert_eq!(f.entries[&key].post.note, "Listen");
    assert!(f.unread.is_empty());
    f.busy = Some(Op::Sync);
    f.done(Op::Sync, Err("privacy".into()), true);
    assert!(!f.connected());
    assert!(f.entries.is_empty());
}

#[tokio::test]
async fn shared_playlist_matches_real_local_ids_in_order_and_requires_explicit_save() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, _) = App::new(services().await);
    let mut f = group(dir.path());
    f.merge(vec![writer("cam", vec![share(3)])], false);
    f.page(Page::Thread(sent("cam", 3)));
    app.friends = f;
    app.screen = Screen::Friends;
    app.library.tracks = vec![track(2), track(0), track(1)];
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    app.dispatch(msg(Action::Listen(false))).spawn(tx);
    drop(app.dispatch(rx.recv().await.unwrap()));
    assert_eq!(app.friends.tracks, [track(0), track(1), track(2)]);
    drop(app.dispatch(msg(Action::Save)));
    assert_eq!(app.screen, Screen::NewPlaylist);
    assert_eq!(app.new_playlist.songs, app.friends.tracks);
    assert!(app.db().playlists().await.unwrap().is_empty());
    app.services.engine.shutdown();
}
#[tokio::test]
async fn leaving_a_conversation_cancels_lookups_and_ignores_late_play_requests() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, _) = App::new(services().await);
    app.friends = sample(dir.path(), "thread");
    app.screen = Screen::Friends;
    app.library.tracks = vec![track(1)];
    let task = app.dispatch(msg(Action::Listen(true)));
    assert!(app.friends.matching);
    drop(app.dispatch(Message::Navigate(Screen::Search)));
    assert!(!app.friends.matching);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    task.spawn(tx);
    drop(app.dispatch(rx.recv().await.unwrap()));
    assert!(app.friends.tracks.is_empty());
    assert!(app.friends.error.is_empty());
    app.services.engine.shutdown();
}

pub(crate) fn sample(dir: &Path, name: &str) -> Friends {
    let mut f = group(dir);
    f.merge(
        vec![
            writer("bea", vec![share(1), reply(5, Some(sent("cam", 4)))]),
            writer("cam", vec![share(2), reply(4, None)]),
            writer("alex", vec![share(3)]),
        ],
        false,
    );
    match name {
        "start" => f = Friends::default(),
        "thread" => f.page(Page::Thread(sent("bea", 1))),
        "settings" => f.page(Page::Settings),
        "added" | "add-error" => {
            f.page(Page::Settings);
            f.handle = "@dee.example.org".into();
            drop(f.request(Op::Add));
            if name == "added" {
                let mut members = f.members.clone();
                members.push(Author {
                    did: "dee".into(),
                    handle: Some("dee.example.org".into()),
                    external: true,
                });
                let res = Response {
                    account: f.account().cloned(),
                    owner: f.owner().map(String::from),
                    members: Some(members),
                    ..Default::default()
                };
                f.done(Op::Add, Ok(res), true);
            } else {
                f.done(Op::Add, Err("handleNotFound".into()), true);
            }
        }
        "compose" => {
            f.draft = Some(Music::song(&track(2)));
            f.page(Page::Compose);
        }
        _ => {}
    }
    f
}
