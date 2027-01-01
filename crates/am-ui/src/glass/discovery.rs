//! The release reader shares the Library's scroll view and playback queue.
use super::{form, settings, GlassApp};
use crate::{
    discovery::{
        catalog::SERVICES, feeds::SUGGESTIONS, Action as A, Discovery, Filter, Page, Record,
    },
    widgets, App, Message,
};
use rust_glass::prelude::*;

fn caption(ui: &mut Ui, text: &str) {
    ui.styled_text(
        text,
        TextStyle::new(13.).wrap(ui.available_width()),
        ui.surface.secondary_color(),
    );
}

fn action(ui: &mut Ui, icon: Icon, name: &str) -> bool {
    let response = ui.add(Button::icon_only(icon).width(32.).plain());
    ui.ctx.access_label(response.id, name);
    response.clicked()
}

fn date(timestamp: i64) -> String {
    if timestamp <= 0 {
        return String::new();
    }
    chrono::DateTime::from_timestamp(timestamp, 0)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%b %-d, %Y")
                .to_string()
        })
        .unwrap_or_default()
}

impl GlassApp {
    fn discover(&self, a: A) {
        self.send(Message::Discovery(Box::new(a)));
    }

    fn discovery_field(
        &mut self,
        ui: &mut Ui,
        value: &str,
        label: &str,
        hint: &str,
        change: fn(String) -> A,
    ) {
        let mut text = value.to_owned();
        let response = form::field(ui, label, &mut text, hint);
        self.text_editing |= response.focused;
        if response.changed() {
            self.discover(change(text));
        }
    }

    pub(super) fn draw_discovery(&mut self, ui: &mut Ui, app: &App) {
        let d = &app.discovery;
        let n = d.library.records.len();
        let starred = d.library.records.iter().filter(|r| r.starred).count();
        let heard = d.library.records.iter().filter(|r| r.played != 0).count();
        let stats = format!("{n} releases   ·   {starred} starred   ·   {heard} played");
        if d.page == Page::Feed {
            widgets::page_title(
                ui,
                "Music Blogs",
                Some(if n == 0 {
                    "A release feed from your favorite music writers."
                } else {
                    &stats
                }),
                app.dark,
            );
            ui.horizontal(|ui| {
                if ui.add(Button::new("Sources").icon(Icon::Plus)).clicked() {
                    self.discover(A::Page(Page::Sources));
                }
                if !d.library.sources.is_empty() && ui.add(Button::new("Refresh")).clicked() {
                    self.discover(A::Refresh(None));
                }
                if ui
                    .add(Button::new("Settings").icon(Icon::Gear).plain())
                    .clicked()
                {
                    self.discover(A::Page(Page::Settings));
                }
            });
        } else {
            ui.horizontal(|ui| {
                if ui
                    .add(Button::new("Releases").icon(Icon::ChevronLeft).plain())
                    .clicked()
                {
                    self.discover(A::Page(Page::Feed));
                }
                if let Page::Detail(key) = d.page {
                    let list = d.list();
                    if let Some(i) = list.iter().position(|r| r.key == key) {
                        if i > 0 && action(ui, Icon::ChevronLeft, "Previous release") {
                            self.discover(A::Open(list[i - 1].key));
                        }
                        if let Some(next) = list.get(i + 1) {
                            if action(ui, Icon::ChevronRight, "Next release") {
                                self.discover(A::Open(next.key));
                            }
                        }
                    }
                } else if let (Page::Person(_), Some(key)) = (&d.page, d.from) {
                    if ui.add(Button::new("Back to album").plain()).clicked() {
                        self.discover(A::Open(key));
                    }
                }
            });
        }
        if !d.status.is_empty() {
            caption(ui, &d.status);
        }
        if !d.loading.is_empty() {
            caption(ui, &format!("Reading {} feeds…", d.loading.len()));
        }
        if d.page == Page::Feed {
            if d.matched.is_some() {
                caption(
                    ui,
                    &format!(
                        "Finding artwork and release dates · {} left",
                        d.queue.len() + 1
                    ),
                );
            }
            if !d.errors.is_empty() {
                caption(
                    ui,
                    "Some feeds couldn’t refresh. Check Sources for details.",
                );
            }
        }
        ui.space(8.);
        match &d.page {
            Page::Feed if n == 0 && d.library.sources.is_empty() => self.sources(ui, d, true),
            Page::Feed => self.releases(ui, app),
            Page::Sources => self.sources(ui, d, false),
            Page::Settings => self.discovery_settings(ui, d),
            Page::Detail(k) => {
                if let Some(r) = d.get(*k) {
                    self.release(ui, app, r);
                }
            }
            Page::Person(name) => {
                widgets::page_title(ui, name, Some("Related releases"), app.dark);
                if ui.add(Button::new("Search Soundjam")).clicked() {
                    self.discover(A::Search(name.clone()));
                }
                match &d.person {
                    None => caption(ui, "Looking up releases…"),
                    Some(Err(e)) => caption(ui, e),
                    Some(Ok(records)) => settings::group(ui, "Discography", |ui| {
                        for (i, r) in records.iter().enumerate() {
                            if settings::button(ui, &r.title, &r.date, "View") {
                                self.discover(A::AddRelated(i));
                            }
                        }
                    }),
                }
            }
        }
    }

