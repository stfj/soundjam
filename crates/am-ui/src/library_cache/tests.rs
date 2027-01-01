use super::*;
use am_applemusic::{AppleClient, ClientConfig, Session, SessionStore};
use am_core::{Id, PlaylistFolder};
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

fn list(n: usize) -> Playlist {
    Playlist {
        id: Id::new("p.example"),
        name: "Night Drive".into(),
        description: None,
        artwork: None,
        track_count: Some(n as u32),
        curator: None,
        modified: Some("2026-06-14".into()),
        library_year: None,
        copyright: None,
        share_id: None,
        editable: true,
    }
}

fn songs(n: usize) -> Vec<Track> {
    (0..n)
        .map(|i| Track {
            id: Id::new(format!("i.{i}")),
            title: format!("Song {i}"),
            artist: "Preview".into(),
            album: "Album".into(),
            duration_ms: Some(188000),
            album_id: None,
            artist_id: None,
            disc_number: None,
            track_number: None,
            qualities: Vec::new(),
            artwork: None,
            has_lyrics: false,
            is_favourite: false,
            info: Default::default(),
        })
        .collect()
}

async fn fixture(dir: &Path, host: String) -> App {
    let mut services = crate::glass::preview_tests::services().await;
    let s = Arc::get_mut(&mut services).unwrap();
    s.paths.cache_dir = dir.join("cache");
    s.paths.data_dir = dir.to_path_buf();
    s.paths.config_file = dir.join("config.toml");
    s.session = SessionStore::new(dir.join("session.json"));
    let mut account = Session::new("synthetic", "example");
    account.web_only = true;
    s.session.save(&account).unwrap();
    let client = AppleClient::new(ClientConfig {
        host,
        max_retries: 1,
        timeout: Duration::from_secs(4),
        ..Default::default()
    })
    .unwrap();
    client.set_credentials(account.credentials());
    *s.apple.write() = Some(Arc::new(client));
    App::new(services).0
}

async fn mock_reply(server: &TcpListener, path: &str, body: serde_json::Value) {
    let (tcp, _) = tokio::time::timeout(Duration::from_secs(5), server.accept())
        .await
        .unwrap()
        .unwrap();
    let mut socket = BufReader::new(tcp);
    let mut request = String::new();
    while !request.ends_with("\r\n\r\n") {
        assert_ne!(socket.read_line(&mut request).await.unwrap(), 0);
    }
    assert!(request.starts_with(&format!("GET {path}")));
    let text = body.to_string();
    let reply=format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{text}", text.len());
    socket.write_all(reply.as_bytes()).await.unwrap();
}

#[tokio::test]
async fn sidebar_play_joins_an_open_request_and_queues_the_complete_saved_order() {
    let services = crate::glass::preview_tests::services().await;
    let (mut app, _) = App::new(services.clone());
    let id = "p.example".to_string();
    let play = |shuffle| Message::PlayPlaylist {
        id: id.clone(),
        shuffle,
    };
    app.screen = Screen::Playlist(id.clone());
    app.detail_owner = Some(id.clone());
    app.detail_loading = true;
    app.shuffle = true;
    app.set_playlist_sort(
        id.clone(),
        crate::playlist_view::PlaylistSort::decode("added:desc"),
    );
    let opening = app.detail_generation;
    drop(app.update(play(false)));
    assert_eq!(app.detail_generation, opening);
    let mut first = songs(1852);
    let rest = first.split_off(100);
    drop(app.update(Message::PlaylistLoaded {
        id: id.clone(),
        result: Ok((list(1852), first, Some("next".into()))),
    }));
    assert!(app.queue.is_empty());
    assert_eq!(app.detail_tracks.len(), 100);
    let generation = app.detail_generation;
    drop(app.update(Message::PlaylistPageLoaded {
        id: id.clone(),
        generation,
        result: Ok((rest, None)),
    }));
    assert_eq!(app.queue.len(), 1852);
    assert_eq!(app.queue[0].id.as_str(), "i.1851");
    assert!(!app.shuffle);
    assert!(app.play_after_load.is_none());
    drop(app.update(play(true)));
    assert_eq!(app.detail_generation, generation);
    assert_eq!(app.queue.len(), 1852);
    assert_eq!(app.unshuffled.as_ref().unwrap().len(), 1852);
    assert!(app.shuffle);
    services.engine.shutdown();
}

