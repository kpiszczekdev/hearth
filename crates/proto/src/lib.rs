//! Wire protocol shared by the Hearth client and server.
//!
//! Control traffic (accounts, spaces, text, presence, voice signalling) runs over TLS
//! on TCP as length-prefixed JSON frames. Voice runs over UDP on the same port number:
//! Opus frames sealed with ChaCha20-Poly1305 using a per-connection key that the
//! server hands out over TLS.
//!
//! One server hosts many *spaces* (communities). Anyone can create a space; others
//! join it with its invite code. Channels, history and voice are visible only to a
//! space's members.

use serde::{Deserialize, Serialize};

pub const DEFAULT_PORT: u16 = 7310;
pub const PROTOCOL_VERSION: u32 = 2;
pub const MAX_FRAME_BYTES: usize = 1 << 20;
pub const MAX_MESSAGE_CHARS: usize = 2000;
pub const MAX_CHANNEL_NAME: usize = 32;
pub const MAX_SPACE_NAME: usize = 40;
pub const HISTORY_PAGE: usize = 50;

/// Invite codes: 8 characters from an alphabet without look-alikes (no 0/o, 1/l/i).
pub const INVITE_LEN: usize = 8;
pub const INVITE_ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";

/// Voice audio format: 48 kHz mono, 20 ms Opus frames.
pub const SAMPLE_RATE: u32 = 48_000;
pub const FRAME_SAMPLES: usize = 960;

pub type UserId = i64;
pub type ChannelId = i64;
pub type SpaceId = i64;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    Text,
    Voice,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Channel {
    pub id: ChannelId,
    pub space_id: SpaceId,
    pub name: String,
    pub kind: ChannelKind,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Space {
    pub id: SpaceId,
    pub name: String,
    pub owner_id: UserId,
    /// Members share this code to bring friends in; the owner can replace it.
    pub invite: String,
    pub members: Vec<UserId>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct User {
    pub id: UserId,
    pub name: String,
    pub online: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub id: i64,
    pub channel_id: ChannelId,
    pub author_id: UserId,
    pub content: String,
    /// Unix time in milliseconds.
    pub ts: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DirectMessage {
    pub id: i64,
    pub from: UserId,
    pub to: UserId,
    pub content: String,
    pub ts: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct VoiceState {
    pub user_id: UserId,
    pub space_id: SpaceId,
    pub channel_id: ChannelId,
    pub muted: bool,
    pub deafened: bool,
}

/// Credentials for the UDP voice transport, valid for one TLS connection.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct VoiceAuth {
    pub session: u32,
    /// 32-byte ChaCha20-Poly1305 key, hex encoded.
    pub key: String,
    pub port: u16,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "t", content = "d", rename_all = "snake_case")]
pub enum ClientMsg {
    Register {
        username: String,
        password: String,
        /// The server owner's sign-up code; empty when the server doesn't ask for one.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        signup_code: String,
    },
    Login {
        username: String,
        password: String,
    },
    Resume {
        token: String,
    },
    Logout,
    CreateSpace {
        name: String,
    },
    JoinSpace {
        invite: String,
    },
    LeaveSpace {
        space_id: SpaceId,
    },
    /// Owner only.
    DeleteSpace {
        space_id: SpaceId,
    },
    /// Owner only: replaces the invite code, so the old one stops working.
    ResetInvite {
        space_id: SpaceId,
    },
    /// Owner only.
    Kick {
        space_id: SpaceId,
        user_id: UserId,
    },
    Send {
        channel_id: ChannelId,
        content: String,
    },
    SendDm {
        to: UserId,
        content: String,
    },
    History {
        channel_id: ChannelId,
        before: Option<i64>,
    },
    DmHistory {
        with: UserId,
        before: Option<i64>,
    },
    JoinVoice {
        channel_id: ChannelId,
    },
    LeaveVoice,
    VoiceFlags {
        muted: bool,
        deafened: bool,
    },
    /// Owner only.
    CreateChannel {
        space_id: SpaceId,
        name: String,
        kind: ChannelKind,
    },
    /// Owner only.
    DeleteChannel {
        channel_id: ChannelId,
    },
    Ping,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "t", content = "d", rename_all = "snake_case")]
pub enum ServerMsg {
    Welcome {
        server_name: String,
        version: u32,
        registration_open: bool,
    },
    AuthOk {
        me: User,
        token: String,
        voice: VoiceAuth,
    },
    AuthFailed {
        reason: String,
    },
    /// Everything the signed-in user can see: their spaces, those spaces' channels,
    /// everyone they share a space or a conversation with, and live voice states.
    Snapshot {
        spaces: Vec<Space>,
        channels: Vec<Channel>,
        users: Vec<User>,
        voice: Vec<VoiceState>,
        dm_peers: Vec<UserId>,
    },
    /// You created or joined a space.
    SpaceAdded {
        space: Space,
        channels: Vec<Channel>,
        users: Vec<User>,
        voice: Vec<VoiceState>,
    },
    SpaceUpdated(Space),
    /// You left, were removed, or the space was deleted.
    SpaceRemoved {
        space_id: SpaceId,
        reason: Option<String>,
    },
    MemberJoined {
        space_id: SpaceId,
        user: User,
    },
    MemberLeft {
        space_id: SpaceId,
        user_id: UserId,
    },
    Message(Message),
    Dm(DirectMessage),
    History {
        channel_id: ChannelId,
        messages: Vec<Message>,
        more: bool,
    },
    DmHistory {
        with: UserId,
        messages: Vec<DirectMessage>,
        more: bool,
    },
    Presence {
        user_id: UserId,
        online: bool,
    },
    Voice(VoiceState),
    VoiceLeft {
        user_id: UserId,
    },
    ChannelCreated(Channel),
    ChannelDeleted {
        channel_id: ChannelId,
    },
    Error {
        message: String,
    },
    Pong,
}

/// Rules shared by client-side validation and the server.
pub fn valid_username(name: &str) -> bool {
    let len = name.chars().count();
    (2..=24).contains(&len)
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == '.')
}

