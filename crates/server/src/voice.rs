//! UDP voice relay: decrypts each Opus frame and forwards it to everyone else in
//! the speaker's voice channel, re-sealed with each listener's key.

use std::net::SocketAddr;
use std::sync::Arc;

use hearth_proto::voice;
use tokio::net::UdpSocket;

use crate::state::Server;

pub async fn run(server: Arc<Server>, sock: UdpSocket) {
    let mut buf = vec![0u8; 2048];
    loop {
        let (n, from) = match sock.recv_from(&mut buf).await {
            Ok(v) => v,
            // Windows reports ICMP "port unreachable" from earlier sends as a recv error.
            Err(_) => continue,
        };
        let out = route(&server, &buf[..n], from);
        for (addr, pkt) in out {
            let _ = sock.send_to(&pkt, addr).await;
        }
    }
}

fn route(server: &Server, pkt: &[u8], from: SocketAddr) -> Vec<(SocketAddr, Vec<u8>)> {
    let Some((session, counter)) = voice::peek_up(pkt) else {
        return Vec::new();
    };
    let mut inner = server.lock();
    let Some(s) = inner.sessions.get_mut(&session) else {
        return Vec::new();
    };
    if s.rx_counter.is_some_and(|last| counter <= last) {
        return Vec::new(); // replayed or reordered
    }
    let Some(opus) = voice::open_up(&s.cipher, pkt) else {
        return Vec::new();
    };
    s.rx_counter = Some(counter);
    s.addr = Some(from);
    let speaker = s.user_id;
    if opus.is_empty() {
        return Vec::new(); // keep-alive only registers the address
    }
    let Some(v) = inner.voice.get(&speaker) else {
        return Vec::new();
    };
    if v.session != session || v.state.muted {
        return Vec::new();
    }
    let channel = v.state.channel_id;
    let targets: Vec<u32> = inner
        .voice
        .values()
        .filter(|t| {
            t.state.channel_id == channel && t.state.user_id != speaker && !t.state.deafened
        })
        .map(|t| t.session)
        .collect();
    targets
        .into_iter()
        .filter_map(|sid| {
            let t = inner.sessions.get_mut(&sid)?;
            let addr = t.addr?;
            t.tx_counter += 1;
            Some((
                addr,
                voice::seal_down(&t.cipher, t.tx_counter, speaker as u32, &opus),
            ))
        })
        .collect()
}
