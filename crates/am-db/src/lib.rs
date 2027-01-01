//! SQLite persistence.
//!
//! Deliberately transport-agnostic: nothing here knows about playback. The audio
//! engine talks to the database only between tracks, never from the audio callback.

pub mod listening;

use std::collections::HashMap;
use std::path::Path;

use am_core::{Codec, SampleKind, SourceQuality};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{Row, SqlitePool};
use thiserror::Error;

/// A row of the local library.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocalTrack {
    pub id: i64,
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: Option<String>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub year: Option<u32>,
    pub genre: Option<String>,
    pub duration_ms: Option<u64>,
    pub codec: Codec,
    pub sample_kind: SampleKind,
    pub sample_rate: u32,
    pub channels: u8,
    pub bitrate: Option<u32>,
    pub size_bytes: u64,
}

/// Lifecycle of a persistent Apple Music download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadStatus {
    /// Queued by a caller; no bytes have been fetched yet.
    Pending,
    /// A fetch is currently writing a temporary file.
    Downloading,
    /// The complete file is available for offline playback.
    Completed,
    /// The last fetch failed; `error` contains the diagnostic.
    Failed,
}

impl DownloadStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Downloading => "downloading",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }
}

/// One row of the persistent Apple Music download registry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DownloadRecord {
    pub apple_id: String,
    /// Filesystem path of the final file, not of the temporary download file.
    pub path: String,
    /// `None` while the rendition is still unknown.
    pub quality: Option<SourceQuality>,
    pub status: DownloadStatus,
    pub size_bytes: u64,
    pub error: Option<String>,
}

/// The fields of a hand-edited track that the library row has no column for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CustomInfo {
    pub composer: Option<String>,
    pub comment: Option<String>,
    /// Path of the cover image.
    pub cover: Option<String>,
}

/// A play event, either for a local track (`local`) or an Apple entity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Play {
    pub entity_kind: String,
    pub entity_id: String,
    pub played_at: DateTime<Utc>,
    pub ms_played: u64,
    pub completed: bool,
}

/// Counts for the whole period, alongside just its most played items.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct PlaySummary {
    pub plays: i64,
    pub unique: usize,
    pub listened_ms: u64,
    pub finished: i64,
    pub top: Vec<(String, i64)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Playlist {
    pub id: i64,
    pub name: String,
    pub description: Option<String>,
    /// Id of the Apple Music cloud playlist created from this local one, when
    /// there is one: deleting either side deletes the other.
    pub apple_id: Option<String>,
    #[serde(default)]
    pub library_year: Option<u16>,
    pub items: Vec<(String, String)>,
}

