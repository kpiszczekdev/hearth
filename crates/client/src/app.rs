//! Application state and the event handling that keeps it in sync with the server.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use eframe::egui;
use hearth_proto::*;

use crate::config::{Config, PeerAudio, default_server, normalize_server};
use crate::hotkeys::{self, Hotkeys};
use crate::net::{Net, NetEvent};
use crate::voice::{VoiceEngine, VoiceOptions, store_f32};

/// What the centre of the window shows.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum View {
    Channel(ChannelId),
    Dm(UserId),
    /// Nothing picked yet: the home screen, or a space without text channels.
    Empty,
}

/// What the left rail has selected: direct messages, or one space.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Place {
    Home,
    Space(SpaceId),
}

#[derive(PartialEq, Eq)]
pub enum Phase {
    Login,
    Connecting,
    Main,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AddTab {
    Create,
    Join,
}

pub enum Modal {
    None,
    Settings,
    AddSpace {
        tab: AddTab,
        name: String,
        code: String,
    },
    Invite(SpaceId),
    LeaveSpace(SpaceId),
    DeleteSpace(SpaceId),
    Kick {
        space: SpaceId,
        user: UserId,
    },
    CreateChannel {
        space: SpaceId,
        name: String,
        kind: ChannelKind,
    },
    DeleteChannel(ChannelId),
    CertChanged {
        key: String,
        got: String,
    },
}

#[derive(Default)]
pub struct LoginForm {
    pub server: String,
    /// Show the address field even though this build has a default server.
    pub custom_server: bool,
    pub username: String,
    pub password: String,
    pub signup_code: String,
    pub register: bool,
    pub error: Option<String>,
}

pub struct ConnInfo {
    pub key: String,
    pub peer_ip: Option<IpAddr>,
    pub fingerprint: String,
    pub server_name: String,
    pub registration_open: bool,
}

pub struct Feed<T> {
    pub items: Vec<T>,
    pub more: bool,
    pub loading: bool,
}

impl<T> Default for Feed<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            more: false,
            loading: false,
        }
    }
}

pub struct Session {
    pub me: User,
    pub voice_auth: VoiceAuth,
    pub spaces: Vec<Space>,
    pub channels: Vec<Channel>,
    pub users: BTreeMap<UserId, User>,
    pub voice_states: HashMap<UserId, VoiceState>,
    pub dm_peers: Vec<UserId>,
    pub messages: HashMap<ChannelId, Feed<Message>>,
    pub dms: HashMap<UserId, Feed<DirectMessage>>,
    pub unread: HashSet<View>,
    pub place: Place,
    pub view: View,
    /// The view each place showed last, so switching back lands where you were.
    pub last_view: HashMap<Place, View>,
    pub drafts: HashMap<View, String>,
    pub muted: bool,
    pub deafened: bool,
    pub focus_composer: bool,
}

impl Session {
    pub fn user_name(&self, id: UserId) -> String {
        self.users
            .get(&id)
            .map(|u| u.name.clone())
            .unwrap_or_else(|| "Unknown".into())
    }

    pub fn channel(&self, id: ChannelId) -> Option<&Channel> {
        self.channels.iter().find(|c| c.id == id)
    }

    pub fn space(&self, id: SpaceId) -> Option<&Space> {
        self.spaces.iter().find(|s| s.id == id)
    }

    pub fn current_space(&self) -> Option<&Space> {
        match self.place {
            Place::Space(id) => self.space(id),
            Place::Home => None,
        }
    }

    pub fn owns(&self, space: SpaceId) -> bool {
        self.space(space).is_some_and(|s| s.owner_id == self.me.id)
    }

    pub fn channels_in(&self, space: SpaceId) -> impl Iterator<Item = &Channel> {
        self.channels.iter().filter(move |c| c.space_id == space)
    }

    pub fn my_voice(&self) -> Option<&VoiceState> {
        self.voice_states.get(&self.me.id)
    }

    pub fn my_voice_channel(&self) -> Option<ChannelId> {
        self.my_voice().map(|v| v.channel_id)
    }

