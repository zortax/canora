-- What lets a list be shown without asking Spotify, and asked about only when it changed.
--
-- Every list kept here records the version it was read at. A version is whatever Spotify offers
-- to compare: a playlist's revision, the saved tracks' sync token, or nothing at all for the
-- lists that only age. Checking and reading are separate times: a check that finds nothing new
-- costs one small request and reads nothing.

CREATE TABLE list_state (
    -- A list key: a playlist id, `~liked`, `~library`, `album:<id>`, `artist:<id>`,
    -- `radio:<id>`.
    key        TEXT    NOT NULL PRIMARY KEY,
    -- What Spotify said the list was at when it was last read. Empty when it offers nothing.
    version    TEXT    NOT NULL DEFAULT '',
    -- When Spotify was last asked whether anything changed, in seconds since the epoch.
    checked_at INTEGER NOT NULL DEFAULT 0,
    -- When the list itself was last read.
    fetched_at INTEGER NOT NULL DEFAULT 0
) STRICT;

DROP TABLE synced;

-- The revision the rootlist states for each playlist, whether this person may change its
-- tracks, and who owns it by account name.
ALTER TABLE playlist ADD COLUMN revision TEXT NOT NULL DEFAULT '';
ALTER TABLE playlist ADD COLUMN can_edit INTEGER NOT NULL DEFAULT 0;
ALTER TABLE playlist ADD COLUMN owner_username TEXT NOT NULL DEFAULT '';

-- Albums never change once released, so one read serves for good. Their tracks are a list like
-- any other, under `album:<id>`.
CREATE TABLE album (
    id           TEXT    NOT NULL PRIMARY KEY,
    name         TEXT    NOT NULL,
    artists      TEXT    NOT NULL DEFAULT '[]',
    images       TEXT    NOT NULL DEFAULT '[]',
    year         INTEGER,
    -- 'album', 'single' or 'compilation'.
    kind         TEXT    NOT NULL DEFAULT 'album',
    total_tracks INTEGER NOT NULL DEFAULT 0
) STRICT;

-- Artists, with their releases in the order Spotify lists them. Their most played tracks are a
-- list under `artist:<id>`.
CREATE TABLE artist (
    id     TEXT NOT NULL PRIMARY KEY,
    name   TEXT NOT NULL,
    images TEXT NOT NULL DEFAULT '[]'
) STRICT;

CREATE TABLE artist_release (
    artist_id TEXT    NOT NULL,
    position  INTEGER NOT NULL,
    album_id  TEXT    NOT NULL,
    PRIMARY KEY (artist_id, position)
) STRICT;

-- Single values that belong nowhere else, such as the saved tracks' sync token.
CREATE TABLE kv (
    key   TEXT NOT NULL PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;

-- The saved tracks are their own list now, in the order they were saved. A track is recorded as
-- saved before its details arrive, so nothing here points at the track table.
DROP TABLE saved_track;
CREATE TABLE saved_track (
    track_id TEXT    NOT NULL PRIMARY KEY,
    -- When it was saved, in seconds since the epoch.
    added_at INTEGER NOT NULL
) STRICT;
CREATE INDEX saved_track_by_time ON saved_track(added_at DESC);

DELETE FROM playlist_track WHERE playlist_id = '~liked';
