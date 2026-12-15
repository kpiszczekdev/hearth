//! TLS control connection. Runs on a one-thread tokio runtime and reports back to
//! the UI through a channel, waking egui on every event.

use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, anyhow};
use bytes::Bytes;
use eframe::egui;
use futures_util::{SinkExt, StreamExt};
use hearth_proto::{ClientMsg, MAX_FRAME_BYTES, ServerMsg};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_rustls::TlsConnector;
use tokio_util::codec::{Framed, LengthDelimitedCodec};

pub enum NetEvent {
    Connected {
        fingerprint: String,
        peer_ip: IpAddr,
    },
    Msg(ServerMsg),
    FingerprintMismatch {
        got: String,
    },
    Disconnected(String),
}

pub struct Net {
    tx: mpsc::UnboundedSender<ClientMsg>,
    pub rx: std::sync::mpsc::Receiver<NetEvent>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Net {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Net {
    pub fn connect(
        rt: &tokio::runtime::Runtime,
        ctx: egui::Context,
        host: String,
        port: u16,
        pinned: Option<String>,
    ) -> Self {
        let (tx, cmd_rx) = mpsc::unbounded_channel();
        let (ev_tx, rx) = std::sync::mpsc::channel();
        let task = rt.spawn(run(host, port, pinned, cmd_rx, ev_tx, ctx));
        Self { tx, rx, task }
    }

    pub fn send(&self, msg: ClientMsg) {
        let _ = self.tx.send(msg);
    }
}

#[allow(deprecated)] // ring: builds on Windows without NASM
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Trust on first use: accept any certificate the first time, then require the
/// same fingerprint on every later connection to that server.
#[derive(Debug)]
struct Tofu {
    pinned: Option<String>,
    seen: Arc<Mutex<Option<String>>>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Tofu {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let fp = hex::encode(Sha256::digest(end_entity.as_ref()));
        *self.seen.lock().unwrap() = Some(fp.clone());
        match &self.pinned {
            Some(p) if *p != fp => Err(rustls::Error::General("server certificate changed".into())),
            _ => Ok(ServerCertVerified::assertion()),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

async fn run(
    host: String,
    port: u16,
    pinned: Option<String>,
    mut cmd_rx: mpsc::UnboundedReceiver<ClientMsg>,
    ev: std::sync::mpsc::Sender<NetEvent>,
    ctx: egui::Context,
) {
    let emit = |e: NetEvent| {
        let _ = ev.send(e);
        ctx.request_repaint();
    };
    let seen = Arc::new(Mutex::new(None::<String>));
    let mismatch = {
        let seen = seen.clone();
        let pinned = pinned.clone();
        move || -> Option<String> {
            let got = seen.lock().unwrap().clone()?;
            (pinned.as_deref() != Some(got.as_str())).then_some(got)
        }
    };

    let result: anyhow::Result<()> = async {
        let tcp = tokio::time::timeout(
            Duration::from_secs(10),
            TcpStream::connect((host.as_str(), port)),
        )
        .await
        .map_err(|_| anyhow!("Connection timed out. Is the server running?"))?
        .with_context(|| {
            format!("Can't reach {host}:{port}. Check the address and that the server is running.")
        })?;
        let _ = tcp.set_nodelay(true);
        let peer_ip = tcp.peer_addr()?.ip();

        let provider = provider();
        let verifier = Tofu {
            pinned: pinned.clone(),
            seen: seen.clone(),
            provider: provider.clone(),
        };
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(verifier))
            .with_no_client_auth();
        let connector = TlsConnector::from(Arc::new(config));
        let tls = tokio::time::timeout(
            Duration::from_secs(10),
            connector.connect(ServerName::try_from("hearth").expect("static name"), tcp),
        )
        .await
        .map_err(|_| anyhow!("Secure handshake timed out."))?
        .map_err(|e| anyhow!("Secure connection failed: {e}"))?;

        let fingerprint = seen.lock().unwrap().clone().unwrap_or_default();
        emit(NetEvent::Connected {
            fingerprint,
            peer_ip,
        });

        let codec = LengthDelimitedCodec::builder()
            .max_frame_length(MAX_FRAME_BYTES)
            .new_codec();
        let (mut sink, mut frames) = Framed::new(tls, codec).split();
        let mut ping = tokio::time::interval(Duration::from_secs(20));
        ping.tick().await;
        loop {
            tokio::select! {
                cmd = cmd_rx.recv() => match cmd {
                    Some(c) => sink.send(Bytes::from(serde_json::to_vec(&c)?)).await?,
                    None => return Ok(()),
                },
                frame = frames.next() => match frame {
                    Some(Ok(bytes)) => {
                        if let Ok(m) = serde_json::from_slice::<ServerMsg>(&bytes) {
                            emit(NetEvent::Msg(m));
                        }
                    }
                    Some(Err(e)) => return Err(anyhow!("Connection lost: {e}")),
                    None => return Err(anyhow!("The server closed the connection.")),
                },
                _ = ping.tick() => {
                    sink.send(Bytes::from(serde_json::to_vec(&ClientMsg::Ping)?)).await?;
                }
            }
        }
    }
    .await;

    match result {
        Err(_) if mismatch().is_some() && pinned.is_some() => emit(NetEvent::FingerprintMismatch {
            got: mismatch().unwrap_or_default(),
        }),
        Err(e) => emit(NetEvent::Disconnected(format!("{e:#}"))),
        Ok(()) => {}
    }
}