    pub fn space_unread(&self, space: SpaceId) -> bool {
        self.unread.iter().any(|v| match v {
            View::Channel(id) => self.channel(*id).is_some_and(|c| c.space_id == space),
            _ => false,
        })
    }

    pub fn home_unread(&self) -> bool {
        self.unread.iter().any(|v| matches!(v, View::Dm(_)))
    }

    /// Where a view lives in the rail.
    fn place_of(&self, view: View) -> Option<Place> {
        match view {
            View::Channel(id) => self.channel(id).map(|c| Place::Space(c.space_id)),
            View::Dm(_) => Some(Place::Home),
            View::Empty => None,
        }
    }

    fn place_valid(&self, place: Place) -> bool {
        match place {
            Place::Home => true,
            Place::Space(id) => self.space(id).is_some(),
        }
    }

    fn view_valid(&self, view: View) -> bool {
        match view {
            View::Channel(id) => self
                .channel(id)
                .is_some_and(|c| c.kind == ChannelKind::Text),
            View::Dm(id) => id != self.me.id && self.users.contains_key(&id),
            View::Empty => true,
        }
    }

    /// The view to show when arriving at `place`.
    fn arrival_view(&self, place: Place) -> View {
        if let Some(v) = self.last_view.get(&place).copied()
            && v != View::Empty
            && self.view_valid(v)
            && self.place_of(v) == Some(place)
        {
            return v;
        }
        match place {
            Place::Space(id) => self
                .channels_in(id)
                .find(|c| c.kind == ChannelKind::Text)
                .map(|c| View::Channel(c.id))
                .unwrap_or(View::Empty),
            Place::Home => View::Empty,
        }
    }

    /// Forgets a space and everything that belonged to it.
    fn drop_space(&mut self, space: SpaceId) {
        let gone: HashSet<ChannelId> = self.channels_in(space).map(|c| c.id).collect();
        self.spaces.retain(|s| s.id != space);
        self.channels.retain(|c| c.space_id != space);
        for id in &gone {
            self.messages.remove(id);
            self.unread.remove(&View::Channel(*id));
            self.drafts.remove(&View::Channel(*id));
        }
        self.voice_states.retain(|_, v| v.space_id != space);
        self.last_view.remove(&Place::Space(space));
    }
}

pub struct HearthApp {
    pub cfg: Config,
    rt: tokio::runtime::Runtime,
    net: Option<Net>,
    pub conn: Option<ConnInfo>,
    pending_auth: Option<ClientMsg>,
    auth_is_resume: bool,
    pub phase: Phase,
    pub login: LoginForm,
    pub sess: Option<Session>,
    pub voice: Option<VoiceEngine>,
    rejoin_voice: Option<ChannelId>,
    pub modal: Modal,
    pub devices: Option<(Vec<String>, Vec<String>)>,
    pub reconnect_at: Option<Instant>,
    reconnect_attempts: u32,
    pub toast: Option<(String, Instant)>,
    pub voice_problem: Option<String>,
    pub hotkeys: Hotkeys,
    /// The keybind the settings screen is waiting for a new combination for.
    pub binding: Option<hotkeys::Action>,
}

