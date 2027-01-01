//! The front page of Music Blogs: what is new comes first, then what is still
//! to come out, then everything else.
use super::{Discovery, Filter, Record};
use chrono::{DateTime, Local};
use std::collections::BTreeSet;

/// For how long a release that was written about counts as new, in seconds.
const FRESH: i64 = 7 * 24 * 60 * 60;
/// The releases shown with their headline under the one that opens the page.
const BESIDE: usize = 4;

/// The releases of the front page, each in one place only.
#[derive(Default)]
pub struct Front<'a> {
    /// The release that opens the page.
    pub lead: Option<&'a Record>,
    /// Others that are new this week, the last written about first.
    pub fresh: Vec<&'a Record>,
    /// Releases whose date is still to come, the soonest first.
    pub soon: Vec<&'a Record>,
    /// Everything else, the last written about first.
    pub earlier: Vec<&'a Record>,
}

impl Record {
    /// How many of the sources the listener reads have written about it.
    pub fn coverage(&self) -> usize {
        self.mentions
            .iter()
            .map(|m| m.source.as_str())
            .collect::<BTreeSet<_>>()
            .len()
    }
}

impl Discovery {
    /// New to the listener: written about in the last week and not played yet.
    pub fn fresh(&self, r: &Record, now: i64) -> bool {
        let published = r.published();
        r.played == 0 && published > 0 && now - published < FRESH
    }

    /// How many releases are new to the listener, whatever the list shows.
    pub fn news(&self, now: i64) -> usize {
        let records = self.library.records.iter();
        records.filter(|r| self.fresh(r, now)).count()
    }

    /// The front page as of `now`, within the source and the words searched
    /// for. The release that opens it is the new one most sources wrote about,
    /// and between two of those the last written about. With nothing new, it
    /// is the last release written about.
    pub fn front(&self, now: DateTime<Local>) -> Front<'_> {
        let (today, stamp) = (now.date_naive(), now.timestamp());
        let (mut soon, rest): (Vec<_>, Vec<_>) = self
            .listed(Filter::All)
            .into_iter()
            .partition(|r| r.era(today, self.library.years) == Filter::Upcoming);
        soon.sort_by(|a, b| a.date.cmp(&b.date));
        let lead = rest
            .iter()
            .copied()
            .filter(|r| self.fresh(r, stamp))
            .max_by_key(|r| (r.coverage(), r.published()))
            .or_else(|| rest.first().copied());
        let mut front = Front {
            lead,
            soon,
            ..Default::default()
        };
        for r in rest {
            if lead.is_some_and(|lead| lead.key == r.key) {
                continue;
            }
            if front.fresh.len() < BESIDE && self.fresh(r, stamp) {
                front.fresh.push(r);
            } else {
                front.earlier.push(r);
            }
        }
        front
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Mention, Record};
    use super::*;
    use chrono::{Duration, TimeZone};

    fn release(key: u64, date: &str, mentions: &[(&str, i64)]) -> Record {
        Record {
            key,
            title: format!("Release {key}"),
            artist: "Artist".into(),
            date: date.into(),
            mentions: mentions
                .iter()
                .map(|(source, published)| Mention {
                    source: (*source).into(),
                    link: format!("{source}/{key}"),
                    published: *published,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    fn keys(records: &[&Record]) -> Vec<u64> {
        records.iter().map(|r| r.key).collect()
    }

    #[test]
    fn the_front_page_opens_with_the_new_release_most_sources_wrote_about() {
        let now = Local.with_ymd_and_hms(2027, 1, 1, 12, 0, 0).unwrap();
        let ago = |days: i64| (now - Duration::days(days)).timestamp();
        let mut d = Discovery::default();
        d.library.years = 2;
        d.library.records = vec![
            // The last written about, by one source.
            release(1, "2026-12-30", &[("a", ago(0))]),
            // Older by a day, but three sources wrote about it.
            release(
                2,
                "2026-12-29",
                &[("a", ago(1)), ("b", ago(2)), ("c", ago(3))],
            ),
            // Two mentions by the same source count once.
            release(3, "2026-12-28", &[("a", ago(2)), ("a", ago(2))]),
            // New this week, but played already.
            Record {
                played: ago(1),
                ..release(4, "2026-12-20", &[("a", ago(3))])
            },
            // Written about more than a week ago.
            release(5, "2026-11-01", &[("b", ago(30))]),
            // Still to come out, the later one written about first.
            release(6, "2027-02-06", &[("a", ago(0))]),
            release(7, "2027-01-09", &[("a", ago(5))]),
        ];
        let front = d.front(now);
        assert_eq!(front.lead.map(|r| r.key), Some(2));
        assert_eq!(keys(&front.fresh), [1, 3]);
        assert_eq!(keys(&front.soon), [7, 6]);
        assert_eq!(keys(&front.earlier), [4, 5]);
        // The three at the top and the two still to come out.
        assert_eq!(d.news(now.timestamp()), 5);

        // Once played, a release is no longer news and another opens the page.
        d.library.records[1].played = ago(0);
        let front = d.front(now);
        assert_eq!(front.lead.map(|r| r.key), Some(1));
        assert_eq!(keys(&front.fresh), [3]);
        assert_eq!(keys(&front.earlier), [2, 4, 5]);
        assert_eq!(d.news(now.timestamp()), 4);
    }

    #[test]
    fn with_nothing_new_the_last_release_written_about_opens_the_page() {
        let now = Local.with_ymd_and_hms(2027, 1, 1, 12, 0, 0).unwrap();
        let ago = |days: i64| (now - Duration::days(days)).timestamp();
        let mut d = Discovery::default();
        d.library.years = 2;
        d.library.records = vec![
            release(1, "2026-10-01", &[("a", ago(40))]),
            release(2, "2026-11-01", &[("a", ago(20))]),
        ];
        let front = d.front(now);
        assert_eq!(front.lead.map(|r| r.key), Some(2));
        assert!(front.fresh.is_empty());
        assert_eq!(keys(&front.earlier), [1]);
        assert_eq!(d.news(now.timestamp()), 0);

        // More than four are new: those beyond four join the rest.
        d.library.records = (1..=7)
            .map(|key| release(key, "2026-12-01", &[("a", ago(0) - key as i64)]))
            .collect();
        let front = d.front(now);
        assert_eq!(front.lead.map(|r| r.key), Some(1));
        assert_eq!(keys(&front.fresh), [2, 3, 4, 5]);
        assert_eq!(keys(&front.earlier), [6, 7]);
        assert_eq!(d.news(now.timestamp()), 7);

        // A source chosen in the list narrows the front page too.
        d.source = Some("b".into());
        assert!(d.front(now).lead.is_none());
    }
}
