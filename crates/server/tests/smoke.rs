//! End-to-end: start the real server binary, connect two TLS clients, exercise
//! accounts, spaces and invites, privacy between spaces, text, DMs, history,
//! moderation and the encrypted UDP voice relay.

use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use hearth_proto::voice::{self, Cipher};
use hearth_proto::*;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use tokio::net::{TcpStream, UdpSocket};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_util::codec::{Framed, LengthDelimitedCodec};

#[derive(Debug)]
struct AnyCert;

impl ServerCertVerifier for AnyCert {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    #[allow(deprecated)]
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

struct Client(Framed<TlsStream<TcpStream>, LengthDelimitedCodec>);

impl Client {
    async fn connect(port: u16) -> Self {
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AnyCert))
            .with_no_client_auth();
        let tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let tls = TlsConnector::from(Arc::new(config))
            .connect(ServerName::try_from("hearth").unwrap(), tcp)
            .await
            .unwrap();
        let mut c = Client(Framed::new(tls, LengthDelimitedCodec::new()));
        assert!(matches!(c.recv().await, ServerMsg::Welcome { .. }));
        c
    }

    async fn send(&mut self, m: ClientMsg) {
        self.0
            .send(Bytes::from(serde_json::to_vec(&m).unwrap()))
            .await
            .unwrap();
    }

    async fn recv(&mut self) -> ServerMsg {
        let f = tokio::time::timeout(Duration::from_secs(5), self.0.next())
            .await
            .expect("timed out")
            .unwrap()
            .unwrap();
        serde_json::from_slice(&f).unwrap()
    }

    /// Reads until a message matches, skipping unrelated broadcasts.
    async fn expect<T>(&mut self, mut f: impl FnMut(ServerMsg) -> Option<T>) -> T {
        loop {
            if let Some(v) = f(self.recv().await) {
                return v;
            }
        }
    }
}

struct ServerProc(Child, std::path::PathBuf);

impl Drop for ServerProc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        let _ = std::fs::remove_dir_all(&self.1);
    }
}