impl HearthApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        crate::theme::install(&cc.egui_ctx);
        let cfg = Config::load();
        // `with_maximized` is lost on Windows while the window is still hidden, so ask
        // for it once the first frame is out.
        if cfg.maximized {
            cc.egui_ctx
                .send_viewport_cmd(egui::ViewportCommand::Maximized(true));
        }
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("hearth-net")
            .enable_all()
            .build()
            .expect("tokio runtime");
        let default_key = default_server().and_then(normalize_server).map(|n| n.0);
        let server = if cfg.last_server.is_empty() {
            default_server().unwrap_or_default().to_string()
        } else {
            cfg.last_server.clone()
        };
        let custom_server = match &default_key {
            Some(key) => !cfg.last_server.is_empty() && cfg.last_server != *key,
            None => true,
        };
        let login = LoginForm {
            server,
            custom_server,
            username: cfg.last_username.clone(),
            ..Default::default()
        };
        let mut app = Self {
            cfg,
            rt,
            net: None,
            conn: None,
            pending_auth: None,
            auth_is_resume: false,
            phase: Phase::Login,
            login,
            sess: None,
            voice: None,
            rejoin_voice: None,
            modal: Modal::None,
            devices: None,
            reconnect_at: None,
            reconnect_attempts: 0,
            toast: None,
            voice_problem: None,
            hotkeys: Hotkeys::new(&cc.egui_ctx),
            binding: None,
        };
        app.apply_binds();
        // First start of a real copy: put Hearth on the desktop, once.
        if cfg!(windows)
            && !cfg!(debug_assertions)
            && !app.cfg.shortcut_made
            && !crate::shortcut::runs_from_temp()
        {
            app.cfg.shortcut_made = true;
            app.cfg.save();
            if crate::shortcut::add_to_desktop().is_ok() {
                app.toast("Hearth is on your desktop now.");
            }
        }
        if let Some(token) = app.cfg.tokens.get(&app.cfg.last_server).cloned() {
            let server = app.cfg.last_server.clone();
            app.connect(&cc.egui_ctx, &server, ClientMsg::Resume { token });
        }
        app
    }

    pub fn toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    pub fn send(&self, msg: ClientMsg) {
        if let Some(n) = &self.net {
            n.send(msg);
        }
    }

    /// Opens a connection and queues `auth` to be sent once TLS is up.
    pub fn connect(&mut self, ctx: &egui::Context, server: &str, auth: ClientMsg) {
        let Some((key, host, port)) = normalize_server(server) else {
            self.login.custom_server = true;
            self.login.error =
                Some("Enter a server address, like example.com or 192.168.1.20.".into());
            return;
        };
        let pinned = self.cfg.known_hosts.get(&key).cloned();
        self.net = Some(Net::connect(&self.rt, ctx.clone(), host, port, pinned));
        self.conn = Some(ConnInfo {
            key,
            peer_ip: None,
            fingerprint: String::new(),
            server_name: String::new(),
            registration_open: true,
        });
        self.auth_is_resume = matches!(auth, ClientMsg::Resume { .. });
        self.pending_auth = Some(auth);
        if self.sess.is_none() {
            self.phase = Phase::Connecting;
        }
        self.login.error = None;
    }

    pub fn submit_login(&mut self, ctx: &egui::Context) {
        let username = self.login.username.trim().to_string();
        let password = self.login.password.clone();
        if self.login.register {
            if !valid_username(&username) {
                self.login.error =
                    Some("Usernames are 2–24 characters: letters, digits, _ - .".into());
                return;
            }
            if !valid_password(&password) {
                self.login.error = Some("Choose a password with at least 8 characters.".into());
                return;
            }
        } else if username.is_empty() || password.is_empty() {
            self.login.error = Some("Enter your username and password.".into());
            return;
        }
        let msg = if self.login.register {
            ClientMsg::Register {
                username,
                password,
                signup_code: self.login.signup_code.trim().to_string(),
            }
        } else {
            ClientMsg::Login { username, password }
        };
        let server = self.login.server.clone();
        self.connect(ctx, &server, msg);
    }

    pub fn sign_out(&mut self) {
        self.send(ClientMsg::Logout);
        if let Some(c) = &self.conn {
            self.cfg.tokens.remove(&c.key);
            self.cfg.save();
        }
        self.reset_to_login(None);
    }

    fn reset_to_login(&mut self, error: Option<String>) {
        self.voice = None;
        self.net = None;
        self.sess = None;
        self.pending_auth = None;
        self.reconnect_at = None;
        self.rejoin_voice = None;
        self.phase = Phase::Login;
        self.login.password.clear();
        self.login.error = error;
        self.modal = Modal::None;
    }

    pub fn trust_new_certificate(&mut self, ctx: &egui::Context, key: String, got: String) {
        self.cfg.known_hosts.insert(key, got);
        self.cfg.save();
        self.modal = Modal::None;
        self.submit_login(ctx);
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        // `on_event` may drop or replace `self.net`, so look it up again every time.
        while let Some(ev) = self.net.as_ref().and_then(|n| n.rx.try_recv().ok()) {
            self.on_event(ctx, ev);
        }
        if let Some(at) = self.reconnect_at {
            let now = Instant::now();
            if now >= at {
                self.reconnect_at = None;
                let token = self
                    .conn
                    .as_ref()
                    .and_then(|c| self.cfg.tokens.get(&c.key).cloned());
                match (token, self.conn.as_ref().map(|c| c.key.clone())) {
                    (Some(token), Some(server)) => {
                        self.connect(ctx, &server, ClientMsg::Resume { token })
                    }
                    _ => self.reset_to_login(Some("Disconnected.".into())),
                }
            } else {
                ctx.request_repaint_after(at - now);
            }
        }
        if let Some(v) = &self.voice
            && let Some(p) = v.shared.problem.lock().unwrap().take()
        {
            self.voice_problem = Some(p);
        }
    }

    fn on_event(&mut self, ctx: &egui::Context, ev: NetEvent) {
        match ev {
            NetEvent::Connected {
                fingerprint,
                peer_ip,
            } => {
                if let Some(c) = &mut self.conn {
                    c.peer_ip = Some(peer_ip);
                    c.fingerprint = fingerprint.clone();
                    self.cfg
                        .known_hosts
                        .entry(c.key.clone())
                        .or_insert(fingerprint);
                    self.cfg.save();
                }
                if let Some(auth) = self.pending_auth.take() {
                    self.send(auth);
                }
            }
            NetEvent::FingerprintMismatch { got } => {
                let key = self
                    .conn
                    .as_ref()
                    .map(|c| c.key.clone())
                    .unwrap_or_default();
                self.reset_to_login(Some(
                    "This server's identity changed. Check with its owner before trusting it."
                        .into(),
                ));
                self.modal = Modal::CertChanged { key, got };
            }
            NetEvent::Disconnected(reason) => {
                self.net = None;
                self.voice = None;
                let was_signed_in = self.sess.is_some() && self.phase == Phase::Main;
                if was_signed_in {
                    if let Some(s) = &mut self.sess {
                        self.rejoin_voice = self.rejoin_voice.or(s.my_voice_channel());
                        s.voice_states.remove(&s.me.id);
                    }
                    self.reconnect_attempts += 1;
                    let delay = (2u64 << self.reconnect_attempts.min(4)).min(30);
                    self.reconnect_at = Some(Instant::now() + Duration::from_secs(delay));
                } else {
                    self.reset_to_login(Some(reason));
                }
            }
            NetEvent::Msg(m) => self.on_msg(ctx, m),
        }
    }

    fn on_msg(&mut self, ctx: &egui::Context, m: ServerMsg) {
        match m {
            ServerMsg::Welcome {
                server_name,
                registration_open,
                ..
            } => {
                if let Some(c) = &mut self.conn {
                    c.server_name = server_name;
                    c.registration_open = registration_open;
                }
            }
            ServerMsg::AuthOk { me, token, voice } => {
                if let Some(c) = &self.conn {
                    self.cfg.tokens.insert(c.key.clone(), token);
                    self.cfg.last_server = c.key.clone();
                    self.login.server = c.key.clone();
                }
                self.cfg.last_username = me.name.clone();
                self.login.username = me.name.clone();
                self.login.password.clear();
                self.cfg.save();
                self.reconnect_attempts = 0;
                match &mut self.sess {
                    Some(s) if s.me.id == me.id => {
                        s.me = me;
                        s.voice_auth = voice;
                    }
                    _ => {
                        self.sess = Some(Session {
                            me,
                            voice_auth: voice,
                            spaces: Vec::new(),
                            channels: Vec::new(),
                            users: BTreeMap::new(),
                            voice_states: HashMap::new(),
                            dm_peers: Vec::new(),
                            messages: HashMap::new(),
                            dms: HashMap::new(),
                            unread: HashSet::new(),
                            place: Place::Home,
                            view: View::Empty,
                            last_view: HashMap::new(),
                            drafts: HashMap::new(),
                            muted: false,
                            deafened: false,
                            focus_composer: true,
                        })
                    }
                }
                self.phase = Phase::Main;
            }
            ServerMsg::AuthFailed { reason } => {
                if let Some(c) = self.conn.as_ref().filter(|_| self.auth_is_resume) {
                    self.cfg.tokens.remove(&c.key);
                    self.cfg.save();
                }
                self.reset_to_login(Some(reason));
            }
            ServerMsg::Snapshot {
                spaces,
                channels,
                users,
                voice,
                dm_peers,
            } => {
                let Some(s) = &mut self.sess else { return };
                s.spaces = spaces;
                s.channels = channels;
                s.users = users.into_iter().map(|u| (u.id, u)).collect();
                s.voice_states = voice.into_iter().map(|v| (v.user_id, v)).collect();
                s.dm_peers = dm_peers;
                s.messages.clear();
                s.dms.clear();
                // First sign-in lands in the first space; a reconnect keeps its place.
                if s.view == View::Empty
                    && s.place == Place::Home
                    && let Some(first) = s.spaces.first()
                {
                    s.place = Place::Space(first.id);
                }
                if !s.place_valid(s.place) {
                    s.place = s
                        .spaces
                        .first()
                        .map(|x| Place::Space(x.id))
                        .unwrap_or(Place::Home);
                }
                if s.view == View::Empty
                    || !s.view_valid(s.view)
                    || s.place_of(s.view).is_some_and(|p| p != s.place)
                {
                    s.view = s.arrival_view(s.place);
                }
                let view = s.view;
                self.request_view(view);
                if let Some(ch) = self.rejoin_voice.take()
                    && self.sess.as_ref().and_then(|s| s.channel(ch)).is_some()
                {
                    self.send(ClientMsg::JoinVoice { channel_id: ch });
                }
            }
            ServerMsg::SpaceAdded {
                space,
                channels,
                users,
                voice,
            } => {
                let Some(s) = &mut self.sess else { return };
                let id = space.id;
                s.spaces.retain(|x| x.id != id);
                s.spaces.push(space);
                s.channels.retain(|c| c.space_id != id);
                s.channels.extend(channels);
                for u in users {
                    s.users.insert(u.id, u);
                }
                for v in voice {
                    s.voice_states.insert(v.user_id, v);
                }
                // You just made or joined it: take you there.
                self.open_place(Place::Space(id));
            }
            ServerMsg::SpaceUpdated(space) => {
                let Some(s) = &mut self.sess else { return };
                if let Some(x) = s.spaces.iter_mut().find(|x| x.id == space.id) {
                    *x = space;
                }
            }
            ServerMsg::SpaceRemoved { space_id, reason } => {
                let Some(s) = &mut self.sess else { return };
                if s.my_voice().is_some_and(|v| v.space_id == space_id) {
                    self.voice = None;
                }
                let was_here = s.place == Place::Space(space_id);
                s.drop_space(space_id);
                if matches!(self.modal, Modal::Invite(id) | Modal::LeaveSpace(id) | Modal::DeleteSpace(id) if id == space_id)
                {
                    self.modal = Modal::None;
                }
                if was_here {
                    let next = s
                        .spaces
                        .first()
                        .map(|x| Place::Space(x.id))
                        .unwrap_or(Place::Home);
                    self.open_place(next);
                }
                if let Some(r) = reason {
                    self.toast(r);
                }
            }
            ServerMsg::MemberJoined { space_id, user } => {
                let Some(s) = &mut self.sess else { return };
                if let Some(x) = s.spaces.iter_mut().find(|x| x.id == space_id)
                    && !x.members.contains(&user.id)
                {
                    x.members.push(user.id);
                }
                s.users.insert(user.id, user);
            }
            ServerMsg::MemberLeft { space_id, user_id } => {
                let Some(s) = &mut self.sess else { return };
                if let Some(x) = s.spaces.iter_mut().find(|x| x.id == space_id) {
                    x.members.retain(|m| *m != user_id);
                }
            }
            ServerMsg::Message(msg) => {
                let Some(s) = &mut self.sess else { return };
                let view = View::Channel(msg.channel_id);
                if let Some(f) = s.messages.get_mut(&msg.channel_id) {
                    f.items.push(msg);
                }
                if s.view != view {
                    s.unread.insert(view);
                }
            }
            ServerMsg::Dm(dm) => {
                let Some(s) = &mut self.sess else { return };
                let peer = if dm.from == s.me.id { dm.to } else { dm.from };
                s.dm_peers.retain(|p| *p != peer);
                s.dm_peers.insert(0, peer);
                if let Some(f) = s.dms.get_mut(&peer) {
                    f.items.push(dm);
                }
                if s.view != View::Dm(peer) {
                    s.unread.insert(View::Dm(peer));
                }
            }
            ServerMsg::History {
                channel_id,
                messages,
                more,
            } => {
                let Some(s) = &mut self.sess else { return };
                let f = s.messages.entry(channel_id).or_default();
                merge(f, messages, more, |m| m.id);
            }
            ServerMsg::DmHistory {
                with,
                messages,
                more,
            } => {
                let Some(s) = &mut self.sess else { return };
                let f = s.dms.entry(with).or_default();
                merge(f, messages, more, |m| m.id);
            }
            ServerMsg::Presence { user_id, online } => {
                if let Some(u) = self.sess.as_mut().and_then(|s| s.users.get_mut(&user_id)) {
                    u.online = online;
                }
            }
            ServerMsg::Voice(state) => {
                let Some(s) = &mut self.sess else { return };
                let mine = state.user_id == s.me.id;
                s.voice_states.insert(state.user_id, state);
                if mine && self.voice.is_none() {
                    self.start_voice();
                }
            }
            ServerMsg::VoiceLeft { user_id } => {
                let Some(s) = &mut self.sess else { return };
                s.voice_states.remove(&user_id);
                if user_id == s.me.id {
                    self.voice = None;
                }
            }
            ServerMsg::ChannelCreated(c) => {
                if let Some(s) = &mut self.sess {
                    let (id, space) = (c.id, c.space_id);
                    s.channels.push(c);
                    // A first text channel in an empty space opens by itself.
                    if s.place == Place::Space(space) && s.view == View::Empty {
                        self.open_view(View::Channel(id));
                    }
                }
            }
            ServerMsg::ChannelDeleted { channel_id } => {
                let Some(s) = &mut self.sess else { return };
                let space = s.channel(channel_id).map(|c| c.space_id);
                s.channels.retain(|c| c.id != channel_id);
                s.messages.remove(&channel_id);
                s.unread.remove(&View::Channel(channel_id));
                if s.view == View::Channel(channel_id) {
                    let v = space
                        .map(|sp| s.arrival_view(Place::Space(sp)))
                        .unwrap_or(View::Empty);
                    self.open_view(v);
                }
            }
            ServerMsg::Error { message } => self.toast(message),
            ServerMsg::Pong => {}
        }
        ctx.request_repaint();
    }

    fn request_view(&mut self, view: View) {
        let Some(s) = &mut self.sess else { return };
        let msg = match view {
            View::Channel(id) => {
                let f = s.messages.entry(id).or_default();
                if f.loading || !f.items.is_empty() {
                    return;
                }
                f.loading = true;
                ClientMsg::History {
                    channel_id: id,
                    before: None,
                }
            }
            View::Dm(id) => {
                let f = s.dms.entry(id).or_default();
                if f.loading || !f.items.is_empty() {
                    return;
                }
                f.loading = true;
                ClientMsg::DmHistory {
                    with: id,
                    before: None,
                }
            }
            View::Empty => return,
        };
        self.send(msg);
    }

    /// Switches the rail selection, landing on that place's last view.
    pub fn open_place(&mut self, place: Place) {
        let Some(s) = &mut self.sess else { return };
        let view = s.arrival_view(place);
        s.place = place;
        self.open_view(view);
    }

    pub fn open_view(&mut self, view: View) {
        if let Some(s) = &mut self.sess {
            if let Some(place) = s.place_of(view) {
                s.place = place;
            }
            s.view = view;
            s.last_view.insert(s.place, view);
            s.unread.remove(&view);
            s.focus_composer = true;
            if let View::Dm(peer) = view
                && !s.dm_peers.contains(&peer)
            {
                s.dm_peers.insert(0, peer);
            }
        }
        self.request_view(view);
    }

    pub fn load_older(&mut self) {
        let Some(s) = &mut self.sess else { return };
        let msg = match s.view {
            View::Channel(id) => {
                let Some(f) = s.messages.get_mut(&id) else {
                    return;
                };
                if f.loading {
                    return;
                }
                f.loading = true;
                ClientMsg::History {
                    channel_id: id,
                    before: f.items.first().map(|m| m.id),
                }
            }
            View::Dm(id) => {
                let Some(f) = s.dms.get_mut(&id) else { return };
                if f.loading {
                    return;
                }
                f.loading = true;
                ClientMsg::DmHistory {
                    with: id,
                    before: f.items.first().map(|m| m.id),
                }
            }
            View::Empty => return,
        };
        self.send(msg);
    }

    pub fn send_draft(&mut self) {
        let Some(s) = &mut self.sess else { return };
        let draft = s.drafts.entry(s.view).or_default();
        let content = draft.trim().to_string();
        if content.is_empty() {
            return;
        }
        if content.chars().count() > MAX_MESSAGE_CHARS {
            self.toast(format!(
                "Messages can be up to {MAX_MESSAGE_CHARS} characters."
            ));
            return;
        }
        let msg = match s.view {
            View::Channel(id) => ClientMsg::Send {
                channel_id: id,
                content,
            },
            View::Dm(id) => ClientMsg::SendDm { to: id, content },
            View::Empty => return,
        };
        draft.clear();
        self.send(msg);
    }

    pub fn join_voice(&mut self, channel: ChannelId) {
        let Some(s) = &self.sess else { return };
        if s.my_voice_channel() == Some(channel) {
            return;
        }
        self.voice_problem = None;
        self.send(ClientMsg::JoinVoice {
            channel_id: channel,
        });
    }

    pub fn leave_voice(&mut self) {
        self.send(ClientMsg::LeaveVoice);
        self.voice = None;
        self.rejoin_voice = None;
    }

    fn start_voice(&mut self) {
        let (Some(s), Some(c)) = (&self.sess, &self.conn) else {
            return;
        };
        let Some(ip) = c.peer_ip else { return };
        let opts = VoiceOptions {
            input: self.cfg.input_device.clone(),
            output: self.cfg.output_device.clone(),
            vad_db: self.cfg.vad_db,
            volume: self.cfg.output_volume,
            muted: s.muted,
            deafened: s.deafened,
            gains: self.peer_gains(),
        };
        match VoiceEngine::start(SocketAddr::new(ip, s.voice_auth.port), &s.voice_auth, opts) {
            Ok(v) => self.voice = Some(v),
            Err(e) => self.voice_problem = Some(format!("Voice failed to start: {e:#}")),
        }
    }

    fn peer_key(&self, user: UserId) -> Option<String> {
        self.conn.as_ref().map(|c| format!("{}/{user}", c.key))
    }

    /// This user's own volume and mute for someone else.
    pub fn peer_audio(&self, user: UserId) -> PeerAudio {
        self.peer_key(user)
            .and_then(|k| self.cfg.peers.get(&k).copied())
            .unwrap_or_default()
    }

    pub fn set_peer_audio(&mut self, user: UserId, audio: PeerAudio) {
        let Some(key) = self.peer_key(user) else {
            return;
        };
        if audio == PeerAudio::default() {
            self.cfg.peers.remove(&key);
        } else {
            self.cfg.peers.insert(key, audio);
        }
        if let Some(v) = &self.voice {
            v.set_gain(user, audio.gain());
        }
    }

    /// Gains for everyone set on this server, for a voice engine that is starting.
    fn peer_gains(&self) -> HashMap<UserId, f32> {
        let Some(c) = &self.conn else {
            return HashMap::new();
        };
        let prefix = format!("{}/", c.key);
        self.cfg
            .peers
            .iter()
            .filter_map(|(k, a)| {
                let id = k.strip_prefix(&prefix)?.parse().ok()?;
                Some((id, a.gain()))
            })
            .collect()
    }

    pub fn set_voice_flags(&mut self, muted: bool, deafened: bool) {
        let Some(s) = &mut self.sess else { return };
        s.muted = muted;
        s.deafened = deafened;
        if let Some(v) = &self.voice {
            v.shared.muted.store(muted, Ordering::Relaxed);
            v.shared.deafened.store(deafened, Ordering::Relaxed);
        }
        if s.my_voice_channel().is_some() {
            self.send(ClientMsg::VoiceFlags { muted, deafened });
        }
    }

    /// Registers the keybinds from the settings; a combination another app holds only
    /// works while Hearth has the focus, and the user hears about it once.
    pub fn apply_binds(&mut self) {
        let refused = self
            .hotkeys
            .apply(self.cfg.bind_mute.as_ref(), self.cfg.bind_deafen.as_ref());
        if !refused.is_empty() {
            self.toast(format!(
                "{} is taken by another app, so it only works while Hearth is focused.",
                refused.join(" and ")
            ));
        }
    }

    /// Runs the keybinds pressed since the last frame.
    fn run_binds(&mut self, ctx: &egui::Context) {
        for action in self.hotkeys.poll(ctx) {
            let Some(s) = &self.sess else { return };
            let (muted, deafened) = (s.muted, s.deafened);
            let (m, d, msg) = match action {
                hotkeys::Action::Mute => (
                    !muted,
                    if muted { false } else { deafened },
                    if muted {
                        "Microphone on"
                    } else {
                        "Microphone muted"
                    },
                ),
                hotkeys::Action::Deafen => (
                    if deafened { false } else { muted },
                    !deafened,
                    if deafened { "Sound on" } else { "Deafened" },
                ),
            };
            self.set_voice_flags(m, d);
            self.toast(msg);
        }
    }

    pub fn apply_audio_settings(&mut self) {
        if let Some(v) = &self.voice {
            store_f32(&v.shared.vad_db, self.cfg.vad_db);
            store_f32(&v.shared.out_volume, self.cfg.output_volume);
        }
    }

    pub fn is_speaking(&self, user: UserId) -> bool {
        let Some(v) = &self.voice else { return false };
        match &self.sess {
            Some(s) if s.me.id == user => v.shared.self_speaking.load(Ordering::Relaxed),
            _ => v.shared.is_speaking(user),
        }
    }
}

