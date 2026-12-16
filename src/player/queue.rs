//! What plays, and what plays next.
//!
//! The queue holds the tracks of one context, the order they play in, and the tracks a person put
//! next by hand. Shuffle replaces the order and keeps the current track where it is. Nothing here
//! talks to Spotify, so every rule below is decided by a test.

use std::collections::VecDeque;

use rand::seq::SliceRandom as _;

use crate::models::{AlbumId, PlaylistId, Track, TrackId};

/// Where the tracks in the queue came from.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PlayContext {
    /// One playlist.
    Playlist(PlaylistId),
    /// One album.
    Album(AlbumId),
    /// The saved tracks.
    Liked,
    /// A station built around one track.
    Radio {
        /// The track it was built around.
        seed: TrackId,
    },
    /// Tracks with no list behind them.
    #[default]
    Adhoc,
}

/// What happens at the end of the queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RepeatMode {
    /// Stop.
    #[default]
    Off,
    /// Start again from the top.
    All,
    /// Play the same track again.
    One,
}

impl RepeatMode {
    /// The mode after this one, for a control that steps through them.
    #[must_use]
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::All,
            Self::All => Self::One,
            Self::One => Self::Off,
        }
    }
}


/// What plays, in what order.
///
/// Two things are kept apart: the track that plays now, and the place in the list it came from.
/// A track queued by hand plays without moving that place, so the list carries on after it, and
/// "previous" from such a track goes back to the list.
#[derive(Debug, Default)]
pub struct Queue {
    /// The list, in its own order.
    tracks: Vec<Track>,
    /// Where the list came from.
    context: PlayContext,
    /// The place in `order` of the list's own current track.
    cursor: Option<usize>,
    /// The order the list plays in: indices into `tracks`, shuffled or not.
    order: Vec<usize>,
    /// Tracks queued by hand, played before the list carries on.
    manual: VecDeque<Track>,
    /// The track that plays now: the list's current track, or one queued by hand.
    now: Option<Track>,
    shuffle: bool,
    repeat: RepeatMode,
}

impl Queue {
    /// Replaces the list with `tracks`, starting at `start`. Tracks queued by hand go.
    pub fn replace(&mut self, tracks: Vec<Track>, start: usize, context: PlayContext) {
        self.order = (0..tracks.len()).collect();
        self.tracks = tracks;
        self.context = context;
        self.manual.clear();
        self.cursor = (start < self.tracks.len()).then_some(start);

        if self.shuffle {
            self.reshuffle();
        }
        self.now = self.listed().cloned();
    }

    /// The track that plays now.
    #[must_use]
    pub fn current(&self) -> Option<&Track> {
        self.now.as_ref()
    }

    /// The list's own current track.
    fn listed(&self) -> Option<&Track> {
        let position = *self.order.get(self.cursor?)?;
        self.tracks.get(position)
    }

    /// Where in the list the queue stands, and how long the list is.
    #[must_use]
    pub fn position(&self) -> (usize, usize) {
        (self.cursor.unwrap_or(0), self.order.len())
    }

    #[must_use]
    #[allow(dead_code, reason = "the queue panel will name where the tracks came from")]
    pub fn context(&self) -> &PlayContext {
        &self.context
    }

    #[must_use]
    #[allow(dead_code, reason = "the engine reports the state; this reads it back")]
    pub fn shuffle(&self) -> bool {
        self.shuffle
    }

    #[must_use]
    pub fn repeat(&self) -> RepeatMode {
        self.repeat
    }

    /// The next `count` tracks: those queued by hand, then the list. Under repeat-all the list
    /// goes round again, so the track after the last is known in time to load it early.
    #[must_use]
    pub fn upcoming(&self, count: usize) -> Vec<Track> {
        let mut out: Vec<Track> = self.manual.iter().take(count).cloned().collect();
        let start = self.cursor.map_or(0, |index| index + 1);
        let mut entries: Vec<usize> = self.order.iter().skip(start).copied().collect();
        if self.repeat == RepeatMode::All {
            entries.extend(self.order.iter().take(start.min(self.order.len())).copied());
        }
        for entry in entries {
            if out.len() >= count {
                break;
            }
            if let Some(track) = self.tracks.get(entry) {
                out.push(track.clone());
            }
        }
        out
    }

    /// Queues `track` to play after the tracks already queued by hand.
    pub fn play_next(&mut self, track: Track) {
        self.manual.push_back(track);
    }

