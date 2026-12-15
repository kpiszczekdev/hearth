//! One TLS connection: authentication, then the command loop.
//!
//! Every command that touches a space checks membership (and ownership where it
//! matters) against the database, and every event goes only to the people who can
//! see it: a space's members, or the two sides of a conversation.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use argon2::password_hash::SaltString;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use hearth_proto::voice::Cipher;
use hearth_proto::*;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tokio_util::codec::{Framed, LengthDelimitedCodec};

use crate::db::SpaceRow;
use crate::state::{Conn, Server, Voice, VoiceSession, to_user};
use crate::util::{now_ms, random};

const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// A connection must sign in within this time and number of messages. The app signs in
/// as soon as it connects.
const AUTH_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_AUTH_MESSAGES: u32 = 10;
/// Someone who stops reading for this long is disconnected, so what waits for them
/// can't pile up in memory.
const WRITE_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_OWNED_SPACES: i64 = 10;
const MAX_JOINED_SPACES: i64 = 100;
const MAX_CHANNELS: i64 = 50;

fn token_hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

pub(crate) fn hash_password(pw: &str) -> Result<String> {
    let salt = SaltString::encode_b64(&random::<16>()).map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(Argon2::default()
        .hash_password(pw.as_bytes(), &salt)
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .to_string())
}

fn verify_password(pw: &str, hash: &str) -> bool {
    PasswordHash::new(hash)
        .map(|h| Argon2::default().verify_password(pw.as_bytes(), &h).is_ok())
        .unwrap_or(false)
}

/// Runs password hashing off the async threads, a few at a time.
async fn hashing<T: Send + 'static>(
    server: &Server,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T> {
    let permit = server.hashing.clone().acquire_owned().await?;
    Ok(tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    })
    .await?)
}

/// Checked when the account doesn't exist, so the answer takes as long as for a real one.
fn dummy_hash() -> &'static str {
    static HASH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    HASH.get_or_init(|| hash_password("no such account").unwrap_or_default())
}

/// Token bucket: bursts of 5 actions, refilling 2 per second.
struct RateLimit {
    tokens: f32,
    last: Instant,
}

