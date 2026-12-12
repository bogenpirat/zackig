use std::collections::HashMap;
use std::net::SocketAddr;
use zackig_proto::{ChannelId, ChannelInfo, UserId, UserInfo};

/// Who is connected, where they are, and who may hear whom.
pub struct Rooms {
    channels: Vec<ChannelInfo>,
    users: Vec<User>,
    ids_by_token: HashMap<u64, UserId>,
    last_id: u32,
}

struct User {
    info: UserInfo,
    token: u64,
    /// Learned from the first datagram the user sends.
    voice_address: Option<SocketAddr>,
}

/// Result of looking at the sender of a datagram.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sender {
    pub user: UserId,
    /// The address was not known before.
    pub is_new_address: bool,
}

impl Rooms {
    /// # Panics
    /// If `channels` is empty, because users always have to be in one.
    pub fn new(channels: Vec<ChannelInfo>) -> Self {
        assert!(!channels.is_empty(), "a server needs at least one channel");
        Self {
            channels,
            users: Vec::new(),
            ids_by_token: HashMap::new(),
            last_id: 0,
        }
    }

    pub fn channels(&self) -> &[ChannelInfo] {
        &self.channels
    }

    /// Puts a new user into the first channel.
    pub fn add_user(&mut self, name: String, token: u64) -> UserId {
        self.last_id += 1;
        let id = UserId(self.last_id);
        self.ids_by_token.insert(token, id);
        self.users.push(User {
            info: UserInfo {
                id,
                name,
                channel: self.channels[0].id,
                muted: false,
                deafened: false,
            },
            token,
            voice_address: None,
        });
        id
    }

    pub fn remove_user(&mut self, id: UserId) {
        if let Some(index) = self.users.iter().position(|user| user.info.id == id) {
            let user = self.users.remove(index);
            self.ids_by_token.remove(&user.token);
        }
    }

    pub fn join(&mut self, id: UserId, channel: ChannelId) {
        if self.channels.iter().any(|known| known.id == channel)
            && let Some(user) = self.user_mut(id)
        {
            user.info.channel = channel;
        }
    }

    pub fn set_status(&mut self, id: UserId, muted: bool, deafened: bool) {
        if let Some(user) = self.user_mut(id) {
            user.info.muted = muted;
            user.info.deafened = deafened;
        }
    }

    pub fn users(&self) -> Vec<UserInfo> {
        self.users.iter().map(|user| user.info.clone()).collect()
    }

    /// Finds out who sent a datagram and remembers where they can be reached.
    pub fn identify(&mut self, token: u64, from: SocketAddr) -> Option<Sender> {
        let id = *self.ids_by_token.get(&token)?;
        let user = self.user_mut(id)?;
        let is_new_address = user.voice_address.replace(from) != Some(from);
        Some(Sender {
            user: id,
            is_new_address,
        })
    }

    /// Collects the addresses of everyone who should hear `speaker`.
    pub fn listeners(&self, speaker: UserId, addresses: &mut Vec<SocketAddr>) {
        addresses.clear();
        let Some(speaker) = self.users.iter().find(|user| user.info.id == speaker) else {
            return;
        };
        if speaker.info.muted {
            return;
        }
        let channel = speaker.info.channel;
        if self.channels.iter().any(|c| c.id == channel && c.echo) {
            addresses.extend(speaker.voice_address);
            return;
        }
        let others = self.users.iter().filter(|user| {
            user.info.channel == channel && !user.info.deafened && user.info.id != speaker.info.id
        });
        addresses.extend(others.filter_map(|user| user.voice_address));
    }

    fn user_mut(&mut self, id: UserId) -> Option<&mut User> {
        self.users.iter_mut().find(|user| user.info.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOBBY: ChannelId = ChannelId(0);
    const ECHO: ChannelId = ChannelId(1);

    fn address(port: u16) -> SocketAddr {
        SocketAddr::from(([192, 168, 0, 1], port))
    }

    /// Three users in the lobby with tokens and ports 1, 2 and 3.
    fn rooms() -> (Rooms, [UserId; 3]) {
        let channel = |id, echo| ChannelInfo {
            id,
            name: String::new(),
            echo,
        };
        let mut rooms = Rooms::new(vec![channel(LOBBY, false), channel(ECHO, true)]);
        let ids = [1_u16, 2, 3].map(|n| {
            let id = rooms.add_user(format!("user {n}"), u64::from(n));
            rooms.identify(u64::from(n), address(n));
            id
        });
        (rooms, ids)
    }

    fn listeners(rooms: &Rooms, speaker: UserId) -> Vec<u16> {
        let mut addresses = Vec::new();
        rooms.listeners(speaker, &mut addresses);
        addresses.iter().map(SocketAddr::port).collect()
    }

    #[test]
    fn voice_reaches_everyone_else_in_the_channel() {
        let (rooms, [a, b, _]) = rooms();
        assert_eq!(listeners(&rooms, a), [2, 3]);
        assert_eq!(listeners(&rooms, b), [1, 3]);
    }

    #[test]
    fn mute_deafen_and_leaving_take_effect() {
        let (mut rooms, [a, b, c]) = rooms();
        rooms.set_status(b, false, true);
        assert_eq!(listeners(&rooms, a), [3]);
        rooms.set_status(a, true, false);
        assert_eq!(listeners(&rooms, a), [0_u16; 0]);
        rooms.remove_user(c);
        assert_eq!(listeners(&rooms, b), [1], "muted users still listen");
    }

    #[test]
    fn echo_channel_returns_only_the_speakers_own_voice() {
        let (mut rooms, [a, b, _]) = rooms();
        rooms.join(a, ECHO);
        rooms.join(b, ECHO);
        assert_eq!(listeners(&rooms, a), [1]);
    }

    #[test]
    fn unknown_channels_are_ignored() {
        let (mut rooms, [a, ..]) = rooms();
        rooms.join(a, ChannelId(99));
        assert_eq!(rooms.users()[0].channel, LOBBY);
    }

    #[test]
    fn only_valid_tokens_identify_a_user() {
        let (mut rooms, [a, ..]) = rooms();
        assert_eq!(rooms.identify(42, address(9)), None);
        let moved = rooms.identify(1, address(9)).unwrap();
        assert_eq!((moved.user, moved.is_new_address), (a, true));
        assert!(!rooms.identify(1, address(9)).unwrap().is_new_address);
        rooms.remove_user(a);
        assert_eq!(rooms.identify(1, address(9)), None);
    }
}
