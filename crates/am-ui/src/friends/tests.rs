use super::*;
use crate::glass::preview_tests::{services, track};
fn person(s: &str) -> Author {
    Author {
        did: s.into(),
        handle: Some(format!("{s}.bsky.social")),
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
        heart: None,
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
        heart: None,
    };
    Row {
        key: key(n),
        payload: serde_json::to_string(&post).unwrap(),
    }
}
fn writer(did: &str, rows: Vec<Row>) -> Writer {
    Writer {
        did: did.into(),
        problem: None,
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
fn sign_in_clears_the_handle_before_joining_a_group() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Friends::load(dir.path());
    f.handle = "@bea.example.org".into();
    drop(f.request(Op::Login));
    f.done(Op::Login, Err("accountMismatch".into()), true);
    assert!(f.account().is_none() && f.error.contains("doesn’t match"));
    assert_eq!(f.handle, "@bea.example.org");
    drop(f.request(Op::Login));
    let account = Author {
        did: "did:web:bea.example.org".into(),
        handle: Some("bea.example.org".into()),
    };
    f.done(
        Op::Login,
        Ok(Response {
            account: Some(account.clone()),
            ..Default::default()
        }),
        true,
    );
    assert!(f.handle.is_empty());
    assert_eq!(f.account(), Some(&account));
    assert_eq!(Friends::load(dir.path()).account(), Some(&account));
}

#[test]
fn a_writer_outage_keeps_the_last_revision_and_other_writers_keep_syncing() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = group(dir.path());
    f.merge(vec![writer("bea", vec![share(1)])], true);
    let mut response = Response {
        account: f.account().cloned(),
        owner: f.owner().map(String::from),
        writers: Some(vec![
            serde_json::from_value(json!({"did":"bea","revision":"2","problem":"offline"}))
                .unwrap(),
            writer("cam", vec![share(2)]),
        ]),
        ..Default::default()
    };
    drop(f.request(Op::Sync));
    f.done(Op::Sync, Ok(response.clone()), true);
    assert!(f.connected());
    assert!(f.sync_problems["bea"].contains("unreachable"));
    assert_eq!(f.revisions["bea"], "1");
    assert!(f.entries.contains_key(&sent("bea", 1)) && f.entries.contains_key(&sent("cam", 2)));
    response.writers = Some(vec![
        writer("bea", vec![share(1), share(3)]),
        writer("cam", vec![share(2)]),
    ]);
    drop(f.request(Op::Sync));
    f.done(Op::Sync, Ok(response), true);
    assert!(f.sync_problems.is_empty());
    assert_eq!(f.revisions["bea"], "2");
    assert!(f.entries.contains_key(&sent("bea", 3)));
}

#[test]
fn add_friend_confirms_membership_and_preserves_the_result_across_sync() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = group(dir.path());
    f.page(Page::Settings);
    let mut res: Response = serde_json::from_value(json!({
        "account": {"did": "alex"}, "owner": "alex",
        "members": [{"did": "alex"}, {"did": "dee", "handle": "dee.example.org"}]
    }))
    .unwrap();
    f.handle = "  @Dee.Example.ORG  ".into();
    drop(f.request(Op::Add));
    f.done(Op::Add, Ok(res.clone()), true);
    assert!(f.handle.is_empty());
    assert_eq!(f.members.len(), 2);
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
fn unread_activity_is_first_in_all_even_past_the_first_page() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = group(dir.path());
    let shared = sent("bea", 1);
    let mine = sent("alex", 2);
    let own_posts = (2..43).map(share).collect();
    let mut comment = reply(5, None);
    let mut post: Post = serde_json::from_str(&comment.payload).unwrap();
    post.thread = Some(mine.clone());
    post.time = 1770000002500;
    comment.payload = serde_json::to_string(&post).unwrap();
    f.merge(
        vec![
            writer("alex", own_posts),
            writer("bea", vec![share(1), comment]),
        ],
        false,
    );
    assert_eq!(f.unread.len(), 2);
    let first_page = |f: &Friends| f.inbox_threads().take(f.limit).cloned().collect::<Vec<_>>();
    let all = first_page(&f);
    assert_eq!(&all[..3], &[mine.clone(), shared.clone(), sent("alex", 42)]);
    assert_eq!(f.inbox_threads().count(), f.threads.len());
    f.select_filter(Filter::New);
    assert_eq!(first_page(&f), all[..2]);
    f.select_filter(Filter::Sent);
    assert_eq!(first_page(&f)[0], sent("alex", 42));
    assert!(!f.inbox_threads().any(|id| *id == shared));
    f.mark(&mine);
    f.select_filter(Filter::All);
    assert_eq!(first_page(&f)[0], shared);
    f.mark(&shared);
    assert!(f.unread.is_empty());
    assert!(f.inbox_threads().eq(&f.threads));
}