/// Puts a page from the server into a feed: older pages go in front, a fresh first
/// page replaces whatever was cached.
fn merge<T>(f: &mut Feed<T>, page: Vec<T>, more: bool, id: impl Fn(&T) -> i64) {
    let older = match (page.last(), f.items.first()) {
        (Some(last), Some(first)) => id(last) < id(first),
        _ => false,
    };
    if older {
        let mut page = page;
        page.append(&mut f.items);
        f.items = page;
    } else {
        f.items = page;
    }
    f.more = more;
    f.loading = false;
}

impl eframe::App for HearthApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll(ctx);
        self.run_binds(ctx);
        // Remember the maximized state so the next start opens the same way.
        if let Some(m) = ctx.input(|i| i.viewport().maximized)
            && m != self.cfg.maximized
        {
            self.cfg.maximized = m;
            self.cfg.save();
        }
        match self.phase {
            Phase::Login | Phase::Connecting => crate::ui::login(self, ctx),
            Phase::Main => crate::ui::main(self, ctx),
        }
        crate::ui::modals(self, ctx);
        crate::ui::toast(self, ctx);
        if self.voice.is_some() || matches!(self.modal, Modal::Settings) {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        egui::Rgba::from(crate::theme::RAIL).to_array()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_pages() {
        let mut f = Feed {
            items: vec![5, 6],
            more: true,
            loading: true,
        };
        merge(&mut f, vec![3, 4], false, |x| *x);
        assert_eq!(f.items, vec![3, 4, 5, 6]);
        assert!(!f.more && !f.loading);
        merge(&mut f, vec![7, 8], false, |x| *x);
        assert_eq!(f.items, vec![7, 8], "a fresh first page replaces the cache");
    }
}