    fn sources(&mut self, ui: &mut Ui, d: &Discovery, intro: bool) {
        if !intro && !d.library.sources.is_empty() {
            settings::group(ui, "Subscriptions", |ui| {
                for s in &d.library.sources {
                    ui.scope_id(ui.make_id(&s.url),|ui|{
                        let entries=d.library.records.iter().filter(|r|r.mentions.iter().any(|m|m.source==s.url)).count();
                        let detail=format!("{entries} releases   ·   Checked {}",date(s.last));
                        let err=d.errors.get(&s.url);
                        settings::row(ui,&s.name,err.unwrap_or(&detail),177.,|ui,_|{
                            ui.horizontal(|ui|{
                                if ui.add(Button::new("Read").small()).clicked(){self.discover(A::Source(Some(s.url.clone())));}
                                MenuButton::new("Manage").chevron().menu_width(180.).show(ui,|ui|{
                                    for (label,a) in [("Refresh",A::Refresh(Some(s.url.clone()))),("Rename",A::Edit(s.url.clone())),("Unsubscribe",A::Remove(Some(s.url.clone())))]{
                                        if ui.add(MenuItem::new(label)).clicked(){self.discover(a);}
                                    }
                                });
                            });
                        });
                        if d.editing.as_ref()==Some(&s.url){
                            self.discovery_field(ui,&d.name,"Source name",&s.name,A::Name);
                            if ui.add(Button::new("Save name")).clicked(){self.discover(A::SaveName);}
                        }
                        if d.pending_remove.as_ref()==Some(&s.url){
                            caption(ui,"Remove this feed and its mentions? Starred and played releases will stay.");
                            ui.horizontal(|ui|{
                                if ui.add(Button::new("Cancel")).clicked(){self.discover(A::Remove(None));}
                                if ui.add(Button::new("Unsubscribe")).clicked(){self.discover(A::ConfirmRemove);}
                            });
                        }
                    });
                }
            });
        }
        if d.editing.is_none() {
            self.discovery_field(
                ui,
                &d.address,
                "Website, RSS, Atom or public newsletter",
                "https://publication.example/feed",
                A::Address,
            );
            if !intro {
                self.discovery_field(
                    ui,
                    &d.name,
                    "Source name (optional)",
                    "Use publication name",
                    A::Name,
                );
            }
            if !d.address.is_empty() && ui.add(Button::new("Subscribe").icon(Icon::Plus)).clicked()
            {
                self.discover(A::Subscribe(d.address.clone(), d.name.clone()));
            }
        }
        caption(ui,"Subscriptions stay on this Mac unless you enable folder sync. Soundjam checks feeds hourly while open, matches releases with Apple and requests credits from MusicBrainz when you open a release. You can turn off automatic refresh in Settings.");
        ui.space(10.);
        settings::group(ui, "Suggested sources", |ui| {
            for &(name, topic, url) in SUGGESTIONS {
                let subscribed = d.library.sources.iter().any(|s| s.url == url);
                if settings::button(
                    ui,
                    name,
                    topic,
                    if subscribed {
                        "Read"
                    } else if d.loading.contains(url) {
                        "Adding…"
                    } else {
                        "Subscribe"
                    },
                ) {
                    self.discover(if subscribed {
                        A::Source(Some(url.into()))
                    } else {
                        A::Subscribe(url.into(), name.into())
                    });
                }
            }
        });
    }