fn start_server(port: u16) -> ServerProc {
    let dir = std::env::temp_dir().join(format!("hearth-smoke-{}-{port}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let child = Command::new(env!("CARGO_BIN_EXE_hearth-server"))
        .args([
            "--bind",
            "127.0.0.1",
            "--port",
            &port.to_string(),
            "--name",
            "Smoke",
            "--signup-code",
            "ember-42",
        ])
        .arg("--data")
        .arg(&dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    ServerProc(child, dir)
}

struct Snap {
    spaces: Vec<Space>,
}

async fn auth(c: &mut Client, msg: ClientMsg) -> (User, String, VoiceAuth, Snap) {
    c.send(msg).await;
    let (me, token, voice) = c
        .expect(|m| match m {
            ServerMsg::AuthOk { me, token, voice } => Some((me, token, voice)),
            ServerMsg::AuthFailed { reason } => panic!("auth failed: {reason}"),
            _ => None,
        })
        .await;
    let spaces = c
        .expect(|m| {
            if let ServerMsg::Snapshot { spaces, .. } = m {
                Some(spaces)
            } else {
                None
            }
        })
        .await;
    (me, token, voice, Snap { spaces })
}

async fn expect_error(c: &mut Client) -> String {
    c.expect(|m| match m {
        ServerMsg::Error { message } => Some(message),
        _ => None,
    })
    .await
}

/// Asserts that nothing matching `f` arrives before the server answers a ping.
async fn assert_quiet(c: &mut Client, what: &str, f: impl Fn(&ServerMsg) -> bool) {
    c.send(ClientMsg::Ping).await;
    loop {
        let m = c.recv().await;
        assert!(!f(&m), "{what}: got {m:?}");
        if matches!(m, ServerMsg::Pong) {
            return;
        }
    }
}

async fn space_added(c: &mut Client) -> (Space, Vec<Channel>) {
    c.expect(|m| match m {
        ServerMsg::SpaceAdded {
            space, channels, ..
        } => Some((space, channels)),
        _ => None,
    })
    .await
}

#[tokio::test]
async fn end_to_end() {
    let port = 47310;
    let _server = start_server(port);
    tokio::time::sleep(Duration::from_millis(600)).await;

    let reg = |u: &str| ClientMsg::Register {
        username: u.into(),
        password: "correct horse".into(),
        signup_code: "ember-42".into(),
    };

    // Without the owner's sign-up code, or with a wrong one, nobody gets an account.
    for code in ["", "ember-43"] {
        let mut mallory = Client::connect(port).await;
        mallory
            .send(ClientMsg::Register {
                username: "mallory".into(),
                password: "correct horse".into(),
                signup_code: code.into(),
            })
            .await;
        mallory
            .expect(|m| matches!(m, ServerMsg::AuthFailed { .. }).then_some(()))
            .await;
    }

    let mut alice = Client::connect(port).await;
    let (a, a_token, a_voice, snap) = auth(&mut alice, reg("alice")).await;
    assert!(snap.spaces.is_empty(), "new accounts start with no spaces");
    let mut bob = Client::connect(port).await;
    let (b, _, b_voice, _) = auth(&mut bob, reg("bob")).await;
    let mut carol = Client::connect(port).await;
    let (_c, _, _, _) = auth(&mut carol, reg("carol")).await;

    // Duplicate names and bad passwords are refused.
    let mut eve = Client::connect(port).await;
    eve.send(reg("ALICE")).await;
    eve.expect(|m| matches!(m, ServerMsg::AuthFailed { .. }).then_some(()))
        .await;
    eve.send(ClientMsg::Login {
        username: "alice".into(),
        password: "wrong password".into(),
    })
    .await;
    eve.expect(|m| matches!(m, ServerMsg::AuthFailed { .. }).then_some(()))
        .await;

    // Token resume works on a new connection.
    let mut alice2 = Client::connect(port).await;
    let (a2, _, _, _) = auth(&mut alice2, ClientMsg::Resume { token: a_token }).await;
    assert_eq!(a2.id, a.id);
    drop(alice2);

    // Alice makes a space; it comes with a text and a voice channel.
    alice
        .send(ClientMsg::CreateSpace {
            name: "  Nocne   granie ".into(),
        })
        .await;
    let (space, channels) = space_added(&mut alice).await;
    assert_eq!(space.name, "Nocne granie");
    assert_eq!(space.owner_id, a.id);
    let general = channels
        .iter()
        .find(|c| c.kind == ChannelKind::Text)
        .unwrap()
        .id;
    let lounge = channels
        .iter()
        .find(|c| c.kind == ChannelKind::Voice)
        .unwrap()
        .id;

    // Outsiders can't read it or message its members.
    bob.send(ClientMsg::History {
        channel_id: general,
        before: None,
    })
    .await;
    expect_error(&mut bob).await;
    bob.send(ClientMsg::SendDm {
        to: a.id,
        content: "hi stranger".into(),
    })
    .await;
    expect_error(&mut bob).await;
    bob.send(ClientMsg::JoinSpace {
        invite: "aaaaaaaa".into(),
    })
    .await;
    expect_error(&mut bob).await;

    // Bob joins with the code as a person might paste it.
    let pasted = format!(
        "{}-{}",
        space.invite[..4].to_uppercase(),
        &space.invite[4..]
    );
    bob.send(ClientMsg::JoinSpace { invite: pasted }).await;
    let (joined, _) = space_added(&mut bob).await;
    assert_eq!(joined.id, space.id);
    assert_eq!(joined.members, vec![a.id, b.id]);
    alice
        .expect(|m| {
            matches!(m, ServerMsg::MemberJoined { ref user, .. } if user.id == b.id).then_some(())
        })
        .await;

    // Messages reach members only and land in history.
    alice
        .send(ClientMsg::Send {
            channel_id: general,
            content: "  hello hearth  ".into(),
        })
        .await;
    let got = bob
        .expect(|m| {
            if let ServerMsg::Message(m) = m {
                Some(m)
            } else {
                None
            }
        })
        .await;
    assert_eq!(
        (got.author_id, got.content.as_str()),
        (a.id, "hello hearth")
    );
    assert_quiet(&mut carol, "carol is not a member", |m| {
        matches!(m, ServerMsg::Message(_) | ServerMsg::MemberJoined { .. })
    })
    .await;
    bob.send(ClientMsg::History {
        channel_id: general,
        before: None,
    })
    .await;
    let hist = bob
        .expect(|m| {
            if let ServerMsg::History { messages, .. } = m {
                Some(messages)
            } else {
                None
            }
        })
        .await;
    assert_eq!(hist.len(), 1);

    // Members can DM each other.
    bob.send(ClientMsg::SendDm {
        to: a.id,
        content: "psst".into(),
    })
    .await;
    let dm = alice
        .expect(|m| {
            if let ServerMsg::Dm(d) = m {
                Some(d)
            } else {
                None
            }
        })
        .await;
    assert_eq!((dm.from, dm.to, dm.content.as_str()), (b.id, a.id, "psst"));

    // Only the owner manages channels.
    bob.send(ClientMsg::CreateChannel {
        space_id: space.id,
        name: "nope".into(),
        kind: ChannelKind::Text,
    })
    .await;
    expect_error(&mut bob).await;
    alice
        .send(ClientMsg::CreateChannel {
            space_id: space.id,
            name: "Gry i Muzyka".into(),
            kind: ChannelKind::Text,
        })
        .await;
    let created = bob
        .expect(|m| {
            if let ServerMsg::ChannelCreated(c) = m {
                Some(c)
            } else {
                None
            }
        })
        .await;
    assert_eq!(
        (created.name.as_str(), created.space_id),
        ("gry-i-muzyka", space.id)
    );

    // Voice: both join, bob registers his UDP address, alice speaks, bob hears.
    alice
        .send(ClientMsg::JoinVoice { channel_id: lounge })
        .await;
    bob.send(ClientMsg::JoinVoice { channel_id: lounge }).await;
    for c in [&mut alice, &mut bob] {
        c.expect(|m| matches!(m, ServerMsg::Voice(ref v) if v.user_id == b.id).then_some(()))
            .await;
    }
    let key = |v: &VoiceAuth| -> [u8; 32] { hex::decode(&v.key).unwrap().try_into().unwrap() };
    let (a_cipher, b_cipher) = (Cipher::new(&key(&a_voice)), Cipher::new(&key(&b_voice)));
    let a_udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let b_udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    a_udp.connect(("127.0.0.1", port)).await.unwrap();
    b_udp.connect(("127.0.0.1", port)).await.unwrap();
    b_udp
        .send(&voice::seal_up(&b_cipher, b_voice.session, 1, &[]))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    a_udp
        .send(&voice::seal_up(
            &a_cipher,
            a_voice.session,
            1,
            b"opus-frame",
        ))
        .await
        .unwrap();
    let mut buf = [0u8; 1500];
    let n = tokio::time::timeout(Duration::from_secs(3), b_udp.recv(&mut buf))
        .await
        .expect("voice relayed")
        .unwrap();
    let (_, speaker, payload) = voice::open_down(&b_cipher, &buf[..n]).expect("sealed for bob");
    assert_eq!(
        (speaker as i64, payload.as_slice()),
        (a.id, &b"opus-frame"[..])
    );
    assert_quiet(&mut carol, "voice stays inside the space", |m| {
        matches!(m, ServerMsg::Voice(_))
    })
    .await;

    // A replayed packet is dropped.
    a_udp
        .send(&voice::seal_up(&a_cipher, a_voice.session, 1, b"replay"))
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(400), b_udp.recv(&mut buf))
            .await
            .is_err()
    );

    // Deafened listeners get nothing.
    bob.send(ClientMsg::VoiceFlags {
        muted: false,
        deafened: true,
    })
    .await;
    alice
        .expect(|m| {
            matches!(m, ServerMsg::Voice(ref v) if v.user_id == b.id && v.deafened).then_some(())
        })
        .await;
    a_udp
        .send(&voice::seal_up(&a_cipher, a_voice.session, 2, b"unheard"))
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(400), b_udp.recv(&mut buf))
            .await
            .is_err()
    );

    // A new invite code retires the old one.
    alice
        .send(ClientMsg::ResetInvite { space_id: space.id })
        .await;
    let updated = bob
        .expect(|m| match m {
            ServerMsg::SpaceUpdated(s) => Some(s),
            _ => None,
        })
        .await;
    assert_ne!(updated.invite, space.invite);
    carol
        .send(ClientMsg::JoinSpace {
            invite: space.invite.clone(),
        })
        .await;
    expect_error(&mut carol).await;
    carol
        .send(ClientMsg::JoinSpace {
            invite: updated.invite.clone(),
        })
        .await;
    space_added(&mut carol).await;

    // Kicking bob takes him out of voice and the space; the owner can't leave.
    bob.send(ClientMsg::Kick {
        space_id: space.id,
        user_id: a.id,
    })
    .await;
    expect_error(&mut bob).await;
    alice
        .send(ClientMsg::Kick {
            space_id: space.id,
            user_id: b.id,
        })
        .await;
    let reason = bob
        .expect(|m| match m {
            ServerMsg::SpaceRemoved { reason, .. } => Some(reason),
            _ => None,
        })
        .await;
    assert!(reason.unwrap().contains("removed"));
    alice
        .expect(|m| matches!(m, ServerMsg::VoiceLeft { user_id } if user_id == b.id).then_some(()))
        .await;
    alice
        .expect(|m| {
            matches!(m, ServerMsg::MemberLeft { user_id, .. } if user_id == b.id).then_some(())
        })
        .await;
    bob.send(ClientMsg::Send {
        channel_id: general,
        content: "still here?".into(),
    })
    .await;
    expect_error(&mut bob).await;
    alice
        .send(ClientMsg::LeaveSpace { space_id: space.id })
        .await;
    expect_error(&mut alice).await;

    // Bob and alice still share a conversation, so alice sees him go offline.
    drop(bob);
    alice
        .expect(|m| {
            matches!(m, ServerMsg::Presence { user_id, online: false } if user_id == b.id)
                .then_some(())
        })
        .await;

    // Deleting the space tells its members why it disappeared.
    alice
        .send(ClientMsg::DeleteSpace { space_id: space.id })
        .await;
    let reason = carol
        .expect(|m| match m {
            ServerMsg::SpaceRemoved { reason, .. } => Some(reason),
            _ => None,
        })
        .await;
    assert!(reason.unwrap().contains("deleted"));
}