impl RateLimit {
    fn new() -> Self {
        Self {
            tokens: 5.0,
            last: Instant::now(),
        }
    }
    fn allow(&mut self) -> bool {
        let now = Instant::now();
        self.tokens = (self.tokens + now.duration_since(self.last).as_secs_f32() * 2.0).min(5.0);
        self.last = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

struct Authed {
    user_id: UserId,
    token_hash: String,
}

pub async fn handle<S>(server: Arc<Server>, stream: S, peer: SocketAddr) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let codec = LengthDelimitedCodec::builder()
        .max_frame_length(MAX_FRAME_BYTES)
        .new_codec();
    let (mut sink, mut frames) = Framed::new(stream, codec).split();
    let (tx, mut rx) = mpsc::unbounded_channel::<ServerMsg>();
    let writer = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            let Ok(bytes) = serde_json::to_vec(&msg) else {
                continue;
            };
            let sent = tokio::time::timeout(WRITE_TIMEOUT, sink.send(Bytes::from(bytes)));
            if !matches!(sent.await, Ok(Ok(()))) {
                break;
            }
        }
    });

    let conn_id = loop {
        let id = u32::from_be_bytes(random::<4>());
        if id != 0 && !server.lock().conns.contains_key(&id) {
            break id;
        }
    };

    let _ = tx.send(ServerMsg::Welcome {
        server_name: server.name.clone(),
        version: PROTOCOL_VERSION,
        registration_open: server.registration_open || server.db.user_count()? == 0,
    });

    let mut authed: Option<Authed> = None;
    let mut limit = RateLimit::new();
    let connected = Instant::now();
    let mut auth_messages = 0;

    let result: Result<()> = async {
        loop {
            let frame = match tokio::time::timeout(IDLE_TIMEOUT, frames.next()).await {
                Ok(Some(Ok(f))) => f,
                _ => return Ok(()),
            };
            if tx.is_closed() {
                return Ok(()); // the writer gave up on them
            }
            if authed.is_none() {
                auth_messages += 1;
                if auth_messages > MAX_AUTH_MESSAGES || connected.elapsed() > AUTH_TIMEOUT {
                    return Ok(());
                }
            }
            let Ok(msg) = serde_json::from_slice::<ClientMsg>(&frame) else {
                let _ = tx.send(ServerMsg::Error {
                    message: "Malformed request. Is your app up to date?".into(),
                });
                continue;
            };
            if matches!(msg, ClientMsg::Ping) {
                let _ = tx.send(ServerMsg::Pong);
                continue;
            }
            match &authed {
                None => {
                    if let Some(a) = authenticate(&server, &tx, conn_id, peer, msg).await? {
                        authed = Some(a);
                    }
                }
                Some(a) => {
                    if matches!(msg, ClientMsg::Logout) {
                        server.db.delete_session(&a.token_hash)?;
                        return Ok(());
                    }
                    let costly = matches!(
                        msg,
                        ClientMsg::Send { .. }
                            | ClientMsg::SendDm { .. }
                            | ClientMsg::CreateChannel { .. }
                            | ClientMsg::CreateSpace { .. }
                            | ClientMsg::JoinSpace { .. }
                            | ClientMsg::ResetInvite { .. }
                            | ClientMsg::Kick { .. }
                    );
                    if costly && !limit.allow() {
                        let _ = tx.send(ServerMsg::Error {
                            message: "You're going too fast. Wait a moment.".into(),
                        });
                        continue;
                    }
                    command(&server, &tx, conn_id, a.user_id, msg)?;
                }
            }
        }
    }
    .await;

    if let Some(a) = authed {
        let uid = a.user_id;
        let audience = server.db.audience(uid).unwrap_or_default();
        let voice_space = server
            .lock()
            .voice
            .get(&uid)
            .filter(|v| v.session == conn_id)
            .map(|v| v.state.space_id);
        let voice_audience = match voice_space {
            Some(s) => server.db.members(s).unwrap_or_default(),
            None => Vec::new(),
        };
        let mut inner = server.lock();
        inner.conns.remove(&conn_id);
        inner.sessions.remove(&conn_id);
        if voice_space.is_some() {
            inner.leave_voice(uid, &voice_audience);
        }
        if !inner.is_online(uid) {
            inner.send_to_users(
                &audience,
                &ServerMsg::Presence {
                    user_id: uid,
                    online: false,
                },
            );
        }
    }
    drop(tx);
    let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
    result
}