pub fn valid_password(pw: &str) -> bool {
    (8..=128).contains(&pw.chars().count())
}

pub fn normalize_channel_name(name: &str) -> Option<String> {
    let cleaned: String = name
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_whitespace() { '-' } else { c })
        .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    let cleaned = cleaned.trim_matches('-').to_string();
    let len = cleaned.chars().count();
    (1..=MAX_CHANNEL_NAME).contains(&len).then_some(cleaned)
}

/// Space names keep their case and spaces; control characters are dropped.
pub fn normalize_space_name(name: &str) -> Option<String> {
    let cleaned: String = name.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    (1..=MAX_SPACE_NAME)
        .contains(&cleaned.chars().count())
        .then_some(cleaned)
}

/// Accepts a code as typed or pasted (any case, with spaces or dashes) and returns it
/// in canonical form.
pub fn normalize_invite(input: &str) -> Option<String> {
    let code: String = input
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    (code.len() == INVITE_LEN && code.bytes().all(|b| INVITE_ALPHABET.contains(&b))).then_some(code)
}

pub mod voice {
    //! UDP voice packet sealing.
    //!
    //! Client to server: `[session u32][counter u64][sealed opus]`.
    //! Server to client: `[counter u64][sealed (speaker u32 + opus)]`.
    //! The header is authenticated as associated data. An empty opus payload is a
    //! keep-alive that tells the server where to send audio.