    fn discovery_settings(&self, ui: &mut Ui, d: &Discovery) {
        settings::group(ui, "Music Blogs", |ui| {
            if settings::switch(
                ui,
                "Automatic refresh",
                "Check subscriptions hourly while Soundjam is open.",
                d.library.auto,
            ) {
                self.discover(A::Auto);
            }
            settings::row(
                ui,
                "Historic releases",
                "Show older albums in Historic after this many years.",
                128.,
                |ui, _| {
                    MenuButton::new(&format!("{} years", d.library.years))
                        .chevron()
                        .menu_width(152.)
                        .show(ui, |ui| {
                            for y in [1, 2, 5, 10, 20] {
                                if ui
                                    .add(
                                        MenuItem::new(&if y == 1 {
                                            "1 year".into()
                                        } else {
                                            format!("{y} years")
                                        })
                                        .checked(d.library.years == y),
                                    )
                                    .clicked()
                                {
                                    self.discover(A::Years(y));
                                }
                            }
                        });
                },
            );
            settings::row(
                ui,
                "Play with",
                "External services open a release or a search in your browser.",
                180.,
                |ui, _| {
                    MenuButton::new(&d.library.service)
                        .chevron()
                        .menu_width(194.)
                        .show(ui, |ui| {
                            for &service in SERVICES {
                                if ui
                                    .add(
                                        MenuItem::new(service)
                                            .checked(service == d.library.service),
                                    )
                                    .clicked()
                                {
                                    self.discover(A::Service(service.into()));
                                }
                            }
                        });
                },
            );
            settings::row(
                ui,
                "Listening history",
                "Only releases played in Soundjam count. Clearing history keeps your stars.",
                144.,
                |ui, _| {
                    MenuButton::new("Clear history")
                        .chevron()
                        .menu_width(214.)
                        .show(ui, |ui| {
                            if ui.add(MenuItem::new("Clear listening history")).clicked() {
                                self.discover(A::ClearHistory);
                            }
                        });
                },
            );
        });
        settings::group(ui, "Folder sync", |ui| {
            if let Some(dir)=&d.library.sync.folder{
                if settings::button(ui,if d.syncing{"Checking folder…"}else{&d.sync_status},&dir.display().to_string(),"Sync now"){self.discover(A::SyncNow);}
                if settings::button(ui,"Disconnect this Mac","Existing files stay in the folder.","Stop syncing"){self.discover(A::StopSync);}
            }else if settings::button(ui,"Sync between Macs","Choose the same private iCloud Drive folder on each Mac. Soundjam shares feed addresses, names, stars and listening history as readable files. Only use a folder you control.","Choose folder"){
                self.discover(A::ChooseFolder);
            }
        });
    }

