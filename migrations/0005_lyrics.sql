-- Each track's lyrics, as read from Spotify. They hardly ever change, so a reading is kept for
-- good. A track Spotify has none for is kept too, with an empty body, so it is not asked about
-- again until that answer has aged.
CREATE TABLE lyrics (
    track_id   TEXT    NOT NULL PRIMARY KEY,
    -- The lyrics as JSON, or empty when Spotify has none.
    body       TEXT    NOT NULL,
    -- When Spotify was asked, in seconds since the epoch.
    fetched_at INTEGER NOT NULL
) STRICT;
