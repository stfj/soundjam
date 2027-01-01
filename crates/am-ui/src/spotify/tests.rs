use super::*;
use crate::glass::preview_tests::services;

#[tokio::test]
async fn apple_disconnect_requires_success_and_explicit_switch() {
    let dir = tempfile::tempdir().unwrap();
    let mut services = services().await;
    let local = Arc::get_mut(&mut services).unwrap();
    local.paths.data_dir = dir.path().to_path_buf();
    local.session = am_applemusic::SessionStore::new(dir.path().join("session.json"));
    let (mut app, _) = App::new(services.clone());
    *services.apple.write() = Some(Arc::new(
        am_applemusic::AppleClient::new(Default::default()).unwrap(),
    ));
    let path = dir.path().join(FILE);
    let session = Arc::new(Session::fixture(path.clone()));
    let begin = |app: &mut App| {
        drop(app.update(Action::Choose.message()));
        drop(app.update(Action::Login("a".repeat(32)).message()));
        app.spotify.generation
    };
    let first = begin(&mut app);
    drop(app.update(Action::Back.message()));
    let second = begin(&mut app);
    drop(app.update(Action::Authorized(first, Ok(session.clone())).message()));
    assert!(app.spotify.authorizing());
    drop(app.update(Action::Authorized(second, Err("access denied")).message()));
    assert!(services.apple.read().is_some());
    assert!(!path.exists());
    let third = begin(&mut app);
    drop(app.update(Action::Authorized(third, Ok(session.clone())).message()));
    assert!(app.spotify.switching());
    assert!(services.apple.read().is_some());
    assert!(!path.exists());
    drop(app.update(Action::Switch.message()));
    assert!(services.apple.read().is_none());
    assert!(app.spotify.connected());
    assert!(am_platform::secret::is_protected(
        &std::fs::read(&path).unwrap()
    ));
    let (mut restarted, _) = App::new(services.clone());
    assert!(restarted.spotify.connected() && restarted.spotify.visible);
    drop(restarted.update(Message::TogglePlay));
    assert!(restarted.spotify.controlling);
    drop(restarted.update(Action::SignOut.message()));
    assert!(!path.exists());
    assert!(!restarted.spotify.visible);
    services.engine.shutdown();
}

#[tokio::test]
async fn new_page_and_logout_discard_older_replies() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = Spotify::fixture(dir.path());
    let list = state.list.clone();
    drop(state.browse(Page::default()));
    let request = state.navigation;
    drop(state.browse(Page {
        view: View::Albums,
        offset: 0,
    }));
    drop(state.update(Action::Loaded(request, Ok(list.clone()))));
    assert!(state.loading && state.list.items.is_empty());
    let request = state.navigation;
    drop(state.update(Action::Loaded(request, Ok(list.clone()))));
    assert!(!state.loading && !state.list.items.is_empty());
    state.reset();
    drop(state.update(Action::Loaded(request, Ok(list))));
    assert!(state.list.items.is_empty());
    assert!(!state.connected());
}