#[tokio::test]
async fn leaving_or_intervening_cancels_sidebar_play() {
    let services = crate::glass::preview_tests::services().await;
    let (mut app, _) = App::new(services.clone());
    let id = "p.example".to_string();
    let wait = |app: &mut App| {
        app.screen = Screen::Playlist(id.clone());
        app.detail_owner = Some(id.clone());
        app.detail_loading = true;
        drop(app.request_playlist_play(id.clone(), false));
        assert!(app.play_after_load.is_some());
    };
    wait(&mut app);
    app.replace_detail(Some("p.another".into()));
    assert!(app.play_after_load.is_none());
    wait(&mut app);
    app.invalidate_detail();
    assert!(app.play_after_load.is_none());
    wait(&mut app);
    drop(app.update(Message::Pause));
    assert!(app.play_after_load.is_none());
    wait(&mut app);
    drop(app.update(Message::PlaylistPageLoaded {
        id: id.clone(),
        generation: app.detail_generation,
        result: Err("test".into()),
    }));
    assert!(app.play_after_load.is_none());
    assert!(app.queue.is_empty());
    services.engine.shutdown();
}

#[tokio::test]
async fn a_warm_open_keeps_all_1852_rows_until_the_last_page() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut app = fixture(
        dir.path(),
        format!("http://{}", server.local_addr().unwrap()),
    )
    .await;
    let store = app.library_cache.store.clone().unwrap();
    let p = list(1852);
    let mut rows = songs(1852);
    rows[999] = rows[2].clone();
    store.save(Record::Playlist(p.clone(), rows.clone()));
    store.idle().await;

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    app.open_playlist(p.id.0.clone(), false).spawn(tx);
    let msg = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(msg, Message::LibraryCache(_)));
    drop(app.update(msg));
    assert_eq!(*app.detail_tracks, rows);
    assert!(!app.detail_loading);
    assert!(app.now.is_none());
    let page = |a, b| {
        (a..b).map(|i|json!({"id":format!("i.{i}"),"attributes":{"name":format!("Updated {i}"),"artistName":"Preview","albumName":"Album"}})).collect::<Vec<_>>()
    };
    let first = json!({"data":[{"id":"p.example","attributes":{"name":"Night Drive","trackCount":1853},
        "relationships":{"tracks":{"data":page(0,100),"next":"/v1/me/library/playlists/p.example/tracks?cursor=second"}}}]});
    mock_reply(&server, "/v1/me/library/playlists/p.example", first).await;
    mock_reply(&server,"/v1/me/library/playlists/p.example/tracks",json!({"data":page(100,1300),"next":"/v1/me/library/playlists/p.example/tracks?cursor=last"})).await;
    assert!(
        rx.try_recv().is_err(),
        "a partial page reached the interface"
    );
    assert_eq!(app.detail_tracks.len(), 1852);
    mock_reply(
        &server,
        "/v1/me/library/playlists/p.example/tracks",
        json!({"data":page(1300,1853)}),
    )
    .await;
    drop(app.update(rx.recv().await.unwrap()));
    assert_eq!(app.detail_tracks.len(), 1853);
    assert_eq!(app.detail_tracks[1852].title, "Updated 1852");
    assert_eq!(app.detail_total, Some(1853));
    assert!(!app.detail_loading);
    store.idle().await;
    let (_, updated) = store.playlist(p.id.as_str()).await.unwrap();
    assert_eq!(updated, *app.detail_tracks);
    app.services.engine.shutdown();
}