#[tokio::test]
async fn pressing_friends_with_a_badge_reopens_all_at_the_top() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, _) = App::new(services().await);
    app.friends = sample(dir.path(), "thread");
    app.screen = Screen::Friends;
    app.friends.filter = Filter::Sent;
    let before = app.friends.inbox_scroll_request;
    drop(app.dispatch(Message::Navigate(Screen::Friends)));
    assert_eq!(app.friends.page, Page::Inbox);
    assert_eq!(app.friends.filter, Filter::All);
    assert_ne!(app.friends.inbox_scroll_request, before);
    assert_eq!(app.friends.inbox_threads().next(), Some(&sent("cam", 2)));
    assert_eq!(app.friends.unread.len(), 1);
    drop(app.dispatch(msg(Action::Read)));
    assert!(app.friends.unread.is_empty());
    app.services.engine.shutdown();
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
async fn a_song_without_an_apple_id_uses_matching_local_artwork() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, _) = App::new(services().await);
    app.friends = group(dir.path());
    app.friends
        .merge(vec![writer("bea", vec![share(1)])], false);
    let id = sent("bea", 1);
    let mut other = track(1);
    other.artist = "Another artist".into();
    other.artwork.as_mut().unwrap().url_template = "wrong".into();
    app.library.tracks = vec![other];
    let mut played = track(1);
    played.id = am_core::Id::new("42");
    played.title = "BLUE HOUR".into();
    app.played = vec![played.clone()];
    drop(app.dispatch(msg(Action::Cover(id.clone()))));
    assert_eq!(app.friends.cover(&id), played.artwork.as_ref());
    assert!(!app.friends.wants_cover(&id));
    app.services.engine.shutdown();
}

#[tokio::test]
async fn a_playback_match_fills_the_missing_cover_in_the_thread_and_inbox() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, _) = App::new(services().await);
    app.screen = Screen::Friends;
    app.friends = sample(dir.path(), "thread");
    let id = sent("bea", 1);
    let music = app
        .friends
        .entries
        .get_mut(&id)
        .unwrap()
        .post
        .music
        .as_mut()
        .unwrap();
    music.songs[0].album.clear();
    drop(app.dispatch(msg(Action::Cover(id.clone()))));
    assert!(app.friends.cover(&id).is_none());
    // Simulate the result of an explicit Apple Music search after a local miss.
    drop(app.dispatch(msg(Action::Listen(true))));
    let mut found = track(1);
    found.id = am_core::Id::new("42");
    let matched = Action::Matched(app.friends.match_id, true, vec![found.clone()]);
    drop(app.dispatch(msg(matched)));
    assert_eq!(app.now.as_ref(), Some(&found));
    assert_eq!(app.friends.cover(&id), found.artwork.as_ref());
    drop(app.dispatch(msg(Action::Covered(id.clone(), None))));
    drop(app.dispatch(msg(Action::Page(Page::Inbox))));
    assert_eq!(app.friends.cover(&id), found.artwork.as_ref());
    assert_eq!(app.friends.matched_songs[&id].album, "Chromatic Studies");
    assert_eq!(app.friends.matched_songs[&id].id, found.id);
    app.services.engine.shutdown();
}