async fn authenticate(
    server: &Arc<Server>,
    tx: &mpsc::UnboundedSender<ServerMsg>,
    conn_id: u32,
    peer: SocketAddr,
    msg: ClientMsg,
) -> Result<Option<Authed>> {
    let fail = |reason: &str| {
        let _ = tx.send(ServerMsg::AuthFailed {
            reason: reason.into(),
        });
    };
    let (row, token) = match msg {
        ClientMsg::Register {
            username,
            password,
            signup_code,
        } => {
            let username = username.trim().to_string();
            if !valid_username(&username) {
                fail("Usernames are 2–24 characters: letters, digits, _ - .");
                return Ok(None);
            }
            if !valid_password(&password) {
                fail("Passwords need at least 8 characters.");
                return Ok(None);
            }
            if !server.registration_open && server.db.user_count()? > 0 {
                fail("This server is invite-only. Ask the owner for an account.");
                return Ok(None);
            }
            // Counted before the code is checked, so nobody can guess codes quickly.
            if !server.lock().allow_signup(peer.ip()) {
                fail("Too many new accounts from your network. Try again in an hour.");
                return Ok(None);
            }
            if let Some(code) = server.signup_code() {
                if signup_code.trim().is_empty() {
                    fail("This server needs a sign-up code. Ask its owner for it.");
                    return Ok(None);
                }
                if !crate::state::same_code(&code, &signup_code) {
                    fail("That sign-up code is wrong. Ask the server's owner for it.");
                    return Ok(None);
                }
            }
            let hash = hashing(server, move || hash_password(&password)).await??;
            match server.db.create_user(&username, &hash, now_ms())? {
                Some(row) => (row, None),
                None => {
                    fail("That username is taken.");
                    return Ok(None);
                }
            }
        }
        ClientMsg::Login { username, password } => {
            let username = username.trim();
            if !valid_username(username) {
                fail("Wrong username or password.");
                return Ok(None);
            }
            if !server.lock().allow_login(peer.ip(), username) {
                fail("Too many wrong passwords. Try again in 15 minutes.");
                return Ok(None);
            }
            let row = server.db.user_by_name(username)?;
            let hash = row.as_ref().map(|r| r.hash.clone());
            let ok = hashing(server, move || {
                verify_password(&password, hash.as_deref().unwrap_or_else(|| dummy_hash()))
            })
            .await?;
            match (ok, row) {
                (true, Some(row)) => {
                    server.lock().login_succeeded(peer.ip(), username);
                    (row, None)
                }
                _ => {
                    tokio::time::sleep(Duration::from_millis(800)).await;
                    fail("Wrong username or password.");
                    return Ok(None);
                }
            }
        }
        ClientMsg::Resume { token } => {
            let found = server.db.resume_session(&token_hash(&token), now_ms())?;
            match found.and_then(|id| server.db.user_by_id(id).ok().flatten()) {
                Some(row) => (row, Some(token)),
                None => {
                    fail("Your session expired. Sign in again.");
                    return Ok(None);
                }
            }
        }
        _ => {
            fail("Sign in first.");
            return Ok(None);
        }
    };

    let token = match token {
        Some(t) => t,
        None => {
            let t = hex::encode(random::<32>());
            server
                .db
                .create_session(&token_hash(&t), row.id, now_ms())?;
            t
        }
    };
    let key = random::<32>();
    let spaces = server.db.spaces_of(row.id)?;
    let space_ids: Vec<SpaceId> = spaces.iter().map(|s| s.id).collect();
    let channels = server.db.channels_of_user(row.id)?;
    let users = server.db.visible_users(row.id)?;
    let dm_peers = server.db.dm_peers(row.id)?;
    let audience = server.db.audience(row.id)?;

    let mut inner = server.lock();
    let was_online = inner.is_online(row.id);
    inner.conns.insert(
        conn_id,
        Conn {
            user_id: row.id,
            tx: tx.clone(),
        },
    );
    inner.sessions.insert(
        conn_id,
        VoiceSession {
            user_id: row.id,
            cipher: Cipher::new(&key),
            addr: None,
            rx_counter: None,
            tx_counter: 0,
        },
    );
    let _ = tx.send(ServerMsg::AuthOk {
        me: to_user(&row, true),
        token: token.clone(),
        voice: VoiceAuth {
            session: conn_id,
            key: hex::encode(key),
            port: server.port,
        },
    });
    let _ = tx.send(ServerMsg::Snapshot {
        spaces,
        channels,
        users: users
            .iter()
            .map(|u| to_user(u, inner.is_online(u.id)))
            .collect(),
        voice: inner.voice_in(&space_ids),
        dm_peers,
    });
    if !was_online {
        inner.send_to_users(
            &audience,
            &ServerMsg::Presence {
                user_id: row.id,
                online: true,
            },
        );
    }
    Ok(Some(Authed {
        user_id: row.id,
        token_hash: token_hash(&token),
    }))
}

fn clean_content(content: &str) -> Option<String> {
    let trimmed = content.trim();
    (!trimmed.is_empty() && trimmed.chars().count() <= MAX_MESSAGE_CHARS)
        .then(|| trimmed.to_string())
}