#[tokio::test]
async fn a_saved_sidebar_wins_the_race_with_offline_service_but_never_with_a_fresh_reply() {
    let dir = tempfile::tempdir().unwrap();
    let mut first = fixture(dir.path(), "http://127.0.0.1:0".into()).await;
    let p = list(2);
    let folder = PlaylistFolder {
        id: "folder".into(),
        name: "Favorites".into(),
        parent: None,
        playlists: vec![p.id.0.clone()],
    };
    let pins = vec![(p.id.0.clone(), None)];
    drop(first.update(Message::PlaylistsLoaded(0, Ok(vec![p.clone()]))));
    first.playlist_folders = vec![folder.clone()];
    first.pinned_playlists = pins.clone();
    first.remember_sidebar(true, false);
    first.library_cache.remember_songs(&songs(2), true);
    first.library_cache.remember_favourites(&songs(1), true);
    first
        .library_cache
        .remember_pins(&HashSet::from(["i.0".into()]), true);
    first.library_cache.store.as_ref().unwrap().idle().await;
    let (mut app, _) = App::new(first.services.clone());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    Task::batch([
        app.library_cache.restore(),
        app.library_cache.restore_favourites(),
    ])
    .spawn(tx);
    while app.playlists.is_empty() {
        drop(app.update(rx.recv().await.unwrap()));
    }
    assert_eq!(app.playlists, std::slice::from_ref(&p));
    assert_eq!(app.playlist_folders, [folder]);
    assert_eq!(app.pinned_playlists, pins);
    while let Some(msg) = rx.recv().await {
        drop(app.update(msg));
    }
    assert_eq!(app.library.tracks.len(), 2);
    assert!(app.account_songs_read);
    assert!(app.pinned_songs.contains("i.0"));
    assert!(app.favourite_ids.contains("i.0"));
    assert!(!app.library_lists.songs_are_fresh());
    drop(app.update(Message::PlaylistsLoaded(0, Ok(vec![]))));
    drop(app.update_library_cache(Update::Restore(
        0,
        Record::Sidebar {
            playlists: vec![p],
            folders: vec![],
            pins: vec![],
        },
    )));
    assert!(
        app.playlists.is_empty(),
        "a late read must not undo a live deletion"
    );
    app.library_cache.store.as_ref().unwrap().idle().await;
    app.services.engine.shutdown();
}

#[tokio::test]
async fn edits_failure_and_route_changes_survive_revalidation() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = fixture(dir.path(), "http://127.0.0.1:0".into()).await;
    let begin = |app: &mut App| {
        drop(app.open_playlist("p.example".into(), false));
        let generation = app.detail_generation;
        drop(app.update_library_cache(Update::Preview {
            generation,
            edits: app.playlist_edit_generation,
            rows: (list(3), songs(3)),
        }));
        assert_eq!(app.detail_tracks.len(), 3);
        generation
    };
    let generation = begin(&mut app);
    drop(app.update_library_cache(Update::Remote {
        generation,
        edits: 0,
        previewed: true,
        id: "p.example".into(),
        result: Err("offline".into()),
    }));
    assert_eq!(app.detail_tracks.len(), 3);
    assert!(!app.detail_loading && app.error.is_none());
    let generation = begin(&mut app);
    app.playlist_edit_generation += 1;
    Arc::make_mut(&mut app.detail_tracks).remove(1);
    let reply = || Update::Remote {
        generation,
        edits: 0,
        previewed: true,
        id: "p.example".into(),
        result: Ok((list(5), songs(5), None)),
    };
    drop(app.update_library_cache(reply()));
    assert_eq!(app.detail_tracks.len(), 2);
    let _ = begin(&mut app);
    drop(app.update_library_cache(reply()));
    assert_eq!(app.detail_tracks.len(), 3);
    assert!(app.library_cache.opening.is_some());
    drop(app.navigate(Screen::Settings));
    assert!(app.library_cache.opening.is_none());
    drop(app.update_library_cache(reply()));
    assert!(app.detail_tracks.is_empty());
    app.services.engine.shutdown();
}