#[tokio::test]
async fn friends_continue_in_feed_order_with_the_right_sender_per_queue_entry() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, _) = App::new(services().await);
    app.screen = Screen::Friends;
    app.repeat = crate::Repeat::One;
    app.friends = group(dir.path());
    app.friends.merge(
        vec![
            writer("bea", vec![share(7), share(5), share(2)]),
            writer("cam", vec![share(6), share(4)]),
            writer("alex", vec![share(3), share(1)]),
        ],
        false,
    );
    // 7 is selected, 6 unavailable, 5 playable, 4 playable, 2 an album.
    let mut unavailable = track(6);
    unavailable.info.unavailable = true;
    app.library.tracks = vec![track(7), unavailable, track(5), track(4)];
    let chosen = sent("bea", 7);
    app.friends.page(Page::Thread(chosen));
    let start = app.dispatch(msg(Action::Listen(true)));
    let matched = friend_result(start).await;
    let ahead = app.dispatch(matched);
    assert_eq!(app.now.as_ref(), Some(&track(7)));
    assert_eq!(app.playing_friend(), Some("bea"));
    assert_eq!(app.repeat, crate::Repeat::Off);
    drop(app.dispatch(Message::Navigate(Screen::Home)));
    let skip = app.dispatch(friend_result(ahead).await);
    drop(app.dispatch(friend_result(skip).await));
    assert_eq!(app.upcoming(), [track(5)]);
    assert!(app.friends.unread.contains(&sent("bea", 5)));
    app.transport = am_audio::Transport::Playing;
    let ahead = app.apply_engine_event(am_audio::Event::TrackEnded);
    assert_eq!(app.now.as_ref(), Some(&track(5)));
    assert_eq!(app.playing_friend(), Some("bea"));
    // A short song can finish before the next lookup returns.
    app.transport = am_audio::Transport::Playing;
    drop(app.apply_engine_event(am_audio::Event::TrackEnded));
    drop(app.dispatch(friend_result(ahead).await));
    assert_eq!(app.now.as_ref(), Some(&track(4)));
    assert_eq!(app.playing_friend(), Some("cam"));
    assert!(app.upcoming().is_empty());
    app.transport = am_audio::Transport::Playing;
    drop(app.apply_engine_event(am_audio::Event::TrackEnded));
    assert_eq!(app.transport, am_audio::Transport::Ended);
    // The identical recording from the library has no attribution.
    drop(app.play_tracks(vec![track(4)], 0));
    assert_eq!(app.playing_friend(), None);
    app.services.engine.shutdown();
}

async fn friend_result(task: Task<Message>) -> Message {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    task.spawn(tx);
    while let Some(message) = rx.recv().await {
        if matches!(message, Message::Friends(_)) {
            return message;
        }
    }
    panic!("no Friends match");
}