    /// Moves on. `automatic` is a track that ended, where repeat-one plays it again; a press
    /// of "next" always moves.
    pub fn next(&mut self, automatic: bool) -> Option<Track> {
        if automatic && self.repeat == RepeatMode::One && self.now.is_some() {
            return self.now.clone();
        }

        if let Some(track) = self.manual.pop_front() {
            self.now = Some(track);
            return self.now.clone();
        }

        let next = self.cursor.map_or(0, |index| index + 1);
        if next < self.order.len() {
            self.cursor = Some(next);
        } else if self.repeat == RepeatMode::All && !self.order.is_empty() {
            // Round again; shuffled, in a fresh order.
            if self.shuffle {
                self.cursor = None;
                self.reshuffle();
            }
            self.cursor = Some(0);
        } else {
            return None;
        }
        self.now = self.listed().cloned();
        self.now.clone()
    }

    /// Goes back. From a track queued by hand that is the list's current track; from the first
    /// track of the list it stays there, unless repeat-all goes round to the last.
    pub fn previous(&mut self) -> Option<Track> {
        let listed = self.listed().cloned();
        if self.now.as_ref().map(|it| &it.id) != listed.as_ref().map(|it| &it.id) {
            self.now = listed;
            return self.now.clone();
        }
        let current = self.cursor?;
        if current == 0 {
            if self.repeat == RepeatMode::All && !self.order.is_empty() {
                self.cursor = Some(self.order.len() - 1);
            }
        } else {
            self.cursor = Some(current - 1);
        }
        self.now = self.listed().cloned();
        self.now.clone()
    }

    /// Plays the track `index` places into [`upcoming`](Self::upcoming). Tracks queued by hand
    /// before it go; a list track skips the list ahead, and tracks queued by hand stay queued.
    pub fn jump_to(&mut self, index: usize) -> Option<Track> {
        if index < self.manual.len() {
            self.manual.drain(..index);
            self.now = self.manual.pop_front();
            return self.now.clone();
        }
        let ahead = index - self.manual.len();
        let start = self.cursor.map_or(0, |at| at + 1);
        let len = self.order.len();
        if len == 0 {
            return None;
        }
        let target = start + ahead;
        let target = if target < len {
            target
        } else if self.repeat == RepeatMode::All && target < len + start {
            target - len
        } else {
            return None;
        };
        self.cursor = Some(target);
        self.now = self.listed().cloned();
        self.now.clone()
    }

    /// Takes the track `index` places into [`upcoming`](Self::upcoming) out of the queue.
    pub fn remove(&mut self, index: usize) {
        if index < self.manual.len() {
            self.manual.remove(index);
            return;
        }
        let at = self.cursor.map_or(0, |at| at + 1) + (index - self.manual.len());
        if at < self.order.len() {
            self.order.remove(at);
        }
    }

    /// Turns shuffle on or off. The track that plays keeps playing, and the list goes on from it.
    pub fn set_shuffle(&mut self, on: bool) {
        if self.shuffle == on {
            return;
        }
        self.shuffle = on;

        let playing = self.cursor.and_then(|index| self.order.get(index)).copied();
        if on {
            self.reshuffle();
        } else {
            self.order = (0..self.tracks.len()).collect();
        }

        self.cursor = playing.and_then(|position| {
            self.order.iter().position(|entry| *entry == position)
        });
    }

    pub fn set_repeat(&mut self, repeat: RepeatMode) {
        self.repeat = repeat;
    }