#[tokio::test]
async fn no_library_crosses_accounts_or_returns_after_sign_out() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = fixture(dir.path(), "http://127.0.0.1:0".into()).await;
    let store = app.library_cache.store.clone().unwrap();
    let p = list(5);
    store.save(Record::Playlist(p.clone(), songs(5)));
    store.idle().await;
    assert!(store.playlist(p.id.as_str()).await.is_some());
    let other = Store::for_session(
        &app.services.paths.cache_dir,
        &Session::new("different-listener", "test"),
    )
    .unwrap();
    assert!(other.playlist(p.id.as_str()).await.is_none());
    drop(app.update(Message::DisconnectAccount));
    assert!(app.library_cache.store.is_none());
    store.save(Record::Playlist(p.clone(), songs(5)));
    store.idle().await;
    assert!(store.playlist(p.id.as_str()).await.is_none());
    drop(app.update_library_cache(Update::Restore(0, Record::Songs(songs(3)))));
    drop(app.update(Message::PlaylistsLoaded(0, Ok(vec![p]))));
    assert!(app.playlists.is_empty() && app.library.tracks.is_empty());
    app.services.engine.shutdown();
}

#[tokio::test]
async fn saved_playlists_leave_with_the_account_playlist_and_are_never_cut_short() {
    let dir = tempfile::tempdir().unwrap();
    let app = fixture(dir.path(), "http://127.0.0.1:0".into()).await;
    let store = app.library_cache.store.clone().unwrap();
    let p = list(3);
    store.save(Record::Playlist(p.clone(), songs(3)));
    store.idle().await;
    store.save(Record::Playlist(p.clone(), songs(2)));
    store.idle().await;
    assert_eq!(store.playlist(p.id.as_str()).await.unwrap().1.len(), 3);
    store.keep_only(std::slice::from_ref(&p));
    store.keep_only(&[]);
    for _ in 0..200 {
        if store.playlist(p.id.as_str()).await.is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(store.playlist(p.id.as_str()).await.is_none());
    app.services.engine.shutdown();
}

#[tokio::test]
async fn late_cached_favourites_fill_gaps_without_replacing_a_partial_live_answer() {
    use crate::library_lists::{Items, List};
    let dir = tempfile::tempdir().unwrap();
    let mut app = fixture(dir.path(), "http://127.0.0.1:0".into()).await;
    let mut fresh = songs(3);
    let cached = fresh.remove(0);
    fresh[0].title = "Renamed".into();
    let batch = |tracks, complete| {
        Ok(Items::Favourites(am_catalog::AppleFavourites {
            tracks,
            complete,
        }))
    };
    app.receive(List::Favourites, batch(fresh.clone(), false));
    let account = app.library_cache.account;
    drop(app.update_library_cache(Update::Restore(account, Record::Favourites(songs(2)))));
    fresh.push(cached);
    assert_eq!(app.favourites, fresh);
    assert!(!app.account_favourites_complete);

    app.receive(List::Favourites, batch(Vec::new(), true));
    drop(app.update_library_cache(Update::Restore(account, Record::Favourites(songs(2)))));
    assert!(app.favourite_ids.is_empty());
    app.library_cache.saved().await;
    app.services.engine.shutdown();
}

#[tokio::test]
async fn disabled_cache_forgets_disk_details() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = fixture(dir.path(), "http://127.0.0.1:0".into()).await;
    let store = app.library_cache.store.as_ref().unwrap().clone();
    let tunes = songs(2);
    let p = list(2);
    app.playlists = vec![p.clone()];
    app.library.account_tracks = tunes.clone();
    app.library_cache.remember_songs(&tunes, true);
    store.idle().await;
    let downloads = app.services.paths.data_dir.join("downloads");
    std::fs::create_dir_all(&downloads).unwrap();
    std::fs::write(downloads.join("keep"), "existing").unwrap();
    drop(app.update(Message::SetLibraryCache(false)));
    assert!(app.library_cache.store.is_none());
    assert!(app.config().library.disable_snapshots);
    assert_eq!(app.library.account_tracks, tunes);
    assert!(store.read("songs").await.is_none());
    assert!(downloads.join("keep").exists());
    drop(app.update(Message::SetLibraryCache(true)));
    let current = app.library_cache.store.as_ref().unwrap().clone();
    assert!(current.playlist(p.id.as_str()).await.is_none());
    app.services.engine.shutdown();
}