#[tokio::test]
async fn a_late_friend_match_cannot_restart_or_replace_the_listeners_music() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, _) = App::new(services().await);
    app.screen = Screen::Friends;
    app.repeat = crate::Repeat::All;
    app.friends = group(dir.path());
    app.friends.merge(
        vec![writer("bea", vec![share(1)]), writer("cam", vec![share(4)])],
        false,
    );
    app.friends.page(Page::Thread(sent("bea", 1)));
    app.library.tracks = vec![track(1), track(4)];
    app.friends.tracks = vec![track(1)];
    let next = app.dispatch(msg(Action::Listen(true)));
    assert_eq!(app.following_index(), None);
    app.transport = am_audio::Transport::Playing;
    drop(app.apply_engine_event(am_audio::Event::TrackEnded));
    drop(app.dispatch(Message::Pause));
    drop(app.dispatch(friend_result(next).await));
    assert_eq!(app.now.as_ref(), Some(&track(1)));
    assert_eq!(app.upcoming(), [track(4)]);
    let next = app.dispatch(msg(Action::Listen(true)));
    drop(app.play_tracks(vec![track(1)], 0));
    drop(app.dispatch(friend_result(next).await));
    assert_eq!(app.playing_friend(), None);
    assert!(app.upcoming().is_empty());
    assert_eq!(app.following_index(), Some(0));
    app.services.engine.shutdown();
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
        "server" => {
            f = Friends::default();
            f.handle = "@bea.example.org".into();
        }
        "partial" => {
            f.sync_problems
                .insert("bea".into(), bridge::writer_error("offline"));
            f.status = "Partial sync".into();
        }
        "thread" => f.page(Page::Thread(sent("bea", 1))),
        "suggestions" => {
            f.page(Page::Settings);
            f.handle = "@ot".into();
            example_follows(&mut f);
        }
        "one-new" => f.mark(&sent("cam", 2)),
        "settings" => f.page(Page::Settings),
        "join" => {
            f.prefs.owner = None;
            f.members.clear();
            f.page(Page::Settings);
        }
        "member" => {
            f.prefs.account = Some(person("cam"));
            f.page(Page::Settings);
        }
        "remove" => {
            f.page(Page::Settings);
            f.remove = Some("bea".into());
        }
        "long" => {
            f.page(Page::Settings);
            f.members[1].handle =
                Some("a-very-long-name.at-an-independently-hosted-server.example.org".into());
            f.sync_problems
                .insert("bea".into(), bridge::writer_error("offline"));
            f.status = "Partial sync".into();
        }
        "added" | "add-error" => {
            f.page(Page::Settings);
            f.handle = "@dee.example.org".into();
            drop(f.request(Op::Add));
            if name == "added" {
                let mut members = f.members.clone();
                members.push(Author {
                    did: "dee".into(),
                    handle: Some("dee.example.org".into()),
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

#[test]
fn hearts_are_private_per_writer_updates_and_leave_comments_alone() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = sample(dir.path(), "thread");
    let root = sent("bea", 1);
    let comments = f.comments.clone();
    f.reply = "Still writing".into();
    f.parent = Some(sent("cam", 4));
    drop(f.toggle_heart(root.clone()));
    let entry = f.pending_heart.clone().unwrap();
    assert!(f.sending_heart(&root));
    assert!(!f.hearted(&root));
    f.done(Op::Heart, Err("offline".into()), true);
    assert!(!f.error.is_empty() && !f.sending_heart(&root) && !f.hearted(&root));
    let ok = Response {
        account: Some(person("alex")),
        owner: Some("alex".into()),
        ..Default::default()
    };
    drop(f.toggle_heart(root.clone()));
    assert_eq!(f.pending_heart.as_ref().unwrap().id, entry.id);
    f.done(Op::Heart, Ok(ok.clone()), true);
    assert!(f.hearted(&root));
    assert_eq!(f.reply, "Still writing");
    assert_eq!(f.parent, Some(sent("cam", 4)));
    let row = Row {
        key: hearts::key(&root),
        payload: serde_json::to_string(&entry.post).unwrap(),
    };
    let mut wrong = row.clone();
    wrong.key = key(331);
    assert!(Entry::read("cam", wrong).is_none());
    let mut invalid = entry.post.clone();
    invalid.note = "Also a reply".into();
    assert!(Entry::read(
        "cam",
        Row {
            key: row.key.clone(),
            payload: serde_json::to_string(&invalid).unwrap()
        }
    )
    .is_none());
    f.page(Page::Inbox);
    f.merge(
        vec![
            writer("bea", vec![share(1), reply(5, Some(sent("cam", 4)))]),
            writer("alex", vec![row.clone()]),
            writer("cam", vec![reply(4, None), row]),
        ],
        true,
    );
    assert_eq!(f.heart_writers(&root).collect::<Vec<_>>(), ["alex", "cam"]);
    assert_eq!(f.comments, comments);
    assert!(f.unread.contains(&root));
    f.mark(&root);
    drop(f.toggle_heart(root.clone()));
    assert_eq!(f.pending_heart.as_ref().unwrap().id, entry.id);
    f.done(Op::Heart, Ok(ok), true);
    assert!(!f.hearted(&root));
    assert_eq!(f.heart_writers(&root).collect::<Vec<_>>(), ["cam"]);
    assert_eq!(f.page, Page::Inbox);
    assert!(!f.unread.contains(&root));
    assert_eq!(f.comments, comments);
    f.forget_space();
    assert_eq!(f.heart_writers(&root).count(), 0);
}

fn example_follows(f: &mut Friends) {
    let page = serde_json::from_value(json!({
        "subject":{"did":"alex"},
        "follows":[
            {"did":"bea","handle":"other.bsky.social"},
            {"did":"alex","handle":"ot.example.org"},
            {"did":"new","handle":"otter.example.org","displayName":"River Otter"},
            {"did":"two","handle":"jazz.example.org","displayName":"Otis"},
            {"did":"old","handle":"handle.invalid","displayName":"Otto"}
        ],
        "cursor":"second"
    }))
    .unwrap();
    f.follows.loading = true;
    assert!(f.follows.received("alex", Ok(page)));
}

#[test]
fn invite_suggestions_use_the_hosts_follows_across_pages() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = sample(dir.path(), "suggestions");
    f.handle = "@OT".into();
    assert_eq!(
        f.suggestions()
            .iter()
            .map(|p| p.did.as_str())
            .collect::<Vec<_>>(),
        ["new", "two"]
    );
    let second = serde_json::from_value(json!({"subject":{"did":"alex"},
        "follows":[{"did":"third","handle":"otto.example.org"}]}))
    .unwrap();
    f.follows.loading = true;
    assert!(!f.follows.received("alex", Ok(second)));
    assert_eq!(f.suggestions().len(), 3);
    f.handle = "@otter.example.org".into();
    assert!(f.suggestions().is_empty() && f.busy.is_none());
    f.forget_space();
    f.handle = "ot".into();
    assert!(f.suggestions().is_empty());
}
