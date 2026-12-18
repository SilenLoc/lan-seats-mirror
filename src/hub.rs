//! Who is in which cam room right now, and the messages browsers send each
//! other to set up their video connections (WebRTC offers, answers and network
//! candidates). Nothing here is stored: it only lives while people are in a room.
//!
//! The video itself never passes through the server. Every browser in a room
//! connects to every other one directly; the server only relays the setup.
//! Browsers poll for messages addressed to them, and a peer that stops polling
//! is dropped after [`TIMEOUT`].

use std::{
    collections::{HashMap, VecDeque},
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use serde::Serialize;

use crate::{
    auth::{User, random_token},
    error::{AppError, AppResult},
};

/// A peer that has not polled for this long has left.
pub const TIMEOUT: Duration = Duration::from_secs(10);
/// Everyone connects to everyone, so each extra person costs every other one
/// an upload stream. Past this, a room gets too heavy for most laptops.
pub const MAX_PEERS: usize = 12;
/// Messages kept for a peer that is slow to collect them.
const INBOX_MAX: usize = 1000;

/// One browser tab in a cam room. A person with two tabs open is two peers.
struct Peer {
    room: i64,
    user_id: i64,
    name: String,
    video: bool,
    audio: bool,
    last_seen: Instant,
    inbox: VecDeque<Signal>,
}

/// A setup message from one peer to another. The server does not look inside.
#[derive(Serialize, Clone, Debug)]
pub struct Signal {
    pub seq: u64,
    pub from: String,
    pub data: serde_json::Value,
}

/// What everyone in a room may know about a peer.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct PeerInfo {
    pub id: String,
    pub user_id: i64,
    pub name: String,
    pub video: bool,
    pub audio: bool,
}

/// What a poll returns: who is in the room and the messages waiting.
#[derive(Serialize, Debug)]
pub struct Update {
    pub peers: Vec<PeerInfo>,
    pub signals: Vec<Signal>,
}

#[derive(Default)]
struct Inner {
    peers: HashMap<String, Peer>,
    seq: u64,
}

#[derive(Default)]
pub struct CamHub {
    inner: Mutex<Inner>,
}

impl CamHub {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds a peer for `user` to `room` and returns its id.
    pub fn join(&self, room: i64, user: &User, video: bool, audio: bool) -> AppResult<String> {
        let mut inner = self.lock();
        let count = inner.peers.values().filter(|p| p.room == room).count();
        if count >= MAX_PEERS {
            return Err(AppError::conflict(format!(
                "This cam room is full ({MAX_PEERS} people). Try another one."
            )));
        }
        let id = random_token(16);
        inner.peers.insert(
            id.clone(),
            Peer {
                room,
                user_id: user.id,
                name: user.display_name.clone(),
                video,
                audio,
                last_seen: Instant::now(),
                inbox: VecDeque::new(),
            },
        );
        Ok(id)
    }

    /// Removes a peer of `user_id`. Returns whether there was one.
    pub fn leave(&self, room: i64, peer: &str, user_id: i64) -> bool {
        let mut inner = self.lock();
        let owned = inner
            .peers
            .get(peer)
            .is_some_and(|p| p.room == room && p.user_id == user_id);
        owned && inner.peers.remove(peer).is_some()
    }

    /// Marks the peer as still there, records whether its camera and mic are
    /// on, and hands over the room and the messages after `after`. `None` if
    /// the peer is unknown (it timed out or the room was closed): it has to
    /// join again. The flag says whether anything others can see changed.
    pub fn poll(
        &self,
        room: i64,
        peer: &str,
        user_id: i64,
        after: u64,
        video: Option<bool>,
        audio: Option<bool>,
    ) -> Option<(Update, bool)> {
        let mut inner = self.lock();
        let p = inner
            .peers
            .get_mut(peer)
            .filter(|p| p.room == room && p.user_id == user_id)?;
        p.last_seen = Instant::now();
        let mut changed = false;
        if let Some(video) = video {
            changed |= p.video != video;
            p.video = video;
        }
        if let Some(audio) = audio {
            changed |= p.audio != audio;
            p.audio = audio;
        }
        // Everything up to `after` has arrived; the rest is sent again until it has.
        while p.inbox.front().is_some_and(|s| s.seq <= after) {
            p.inbox.pop_front();
        }
        let signals = p.inbox.iter().cloned().collect();
        let peers = room_peers(&inner, room);
        Some((Update { peers, signals }, changed))
    }

    /// Passes messages from `from` to other peers in the same room. Messages
    /// to peers that are gone or elsewhere are dropped.
    pub fn signal(
        &self,
        room: i64,
        from: &str,
        user_id: i64,
        messages: Vec<(String, serde_json::Value)>,
    ) -> AppResult<()> {
        let mut inner = self.lock();
        let owned = inner
            .peers
            .get(from)
            .is_some_and(|p| p.room == room && p.user_id == user_id);
        if !owned {
            return Err(AppError::new(
                actix_web::http::StatusCode::GONE,
                "You are no longer in this cam room",
            ));
        }
        for (to, data) in messages {
            if to == from {
                continue;
            }
            inner.seq += 1;
            let seq = inner.seq;
            if let Some(target) = inner.peers.get_mut(&to).filter(|p| p.room == room) {
                if target.inbox.len() >= INBOX_MAX {
                    target.inbox.pop_front();
                }
                target.inbox.push_back(Signal {
                    seq,
                    from: from.to_string(),
                    data,
                });
            }
        }
        Ok(())
    }

    /// Drops peers that stopped polling before `now - TIMEOUT`. Returns
    /// whether any were dropped.
    pub fn prune(&self, now: Instant) -> bool {
        let mut inner = self.lock();
        let before = inner.peers.len();
        inner
            .peers
            .retain(|_, p| now.saturating_duration_since(p.last_seen) < TIMEOUT);
        inner.peers.len() != before
    }