    /// Shuffles the list, keeping its current track first.
    fn reshuffle(&mut self) {
        let playing = self.cursor.and_then(|index| self.order.get(index)).copied();
        let mut rest: Vec<usize> = (0..self.tracks.len())
            .filter(|position| Some(*position) != playing)
            .collect();
        rest.shuffle(&mut rand::rng());

        self.order = match playing {
            Some(position) => {
                let mut order = Vec::with_capacity(self.tracks.len());
                order.push(position);
                order.extend(rest);
                order
            }
            None => rest,
        };
        self.cursor = playing.map(|_| 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A track called `name`, for a test.
    fn track(name: &str) -> Track {
        Track {
            id: TrackId(name.to_owned()),
            name: name.to_owned(),
            artists: Vec::new(),
            album: None,
            duration: Duration::from_secs(180),
            explicit: false,
            playable: true,
            track_number: 1,
        }
    }

    /// A queue of `count` tracks, playing the first.
    fn queue(count: usize) -> Queue {
        let tracks = (0..count).map(|i| track(&i.to_string())).collect();
        let mut queue = Queue::default();
        queue.replace(tracks, 0, PlayContext::Adhoc);
        queue
    }

    #[test]
    fn plays_in_order() {
        let mut queue = queue(3);
        assert_eq!(queue.current().map(|t| t.name.clone()), Some("0".into()));
        assert_eq!(queue.next(false).map(|t| t.name), Some("1".into()));
        assert_eq!(queue.next(false).map(|t| t.name), Some("2".into()));
        assert_eq!(queue.next(false), None, "the end stops the queue");
    }

    #[test]
    fn repeat_all_wraps_around() {
        let mut queue = queue(2);
        queue.set_repeat(RepeatMode::All);
        assert_eq!(queue.next(false).map(|t| t.name), Some("1".into()));
        assert_eq!(queue.next(false).map(|t| t.name), Some("0".into()));
    }

    #[test]
    fn repeat_one_holds_only_at_the_end_of_a_track() {
        let mut queue = queue(3);
        queue.set_repeat(RepeatMode::One);
        assert_eq!(
            queue.next(true).map(|t| t.name),
            Some("0".into()),
            "a track that ends plays again"
        );
        assert_eq!(
            queue.next(false).map(|t| t.name),
            Some("1".into()),
            "a person who presses next gets the next track"
        );
    }

    #[test]
    fn a_manual_track_plays_before_the_order_continues() {
        let mut queue = queue(3);
        queue.play_next(track("guest"));

        assert_eq!(queue.next(false).map(|t| t.name), Some("guest".into()));
        assert_eq!(
            queue.next(false).map(|t| t.name),
            Some("1".into()),
            "the list carries on where it was"
        );
    }

    #[test]
    fn previous_stops_at_the_first_track() {
        let mut queue = queue(3);
        assert_eq!(queue.previous().map(|t| t.name), Some("0".into()));
        assert_eq!(queue.position().0, 0);
    }

    #[test]
    fn shuffle_keeps_the_track_that_is_playing() {
        let mut queue = queue(20);
        queue.jump_to(6);
        let playing = queue.current().map(|t| t.name.clone());

        queue.set_shuffle(true);
        assert_eq!(queue.current().map(|t| t.name.clone()), playing);
        assert_eq!(queue.position().0, 0, "the playing track leads the order");
        assert_eq!(queue.position().1, 20, "every track is still in the queue");

        queue.set_shuffle(false);
        assert_eq!(queue.current().map(|t| t.name.clone()), playing);
        assert_eq!(queue.position().0, 7, "the list order is back");
    }

    #[test]
    fn shuffle_holds_every_track_once() {
        let mut queue = queue(50);
        queue.set_shuffle(true);

        let mut seen: Vec<String> = Vec::new();
        while let Some(track) = queue.current() {
            seen.push(track.name.clone());
            if queue.next(false).is_none() {
                break;
            }
        }
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 50);
    }

    #[test]
    fn upcoming_shows_manual_tracks_first() {
        let mut queue = queue(5);
        queue.play_next(track("guest"));

        let upcoming = queue.upcoming(3);
        let names: Vec<_> = upcoming.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["guest", "1", "2"]);
    }

    #[test]
    fn previous_from_a_manual_track_returns_to_the_list() {
        let mut queue = queue(3);
        queue.play_next(track("guest"));
        queue.next(false);
        assert_eq!(queue.previous().map(|t| t.name), Some("0".into()));
        assert_eq!(queue.next(false).map(|t| t.name), Some("1".into()));
    }

    #[test]
    fn repeat_one_repeats_a_manual_track() {
        let mut queue = queue(3);
        queue.play_next(track("guest"));
        queue.next(false);
        queue.set_repeat(RepeatMode::One);
        assert_eq!(queue.next(true).map(|t| t.name), Some("guest".into()));
    }

    #[test]
    fn repeat_all_shows_the_wrap_in_upcoming() {
        let mut queue = queue(3);
        queue.set_repeat(RepeatMode::All);
        queue.next(false);
        queue.next(false);
        let names: Vec<_> = queue.upcoming(2).into_iter().map(|t| t.name).collect();
        assert_eq!(names, vec!["0", "1"]);
    }

    #[test]
    fn jump_and_remove_follow_upcoming() {
        let mut queue = queue(5);
        queue.play_next(track("guest"));
        queue.remove(1);
        let names: Vec<_> = queue.upcoming(3).into_iter().map(|t| t.name).collect();
        assert_eq!(names, vec!["guest", "2", "3"]);
        assert_eq!(queue.jump_to(2).map(|t| t.name), Some("3".into()));
        assert_eq!(queue.upcoming(1).first().map(|t| t.name.clone()), Some("guest".into()));
    }

    #[test]
    fn replacing_starts_where_it_is_told() {
        let mut queue = queue(3);
        let tracks = vec![track("a"), track("b"), track("c")];
        queue.replace(tracks, 2, PlayContext::Liked);

        assert_eq!(queue.current().map(|t| t.name.clone()), Some("c".into()));
        assert_eq!(queue.context(), &PlayContext::Liked);
    }
}
