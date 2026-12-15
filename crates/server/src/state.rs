//! In-memory state of connected clients and voice sessions.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hearth_proto::voice::Cipher;
use hearth_proto::{ChannelId, ServerMsg, SpaceId, User, UserId, VoiceState};
use tokio::sync::Semaphore;
use tokio::sync::mpsc::UnboundedSender;

use crate::db::Db;

/// New accounts allowed from one IP address per hour, so one person can't flood
/// a public server with sign-ups.
const SIGNUPS_PER_HOUR: usize = 5;

/// Failed sign-ins allowed per address, and per account from everywhere together, in
/// [`LOGIN_WINDOW`]. The account limit is the looser one, so strangers can't easily
/// lock someone out; people already signed in are never affected.
const LOGINS_PER_IP: usize = 10;
const LOGINS_PER_ACCOUNT: usize = 100;
const LOGIN_WINDOW: Duration = Duration::from_secs(15 * 60);

/// Open connections allowed in total and from one address.
const MAX_CONNECTIONS: usize = 500;
const MAX_CONNECTIONS_PER_IP: usize = 30;

/// Password hashes computed at once. Each takes 19 MB, so a burst of sign-ins must
/// queue instead of filling a small server's memory.
pub const HASHES_AT_ONCE: usize = 2;

pub struct Server {
    pub name: String,
    pub port: u16,
    pub registration_open: bool,
    /// A file holding the sign-up code, read on every sign-up so the owner can change
    /// it without a restart. Empty or missing: the code from the command line, if any.
    pub signup_code_file: std::path::PathBuf,
    pub signup_code: Option<String>,
    pub db: Db,
    pub hashing: Arc<Semaphore>,
    pub inner: Mutex<Inner>,
}

pub struct Conn {
    pub user_id: UserId,
    pub tx: UnboundedSender<ServerMsg>,
}

pub struct VoiceSession {
    pub user_id: UserId,
    pub cipher: Cipher,
    pub addr: Option<SocketAddr>,
    pub rx_counter: Option<u64>,
    pub tx_counter: u64,
}

pub struct Voice {
    pub state: VoiceState,
    /// The voice session (one per TLS connection) that joined the channel.
    pub session: u32,
}

#[derive(Default)]
pub struct Inner {
    pub conns: HashMap<u32, Conn>,
    pub sessions: HashMap<u32, VoiceSession>,
    pub voice: HashMap<UserId, Voice>,
    signups: HashMap<IpAddr, Vec<Instant>>,
    logins_by_ip: HashMap<IpAddr, Vec<Instant>>,
    logins_by_name: HashMap<String, Vec<Instant>>,
    open: HashMap<IpAddr, usize>,
}

/// The address limits count by. One IPv6 user owns a whole /64, so those count as one.
fn limit_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => {
            let s = v6.segments();
            IpAddr::from([s[0], s[1], s[2], s[3], 0, 0, 0, 0])
        }
        v4 => v4,
    }
}

/// A counted connection; gives its place back when dropped.
pub struct Slot {
    server: Arc<Server>,
    ip: IpAddr,
}

impl Slot {
    /// A place for a connection from `ip`, or None when too many are open.
    pub fn take(server: &Arc<Server>, ip: IpAddr) -> Option<Self> {
        let ip = limit_key(ip);
        server.lock().open_connection(ip).then(|| Self {
            server: server.clone(),
            ip,
        })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.server.lock().close_connection(self.ip);
    }
}

impl Server {
    pub fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn send_to_users(&self, users: &[UserId], msg: &ServerMsg) {
        self.lock().send_to_users(users, msg);
    }

    /// Sends to every connected member of `space`.
    pub fn send_to_space(&self, space: SpaceId, msg: &ServerMsg) -> anyhow::Result<()> {
        let members = self.db.members(space)?;
        self.send_to_users(&members, msg);
        Ok(())
    }
}

impl Inner {
    pub fn send_to_users(&self, users: &[UserId], msg: &ServerMsg) {
        for c in self.conns.values().filter(|c| users.contains(&c.user_id)) {
            let _ = c.tx.send(msg.clone());
        }
    }

    pub fn is_online(&self, user: UserId) -> bool {
        self.conns.values().any(|c| c.user_id == user)
    }

    /// Live voice states in the given spaces.
    pub fn voice_in(&self, spaces: &[SpaceId]) -> Vec<VoiceState> {
        self.voice
            .values()
            .filter(|v| spaces.contains(&v.state.space_id))
            .map(|v| v.state.clone())
            .collect()
    }

    /// Takes `user` out of voice, telling `audience`. Returns whether they were in.
    pub fn leave_voice(&mut self, user: UserId, audience: &[UserId]) -> bool {
        if self.voice.remove(&user).is_none() {
            return false;
        }
        self.send_to_users(audience, &ServerMsg::VoiceLeft { user_id: user });
        true
    }

    /// Drops every voice state in `channel`, telling `audience`.
    pub fn clear_voice_channel(&mut self, channel: ChannelId, audience: &[UserId]) {
        let users: Vec<UserId> = self
            .voice
            .values()
            .filter(|v| v.state.channel_id == channel)
            .map(|v| v.state.user_id)
            .collect();
        for u in users {
            self.leave_voice(u, audience);
        }
    }