    use chacha20poly1305::aead::{Aead, KeyInit, Payload};
    use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};

    pub const DIR_UP: u8 = 1;
    pub const DIR_DOWN: u8 = 2;
    pub const UP_HEADER: usize = 12;
    pub const DOWN_HEADER: usize = 8;
    pub const TAG: usize = 16;
    pub const MAX_PACKET: usize = 1400;

    pub struct Cipher(ChaCha20Poly1305);

    fn nonce(dir: u8, counter: u64) -> [u8; 12] {
        let mut n = [0u8; 12];
        n[3] = dir;
        n[4..].copy_from_slice(&counter.to_be_bytes());
        n
    }

    impl Cipher {
        pub fn new(key: &[u8; 32]) -> Self {
            Self(ChaCha20Poly1305::new(Key::from_slice(key)))
        }

        pub fn seal(&self, dir: u8, counter: u64, msg: &[u8], aad: &[u8]) -> Vec<u8> {
            self.0
                .encrypt(
                    Nonce::from_slice(&nonce(dir, counter)),
                    Payload { msg, aad },
                )
                .expect("chacha20poly1305 encryption cannot fail for in-memory buffers")
        }

        pub fn open(&self, dir: u8, counter: u64, sealed: &[u8], aad: &[u8]) -> Option<Vec<u8>> {
            self.0
                .decrypt(
                    Nonce::from_slice(&nonce(dir, counter)),
                    Payload { msg: sealed, aad },
                )
                .ok()
        }
    }

    pub fn seal_up(cipher: &Cipher, session: u32, counter: u64, opus: &[u8]) -> Vec<u8> {
        let mut pkt = Vec::with_capacity(UP_HEADER + opus.len() + TAG);
        pkt.extend_from_slice(&session.to_be_bytes());
        pkt.extend_from_slice(&counter.to_be_bytes());
        let sealed = cipher.seal(DIR_UP, counter, opus, &pkt[..UP_HEADER]);
        pkt.extend_from_slice(&sealed);
        pkt
    }

    /// Returns `(session, counter)` without authenticating; the caller looks up the
    /// session key and then calls [`open_up`].
    pub fn peek_up(pkt: &[u8]) -> Option<(u32, u64)> {
        if pkt.len() < UP_HEADER + TAG {
            return None;
        }
        let session = u32::from_be_bytes(pkt[0..4].try_into().ok()?);
        let counter = u64::from_be_bytes(pkt[4..12].try_into().ok()?);
        Some((session, counter))
    }

    pub fn open_up(cipher: &Cipher, pkt: &[u8]) -> Option<Vec<u8>> {
        let (_, counter) = peek_up(pkt)?;
        cipher.open(DIR_UP, counter, &pkt[UP_HEADER..], &pkt[..UP_HEADER])
    }

    pub fn seal_down(cipher: &Cipher, counter: u64, speaker: u32, opus: &[u8]) -> Vec<u8> {
        let mut plain = Vec::with_capacity(4 + opus.len());
        plain.extend_from_slice(&speaker.to_be_bytes());
        plain.extend_from_slice(opus);
        let header = counter.to_be_bytes();
        let mut pkt = Vec::with_capacity(DOWN_HEADER + plain.len() + TAG);
        pkt.extend_from_slice(&header);
        pkt.extend_from_slice(&cipher.seal(DIR_DOWN, counter, &plain, &header));
        pkt
    }

    /// Returns `(counter, speaker, opus)`.
    pub fn open_down(cipher: &Cipher, pkt: &[u8]) -> Option<(u64, u32, Vec<u8>)> {
        if pkt.len() < DOWN_HEADER + TAG + 4 {
            return None;
        }
        let counter = u64::from_be_bytes(pkt[..DOWN_HEADER].try_into().ok()?);
        let plain = cipher.open(DIR_DOWN, counter, &pkt[DOWN_HEADER..], &pkt[..DOWN_HEADER])?;
        let speaker = u32::from_be_bytes(plain[..4].try_into().ok()?);
        Some((counter, speaker, plain[4..].to_vec()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_round_trip() {
        let c = voice::Cipher::new(&[7u8; 32]);
        let up = voice::seal_up(&c, 42, 9, b"opus");
        assert_eq!(voice::peek_up(&up), Some((42, 9)));
        assert_eq!(voice::open_up(&c, &up).unwrap(), b"opus");

        let mut tampered = up.clone();
        tampered[0] ^= 1;
        assert!(voice::open_up(&c, &tampered).is_none());

        let down = voice::seal_down(&c, 3, 77, b"frame");
        assert_eq!(
            voice::open_down(&c, &down),
            Some((3, 77, b"frame".to_vec()))
        );
    }

    #[test]
    fn messages_serialize() {
        let m = ClientMsg::Send {
            channel_id: 1,
            content: "hi".into(),
        };
        let s = serde_json::to_string(&m).unwrap();
        assert_eq!(serde_json::from_str::<ClientMsg>(&s).unwrap(), m);
    }

    #[test]
    fn validation() {
        assert!(valid_username("kacper_01"));
        assert!(!valid_username("a"));
        assert!(!valid_username("has space"));
        assert_eq!(
            normalize_channel_name("  Gry i Muzyka "),
            Some("gry-i-muzyka".into())
        );
        assert_eq!(normalize_channel_name("!!!"), None);
        assert_eq!(normalize_invite("K7M2 X9QP"), Some("k7m2x9qp".into()));
        assert_eq!(
            normalize_invite("k7m2-x9q0"),
            None,
            "0 is not in the alphabet"
        );
        assert_eq!(
            normalize_space_name("  Nocne   granie "),
            Some("Nocne granie".into())
        );
        assert_eq!(normalize_space_name("   "), None);
    }
}