    fn releases(&mut self, ui: &mut Ui, app: &App) {
        let d = &app.discovery;
        self.discovery_field(
            ui,
            &d.query,
            "",
            "Search artists, releases, genres and sources",
            A::Query,
        );
        let compact = ui.available_width() < 500.;
        ui.horizontal(|ui| {
            MenuButton::new(d.filter.title())
                .chevron()
                .menu_width(192.)
                .show(ui, |ui| {
                    for f in Filter::ALL {
                        if ui
                            .add(MenuItem::new(f.title()).checked(f == d.filter))
                            .clicked()
                        {
                            self.discover(A::Filter(f));
                        }
                    }
                });
            let selected = d
                .source
                .as_deref()
                .map(|url| d.source_name(url))
                .unwrap_or("All sources");
            MenuButton::new(&widgets::fitted(
                selected,
                if compact { 82. } else { 156. },
                14.,
            ))
            .chevron()
            .menu_width(250.)
            .show(ui, |ui| {
                if ui
                    .add(MenuItem::new("All sources").checked(d.source.is_none()))
                    .clicked()
                {
                    self.discover(A::Source(None));
                }
                for s in &d.library.sources {
                    if ui
                        .add(
                            MenuItem::new(&widgets::fitted(&s.name, 210., 14.))
                                .checked(d.source.as_ref() == Some(&s.url)),
                        )
                        .clicked()
                    {
                        self.discover(A::Source(Some(s.url.clone())));
                    }
                }
            });
        });
        let list = d.list();
        ui.horizontal(|ui| {
            if ui
                .add(
                    Button::new(if d.library.crate_view {
                        "List"
                    } else {
                        "Record crate"
                    })
                    .icon(if d.library.crate_view {
                        Icon::Layers
                    } else {
                        Icon::Grid
                    })
                    .small(),
                )
                .clicked()
            {
                self.discover(A::Crate);
            }
            if !list.is_empty()
                && d.filter != Filter::Upcoming
                && ui.add(Button::new("Shuffle").small()).clicked()
            {
                self.discover(A::Shuffle);
            }
            if !compact {
                caption(ui, &format!("{} releases", list.len()));
            }
        });
        ui.space(6.);
        if list.is_empty() {
            caption(
                ui,
                "No releases here yet. Try a different filter or add another source.",
            );
            return;
        }
        let width = ui.available_width();
        let grid = d.library.crate_view;
        let cols = if grid {
            ((width + 14.) / 161.).floor().max(1.) as usize
        } else {
            1
        };
        let size = (width + 14.) / cols as f32 - 14.;
        for row in list[..d.limit.min(list.len())].chunks(cols) {
            let area = ui.allocate(vec2(width, if grid { size + 54. } else { 76. }));
            if !area.expand(164.).intersects(&ui.clip) && !ui.ctx.accessibility() {
                continue;
            }
            for (i, r) in row.iter().enumerate() {
                let x = area.min.x + (size + 14.) * i as f32;
                let y = area.min.y;
                let side = if grid { size } else { 68. };
                let target = rect(x, y, if grid { side } else { size - 92. }, area.height());
                let id = ui.make_id(("release", r.key));
                let hit = ui.interact(id, target, Sense::Click);
                ui.ctx.focusable(id);
                ui.ctx.access_label(id, r.label());
                ui.focus_ring(id, target, Corner::Radius(8.));
                if hit.hovered {
                    ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
                }
                self.share_context(ui, &hit, || crate::friends::Action::blog(r));
                if hit.clicked() {
                    self.discover(A::Open(r.key));
                }
                self.release_cover(ui, rect(x, y, side, side), r, app.dark);
                let start = if grid {
                    vec2(x, y + side + 7.)
                } else {
                    vec2(x + 80., y + 3.)
                };
                let room = if grid { side } else { (size - 176.).max(20.) };
                let ink = ui.surface.text_color();
                let soft = ui.surface.secondary_color();
                widgets::text(
                    ui,
                    start,
                    &widgets::fitted(&r.title, room, 15.),
                    15.,
                    Weight::Bold,
                    if hit.hovered { ink.alpha(0.7) } else { ink },
                );
                widgets::text(
                    ui,
                    start + vec2(0., 20.),
                    &widgets::fitted(&r.artist, room, 14.),
                    14.,
                    Weight::Medium,
                    soft,
                );
                if !grid {
                    let mut meta = Vec::new();
                    if d.filter == Filter::History {
                        meta.push(format!("Played {}", date(r.played)));
                    } else if !r.date.is_empty() {
                        meta.push(r.date.clone());
                    }
                    if let Some(m) = r.mentions.first() {
                        meta.push(d.source_name(&m.source).to_string());
                    }
                    if r.mentions.len() > 1 {
                        meta.push(format!("{} mentions", r.mentions.len()));
                    }
                    widgets::text(
                        ui,
                        start + vec2(0., 41.),
                        &widgets::fitted(&meta.join("  ·  "), room, 12.),
                        12.,
                        Weight::Medium,
                        soft,
                    );
                    ui.row_in_rect(
                        ("controls", r.key),
                        rect(x + size - 90., y + 16., 90., 40.),
                        |ui| {
                            self.star(ui, r);
                            if action(ui, Icon::Play, "Play release") {
                                self.discover(A::Listen(r.key, 0, false));
                            }
                        },
                    );
                }
            }
        }
        if list.len() > d.limit && ui.add(Button::new("Show more")).clicked() {
            self.discover(A::More);
        }
    }

    fn star(&self, ui: &mut Ui, r: &Record) {
        if action(
            ui,
            if r.starred {
                Icon::Star
            } else {
                Icon::StarOutline
            },
            if r.starred {
                "Unstar release"
            } else {
                "Star release"
            },
        ) {
            self.discover(A::Star(r.key));
        }
    }