#[tokio::test(flavor = "multi_thread")]
async fn password_guessing_is_cut_off() {
    let port = 17399;
    let _server = start_server(port);
    for _ in 0..50 {
        if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut a = Client::connect(port).await;
    a.send(ClientMsg::Register {
        username: "alice".into(),
        password: "correct horse".into(),
        signup_code: "ember-42".into(),
    })
    .await;
    a.expect(|m| matches!(m, ServerMsg::AuthOk { .. }).then_some(()))
        .await;

    // Guesses on many connections at once, which a per-connection delay can't slow.
    let guesses: Vec<_> = (0..20)
        .map(|i| {
            tokio::spawn(async move {
                let mut c = Client::connect(port).await;
                c.send(ClientMsg::Login {
                    username: "alice".into(),
                    password: format!("guess number {i}"),
                })
                .await;
                c.expect(|m| match m {
                    ServerMsg::AuthFailed { reason } => Some(reason),
                    _ => None,
                })
                .await
            })
        })
        .collect();
    let mut refused = 0;
    for g in guesses {
        if g.await.unwrap().contains("Too many") {
            refused += 1;
        }
    }
    assert_eq!(refused, 10);

    // Alice, already signed in, notices nothing.
    a.send(ClientMsg::Ping).await;
    a.expect(|m| matches!(m, ServerMsg::Pong).then_some(()))
        .await;
}