/// The space, if `user` owns it.
fn owned_space(server: &Server, space: SpaceId, user: UserId) -> Result<Option<SpaceRow>> {
    Ok(server.db.space(space)?.filter(|s| s.owner_id == user))
}

/// Sends `user` everything about a space they just entered.
fn space_added(server: &Server, space: SpaceId, user: UserId) -> Result<()> {
    let Some(full) = server.db.space_full(space)? else {
        return Ok(());
    };
    let channels = server.db.channels_of_space(space)?;
    let mut rows = Vec::new();
    for id in &full.members {
        if let Some(r) = server.db.user_by_id(*id)? {
            rows.push(r);
        }
    }
    let inner = server.lock();
    let msg = ServerMsg::SpaceAdded {
        users: rows
            .iter()
            .map(|r| to_user(r, inner.is_online(r.id)))
            .collect(),
        voice: inner.voice_in(&[space]),
        space: full,
        channels,
    };
    inner.send_to_users(&[user], &msg);
    Ok(())
}

/// Takes `user` out of `space`: their voice there, their membership, and tells
/// everyone affected.
fn remove_from_space(
    server: &Server,
    space: SpaceId,
    user: UserId,
    reason: Option<String>,
) -> Result<()> {
    let members = server.db.members(space)?;
    if !server.db.remove_member(space, user)? {
        return Ok(());
    }
    let mut inner = server.lock();
    if inner
        .voice
        .get(&user)
        .is_some_and(|v| v.state.space_id == space)
    {
        inner.leave_voice(user, &members);
    }
    inner.send_to_users(
        &[user],
        &ServerMsg::SpaceRemoved {
            space_id: space,
            reason,
        },
    );
    let rest: Vec<UserId> = members.into_iter().filter(|m| *m != user).collect();
    inner.send_to_users(
        &rest,
        &ServerMsg::MemberLeft {
            space_id: space,
            user_id: user,
        },
    );
    Ok(())
}