    fn release_cover(&self, ui: &mut Ui, area: Rect, r: &Record, dark: bool) {
        let art = r
            .album
            .as_ref()
            .and_then(|a| a.art.as_ref())
            .map(|url| am_core::Artwork {
                url_template: url.clone(),
                width: None,
                height: None,
            });
        widgets::cover(ui, area, self.artwork(art.as_ref()), 8., dark);
    }

    fn release(&self, ui: &mut Ui, app: &App, r: &Record) {
        let d = &app.discovery;
        let width = ui.available_width();
        let side = (width * 0.32).clamp(80., 194.);
        let area = ui.allocate(vec2(width, side));
        let hit = ui.interact(ui.make_id(("blog-cover", r.key)), area, Sense::Hover);
        self.share_context(ui, &hit, || crate::friends::Action::blog(r));
        self.release_cover(ui, rect(area.min.x, area.min.y, side, side), r, app.dark);
        let start = area.min + vec2(side + 16., 6.);
        let room = width - side - 16.;
        let ink = ui.surface.text_color();
        let soft = ui.surface.secondary_color();
        widgets::text(
            ui,
            start,
            &widgets::fitted(&r.title, room, 21.),
            21.,
            Weight::Bold,
            ink,
        );
        widgets::text(
            ui,
            start + vec2(0., 31.),
            &widgets::fitted(&r.artist, room, 17.),
            17.,
            Weight::Medium,
            ink,
        );
        let mut meta = vec![r.date.as_str()];
        if let Some(a) = &r.album {
            meta.push(&a.genre);
        }
        if let Some(Ok(notes)) = &d.notes {
            meta.push(&notes.label);
        }
        meta.retain(|s| !s.is_empty());
        widgets::text(
            ui,
            start + vec2(0., 59.),
            &widgets::fitted(&meta.join("  ·  "), room, 13.),
            13.,
            Weight::Medium,
            soft,
        );
        ui.horizontal(|ui| {
            self.star(ui, r);
            let label = if d.library.service == "Soundjam" {
                "Play"
            } else {
                &d.library.service
            };
            if ui.add(Button::new(label).icon(Icon::Play)).clicked() {
                self.discover(A::Listen(r.key, 0, false));
            }
            MenuButton::new("More")
                .chevron()
                .menu_width(236.)
                .show(ui, |ui| {
                    if ui.add(MenuItem::new("Add album to queue")).clicked() {
                        self.discover(A::Listen(r.key, 0, true));
                    }
                    if let Some(id) = &r.apple_id {
                        if ui.add(MenuItem::new("View album in Soundjam")).clicked() {
                            self.send(Message::OpenAlbum(id.clone()));
                        }
                    }
                    if let Some(id) = r.album.as_ref().and_then(|a| a.artist_id.as_ref()) {
                        if ui.add(MenuItem::new("View artist in Soundjam")).clicked() {
                            self.send(Message::OpenArtistPage {
                                id: id.clone(),
                                name: r.artist.clone(),
                            });
                        }
                    }
                    if ui.add(MenuItem::new("Search Soundjam")).clicked() {
                        self.discover(A::Search(r.label()));
                    }
                    for &service in &SERVICES[1..] {
                        if ui.add(MenuItem::new(service)).clicked() {
                            self.discover(A::External(r.key, service.into()));
                        }
                    }
                });
        });
        if !r.mentions.is_empty() {
            settings::group(ui, "Coverage", |ui| {
                for m in &r.mentions {
                    let title = format!("{}   {}", d.source_name(&m.source), date(m.published));
                    let summary = if m.excerpt.is_empty() {
                        m.headline.clone()
                    } else {
                        format!("{}\n{}", m.headline, m.excerpt)
                    };
                    if settings::button(
                        ui,
                        &title,
                        &summary,
                        if matches!(m.source.as_str(), "MusicBrainz" | "Apple Music") {
                            "Open"
                        } else {
                            "Read article"
                        },
                    ) {
                        self.send(Message::OpenLink(m.link.clone()));
                    }
                }
            });
        }
        match &d.tracks {
            None => caption(ui, "Looking up tracks…"),
            Some(Err(e)) => {
                caption(ui, e);
                ui.horizontal(|ui| {
                    if ui.add(Button::new("Try again")).clicked() {
                        self.discover(A::Retry(r.key));
                    }
                    if ui.add(Button::new("Search Soundjam")).clicked() {
                        self.discover(A::Search(r.label()));
                    }
                });
            }
            Some(Ok(tracks)) => settings::group(ui, "Tracks", |ui| {
                for (i, t) in tracks.iter().enumerate() {
                    let label = if t.disc > 1 {
                        format!("Disc {}   ·   {}", t.disc, t.name)
                    } else {
                        t.name.clone()
                    };
                    let top = ui.next_pos();
                    settings::row(ui, &format!("{}    {label}", i + 1), "", 99., |ui, _| {
                        ui.horizontal(|ui| {
                            caption(ui, &format!("{}:{:02}", t.length / 60, t.length % 60));
                            if action(ui, Icon::Play, "Play track in Soundjam") {
                                self.discover(A::Track(r.key, i));
                            }
                        });
                    });
                    let area = rect(
                        top.x,
                        top.y,
                        (ui.available_width() - 110.).max(1.),
                        ui.next_pos().y - top.y,
                    );
                    let hit = ui.interact(ui.make_id(("blog-song", r.key, i)), area, Sense::Hover);
                    self.share_context(ui, &hit, || crate::friends::Action::blog_song(r, t));
                }
            }),
        }
        match &d.notes {
            None if !r.artist.is_empty() && r.apple_id.is_some() => {
                caption(ui, "Looking up credits…")
            }
            Some(Err(e)) => {
                if let Some(Ok(songs)) = &d.tracks {
                    settings::group(ui, "Artists from Apple Music", |ui| {
                        for c in crate::discovery::catalog::performers(songs) {
                            if settings::button(ui, &c.name, "Recording artist", "Releases") {
                                self.discover(A::ShowPerson(c.clone()));
                            }
                        }
                    });
                }
                caption(ui, &format!("Additional credits unavailable. {e}"));
                if ui.add(Button::new("Try credits again")).clicked() {
                    self.discover(A::Retry(r.key));
                }
            }
            Some(Ok(notes)) => settings::group(ui, "Credits", |ui| {
                for c in &notes.credits {
                    if settings::button(ui, &c.name, &c.roles.join(", "), "Releases") {
                        self.discover(A::ShowPerson(c.clone()));
                    }
                }
                if ui
                    .add(Button::new("View on MusicBrainz").icon(Icon::Link))
                    .clicked()
                {
                    self.send(Message::OpenLink(notes.url.clone()));
                }
            }),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::discovery::{Mention, Page, Record, Source};
    use crate::glass::preview_tests::{preview_app, save_preview, services};
    use rust_glass::headless::Headless;
    use rust_glass::prelude::*;
    #[tokio::test]
    #[ignore = "requires a GPU, uses synthetic releases"]
    async fn manual_play_preview() {
        let services = services().await;
        for (w, h) in [(1180, 850), (390, 844)] {
            let mut app = preview_app(services.clone());
            let mut host = Headless::new(w, h, 1.).unwrap();
            host.ctx.set_accessibility(true);
            app.setup(&mut host.ctx);
            for (name, page) in [
                ("intro", Page::Feed),
                ("feed", Page::Feed),
                ("album", Page::Detail(1)),
                ("settings", Page::Settings),
                ("sources", Page::Sources),
                ("grid", Page::Feed),
            ] {
                {
                    let mut state = app.app.lock();
                    state.screen = crate::Screen::ManualPlay;
                    state.dark = w > 400;
                    let d = &mut state.discovery;
                    d.page = page;
                    d.library.crate_view = name == "grid";
                    if name == "feed" {
                        d.library.sources.push(Source {
                            name: "Weekly journal".into(),
                            url: "https://example.com/".into(),
                            last: 1789123000,
                            changed: 1,
                        });
                        for key in 1..=12 {
                            d.library.records.push(Record {
                                key,
                                title: format!("Across the Water {key}"),
                                artist: "Skyline".into(),
                                date: "2026-09-04".into(),
                                starred: key == 1,
                                mentions: vec![Mention {
                                    source: "https://example.com/".into(),
                                    published: 1789123000,
                                    headline: "Review of Across the Water".into(),
                                    excerpt:
                                        "A closer look at how this quartet made their debut record."
                                            .into(),
                                    ..Default::default()
                                }],
                                ..Default::default()
                            });
                        }
                    }
                }
                host.settle(&mut app, 0.45);
                save_preview(&host, w, h, &format!("manual-{w}-{name}"));
            }
        }
    }
}