#[derive(Debug, Error)]
pub enum DbError {
    #[error("sqlite: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("migration: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    #[error("cannot create database directory {path}: {source}")]
    Dir {
        path: String,
        source: std::io::Error,
    },
    #[error("value `{0}` is not a known codec")]
    UnknownCodec(String),
    #[error("value `{0}` is not a known sample kind")]
    UnknownSampleKind(String),
    #[error("value `{0}` is not a known download status")]
    UnknownDownloadStatus(String),
    #[error("invalid download quality: {0}")]
    DownloadQuality(#[from] serde_json::Error),
    #[error("invalid track metadata: {0}")]
    TrackMetadata(serde_json::Error),
}

pub fn track_metadata_key(id: &str) -> String {
    format!("track_meta:{id}")
}

pub fn playlist_cover_key(row: i64) -> String {
    format!("playlist_cover:{row}")
}

/// Handle to the database.
#[derive(Debug, Clone)]
pub struct Db {
    pool: SqlitePool,
}

/// The history row belonging to one playback, including consecutive plays of
/// the same song. Consuming it prevents a second finish. This is never restored
/// from an older history row or a saved queue.
pub struct StartedPlay {
    db: Db,
    row: i64,
}

impl StartedPlay {
    pub async fn finish(self, heard: std::time::Duration, completed: bool) -> Result<(), DbError> {
        // A clear during playback removes the row. Never recreate it on exit.
        let ms = i64::try_from(heard.as_millis()).unwrap_or(i64::MAX);
        sqlx::query("UPDATE plays SET ms_played = ?1, completed = ?2 WHERE id = ?3")
            .bind(ms)
            .bind(i64::from(completed))
            .bind(self.row)
            .execute(self.db.pool())
            .await?;
        Ok(())
    }
}

impl Db {
    /// Opens (creating if needed) a database file and applies migrations.
    pub async fn open(path: &Path) -> Result<Self, DbError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| DbError::Dir {
                path: parent.display().to_string(),
                source,
            })?;
        }
        let opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
            .busy_timeout(std::time::Duration::from_secs(5))
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(opts)
            .await?;
        let db = Self { pool };
        db.migrate().await?;
        Ok(db)
    }

    /// In-memory database, for tests and ephemeral sessions.
    pub async fn open_memory() -> Result<Self, DbError> {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            // The only connection owns the database. Retiring it or dropping it
            // during a cancelled pre-acquire ping would erase the schema and data.
            .idle_timeout(None)
            .max_lifetime(None)
            .test_before_acquire(false)
            .connect("sqlite::memory:")
            .await?;
        let db = Self { pool };
        db.migrate().await?;
        Ok(db)
    }

    pub async fn migrate(&self) -> Result<(), DbError> {
        sqlx::migrate!("../../migrations").run(&self.pool).await?;
        self.index().await
    }

    /// Indexes that change no data. They are made here and not by a migration,
    /// which an older app doesn't know: it would no longer open the database.
    async fn index(&self) -> Result<(), DbError> {
        // The plays of one song, and the history grouped by song, without
        // reading it all. The id comes first: an index that starts with the
        // kind is preferred to `idx_plays_at` for one month of history, and
        // reads every play to find it.
        sqlx::query("CREATE INDEX IF NOT EXISTS idx_plays_entity ON plays(entity_id, entity_kind)")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Writes a copy of the database in `to`, where the files that were in
    /// `old` are now in `new`.
    pub async fn copy_to(&self, to: &Path, old: &Path, new: &Path) -> Result<(), DbError> {
        sqlx::query("VACUUM INTO ?1")
            .bind(to.display().to_string())
            .execute(&self.pool)
            .await?;
        let copy = Self::open(to).await?;
        copy.move_paths(old, new).await?;
        copy.close().await;
        Ok(())
    }

    /// The files that were in the folder `old` are now in `new`.
    pub async fn move_paths(&self, old: &Path, new: &Path) -> Result<(), DbError> {
        // With the separator, so that a folder beside with a longer name stays.
        let folder = |path: &Path| format!("{}{}", path.display(), std::path::MAIN_SEPARATOR);
        let (old, new) = (folder(old), folder(new));
        for (table, column) in [
            ("apple_downloads", "path"),
            ("local_tracks", "path"),
            ("local_custom", "path"),
            ("local_custom", "cover"),
        ] {
            let sql = format!(
                "UPDATE {table} SET {column} = ?2 || substr({column}, length(?1) + 1)
                 WHERE substr({column}, 1, length(?1)) = ?1"
            );
            sqlx::query(&sql)
                .bind(&old)
                .bind(&new)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    pub async fn close(&self) {
        self.pool.close().await;
    }

    // -- library ---------------------------------------------------------

    /// Inserts or updates the row identified by `path`.
    pub async fn upsert_local_track(&self, t: &LocalTrack) -> Result<i64, DbError> {
        let id = sqlx::query(
            "INSERT INTO local_tracks
                (path, title, artist, album, album_artist, track_number, disc_number, year, genre,
                 duration_ms, codec, sample_kind, sample_rate, channels, bitrate, size_bytes, modified_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)
             ON CONFLICT(path) DO UPDATE SET
                title=excluded.title, artist=excluded.artist, album=excluded.album,
                album_artist=excluded.album_artist, track_number=excluded.track_number,
                disc_number=excluded.disc_number, year=excluded.year, genre=excluded.genre,
                duration_ms=excluded.duration_ms, codec=excluded.codec,
                sample_kind=excluded.sample_kind, sample_rate=excluded.sample_rate,
                channels=excluded.channels, bitrate=excluded.bitrate,
                size_bytes=excluded.size_bytes, modified_at=excluded.modified_at
             RETURNING id",
        )
        .bind(&t.path)
        .bind(&t.title)
        .bind(&t.artist)
        .bind(&t.album)
        .bind(&t.album_artist)
        .bind(t.track_number.map(i64::from))
        .bind(t.disc_number.map(i64::from))
        .bind(t.year.map(i64::from))
        .bind(&t.genre)
        .bind(t.duration_ms.map(|v| v as i64))
        .bind(t.codec.as_str())
        .bind(format!("{:?}", t.sample_kind))
        .bind(i64::from(t.sample_rate))
        .bind(i64::from(t.channels))
        .bind(t.bitrate.map(i64::from))
        .bind(t.size_bytes as i64)
        .bind(Utc::now().timestamp())
        .fetch_one(&self.pool)
        .await?;
        Ok(id.get::<i64, _>("id"))
    }

    /// Resolve a single local song by its row id, without sorting the library.
    pub async fn local_track(&self, id: i64) -> Result<Option<LocalTrack>, DbError> {
        sqlx::query("SELECT * FROM local_tracks WHERE id = ?1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
            .map(row_to_track)
            .transpose()
    }

    /// A file the editor opened or just saved, with its original import time.
    pub async fn local_track_by_path(
        &self,
        path: &str,
    ) -> Result<Option<(LocalTrack, Option<i64>)>, DbError> {
        sqlx::query(
            "SELECT *, unixepoch(added_at) * 1000 AS added_ms FROM local_tracks WHERE path = ?1",
        )
        .bind(path)
        .fetch_optional(&self.pool)
        .await?
        .map(dated_track)
        .transpose()
    }

    /// All library rows, alphabetical by artist then album then disc/track.
    pub async fn list_local_tracks(&self) -> Result<Vec<LocalTrack>, DbError> {
        self.local_track_rows()
            .await?
            .into_iter()
            .map(row_to_track)
            .collect()
    }

    /// Import dates come from the original insert. Editing a file leaves
    /// that timestamp unchanged. Read it in the same query as the songs.
    pub async fn local_tracks_with_dates(&self) -> Result<Vec<(LocalTrack, Option<i64>)>, DbError> {
        self.local_track_rows()
            .await?
            .into_iter()
            .map(dated_track)
            .collect()
    }

    async fn local_track_rows(&self) -> Result<Vec<sqlx::sqlite::SqliteRow>, DbError> {
        let rows = sqlx::query(
            "SELECT id, path, title, artist, album, album_artist, track_number, disc_number, year,
                    genre, duration_ms, codec, sample_kind, sample_rate, channels, bitrate, size_bytes,
                    unixepoch(added_at) * 1000 AS added_ms
             FROM local_tracks
             ORDER BY artist COLLATE NOCASE, album COLLATE NOCASE, disc_number, track_number, title COLLATE NOCASE",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn delete_local_track(&self, path: &str) -> Result<u64, DbError> {
        sqlx::query("DELETE FROM local_custom WHERE path = ?1")
            .bind(path)
            .execute(&self.pool)
            .await?;
        let res = sqlx::query("DELETE FROM local_tracks WHERE path = ?1")
            .bind(path)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected())
    }

    pub async fn local_track_count(&self) -> Result<i64, DbError> {
        let row = sqlx::query("SELECT COUNT(*) AS n FROM local_tracks")
            .fetch_one(&self.pool)
            .await?;
        Ok(row.get::<i64, _>("n"))
    }

    // -- Apple Music offline downloads -----------------------------------

    /// Inserts a download or replaces its mutable state while preserving its
    /// creation time. The caller owns the final path; temporary files never
    /// need to be represented in the registry.
    pub async fn upsert_apple_download(&self, record: &DownloadRecord) -> Result<(), DbError> {
        let quality = record
            .quality
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        sqlx::query(
            "INSERT INTO apple_downloads
                (apple_id, path, quality, status, size_bytes, error)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(apple_id) DO UPDATE SET
                path=excluded.path, quality=excluded.quality, status=excluded.status,
                size_bytes=excluded.size_bytes, error=excluded.error,
                updated_at=datetime('now')",
        )
        .bind(&record.apple_id)
        .bind(&record.path)
        .bind(quality)
        .bind(record.status.as_str())
        .bind(record.size_bytes as i64)
        .bind(&record.error)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn apple_download(&self, apple_id: &str) -> Result<Option<DownloadRecord>, DbError> {
        let row = sqlx::query(
            "SELECT apple_id, path, quality, status, size_bytes, error
             FROM apple_downloads WHERE apple_id = ?1",
        )
        .bind(apple_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(row_to_download).transpose()
    }

    /// Every known download, including failed and in-progress rows.
    pub async fn list_apple_downloads(&self) -> Result<Vec<DownloadRecord>, DbError> {
        let rows = sqlx::query(
            "SELECT apple_id, path, quality, status, size_bytes, error
             FROM apple_downloads ORDER BY apple_id COLLATE NOCASE",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(row_to_download).collect()
    }

    /// Deletes a registry row and reports whether it existed.
    pub async fn delete_apple_download(&self, apple_id: &str) -> Result<bool, DbError> {
        let result = sqlx::query("DELETE FROM apple_downloads WHERE apple_id = ?1")
            .bind(apple_id)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() != 0)
    }

    /// Resolves an Apple id only when the complete download is marked ready.
    /// Filesystem existence is checked by the playback-facing service.
    pub async fn apple_download_path(&self, apple_id: &str) -> Result<Option<String>, DbError> {
        let row = sqlx::query(
            "SELECT path FROM apple_downloads
             WHERE apple_id = ?1 AND status = ?2",
        )
        .bind(apple_id)
        .bind(DownloadStatus::Completed.as_str())
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| r.get::<String, _>("path")))
    }

    // -- hand-edited tracks ----------------------------------------------

    pub async fn custom_info(&self, path: &str) -> Result<Option<CustomInfo>, DbError> {
        let row = sqlx::query("SELECT composer, comment, cover FROM local_custom WHERE path = ?1")
            .bind(path)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|r| CustomInfo {
            composer: r.get("composer"),
            comment: r.get("comment"),
            cover: r.get("cover"),
        }))
    }

    pub async fn set_custom_info(&self, path: &str, info: &CustomInfo) -> Result<(), DbError> {
        sqlx::query(
            "INSERT OR REPLACE INTO local_custom (path, composer, comment, cover)
             VALUES (?1,?2,?3,?4)",
        )
        .bind(path)
        .bind(&info.composer)
        .bind(&info.comment)
        .bind(&info.cover)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    // -- properties kept only on this computer -----------------------------

    /// The JSON document saved for `track_id` by the Properties window.
    pub async fn track_props(&self, track_id: &str) -> Result<Option<String>, DbError> {
        let row = sqlx::query("SELECT json FROM track_props WHERE track_id = ?1")
            .bind(track_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|r| r.get("json")))
    }

    /// The properties of every track that has some, by its id.
    pub async fn all_track_props(&self) -> Result<Vec<(String, String)>, DbError> {
        let rows = sqlx::query("SELECT track_id, json FROM track_props")
            .fetch_all(&self.pool)
            .await?;
        let pair = |r: sqlx::sqlite::SqliteRow| (r.get("track_id"), r.get("json"));
        Ok(rows.into_iter().map(pair).collect())
    }

    pub async fn set_track_props(&self, track_id: &str, json: &str) -> Result<(), DbError> {
        sqlx::query("INSERT OR REPLACE INTO track_props (track_id, json) VALUES (?1, ?2)")
            .bind(track_id)
            .bind(json)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// How many times and when `entity_id` was played, from the local history.
    pub async fn play_stats(&self, entity_id: &str) -> Result<(i64, Option<String>), DbError> {
        let row = sqlx::query(
            "SELECT COUNT(*) AS n, MAX(played_at) AS last FROM plays WHERE entity_id = ?1",
        )
        .bind(entity_id)
        .fetch_one(&self.pool)
        .await?;
        Ok((row.get::<i64, _>("n"), row.get::<Option<String>, _>("last")))
    }

    /// How many times anything of a kind was played.
    pub async fn play_count(&self, entity_kind: &str) -> Result<i64, DbError> {
        let row = sqlx::query("SELECT COUNT(*) AS n FROM plays WHERE entity_kind = ?1")
            .bind(entity_kind)
            .fetch_one(&self.pool)
            .await?;
        Ok(row.get("n"))
    }

    /// The most played ids of a kind with their plays, the most played first.
    pub async fn most_played(
        &self,
        entity_kind: &str,
        limit: u32,
    ) -> Result<Vec<(String, i64)>, DbError> {
        Ok(self.play_summary(entity_kind, None, limit).await?.top)
    }

    /// Local calendar dates, from the first midnight up to (but excluding)
    /// the last. History is stored in UTC, so convert each boundary separately.
    pub async fn play_summary(
        &self,
        entity_kind: &str,
        dates: Option<std::ops::Range<NaiveDate>>,
        limit: u32,
    ) -> Result<PlaySummary, DbError> {
        // Window totals include songs beyond the top few. Keep one row to
        // read those totals even when only the counts were requested.
        let mut query = sqlx::QueryBuilder::new(
            "SELECT entity_id, COUNT(*) AS n, SUM(COUNT(*)) OVER () AS total,
                    COUNT(*) OVER () AS items,
                    SUM(SUM(MAX(ms_played, 0))) OVER () AS heard,
                    SUM(SUM(ms_played > 0 AND completed = 1)) OVER () AS finished
             FROM plays WHERE entity_kind = ",
        );
        query.push_bind(entity_kind);
        // Keep the date range indexable. A nullable OR here scans all history
        // even for the current month.
        if let Some(range) = dates {
            query
                .push(" AND played_at >= datetime(")
                .push_bind(range.start)
                .push(", 'utc') AND played_at < datetime(")
                .push_bind(range.end)
                .push(", 'utc')");
        }
        let rows = query
            .push(" GROUP BY entity_id ORDER BY n DESC, MAX(played_at) DESC, entity_id LIMIT ")
            .push_bind(i64::from(limit.max(1)))
            .build()
            .fetch_all(&self.pool)
            .await?;
        let Some(first) = rows.first() else {
            return Ok(PlaySummary::default());
        };
        Ok(PlaySummary {
            plays: first.get("total"),
            unique: first.get::<i64, _>("items") as usize,
            listened_ms: first.get::<i64, _>("heard") as u64,
            finished: first.get("finished"),
            top: rows
                .iter()
                .take(limit as usize)
                .map(|r| (r.get("entity_id"), r.get("n")))
                .collect(),
        })
    }

    /// Cover image path of every track that has one, by file path.
    pub async fn custom_covers(&self) -> Result<HashMap<String, String>, DbError> {
        let rows = sqlx::query("SELECT path, cover FROM local_custom WHERE cover IS NOT NULL")
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(|r| (r.get("path"), r.get("cover")))
            .collect())
    }

    // -- folders ---------------------------------------------------------

    pub async fn add_folder(&self, path: &str) -> Result<(), DbError> {
        sqlx::query("INSERT OR IGNORE INTO library_folders (path) VALUES (?1)")
            .bind(path)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn remove_folder(&self, path: &str) -> Result<(), DbError> {
        sqlx::query("DELETE FROM library_folders WHERE path = ?1")
            .bind(path)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn folders(&self) -> Result<Vec<String>, DbError> {
        let rows = sqlx::query("SELECT path FROM library_folders ORDER BY path COLLATE NOCASE")
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.iter().map(|r| r.get::<String, _>("path")).collect())
    }

    // -- history ---------------------------------------------------------

    pub async fn begin_play(&self, kind: &str, id: &str) -> Result<StartedPlay, DbError> {
        let row = self.insert_play(kind, id, 0, false).await?;
        Ok(StartedPlay {
            db: self.clone(),
            row,
        })
    }

    pub async fn record_play(
        &self,
        entity_kind: &str,
        entity_id: &str,
        ms: u64,
        completed: bool,
    ) -> Result<(), DbError> {
        self.insert_play(entity_kind, entity_id, ms, completed)
            .await?;
        Ok(())
    }

    async fn insert_play(
        &self,
        entity_kind: &str,
        entity_id: &str,
        ms: u64,
        completed: bool,
    ) -> Result<i64, DbError> {
        let inserted = sqlx::query(
            "INSERT INTO plays (entity_kind, entity_id, played_at, ms_played, completed)
             VALUES (?1, ?2, datetime('now'), ?3, ?4)",
        )
        .bind(entity_kind)
        .bind(entity_id)
        .bind(ms as i64)
        .bind(i64::from(completed))
        .execute(&self.pool)
        .await?;
        Ok(inserted.last_insert_rowid())
    }

    /// Most recently played entity ids (already de-duplicated, newest first).
    pub async fn recent_ids(&self, entity_kind: &str, limit: u32) -> Result<Vec<String>, DbError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let limit = i64::from(limit);
        // History asks for 100 songs on startup. Try the newest plays first.
        // Sorting ties the same way inside and outside the window means an
        // older row cannot displace a full result, even at the same second.
        if limit <= 512 {
            let window = limit * 2;
            let recent: Vec<(String, i64)> = sqlx::query_as(
                "SELECT entity_id, COUNT(*)
                 FROM (SELECT entity_id, played_at FROM plays INDEXED BY idx_plays_at
                       WHERE entity_kind = ?1 ORDER BY played_at DESC, entity_id LIMIT ?3)
                 GROUP BY entity_id ORDER BY MAX(played_at) DESC, entity_id LIMIT ?2",
            )
            .bind(entity_kind)
            .bind(limit)
            .bind(window)
            .fetch_all(&self.pool)
            .await?;
            if recent.len() as i64 == limit || recent.iter().map(|(_, n)| n).sum::<i64>() < window {
                return Ok(recent.into_iter().map(|(id, _)| id).collect());
            }
        }

        // Many repeat plays can fill the window before enough songs are found.
        let ids = sqlx::query_scalar(
            "SELECT entity_id FROM plays WHERE entity_kind = ?1
             GROUP BY entity_id ORDER BY MAX(played_at) DESC, entity_id LIMIT ?2",
        )
        .bind(entity_kind)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(ids)
    }

    pub async fn clear_history(&self) -> Result<(), DbError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM plays").execute(&mut *tx).await?;
        sqlx::query("DELETE FROM key_value WHERE key GLOB 'play_skip:*'")
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    // -- favourites ------------------------------------------------------

    pub async fn set_favourite(
        &self,
        entity_kind: &str,
        entity_id: &str,
        fav: bool,
    ) -> Result<(), DbError> {
        if fav {
            sqlx::query(
                "INSERT OR IGNORE INTO favourites (entity_kind, entity_id) VALUES (?1, ?2)",
            )
            .bind(entity_kind)
            .bind(entity_id)
            .execute(&self.pool)
            .await?;
        } else {
            sqlx::query("DELETE FROM favourites WHERE entity_kind = ?1 AND entity_id = ?2")
                .bind(entity_kind)
                .bind(entity_id)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    pub async fn is_favourite(&self, entity_kind: &str, entity_id: &str) -> Result<bool, DbError> {
        let row = sqlx::query("SELECT 1 FROM favourites WHERE entity_kind = ?1 AND entity_id = ?2")
            .bind(entity_kind)
            .bind(entity_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.is_some())
    }

    pub async fn favourites(&self, entity_kind: &str) -> Result<Vec<String>, DbError> {
        let rows = sqlx::query(
            "SELECT entity_id FROM favourites WHERE entity_kind = ?1 ORDER BY added_at DESC",
        )
        .bind(entity_kind)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .iter()
            .map(|r| r.get::<String, _>("entity_id"))
            .collect())
    }

    // -- playlists -------------------------------------------------------

    pub async fn create_playlist(
        &self,
        name: &str,
        description: Option<&str>,
    ) -> Result<i64, DbError> {
        let row =
            sqlx::query("INSERT INTO playlists (name, description) VALUES (?1, ?2) RETURNING id")
                .bind(name)
                .bind(description)
                .fetch_one(&self.pool)
                .await?;
        Ok(row.get::<i64, _>("id"))
    }

    /// Save a whole draft at once. Readers never see a half-written queue.
    pub async fn create_playlist_with_tracks(
        &self,
        name: &str,
        description: Option<&str>,
        cover: &str,
        tracks: &[am_core::Track],
    ) -> Result<i64, DbError> {
        let mut tx = self.pool.begin().await?;
        let row: i64 = sqlx::query_scalar(
            "INSERT INTO playlists (name, description) VALUES (?1, ?2) RETURNING id",
        )
        .bind(name)
        .bind(description)
        .fetch_one(&mut *tx)
        .await?;
        // Reset the cover even for an empty draft or a reused playlist id.
        sqlx::query("INSERT OR REPLACE INTO key_value (key, value) VALUES (?1, ?2)")
            .bind(playlist_cover_key(row))
            .bind(cover)
            .execute(&mut *tx)
            .await?;

        // Bound both the parameter count and temporary copies of the metadata.
        let mut position = 0_i64;
        for batch in tracks.chunks(200) {
            let mut metadata = Vec::with_capacity(batch.len());
            for track in batch {
                let json = serde_json::to_string(track).map_err(DbError::TrackMetadata)?;
                metadata.push((track_metadata_key(track.id.as_str()), json));
            }
            sqlx::QueryBuilder::new("INSERT OR REPLACE INTO key_value (key, value) ")
                .push_values(metadata, |mut row, (key, json)| {
                    row.push_bind(key).push_bind(json);
                })
                .build()
                .execute(&mut *tx)
                .await?;
            sqlx::QueryBuilder::new(
                "INSERT INTO playlist_items (playlist_id, position, entity_kind, entity_id) ",
            )
            .push_values(batch, |mut item, track| {
                item.push_bind(row)
                    .push_bind(position)
                    .push_bind("track")
                    .push_bind(track.id.as_str());
                position += 1;
            })
            .build()
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(row)
    }

    pub async fn playlists(&self) -> Result<Vec<Playlist>, DbError> {
        let rows = sqlx::query(
            "SELECT id, name, description, apple_id, CAST(strftime('%Y',created_at) AS INTEGER) AS year FROM playlists ORDER BY name COLLATE NOCASE",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let id: i64 = r.get("id");
            out.push(Playlist {
                id,
                name: r.get("name"),
                description: r.get("description"),
                apple_id: r.get("apple_id"),
                library_year: r.get("year"),
                items: self.playlist_items(id).await?,
            });
        }
        Ok(out)
    }

    /// Links a local playlist to the cloud playlist created from it.
    pub async fn set_playlist_apple_id(&self, id: i64, apple_id: &str) -> Result<(), DbError> {
        sqlx::query("UPDATE playlists SET apple_id = ?2 WHERE id = ?1")
            .bind(id)
            .bind(apple_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The id of the cloud playlist linked to a local one, when there is one.
    pub async fn playlist_apple_id(&self, id: i64) -> Result<Option<String>, DbError> {
        let row = sqlx::query("SELECT apple_id FROM playlists WHERE id = ?1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.and_then(|r| r.get::<Option<String>, _>("apple_id")))
    }

    /// The local playlist linked to a cloud playlist id, when there is one.
    pub async fn playlist_row_by_apple_id(&self, apple_id: &str) -> Result<Option<i64>, DbError> {
        let row = sqlx::query("SELECT id FROM playlists WHERE apple_id = ?1")
            .bind(apple_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|r| r.get::<i64, _>("id")))
    }

    pub async fn rename_playlist(&self, id: i64, name: &str) -> Result<(), DbError> {
        sqlx::query("UPDATE playlists SET name = ?2, updated_at = datetime('now') WHERE id = ?1")
            .bind(id)
            .bind(name)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn delete_playlist(&self, id: i64) -> Result<(), DbError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM playlist_items WHERE playlist_id = ?1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM playlists WHERE id = ?1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn append_playlist_item(
        &self,
        playlist_id: i64,
        kind: &str,
        entity_id: &str,
    ) -> Result<(), DbError> {
        let row = sqlx::query(
            "SELECT COALESCE(MAX(position), -1) + 1 AS next FROM playlist_items WHERE playlist_id = ?1",
        )
        .bind(playlist_id)
        .fetch_one(&self.pool)
        .await?;
        let pos: i64 = row.get("next");
        sqlx::query("INSERT INTO playlist_items (playlist_id, position, entity_kind, entity_id) VALUES (?1,?2,?3,?4)")
            .bind(playlist_id)
            .bind(pos)
            .bind(kind)
            .bind(entity_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Inserts an entry at the beginning of a local playlist, rewriting the
    /// positions in one transaction so the order stays gapless.
    pub async fn prepend_playlist_item(
        &self,
        playlist_id: i64,
        kind: &str,
        entity_id: &str,
    ) -> Result<(), DbError> {
        let mut tx = self.pool.begin().await?;
        let rows = sqlx::query(
            "SELECT entity_kind, entity_id FROM playlist_items WHERE playlist_id = ?1 ORDER BY position",
        )
        .bind(playlist_id)
        .fetch_all(&mut *tx)
        .await?;
        let mut items: Vec<(String, String)> = rows
            .iter()
            .map(|row| {
                (
                    row.get::<String, _>("entity_kind"),
                    row.get::<String, _>("entity_id"),
                )
            })
            .collect();
        items.insert(0, (kind.to_string(), entity_id.to_string()));
        sqlx::query("DELETE FROM playlist_items WHERE playlist_id = ?1")
            .bind(playlist_id)
            .execute(&mut *tx)
            .await?;
        for (position, (kind, entity_id)) in items.iter().enumerate() {
            sqlx::query(
                "INSERT INTO playlist_items (playlist_id, position, entity_kind, entity_id) VALUES (?1, ?2, ?3, ?4)",
            )
            .bind(playlist_id)
            .bind(position as i64)
            .bind(kind)
            .bind(entity_id)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query("UPDATE playlists SET updated_at = datetime('now') WHERE id = ?1")
            .bind(playlist_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Takes every copy of an entry out of a playlist.
    pub async fn remove_playlist_entity(
        &self,
        playlist_id: i64,
        entity_id: &str,
    ) -> Result<(), DbError> {
        sqlx::query("DELETE FROM playlist_items WHERE playlist_id = ?1 AND entity_id = ?2")
            .bind(playlist_id)
            .bind(entity_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn remove_playlist_item(
        &self,
        playlist_id: i64,
        position: i64,
    ) -> Result<(), DbError> {
        sqlx::query("DELETE FROM playlist_items WHERE playlist_id = ?1 AND position = ?2")
            .bind(playlist_id)
            .bind(position)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Moves the item at `from` where the one at `to` is, as a drag does. The
    /// positions are rewritten, so the order stays gapless and duplicates keep
    /// their own place. Returns `false` when a position points outside the
    /// playlist or the move does not change it.
    pub async fn move_playlist_item(
        &self,
        playlist_id: i64,
        from: usize,
        to: usize,
    ) -> Result<bool, DbError> {
        let mut tx = self.pool.begin().await?;
        let rows = sqlx::query(
            "SELECT entity_kind, entity_id FROM playlist_items WHERE playlist_id = ?1 ORDER BY position",
        )
        .bind(playlist_id)
        .fetch_all(&mut *tx)
        .await?;
        let mut items: Vec<(String, String)> = rows
            .iter()
            .map(|r| {
                (
                    r.get::<String, _>("entity_kind"),
                    r.get::<String, _>("entity_id"),
                )
            })
            .collect();
        if from >= items.len() || to >= items.len() || from == to {
            return Ok(false);
        }
        let item = items.remove(from);
        items.insert(to, item);
        sqlx::query("DELETE FROM playlist_items WHERE playlist_id = ?1")
            .bind(playlist_id)
            .execute(&mut *tx)
            .await?;
        for (position, (kind, entity_id)) in items.iter().enumerate() {
            sqlx::query(
                "INSERT INTO playlist_items (playlist_id, position, entity_kind, entity_id) VALUES (?1, ?2, ?3, ?4)",
            )
            .bind(playlist_id)
            .bind(position as i64)
            .bind(kind)
            .bind(entity_id)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query("UPDATE playlists SET updated_at = datetime('now') WHERE id = ?1")
            .bind(playlist_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(true)
    }

    pub async fn playlist_items(&self, playlist_id: i64) -> Result<Vec<(String, String)>, DbError> {
        let rows = sqlx::query(
            "SELECT entity_kind, entity_id FROM playlist_items WHERE playlist_id = ?1 ORDER BY position",
        )
        .bind(playlist_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .iter()
            .map(|r| {
                (
                    r.get::<String, _>("entity_kind"),
                    r.get::<String, _>("entity_id"),
                )
            })
            .collect())
    }

    // -- analysis cache --------------------------------------------------

    pub async fn put_analysis(
        &self,
        fingerprint: &str,
        algorithm: &str,
        payload: &str,
    ) -> Result<(), DbError> {
        sqlx::query(
            "INSERT INTO analysis_cache (fingerprint, algorithm, payload)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(fingerprint, algorithm) DO UPDATE SET payload = excluded.payload,
                created_at = datetime('now')",
        )
        .bind(fingerprint)
        .bind(algorithm)
        .bind(payload)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_analysis(
        &self,
        fingerprint: &str,
        algorithm: &str,
    ) -> Result<Option<String>, DbError> {
        let row = sqlx::query(
            "SELECT payload FROM analysis_cache WHERE fingerprint = ?1 AND algorithm = ?2",
        )
        .bind(fingerprint)
        .bind(algorithm)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| r.get::<String, _>("payload")))
    }

    // -- queue / kv ------------------------------------------------------

    pub async fn save_queue(&self, payload: &str, position: i64) -> Result<(), DbError> {
        sqlx::query(
            "INSERT INTO queue_state (id, payload, position) VALUES (1, ?1, ?2)
             ON CONFLICT(id) DO UPDATE SET payload = excluded.payload, position = excluded.position,
                updated_at = datetime('now')",
        )
        .bind(payload)
        .bind(position)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn load_queue(&self) -> Result<Option<(String, i64)>, DbError> {
        let row = sqlx::query("SELECT payload, position FROM queue_state WHERE id = 1")
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|r| (r.get::<String, _>("payload"), r.get::<i64, _>("position"))))
    }

    pub async fn set_kv(&self, key: &str, value: &str) -> Result<(), DbError> {
        sqlx::query("INSERT INTO key_value (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
            .bind(key)
            .bind(value)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Cached tracks in request order, including repeated ids. Missing or
    /// unreadable metadata is skipped, as it is for a single lookup.
    pub async fn cached_tracks(
        &self,
        ids: impl IntoIterator<Item = String>,
    ) -> Result<Vec<am_core::Track>, DbError> {
        let mut keys = ids.into_iter().map(|id| track_metadata_key(&id));
        let mut tracks = Vec::new();
        loop {
            // Decode one batch at a time, so a long queue never needs a
            // second full copy of its metadata as JSON.
            let batch: Vec<_> = keys.by_ref().take(256).collect();
            let rows = match batch.as_slice() {
                [] => break,
                [key] => self.get_kv(key).await?.into_iter().collect(),
                _ => sqlx::QueryBuilder::new("WITH requested (position, key) AS (")
                    .push_values(batch.iter().enumerate(), |mut item, (position, key)| {
                        item.push_bind(position as i64).push_bind(key);
                    })
                    .push(") SELECT value FROM requested JOIN key_value USING (key) ORDER BY position")
                    .build_query_scalar::<String>()
                    .fetch_all(&self.pool)
                    .await?,
            };
            tracks.extend(
                rows.iter()
                    .filter_map(|json| serde_json::from_str::<am_core::Track>(json).ok()),
            );
        }
        Ok(tracks)
    }

    pub async fn get_kv(&self, key: &str) -> Result<Option<String>, DbError> {
        let row = sqlx::query("SELECT value FROM key_value WHERE key = ?1")
            .bind(key)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|r| r.get::<String, _>("value")))
    }
}

fn row_to_download(r: sqlx::sqlite::SqliteRow) -> Result<DownloadRecord, DbError> {
    let quality: Option<String> = r.get("quality");
    let quality = quality
        .map(|json| serde_json::from_str::<SourceQuality>(&json))
        .transpose()?;
    let status: String = r.get("status");
    Ok(DownloadRecord {
        apple_id: r.get("apple_id"),
        path: r.get("path"),
        quality,
        status: parse_download_status(&status)?,
        size_bytes: r.get::<i64, _>("size_bytes").max(0) as u64,
        error: r.get("error"),
    })
}

fn parse_download_status(value: &str) -> Result<DownloadStatus, DbError> {
    match value {
        "pending" => Ok(DownloadStatus::Pending),
        "downloading" => Ok(DownloadStatus::Downloading),
        "completed" => Ok(DownloadStatus::Completed),
        "failed" => Ok(DownloadStatus::Failed),
        other => Err(DbError::UnknownDownloadStatus(other.to_string())),
    }
}

fn dated_track(row: sqlx::sqlite::SqliteRow) -> Result<(LocalTrack, Option<i64>), DbError> {
    let added = row.try_get("added_ms")?;
    Ok((row_to_track(row)?, added))
}

fn row_to_track(r: sqlx::sqlite::SqliteRow) -> Result<LocalTrack, DbError> {
    let codec: String = r.get("codec");
    let kind: String = r.get("sample_kind");
    Ok(LocalTrack {
        id: r.get("id"),
        path: r.get("path"),
        title: r.get("title"),
        artist: r.get("artist"),
        album: r.get("album"),
        album_artist: r.get("album_artist"),
        track_number: r.get::<Option<i64>, _>("track_number").map(|v| v as u32),
        disc_number: r.get::<Option<i64>, _>("disc_number").map(|v| v as u32),
        year: r.get::<Option<i64>, _>("year").map(|v| v as u32),
        genre: r.get("genre"),
        duration_ms: r.get::<Option<i64>, _>("duration_ms").map(|v| v as u64),
        codec: parse_codec(&codec)?,
        sample_kind: parse_sample_kind(&kind)?,
        sample_rate: r.get::<i64, _>("sample_rate") as u32,
        channels: r.get::<i64, _>("channels") as u8,
        bitrate: r.get::<Option<i64>, _>("bitrate").map(|v| v as u32),
        size_bytes: r.get::<i64, _>("size_bytes") as u64,
    })
}

fn parse_codec(s: &str) -> Result<Codec, DbError> {
    Ok(match s {
        "flac" => Codec::Flac,
        "alac" => Codec::Alac,
        "aac" => Codec::Aac,
        "mp3" => Codec::Mp3,
        "ac3" => Codec::Ac3,
        "ec3" => Codec::Ec3,
        "pcm" => Codec::Pcm,
        "vorbis" => Codec::Vorbis,
        "opus" => Codec::Opus,
        other => return Err(DbError::UnknownCodec(other.to_string())),
    })
}

fn parse_sample_kind(s: &str) -> Result<SampleKind, DbError> {
    Ok(match s {
        "U8" => SampleKind::U8,
        "S16" => SampleKind::S16,
        "S24" => SampleKind::S24,
        "S32" => SampleKind::S32,
        "F32" => SampleKind::F32,
        "F64" => SampleKind::F64,
        other => return Err(DbError::UnknownSampleKind(other.to_string())),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_track(path: &str) -> LocalTrack {
        LocalTrack {
            id: 0,
            path: path.to_string(),
            title: "Title".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            album_artist: None,
            track_number: Some(1),
            disc_number: Some(1),
            year: Some(2024),
            genre: Some("Test".into()),
            duration_ms: Some(1000),
            codec: Codec::Flac,
            sample_kind: SampleKind::S24,
            sample_rate: 96_000,
            channels: 2,
            bitrate: None,
            size_bytes: 1234,
        }
    }

    #[tokio::test]
    async fn local_tracks_with_dates_keep_the_first_import() {
        let db = Db::open_memory().await.unwrap();
        let mut song = sample_track("example.flac");
        db.upsert_local_track(&song).await.unwrap();
        sqlx::query("UPDATE local_tracks SET added_at = '2020-01-01 00:00:00'")
            .execute(&db.pool)
            .await
            .unwrap();
        song.title = "Edited".into();
        db.upsert_local_track(&song).await.unwrap();
        let rows = db.local_tracks_with_dates().await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0.title, "Edited");
        assert_eq!(rows[0].1, Some(1_577_836_800_000));
    }

    #[tokio::test]
    async fn local_lookup_reads_only_the_requested_song() {
        let db = Db::open_memory().await.unwrap();
        let saved = sample_track("Two/It’s 50% _ Live.flac");
        let id = db.upsert_local_track(&saved).await.unwrap();
        let other = db
            .upsert_local_track(&sample_track("One/Live.flac"))
            .await
            .unwrap();
        let expected = db
            .local_tracks_with_dates()
            .await
            .unwrap()
            .into_iter()
            .find(|(track, _)| track.id == id)
            .unwrap();
        // An unknown codec elsewhere must not prevent opening this file.
        sqlx::query("UPDATE local_tracks SET codec = 'unknown' WHERE id = ?1")
            .bind(other)
            .execute(&db.pool)
            .await
            .unwrap();
        assert!(matches!(
            db.local_track(other).await,
            Err(DbError::UnknownCodec(_))
        ));
        assert_eq!(
            db.local_track(id).await.unwrap().as_ref(),
            Some(&expected.0)
        );
        assert_eq!(
            db.local_track_by_path(&saved.path).await.unwrap(),
            Some(expected)
        );
        assert!(db.local_track_by_path("Two/%").await.unwrap().is_none());
        db.delete_local_track(&saved.path).await.unwrap();
        assert_eq!(db.local_track(id).await.unwrap(), None);
        assert_eq!(db.local_track_by_path(&saved.path).await.unwrap(), None);
    }

    #[tokio::test]
    async fn cancelling_an_acquire_keeps_the_in_memory_library() {
        let db = Db::open_memory().await.unwrap();
        db.upsert_local_track(&sample_track("/music/a.flac"))
            .await
            .unwrap();

        // Poll once, like a request cancelled while SQLx checks out the only connection.
        for _ in 0..8 {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while db.pool.num_idle() == 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("connection was not returned");
            tokio::select! {
                biased;
                acquired = db.pool.acquire() => drop(acquired.unwrap()),
                () = std::future::ready(()) => {}
            }
            assert_eq!(db.local_track_count().await.unwrap(), 1);
        }
    }

    #[tokio::test]
    async fn an_mp3_local_track_round_trips() {
        let db = Db::open_memory().await.expect("db");
        let mut t = sample_track("/music/a.mp3");
        t.codec = Codec::Mp3;
        t.sample_kind = SampleKind::S16;
        t.sample_rate = 48_000;
        t.channels = 1;
        t.bitrate = Some(320_000);
        db.upsert_local_track(&t).await.expect("insert");
        let rows = db.list_local_tracks().await.expect("list");
        assert_eq!(rows[0].codec, Codec::Mp3);
        assert_eq!(rows[0].sample_rate, 48_000);
        assert_eq!(rows[0].channels, 1);
        assert_eq!(rows[0].bitrate, Some(320_000));
    }

    #[tokio::test]
    async fn upsert_is_idempotent() {
        let db = Db::open_memory().await.expect("db");
        let t = sample_track("/music/a.flac");
        let id1 = db.upsert_local_track(&t).await.expect("insert");
        let id2 = db.upsert_local_track(&t).await.expect("reinsert");
        assert_eq!(id1, id2);
        assert_eq!(db.local_track_count().await.expect("count"), 1);
        let rows = db.list_local_tracks().await.expect("list");
        assert_eq!(rows[0].codec, Codec::Flac);
        assert_eq!(rows[0].sample_rate, 96_000);
    }

    #[tokio::test]
    async fn listening_time_only_updates_the_play_that_started_it() {
        use std::time::Duration;
        let db = Db::open_memory().await.unwrap();
        db.record_play("track", "same", 0, false).await.unwrap();
        let first = db.begin_play("track", "same").await.unwrap();
        let second = db.begin_play("track", "same").await.unwrap();
        second.finish(Duration::from_secs(12), false).await.unwrap();
        first.finish(Duration::from_secs(80), true).await.unwrap();
        let rows: Vec<(i64, bool)> =
            sqlx::query_as("SELECT ms_played, completed FROM plays ORDER BY id")
                .fetch_all(db.pool())
                .await
                .unwrap();
        assert_eq!(rows, [(0, false), (80_000, true), (12_000, false)]);

        let total = db.play_summary("track", None, 0).await.unwrap();
        assert_eq!(
            (total.plays, total.listened_ms, total.finished),
            (3, 92_000, 1)
        );
        let late = db.begin_play("track", "same").await.unwrap();
        db.clear_history().await.unwrap();
        db.record_play("track", "same", 0, false).await.unwrap();
        late.finish(Duration::from_secs(20), true).await.unwrap();
        let rows: Vec<(i64, bool)> = sqlx::query_as("SELECT ms_played, completed FROM plays")
            .fetch_all(db.pool())
            .await
            .unwrap();
        assert_eq!(rows, [(0, false)]);
    }

    #[tokio::test]
    async fn every_codec_round_trips_through_local_tracks() {
        let db = Db::open_memory().await.expect("db");
        for codec in [
            Codec::Flac,
            Codec::Alac,
            Codec::Aac,
            Codec::Ac3,
            Codec::Ec3,
            Codec::Mp3,
            Codec::Pcm,
            Codec::Vorbis,
            Codec::Opus,
        ] {
            let mut track = sample_track(&format!("/music/{}.audio", codec.as_str()));
            track.codec = codec;
            db.upsert_local_track(&track).await.expect("insert");
        }
        let mut got: Vec<_> = db
            .list_local_tracks()
            .await
            .expect("list")
            .into_iter()
            .map(|t| t.codec)
            .collect();
        got.sort_by_key(|c| c.as_str());
        assert_eq!(
            got,
            vec![
                Codec::Aac,
                Codec::Ac3,
                Codec::Alac,
                Codec::Ec3,
                Codec::Flac,
                Codec::Mp3,
                Codec::Opus,
                Codec::Pcm,
                Codec::Vorbis,
            ]
        );
    }

    #[tokio::test]
    async fn favourites_and_history_round_trip() {
        let db = Db::open_memory().await.expect("db");
        db.set_favourite("apple", "123", true).await.expect("fav");
        assert!(db.is_favourite("apple", "123").await.expect("check"));
        db.set_favourite("apple", "123", false)
            .await
            .expect("unfav");
        assert!(!db.is_favourite("apple", "123").await.expect("check"));

        db.record_play("apple", "123", 5000, false)
            .await
            .expect("play");
        db.record_play("apple", "456", 5000, true)
            .await
            .expect("play");
        let recent = db.recent_ids("apple", 10).await.expect("recent");
        assert_eq!(recent.len(), 2);
    }

    #[tokio::test]
    async fn each_file_connection_waits_for_a_busy_writer() {
        let directory = tempfile::tempdir().unwrap();
        let db = Db::open(&directory.path().join("library.db"))
            .await
            .unwrap();
        let mut held = Vec::new();
        for _ in 0..db.pool.options().get_max_connections() {
            let mut connection = db.pool.acquire().await.unwrap();
            let timeout: i64 = sqlx::query_scalar("PRAGMA busy_timeout")
                .fetch_one(&mut *connection)
                .await
                .unwrap();
            assert_eq!(timeout, 5_000);
            held.push(connection);
        }
        drop(held);
        db.close().await;
    }

    #[tokio::test]
    async fn history_uses_the_same_ids_across_kinds_without_mixing_summaries() {
        let db = Db::open_memory().await.unwrap();
        sqlx::query(
            "INSERT INTO plays (entity_kind, entity_id, played_at) VALUES
             ('track', 'a', '2026-01-02'), ('album', 'a', '2026-01-05'),
             ('track', 'b', '2026-01-04'), ('track', 'a', '2026-01-03')",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        assert_eq!(
            db.play_stats("a").await.unwrap(),
            (3, Some("2026-01-05".into()))
        );
        assert_eq!(db.recent_ids("track", 2).await.unwrap(), ["b", "a"]);
        assert_eq!(
            db.most_played("track", 2).await.unwrap(),
            [("a".into(), 2), ("b".into(), 1)]
        );
    }

    #[tokio::test]
    async fn recent_history_finds_older_songs_after_repeats_and_orders_ties() {
        let db = Db::open_memory().await.unwrap();
        sqlx::query(
            "INSERT INTO plays (entity_kind, entity_id, played_at) VALUES
             ('track', 'd', '2026-01-01'), ('track', 'b', '2026-01-02'),
             ('track', 'c', '2026-01-02'), ('track', 'a', '2026-01-02'),
             ('track', 'd', '2026-01-02'), ('album', 'e', '2026-01-03')",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        assert!(db.recent_ids("track", 0).await.unwrap().is_empty());
        assert_eq!(db.recent_ids("track", 1).await.unwrap(), ["a"]);
        assert_eq!(db.recent_ids("track", 2).await.unwrap(), ["a", "b"]);
        // Six repeats fill the short read for a three-song request.
        sqlx::query(
            "INSERT INTO plays (entity_kind, entity_id, played_at)
             SELECT 'track', 'd', '2026-01-04' FROM plays",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        assert_eq!(db.recent_ids("track", 3).await.unwrap(), ["d", "a", "b"]);
        assert_eq!(
            db.recent_ids("track", u32::MAX).await.unwrap(),
            ["d", "a", "b", "c"]
        );
        db.clear_history().await.unwrap();
        assert!(db.recent_ids("track", 100).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn play_summary_counts_the_whole_local_period_before_limiting() {
        let db = Db::open_memory().await.expect("db");
        sqlx::query(
            "INSERT INTO plays (entity_kind, entity_id, played_at) VALUES
             ('track', 'old', datetime('2024-01-31 23:59:59', 'utc')),
             ('track', 'a',   datetime('2024-02-01 00:00:00', 'utc')),
             ('track', 'b',   datetime('2024-02-10 12:00:00', 'utc')),
             ('track', 'c',   datetime('2024-02-11 12:00:00', 'utc')),
             ('other', 'b',   datetime('2024-02-12 12:00:00', 'utc')),
             ('track', 'a',   datetime('2024-02-29 23:59:59', 'utc')),
             ('track', 'new', datetime('2024-03-01 00:00:00', 'utc'))",
        )
        .execute(&db.pool)
        .await
        .expect("plays");
        let start = NaiveDate::from_ymd_opt(2024, 2, 1).unwrap();
        let end = NaiveDate::from_ymd_opt(2024, 3, 1).unwrap();
        let february = db.play_summary("track", Some(start..end), 2).await.unwrap();
        assert_eq!((february.plays, february.unique), (4, 3));
        assert_eq!(february.top, [("a".into(), 2), ("c".into(), 1)]);
        let all = db.play_summary("track", None, 0).await.unwrap();
        assert_eq!((all.plays, all.unique), (6, 5));
        assert!(all.top.is_empty());
        db.clear_history().await.unwrap();
        assert_eq!(
            db.play_summary("track", None, 5).await.unwrap(),
            PlaySummary::default()
        );
    }

    #[tokio::test]
    async fn playlists_keep_order() {
        let db = Db::open_memory().await.expect("db");
        let id = db.create_playlist("Mix", None).await.expect("create");
        db.append_playlist_item(id, "apple", "1").await.expect("a");
        db.append_playlist_item(id, "apple", "2").await.expect("b");
        db.append_playlist_item(id, "apple", "3").await.expect("c");
        db.remove_playlist_item(id, 1).await.expect("remove");
        let items = db.playlist_items(id).await.expect("items");
        assert_eq!(
            items,
            vec![("apple".into(), "1".into()), ("apple".into(), "3".into())]
        );
    }

    #[tokio::test]
    async fn prepending_a_playlist_item_puts_it_first() {
        let db = Db::open_memory().await.expect("db");
        let id = db.create_playlist("Mix", None).await.expect("create");
        db.append_playlist_item(id, "apple", "1").await.expect("a");
        db.append_playlist_item(id, "apple", "2").await.expect("b");
        db.prepend_playlist_item(id, "apple", "new")
            .await
            .expect("prepend");
        let items = db.playlist_items(id).await.expect("items");
        assert_eq!(
            items,
            vec![
                ("apple".into(), "new".into()),
                ("apple".into(), "1".into()),
                ("apple".into(), "2".into()),
            ]
        );
    }

    #[tokio::test]
    async fn moving_a_playlist_item_rewrites_the_order() {
        let db = Db::open_memory().await.expect("db");
        let id = db.create_playlist("Mix", None).await.expect("create");
        for n in ["1", "2", "3", "4"] {
            db.append_playlist_item(id, "apple", n).await.expect("add");
        }
        let ids = || async {
            db.playlist_items(id)
                .await
                .expect("items")
                .into_iter()
                .map(|(_, entity)| entity)
                .collect::<Vec<_>>()
        };
        // The last song to the top, and back where it was.
        assert!(db.move_playlist_item(id, 3, 0).await.expect("move up"));
        assert_eq!(ids().await, ["4", "1", "2", "3"]);
        assert!(db.move_playlist_item(id, 0, 3).await.expect("move down"));
        assert_eq!(ids().await, ["1", "2", "3", "4"]);
        // A duplicate of an entry moves on its own.
        db.append_playlist_item(id, "apple", "2")
            .await
            .expect("add");
        assert!(db.move_playlist_item(id, 4, 1).await.expect("move"));
        assert_eq!(ids().await, ["1", "2", "2", "3", "4"]);
        assert!(db.move_playlist_item(id, 2, 4).await.expect("move"));
        assert_eq!(ids().await, ["1", "2", "3", "4", "2"]);
        // Outside the playlist and in place: refused, order untouched.
        assert!(!db.move_playlist_item(id, 9, 0).await.expect("far"));
        assert!(!db.move_playlist_item(id, 1, 1).await.expect("same"));
        assert_eq!(ids().await, ["1", "2", "3", "4", "2"]);
    }

    #[tokio::test]
    async fn analysis_cache_is_keyed_by_algorithm() {
        let db = Db::open_memory().await.expect("db");
        assert!(db.get_analysis("fp", "bpm").await.expect("get").is_none());
        db.put_analysis("fp", "bpm", "128").await.expect("put");
        assert_eq!(
            db.get_analysis("fp", "bpm").await.expect("get"),
            Some("128".into())
        );
        assert!(db.get_analysis("fp", "key").await.expect("get").is_none());
    }

    #[tokio::test]
    async fn queue_snapshot_survives() {
        let db = Db::open_memory().await.expect("db");
        assert!(db.load_queue().await.expect("load").is_none());
        db.save_queue("[\"a\"]", 3).await.expect("save");
        assert_eq!(
            db.load_queue().await.expect("load"),
            Some(("[\"a\"]".into(), 3))
        );
    }

    #[tokio::test]
    async fn apple_download_registry_round_trips_and_filters_playback_paths() {
        let db = Db::open_memory().await.expect("db");
        let quality = SourceQuality::new(
            Codec::Alac,
            SampleKind::S24,
            96_000,
            am_core::ChannelLayout::Stereo,
        );
        let completed = DownloadRecord {
            apple_id: "123".into(),
            path: "/downloads/123.m4a".into(),
            quality: Some(quality),
            status: DownloadStatus::Completed,
            size_bytes: 456,
            error: None,
        };
        db.upsert_apple_download(&completed)
            .await
            .expect("completed row");
        let failed = DownloadRecord {
            apple_id: "456".into(),
            path: "/downloads/456.m4a".into(),
            quality: None,
            status: DownloadStatus::Failed,
            size_bytes: 0,
            error: Some("network".into()),
        };
        db.upsert_apple_download(&failed).await.expect("failed row");

        assert_eq!(
            db.apple_download("123").await.expect("get"),
            Some(completed)
        );
        assert_eq!(
            db.apple_download_path("123").await.expect("path"),
            Some("/downloads/123.m4a".into())
        );
        assert_eq!(db.apple_download_path("456").await.expect("path"), None);
        assert_eq!(db.list_apple_downloads().await.expect("list").len(), 2);
        assert!(db.delete_apple_download("123").await.expect("delete"));
        assert!(!db.delete_apple_download("123").await.expect("delete again"));
        assert_eq!(db.apple_download("123").await.expect("get"), None);
    }

    #[tokio::test]
    async fn apple_download_survives_a_database_reopen() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("registry.db");
        let record = DownloadRecord {
            apple_id: "persistent".into(),
            path: "/downloads/persistent.m4a".into(),
            quality: None,
            status: DownloadStatus::Completed,
            size_bytes: 99,
            error: None,
        };
        {
            let db = Db::open(&path).await.expect("open");
            db.upsert_apple_download(&record).await.expect("insert");
            db.close().await;
        }
        let db = Db::open(&path).await.expect("reopen");
        assert_eq!(
            db.apple_download("persistent").await.expect("get"),
            Some(record)
        );
        db.close().await;
    }

    #[tokio::test]
    async fn a_copy_points_to_the_new_folder() {
        let root = tempfile::tempdir().expect("folder");
        let (old, new) = (root.path().join("data"), root.path().join("new"));
        let db = Db::open(&old.join("library.sqlite")).await.expect("open");
        let inside = old.join("covers").join("a.jpg");
        let outside = root.path().join("data-2").join("a.jpg");
        for (song, cover) in [("one", &inside), ("two", &outside)] {
            sqlx::query("INSERT INTO local_custom (path, cover) VALUES (?1, ?2)")
                .bind(song)
                .bind(cover.display().to_string())
                .execute(db.pool())
                .await
                .expect("row");
        }
        std::fs::create_dir_all(&new).expect("folder");
        let to = new.join("library.sqlite");
        db.copy_to(&to, &old, &new).await.expect("copy");

        let covers = |db: Db| async move {
            sqlx::query_scalar::<_, String>("SELECT cover FROM local_custom ORDER BY path")
                .fetch_all(db.pool())
                .await
                .expect("covers")
        };
        let moved = new.join("covers").join("a.jpg").display().to_string();
        let kept = outside.display().to_string();
        let copy = Db::open(&to).await.expect("open");
        assert_eq!(covers(copy).await, [moved, kept.clone()]);
        // The old database is as it was.
        assert_eq!(covers(db).await, [inside.display().to_string(), kept]);
    }

    #[tokio::test]
    async fn a_late_write_error_rolls_back_the_whole_draft() {
        let db = Db::open_memory().await.unwrap();
        let track: am_core::Track = serde_json::from_value(serde_json::json!({
            "id": "one", "title": "Song", "artist": "Artist", "album": "Album",
            "qualities": [], "has_lyrics": false, "is_favourite": false
        }))
        .unwrap();
        db.set_kv(&track_metadata_key("one"), "before")
            .await
            .unwrap();
        sqlx::query(
            "CREATE TEMP TRIGGER stop_save BEFORE INSERT ON playlist_items
             WHEN NEW.position = 250 BEGIN SELECT RAISE(ABORT, 'test'); END",
        )
        .execute(db.pool())
        .await
        .unwrap();
        let result = db
            .create_playlist_with_tracks("Mix", None, "picture", &vec![track; 300])
            .await;
        assert!(result.is_err());
        assert!(db.playlists().await.unwrap().is_empty());
        assert_eq!(
            db.get_kv(&track_metadata_key("one"))
                .await
                .unwrap()
                .as_deref(),
            Some("before")
        );
        assert_eq!(db.get_kv(&playlist_cover_key(1)).await.unwrap(), None);
    }
}