fn command(
    server: &Arc<Server>,
    tx: &mpsc::UnboundedSender<ServerMsg>,
    conn_id: u32,
    me: UserId,
    msg: ClientMsg,
) -> Result<()> {
    let err = |m: &str| {
        let _ = tx.send(ServerMsg::Error { message: m.into() });
    };
    match msg {
        ClientMsg::CreateSpace { name } => {
            let Some(name) = normalize_space_name(&name) else {
                err("Space names are 1–40 characters.");
                return Ok(());
            };
            if server.db.owned_count(me)? >= MAX_OWNED_SPACES {
                err("You can own up to 10 spaces. Delete one to make another.");
                return Ok(());
            }
            if server.db.joined_count(me)? >= MAX_JOINED_SPACES {
                err("You're in 100 spaces already. Leave one first.");
                return Ok(());
            }
            let id = server.db.create_space(me, &name, now_ms())?;
            space_added(server, id, me)?;
        }
        ClientMsg::JoinSpace { invite } => {
            let space = normalize_invite(&invite)
                .map(|code| server.db.space_by_invite(&code))
                .transpose()?
                .flatten();
            let Some(space) = space else {
                err("That invite code doesn't work. Check it, or ask for a new one.");
                return Ok(());
            };
            if server.db.is_member(space.id, me)? {
                err(&format!("You're already in {}.", space.name));
                return Ok(());
            }
            if server.db.joined_count(me)? >= MAX_JOINED_SPACES {
                err("You're in 100 spaces already. Leave one first.");
                return Ok(());
            }
            server.db.add_member(space.id, me, now_ms())?;
            let others: Vec<UserId> = server
                .db
                .members(space.id)?
                .into_iter()
                .filter(|m| *m != me)
                .collect();
            if let Some(row) = server.db.user_by_id(me)? {
                server.send_to_users(
                    &others,
                    &ServerMsg::MemberJoined {
                        space_id: space.id,
                        user: to_user(&row, true),
                    },
                );
            }
            space_added(server, space.id, me)?;
        }
        ClientMsg::LeaveSpace { space_id } => match server.db.space(space_id)? {
            Some(s) if s.owner_id == me => {
                err("You own this space. Delete it instead, from the space menu.")
            }
            Some(_) => remove_from_space(server, space_id, me, None)?,
            None => {}
        },
        ClientMsg::Kick { space_id, user_id } => {
            let Some(space) = owned_space(server, space_id, me)? else {
                err("Only the space's owner can remove people.");
                return Ok(());
            };
            if user_id == me {
                return Ok(());
            }
            remove_from_space(
                server,
                space_id,
                user_id,
                Some(format!("You were removed from {}.", space.name)),
            )?;
        }
        ClientMsg::DeleteSpace { space_id } => {
            let Some(space) = owned_space(server, space_id, me)? else {
                err("Only the space's owner can delete it.");
                return Ok(());
            };
            let members = server.db.members(space_id)?;
            server.db.delete_space(space_id)?;
            let mut inner = server.lock();
            let in_voice: Vec<UserId> = inner
                .voice
                .values()
                .filter(|v| v.state.space_id == space_id)
                .map(|v| v.state.user_id)
                .collect();
            for u in in_voice {
                inner.leave_voice(u, &members);
            }
            inner.send_to_users(
                &[me],
                &ServerMsg::SpaceRemoved {
                    space_id,
                    reason: None,
                },
            );
            let others: Vec<UserId> = members.into_iter().filter(|m| *m != me).collect();
            inner.send_to_users(
                &others,
                &ServerMsg::SpaceRemoved {
                    space_id,
                    reason: Some(format!("{} was deleted by its owner.", space.name)),
                },
            );
        }
        ClientMsg::ResetInvite { space_id } => {
            if owned_space(server, space_id, me)?.is_none() {
                err("Only the space's owner can change the invite code.");
                return Ok(());
            }
            server.db.reset_invite(space_id)?;
            if let Some(full) = server.db.space_full(space_id)? {
                server.send_to_space(space_id, &ServerMsg::SpaceUpdated(full))?;
            }
        }
        ClientMsg::Send {
            channel_id,
            content,
        } => {
            let Some(content) = clean_content(&content) else {
                err("Messages are 1–2000 characters.");
                return Ok(());
            };
            match server.db.channel(channel_id)? {
                Some(c)
                    if c.kind == ChannelKind::Text && server.db.is_member(c.space_id, me)? =>
                {
                    let m = server
                        .db
                        .insert_message(channel_id, me, &content, now_ms())?;
                    server.send_to_space(c.space_id, &ServerMsg::Message(m))?;
                }
                _ => err("That channel no longer exists."),
            }
        }
        ClientMsg::SendDm { to, content } => {
            let Some(content) = clean_content(&content) else {
                err("Messages are 1–2000 characters.");
                return Ok(());
            };
            let allowed = to != me
                && server.db.user_by_id(to)?.is_some()
                && (server.db.shares_space(me, to)? || server.db.has_dms(me, to)?);
            if !allowed {
                err("You can message people you share a space with.");
                return Ok(());
            }
            let dm = server.db.insert_dm(me, to, &content, now_ms())?;
            server.send_to_users(&[me, to], &ServerMsg::Dm(dm));
        }
        ClientMsg::History { channel_id, before } => {
            let visible = match server.db.channel(channel_id)? {
                Some(c) => server.db.is_member(c.space_id, me)?,
                None => false,
            };
            if !visible {
                err("That channel no longer exists.");
                return Ok(());
            }
            let (messages, more) = server.db.history(channel_id, before, HISTORY_PAGE)?;
            let _ = tx.send(ServerMsg::History {
                channel_id,
                messages,
                more,
            });
        }
        ClientMsg::DmHistory { with, before } => {
            let (messages, more) = server.db.dm_history(me, with, before, HISTORY_PAGE)?;
            let _ = tx.send(ServerMsg::DmHistory {
                with,
                messages,
                more,
            });
        }
        ClientMsg::JoinVoice { channel_id } => {
            let channel = match server.db.channel(channel_id)? {
                Some(c)
                    if c.kind == ChannelKind::Voice && server.db.is_member(c.space_id, me)? =>
                {
                    c
                }
                _ => {
                    err("That voice channel no longer exists.");
                    return Ok(());
                }
            };
            let members = server.db.members(channel.space_id)?;
            let previous_space = server.lock().voice.get(&me).map(|v| v.state.space_id);
            let previous_members = match previous_space {
                Some(s) if s != channel.space_id => server.db.members(s)?,
                _ => Vec::new(),
            };
            let mut inner = server.lock();
            let (muted, deafened) = inner
                .voice
                .get(&me)
                .map(|v| (v.state.muted, v.state.deafened))
                .unwrap_or((false, false));
            if !previous_members.is_empty() {
                inner.leave_voice(me, &previous_members);
            }
            let state = VoiceState {
                user_id: me,
                space_id: channel.space_id,
                channel_id,
                muted,
                deafened,
            };
            inner.voice.insert(
                me,
                Voice {
                    state: state.clone(),
                    session: conn_id,
                },
            );
            inner.send_to_users(&members, &ServerMsg::Voice(state));
        }
        ClientMsg::LeaveVoice => {
            let space = server
                .lock()
                .voice
                .get(&me)
                .filter(|v| v.session == conn_id)
                .map(|v| v.state.space_id);
            if let Some(space) = space {
                let members = server.db.members(space)?;
                server.lock().leave_voice(me, &members);
            }
        }
        ClientMsg::VoiceFlags { muted, deafened } => {
            let state = {
                let mut inner = server.lock();
                inner
                    .voice
                    .get_mut(&me)
                    .filter(|v| v.session == conn_id)
                    .map(|v| {
                        v.state.muted = muted || deafened;
                        v.state.deafened = deafened;
                        v.state.clone()
                    })
            };
            if let Some(s) = state {
                server.send_to_space(s.space_id, &ServerMsg::Voice(s))?;
            }
        }
        ClientMsg::CreateChannel {
            space_id,
            name,
            kind,
        } => {
            if owned_space(server, space_id, me)?.is_none() {
                err("Only the space's owner can create channels.");
                return Ok(());
            }
            if server.db.channel_count(space_id)? >= MAX_CHANNELS {
                err("A space can have up to 50 channels.");
                return Ok(());
            }
            let name = match kind {
                ChannelKind::Text => normalize_channel_name(&name),
                ChannelKind::Voice => {
                    let n = name.trim().to_string();
                    (1..=MAX_CHANNEL_NAME)
                        .contains(&n.chars().count())
                        .then_some(n)
                }
            };
            let Some(name) = name else {
                err("Channel names are 1–32 characters.");
                return Ok(());
            };
            let c = server.db.create_channel(space_id, &name, kind)?;
            server.send_to_space(space_id, &ServerMsg::ChannelCreated(c))?;
        }
        ClientMsg::DeleteChannel { channel_id } => {
            let Some(channel) = server.db.channel(channel_id)? else {
                return Ok(());
            };
            if owned_space(server, channel.space_id, me)?.is_none() {
                err("Only the space's owner can delete channels.");
                return Ok(());
            }
            let members = server.db.members(channel.space_id)?;
            if server.db.delete_channel(channel_id)? {
                let mut inner = server.lock();
                inner.clear_voice_channel(channel_id, &members);
                inner.send_to_users(&members, &ServerMsg::ChannelDeleted { channel_id });
            }
        }
        ClientMsg::Register { .. } | ClientMsg::Login { .. } | ClientMsg::Resume { .. } => {
            err("Already signed in.");
        }
        ClientMsg::Logout | ClientMsg::Ping => {}
    }
    Ok(())
}