    /// Everyone in `room`, by name.
    #[cfg(test)]
    pub fn room(&self, room: i64) -> Vec<PeerInfo> {
        room_peers(&self.lock(), room)
    }

    /// Everyone in any cam room, by room.
    pub fn rooms(&self) -> HashMap<i64, Vec<PeerInfo>> {
        let inner = self.lock();
        let mut rooms: HashMap<i64, Vec<PeerInfo>> = HashMap::new();
        for (id, p) in &inner.peers {
            rooms.entry(p.room).or_default().push(info(id, p));
        }
        for peers in rooms.values_mut() {
            sort(peers);
        }
        rooms
    }

    /// How many people (not tabs) are in a cam room with their camera on.
    pub fn on_camera(&self) -> usize {
        let inner = self.lock();
        let mut users: Vec<i64> = inner
            .peers
            .values()
            .filter(|p| p.video)
            .map(|p| p.user_id)
            .collect();
        users.sort_unstable();
        users.dedup();
        users.len()
    }

    /// Sends everyone in a closed room away: their next poll tells them to join
    /// again, which fails because the room is gone.
    pub fn close_room(&self, room: i64) {
        self.lock().peers.retain(|_, p| p.room != room);
    }

    #[cfg(test)]
    pub fn age(&self, by: Duration) {
        for p in self.lock().peers.values_mut() {
            p.last_seen = p.last_seen.checked_sub(by).unwrap_or(p.last_seen);
        }
    }
}

fn info(id: &str, p: &Peer) -> PeerInfo {
    PeerInfo {
        id: id.to_string(),
        user_id: p.user_id,
        name: p.name.clone(),
        video: p.video,
        audio: p.audio,
    }
}

fn sort(peers: &mut [PeerInfo]) {
    peers.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn room_peers(inner: &Inner, room: i64) -> Vec<PeerInfo> {
    let mut peers: Vec<PeerInfo> = inner
        .peers
        .iter()
        .filter(|(_, p)| p.room == room)
        .map(|(id, p)| info(id, p))
        .collect();
    sort(&mut peers);
    peers
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn user(id: i64, name: &str) -> User {
        User {
            id,
            username: name.to_lowercase(),
            display_name: name.to_string(),
            is_admin: false,
        }
    }

    #[test]
    fn signals_reach_only_peers_in_the_same_room_until_acknowledged() {
        let hub = CamHub::default();
        let (alice, bob, carol) = (user(1, "Alice"), user(2, "Bob"), user(3, "Carol"));
        let a = hub.join(1, &alice, true, true).unwrap();
        let b = hub.join(1, &bob, false, false).unwrap();
        let c = hub.join(2, &carol, true, false).unwrap();

        hub.signal(
            1,
            &a,
            alice.id,
            vec![(b.clone(), json!({"x": 1})), (c.clone(), json!({"x": 2}))],
        )
        .unwrap();
        // Someone else cannot send in Alice's name.
        assert!(
            hub.signal(1, &a, bob.id, vec![(b.clone(), json!(0))])
                .is_err()
        );

        let (update, _) = hub.poll(1, &b, bob.id, 0, None, None).unwrap();
        assert_eq!(update.peers.len(), 2);
        assert_eq!(update.signals.len(), 1);
        assert_eq!(update.signals[0].from, a);
        // Until acknowledged, the message comes again.
        let seq = update.signals[0].seq;
        let (again, _) = hub.poll(1, &b, bob.id, 0, None, None).unwrap();
        assert_eq!(again.signals.len(), 1);
        let (acked, _) = hub.poll(1, &b, bob.id, seq, None, None).unwrap();
        assert!(acked.signals.is_empty());

        // Carol is in another room and got nothing; nobody can poll as her.
        let (update, _) = hub.poll(2, &c, carol.id, 0, None, None).unwrap();
        assert!(update.signals.is_empty());
        assert_eq!(update.peers.len(), 1);
        assert!(hub.poll(2, &c, alice.id, 0, None, None).is_none());
        assert!(hub.poll(1, &c, carol.id, 0, None, None).is_none());
    }

    #[test]
    fn camera_flags_and_timeouts() {
        let hub = CamHub::default();
        let alice = user(1, "Alice");
        let a = hub.join(1, &alice, false, false).unwrap();
        let (_, changed) = hub.poll(1, &a, 1, 0, Some(true), None).unwrap();
        assert!(changed);
        let (update, changed) = hub.poll(1, &a, 1, 0, Some(true), None).unwrap();
        assert!(!changed);
        assert!(update.peers[0].video);
        assert_eq!(hub.on_camera(), 1);

        assert!(!hub.prune(Instant::now()));
        hub.age(TIMEOUT);
        assert!(hub.prune(Instant::now()));
        assert_eq!(hub.room(1).len(), 0);
        assert!(hub.poll(1, &a, 1, 0, None, None).is_none());
    }

    #[test]
    fn rooms_have_a_limit_and_can_be_closed() {
        let hub = CamHub::default();
        for i in 0..MAX_PEERS {
            hub.join(1, &user(i64::try_from(i).unwrap(), "P"), false, false)
                .unwrap();
        }
        assert!(hub.join(1, &user(99, "Late"), false, false).is_err());
        let other = hub.join(2, &user(99, "Late"), false, false).unwrap();
        assert!(!hub.leave(2, &other, 1));
        hub.close_room(1);
        assert_eq!(hub.room(1).len(), 0);
        assert!(hub.leave(2, &other, 99));
        assert!(hub.rooms().is_empty());
    }
}