#[tokio::test]
async fn saved_cover_has_no_signature_and_uses_the_existing_size_specific_artwork() {
    let dir = tempfile::tempdir().unwrap();
    let disk = Store::for_session(dir.path(), &Session::new("one", "example")).unwrap();
    let mut rows = songs(1);
    let art = am_core::Artwork {
        url_template: concat!(
            "https://fixture.blobstore.apple.com/photo/{w}x{h}.jpg",
            "?X-Amz-Signature=temporary&color=red"
        )
        .into(),
        width: Some(2048),
        height: Some(2048),
    };
    rows[0].artwork = Some(art.clone());
    disk.save(Record::Songs(rows));
    disk.idle().await;
    let Some(Record::Songs(songs)) = disk.read("songs").await else {
        panic!("missing songs")
    };
    let saved = songs[0].artwork.as_ref().unwrap();
    assert!(saved.url_template.starts_with(DISK_ART));
    assert!(!saved.url_template.contains("temporary"));
    for size in [160, 800] {
        let live = crate::artwork_cache_key(&art.sized(size));
        let from_disk = crate::artwork_cache_key(&saved.sized(size));
        assert_eq!(from_disk, live);
        let (missing, bytes) = crate::download_artwork(
            reqwest::Client::new(),
            dir.path().into(),
            saved.sized(size),
            from_disk.clone(),
        )
        .await;
        assert!(bytes.is_empty() && missing.starts_with(DISK_ART));
        crate::artwork_disk::write(dir.path(), &live, b"existing artwork").await;
        let (id, bytes) = crate::download_artwork(
            reqwest::Client::new(),
            dir.path().into(),
            saved.sized(size),
            from_disk.clone(),
        )
        .await;
        assert_eq!(id, live);
        assert_eq!(bytes, b"existing artwork");
    }
}

#[tokio::test]
async fn restore_home_before_refresh_without_saving_stream_addresses_or_external_links() {
    use am_applemusic::home::{HomeItem, HomeSection, ItemKind};
    let dir = tempfile::tempdir().unwrap();
    let mut app = fixture(dir.path(), "http://127.0.0.1:0".into()).await;
    let card = HomeItem {
        kind: ItemKind::Album,
        id: "123".into(),
        title: "Example".into(),
        subtitle: "Demo".into(),
        artwork: None,
        motion: Some("private-demo-address".into()),
    };
    let link = HomeItem {
        kind: ItemKind::Link,
        id: "https://example.invalid/".into(),
        ..card.clone()
    };
    let shelf = HomeSection {
        title: "Top Picks".into(),
        hero: true,
        items: vec![card, link],
        ..Default::default()
    };
    app.home.loading = true;
    app.home_loaded(Ok(vec![shelf]));
    let store = app.library_cache.store.clone().unwrap();
    store.idle().await;
    let saved = store.read("home").await.unwrap();
    let (mut next, _) = App::new(app.services.clone());
    drop(next.update_library_cache(Update::Restore(0, saved.clone())));
    assert_eq!(next.home.sections[0].items.len(), 1);
    assert!(next.home.sections[0].items[0].motion.is_none());
    drop(next.load_home());
    assert!(
        next.home.loading,
        "saved shelves do not suppress a fresh request"
    );
    next.home_loaded(Ok(vec![]));
    drop(next.update_library_cache(Update::Restore(0, saved)));
    assert!(next.home.sections.is_empty());
    store.idle().await;
    app.services.engine.shutdown();
}

#[tokio::test]
async fn late_pin_and_home_results_cannot_follow_a_login_change() {
    use crate::track_menu::TrackMenuMessage;
    let dir = tempfile::tempdir().unwrap();
    let mut app = fixture(dir.path(), "http://127.0.0.1:0".into()).await;
    let previous = app.library_cache.login;
    app.forget_account_library();
    app.pinned_songs.insert("i.new".into());
    drop(app.update_track_menu(TrackMenuMessage::Pinned {
        account: previous,
        id: "i.new".into(),
        pin: true,
        result: Err("old".into()),
    }));
    drop(app.update_track_menu(TrackMenuMessage::PinsLoaded(previous, vec![])));
    assert!(app.pinned_songs.contains("i.new"));
    app.home.loading = true;
    drop(app.update(Message::HomeLoaded(previous, Ok(vec![Default::default()]))));
    assert!(app.home.loading && app.home.sections.is_empty());
    app.services.engine.shutdown();
}