    fn open_connection(&mut self, ip: IpAddr) -> bool {
        let here = self.open.get(&ip).copied().unwrap_or(0);
        if here >= MAX_CONNECTIONS_PER_IP || self.open.values().sum::<usize>() >= MAX_CONNECTIONS {
            return false;
        }
        self.open.insert(ip, here + 1);
        true
    }

    fn close_connection(&mut self, ip: IpAddr) {
        if let Some(n) = self.open.get_mut(&ip) {
            *n -= 1;
            if *n == 0 {
                self.open.remove(&ip);
            }
        }
    }

    /// Counts a sign-in as failed before its password is checked, so tries sent at the
    /// same time can't slip past the limit. A right password takes it back with
    /// [`Inner::login_succeeded`].
    pub fn allow_login(&mut self, ip: IpAddr, name: &str) -> bool {
        let now = Instant::now();
        let fresh = |times: &mut Vec<Instant>| {
            times.retain(|t| now.duration_since(*t) < LOGIN_WINDOW);
            !times.is_empty()
        };
        self.logins_by_ip.retain(|_, t| fresh(t));
        self.logins_by_name.retain(|_, t| fresh(t));
        let by_ip = self.logins_by_ip.entry(limit_key(ip)).or_default();
        let by_name = self.logins_by_name.entry(name.to_lowercase()).or_default();
        if by_ip.len() >= LOGINS_PER_IP || by_name.len() >= LOGINS_PER_ACCOUNT {
            return false;
        }
        by_ip.push(now);
        by_name.push(now);
        true
    }

    /// Takes back the one try that succeeded. Earlier failures stay counted: signing in
    /// to your own account must not buy more guesses at someone else's.
    pub fn login_succeeded(&mut self, ip: IpAddr, name: &str) {
        if let Some(t) = self.logins_by_ip.get_mut(&limit_key(ip)) {
            t.pop();
        }
        if let Some(t) = self.logins_by_name.get_mut(&name.to_lowercase()) {
            t.pop();
        }
    }

    /// Records a sign-up from `ip` if it is under the hourly limit.
    pub fn allow_signup(&mut self, ip: IpAddr) -> bool {
        if ip.is_loopback() {
            return true; // local testing and tools on the same machine
        }
        let now = Instant::now();
        let hour = Duration::from_secs(3600);
        self.signups.retain(|_, times| {
            times.retain(|t| now.duration_since(*t) < hour);
            !times.is_empty()
        });
        let times = self.signups.entry(limit_key(ip)).or_default();
        if times.len() >= SIGNUPS_PER_HOUR {
            return false;
        }
        times.push(now);
        true
    }
}

impl Server {
    /// The code new accounts must give, if this server asks for one.
    pub fn signup_code(&self) -> Option<String> {
        std::fs::read_to_string(&self.signup_code_file)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| self.signup_code.clone())
    }
}

/// Compares two codes in time that doesn't depend on where they differ.
pub fn same_code(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim().as_bytes(), b.trim().as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn to_user(row: &crate::db::UserRow, online: bool) -> User {
    User {
        id: row.id,
        name: row.name.clone(),
        online,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn failed_logins_are_limited() {
        let mut i = Inner::default();
        for _ in 0..LOGINS_PER_IP {
            assert!(i.allow_login(ip("203.0.113.1"), "alice"));
        }
        assert!(!i.allow_login(ip("203.0.113.1"), "bob"));
        assert!(i.allow_login(ip("203.0.113.2"), "alice"));

        // A success gives back its own try, not the failures before it.
        let mut i = Inner::default();
        for _ in 0..LOGINS_PER_IP - 1 {
            assert!(i.allow_login(ip("203.0.113.1"), "alice"));
        }
        assert!(i.allow_login(ip("203.0.113.1"), "mallory"));
        i.login_succeeded(ip("203.0.113.1"), "mallory");
        assert!(i.allow_login(ip("203.0.113.1"), "alice"));
        assert!(!i.allow_login(ip("203.0.113.1"), "alice"));
    }

    #[test]
    fn one_account_is_limited_across_addresses() {
        let mut i = Inner::default();
        for n in 0..LOGINS_PER_ACCOUNT {
            assert!(i.allow_login(ip(&format!("203.0.113.{n}")), "Alice"));
        }
        assert!(!i.allow_login(ip("198.51.100.1"), "alice"));
        assert!(i.allow_login(ip("198.51.100.1"), "bob"));
    }

    #[test]
    fn connections_are_limited() {
        let mut i = Inner::default();
        let a = ip("203.0.113.1");
        for _ in 0..MAX_CONNECTIONS_PER_IP {
            assert!(i.open_connection(a));
        }
        assert!(!i.open_connection(a));
        assert!(i.open_connection(ip("203.0.113.2")));
        i.close_connection(a);
        assert!(i.open_connection(a));
        assert_eq!(
            limit_key(ip("2001:db8:1:2:3::4")),
            limit_key(ip("2001:db8:1:2:9::9"))
        );
    }
}
