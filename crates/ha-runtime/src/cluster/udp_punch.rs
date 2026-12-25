//! STUN-assisted encrypted UDP NAT hole-punching & reliable chunked HTTP tunnel.
//!
//! Uses:
//! - RFC 5389 STUN candidate gathering (via pure codec in `ha_operators::fsm::connection_route_fsm_op`)
//! - `tokio::net::UdpSocket` bound lazily on `0.0.0.0:0`
//! - `ring::aead::CHACHA20_POLY1305` authenticated encryption with role-separated 96-bit nonces
//! - Bidirectional `PunchSyn` / `PunchAck` hole-punching handshake
//! - Chunked ARQ (`HttpReqChunk` / `HttpRespChunk` / `ChunkAck`) with MTU-safe 1100-byte frames
//! - ZTerm signaling topics (`ZTERM_UDP_OFFER_TOPIC` / `ZTERM_UDP_ANSWER_TOPIC`)

use super::lease::now_epoch_ms;
use crate::KernelRuntime;
use ha_operators::fsm::{
    build_stun_binding_request, parse_stun_xor_mapped_ipv4, reassemble_udp_chunks,
    split_udp_chunks, UdpPunchAnswer, UdpPunchControlMsg, UdpPunchOffer,
    DEFAULT_UDP_MAX_CHUNK_BYTES,
};
use ha_operators::zterm_bridge_op::{
    ZTermHttpTunnelRequest, ZTermHttpTunnelResponse, ZTERM_UDP_ANSWER_TOPIC, ZTERM_UDP_OFFER_TOPIC,
};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305};
use ring::rand::{SecureRandom, SystemRandom};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::{oneshot, Notify};
use uuid::Uuid;
use pipeline_runtime::operators::parse_gate;

const UDP_WIRE_MAGIC: [u8; 2] = [b'H', b'U'];
const STUN_PROBE_TIMEOUT_MS: u64 = 500;
const PUNCH_BURST_INTERVAL_MS: u64 = 150;
const PUNCH_HANDSHAKE_TIMEOUT_MS: u64 = 1_800;
const SESSION_FRESH_MS: u64 = 45_000;
const CHUNK_ACK_TIMEOUT_MS: u64 = 250;
const CHUNK_MAX_RETRIES: usize = 3;
const HTTP_RESP_TIMEOUT_SECS: u64 = 25;
const KEEPALIVE_INTERVAL_SECS: u64 = 20;
const SESSION_IDLE_EXPIRE_SECS: u64 = 120;
const MAX_REASSEMBLY_CHUNKS: usize = 20_000;

/// Ported from ZTerm's `net_probe.rs`: probe kernel routing table to find Tailscale IPv4.
pub fn detect_local_tailscale_ip() -> Option<String> {
    if let Ok(raw) = std::env::var("HA_LOCAL_TAILSCALE_IP") {
        if let Ok(v4) = raw.trim().parse::<std::net::Ipv4Addr>() {
            let o = v4.octets();
            if o[0] == 100 && (64..=127).contains(&o[1]) {
                return Some(v4.to_string());
            }
        }
    }
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("100.100.100.100:80").ok()?;
    let local = sock.local_addr().ok()?;
    if let IpAddr::V4(v4) = local.ip() {
        let o = v4.octets();
        if o[0] == 100 && (64..=127).contains(&o[1]) {
            return Some(v4.to_string());
        }
    }
    None
}

/// Ported from ZTerm's `net_probe.rs`: probe kernel routing table to find private LAN IPv4.
pub fn detect_local_lan_ip() -> Option<String> {
    if let Ok(raw) = std::env::var("HA_LOCAL_LAN_IP") {
        if let Ok(v4) = raw.trim().parse::<std::net::Ipv4Addr>() {
            if !v4.is_loopback() && !v4.is_unspecified() {
                return Some(v4.to_string());
            }
        }
    }
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("1.1.1.1:80").ok()?;
    let local = sock.local_addr().ok()?;
    if let IpAddr::V4(v4) = local.ip() {
        if v4.is_private() {
            return Some(v4.to_string());
        }
    }
    None
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        if let Err(err) = write!(&mut out, "{b:02x}") {
            eprintln!("[udp_punch] hex encode error: {err}");
        }
    }
    out
}

fn hex_decode_32(hex: &str) -> Option<[u8; 32]> {
    let trimmed = hex.trim();
    if trimmed.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = u8::from_str_radix(&trimmed[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn make_aead_key(raw: &[u8; 32]) -> Result<LessSafeKey, String> {
    let unbound = UnboundKey::new(&CHACHA20_POLY1305, raw)
        .map_err(|_| "failed to construct CHACHA20_POLY1305 key".to_string())?;
    Ok(LessSafeKey::new(unbound))
}

fn build_nonce(role_byte: u8, seq: u64) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[0] = role_byte;
    n[4..12].copy_from_slice(&seq.to_be_bytes());
    n
}

pub fn encrypt_udp_packet(
    key_bytes: &[u8; 32],
    role_byte: u8,
    seq: u64,
    session_id: &str,
    plaintext: &[u8],
) -> Result<Vec<u8>, String> {
    let sid_bytes = session_id.as_bytes();
    if sid_bytes.is_empty() || sid_bytes.len() > 128 {
        return Err("invalid session_id length".into());
    }
    let key = make_aead_key(key_bytes)?;
    let nonce_bytes = build_nonce(role_byte, seq);
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);
    let mut in_out = plaintext.to_vec();
    key.seal_in_place_append_tag(nonce, Aad::from(sid_bytes), &mut in_out)
        .map_err(|_| "AEAD encryption failed".to_string())?;

    let mut packet = Vec::with_capacity(2 + 1 + sid_bytes.len() + 12 + in_out.len());
    packet.extend_from_slice(&UDP_WIRE_MAGIC);
    packet.push(sid_bytes.len() as u8);
    packet.extend_from_slice(sid_bytes);
    packet.extend_from_slice(&nonce_bytes);
    packet.extend_from_slice(&in_out);
    Ok(packet)
}

pub fn parse_udp_packet_session_id(packet: &[u8]) -> Option<&str> {
    if packet.len() < 2 + 1 + 12 + 16 || packet[..2] != UDP_WIRE_MAGIC {
        return None;
    }
    let sid_len = packet[2] as usize;
    if sid_len == 0 || packet.len() < 3 + sid_len + 12 + 16 {
        return None;
    }
    std::str::from_utf8(&packet[3..3 + sid_len]).ok()
}

pub fn decrypt_udp_packet(key_bytes: &[u8; 32], packet: &[u8]) -> Option<(String, Vec<u8>)> {
    if packet.len() < 2 + 1 + 12 + 16 || packet[..2] != UDP_WIRE_MAGIC {
        return None;
    }
    let sid_len = packet[2] as usize;
    if sid_len == 0 || packet.len() < 3 + sid_len + 12 + 16 {
        return None;
    }
    let sid_bytes = &packet[3..3 + sid_len];
    let session_id = std::str::from_utf8(sid_bytes).ok()?.to_string();
    let nonce_start = 3 + sid_len;
    let mut nonce_bytes = [0u8; 12];
    nonce_bytes.copy_from_slice(&packet[nonce_start..nonce_start + 12]);
    let mut ciphertext = packet[nonce_start + 12..].to_vec();
    let key = make_aead_key(key_bytes).ok()?;
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);
    let plain = key
        .open_in_place(nonce, Aad::from(sid_bytes), &mut ciphertext)
        .ok()?;
    Some((session_id, plain.to_vec()))
}

struct PeerUdpSession {
    peer_id: String,
    session_id: String,
    key_bytes: [u8; 32],
    role_byte: u8,
    send_seq: AtomicU64,
    candidates: Mutex<Vec<SocketAddr>>,
    remote_addr: Mutex<Option<SocketAddr>>,
    last_rtt_ms: AtomicU64,
    last_rx_at: Mutex<Instant>,
    established: Arc<Notify>,
}

impl PeerUdpSession {
    fn next_seq(&self) -> u64 {
        self.send_seq.fetch_add(1, Ordering::Relaxed)
    }

    fn is_established(&self) -> bool {
        self.remote_addr
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    fn current_remote(&self) -> Option<SocketAddr> {
        *self.remote_addr.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn mark_verified(&self, addr: SocketAddr, rtt_ms: Option<u64>) {
        *self.remote_addr.lock().unwrap_or_else(|e| e.into_inner()) = Some(addr);
        *self.last_rx_at.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        if let Some(rtt) = rtt_ms {
            self.last_rtt_ms.store(rtt, Ordering::Relaxed);
        }
        self.established.notify_waiters();
    }

    fn merge_candidates(&self, addrs: &[SocketAddr]) {
        let mut cands = self.candidates.lock().unwrap_or_else(|e| e.into_inner());
        for &a in addrs {
            if !cands.contains(&a) {
                cands.push(a);
            }
        }
    }

    fn candidate_snapshot(&self) -> Vec<SocketAddr> {
        self.candidates.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

struct ReassemblyBuf {
    chunks: Vec<Option<Vec<u8>>>,
    updated_at: Instant,
}

#[derive(Default)]
struct UdpPunchState {
    sessions_by_id: HashMap<String, Arc<PeerUdpSession>>,
    active_session_by_peer: HashMap<String, String>,
    req_reassembly: HashMap<String, ReassemblyBuf>,
    resp_reassembly: HashMap<String, ReassemblyBuf>,
    pending_chunk_acks: HashMap<(String, bool, u32), oneshot::Sender<()>>,
    pending_http_resps: HashMap<String, oneshot::Sender<ZTermHttpTunnelResponse>>,
    pending_keepalives: HashMap<u64, (Instant, oneshot::Sender<u64>)>,
    last_stun_candidates: Vec<String>,
}

pub struct UdpPunchManager {
    socket: tokio::sync::OnceCell<Arc<UdpSocket>>,
    state: Mutex<UdpPunchState>,
    rng: SystemRandom,
    keepalive_seq: AtomicU64,
    recv_started: std::sync::atomic::AtomicBool,
    runtime_weak: tokio::sync::OnceCell<std::sync::Weak<KernelRuntime>>,
}

impl Default for UdpPunchManager {
    fn default() -> Self {
        Self::new()
    }
}

impl UdpPunchManager {
    pub fn new() -> Self {
        Self { socket: tokio::sync::OnceCell::new(), state: Mutex::new(UdpPunchState::default()), rng: SystemRandom::new(), keepalive_seq: AtomicU64::new(1), recv_started: std::sync::atomic::AtomicBool::new(false), runtime_weak: tokio::sync::OnceCell::new(), }
    }

    pub fn bind_runtime(&self, rt: &Arc<KernelRuntime>) {
        if self.runtime_weak.set(Arc::downgrade(rt)).is_err() {
            // already bound once
        }
    }

    pub async fn ensure_socket(self: &Arc<Self>) -> Result<Arc<UdpSocket>, String> {
        let sock = self
            .socket
            .get_or_try_init(|| async {
                let s = UdpSocket::bind("0.0.0.0:0")
                    .await
                    .map_err(|e| format!("failed to bind UDP hole-punch socket: {e}"))?;
                Ok::<Arc<UdpSocket>, String>(Arc::new(s))
            })
            .await?
            .clone();

        if !self.recv_started.swap(true, Ordering::SeqCst) {
            let mgr = Arc::clone(self);
            let s_rx = Arc::clone(&sock);
            tokio::spawn(async move {
                mgr.recv_loop(s_rx).await;
            });
            let mgr_ka = Arc::clone(self);
            tokio::spawn(async move {
                mgr_ka.keepalive_loop().await;
            });
        }
        Ok(sock)
    }

    pub fn local_port(&self) -> Option<u16> {
        self.socket
            .get()
            .and_then(|s| s.local_addr().ok())
            .map(|a| a.port())
    }

    pub fn cached_stun_candidates(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_stun_candidates
            .clone()
    }

    pub fn active_peer_rtt_ms(&self, peer_id: &str) -> Option<(SocketAddr, u64)> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let sid = st.active_session_by_peer.get(peer_id)?;
        let sess = st.sessions_by_id.get(sid)?;
        let fresh = sess
            .last_rx_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .elapsed()
            <= Duration::from_millis(SESSION_FRESH_MS);
        if !fresh {
            return None;
        }
        let addr = sess.current_remote()?;
        Some((addr, sess.last_rtt_ms.load(Ordering::Relaxed)))
    }

    /// Drops a stale/broken active session so the next attempt re-punches instead of
    /// stalling on a dead NAT mapping while HTTP falls back to Tailscale/Relay.
    pub fn drop_active_session(&self, peer_id: &str) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(sid) = st.active_session_by_peer.remove(peer_id) {
            st.sessions_by_id.remove(&sid);
        }
    }

    /// Gathers local LAN/Tailscale socket addresses plus RFC 5389 STUN reflexive candidates.
    pub async fn gather_candidates(
        self: &Arc<Self>,
        stun_servers: &[String],
        extra_override: Option<&str>,
    ) -> Result<Vec<String>, String> {
        let sock = self.ensure_socket().await?;
        let port = sock
            .local_addr()
            .map_err(|e| format!("failed to read UDP local addr: {e}"))?
            .port();
        let mut out = Vec::new();
        let mut push_unique = |s: String| {
            if !s.is_empty() && !out.contains(&s) {
                out.push(s);
            }
        };
        if let Some(ov) = parse_gate::first_non_empty(&[extra_override.as_deref()]) {
            let clean = ov.strip_prefix("udp://").unwrap_or(ov);
            push_unique(clean.to_string());
        }
        if let Some(lan_ip) = detect_local_lan_ip() {
            push_unique(format!("{lan_ip}:{port}"));
        }
        if let Some(ts_ip) = detect_local_tailscale_ip() {
            push_unique(format!("{ts_ip}:{port}"));
        }
        for server in stun_servers {
            if let Some(mapped) = probe_stun_server(server).await {
                push_unique(mapped.to_string());
            }
        }
        if out.is_empty() {
            out.push(format!("127.0.0.1:{port}"));
        }
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_stun_candidates = out.clone();
        Ok(out)
    }

    fn generate_key(&self) -> Result<[u8; 32], String> {
        let mut key = [0u8; 32];
        self.rng
            .fill(&mut key)
            .map_err(|_| "failed to generate random UDP session key".to_string())?;
        Ok(key)
    }

    fn parse_candidates(raw: &[String]) -> Vec<SocketAddr> {
        raw.iter()
            .filter_map(|s| {
                let clean = s.trim().strip_prefix("udp://").unwrap_or(s.trim());
                clean.parse::<SocketAddr>().ok()
            })
            .collect()
    }

    async fn send_msg(
        &self,
        sess: &PeerUdpSession,
        target: SocketAddr,
        msg: &UdpPunchControlMsg,
    ) -> Result<(), String> {
        let sock = self
            .socket
            .get()
            .ok_or_else(|| "UDP socket not initialized".to_string())?;
        let plain = serde_json::to_vec(msg)
            .map_err(|e| format!("failed to serialize UDP control message: {e}"))?;
        let packet = encrypt_udp_packet(
            &sess.key_bytes,
            sess.role_byte,
            sess.next_seq(),
            &sess.session_id,
            &plain,
        )?;
        sock.send_to(&packet, target)
            .await
            .map_err(|e| format!("UDP send_to {target} failed: {e}"))?;
        Ok(())
    }

    /// Creates a local initiator offer (used both by ZTerm signaling and direct tests).
    pub async fn prepare_offer(
        self: &Arc<Self>,
        from_node_id: &str,
        target_peer_id: &str,
        stun_servers: &[String],
        extra_local_candidate: Option<&str>,
    ) -> Result<UdpPunchOffer, String> {
        let candidates = self
            .gather_candidates(stun_servers, extra_local_candidate)
            .await?;
        let key_bytes = self.generate_key()?;
        let session_id = format!("udpp-{}", &Uuid::new_v4().simple().to_string()[..16]);
        let sess = Arc::new(PeerUdpSession {
            peer_id: target_peer_id.to_string(),
            session_id: session_id.clone(),
            key_bytes,
            role_byte: 0x01, // initiator
            send_seq: AtomicU64::new(1),
            candidates: Mutex::new(Vec::new()),
            remote_addr: Mutex::new(None),
            last_rtt_ms: AtomicU64::new(0),
            last_rx_at: Mutex::new(Instant::now()),
            established: Arc::new(Notify::new()),
        });
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.sessions_by_id.insert(session_id.clone(), sess);
            st.active_session_by_peer
                .insert(target_peer_id.to_string(), session_id.clone());
        }
        Ok(UdpPunchOffer {
            session_id,
            key_hex: hex_encode(&key_bytes),
            from_node_id: from_node_id.to_string(),
            candidates,
            created_at_ms: now_epoch_ms(),
        })
    }

    /// Accepts an incoming `UdpPunchOffer`, installs its session key, returns `UdpPunchAnswer`,
    /// and immediately bursts `PunchSyn` toward the initiator's candidates to open NAT pinholes.
    pub async fn accept_offer(
        self: &Arc<Self>,
        local_node_id: &str,
        sender_peer_id: &str,
        offer: UdpPunchOffer,
        stun_servers: &[String],
        extra_local_candidate: Option<&str>,
    ) -> Result<UdpPunchAnswer, String> {
        let key_bytes = hex_decode_32(&offer.key_hex)
            .ok_or_else(|| "invalid 32-byte hex key in UdpPunchOffer".to_string())?;
        let my_candidates = self
            .gather_candidates(stun_servers, extra_local_candidate)
            .await?;
        let peer_addrs = Self::parse_candidates(&offer.candidates);
        let sess = Arc::new(PeerUdpSession {
            peer_id: sender_peer_id.to_string(),
            session_id: offer.session_id.clone(),
            key_bytes,
            role_byte: 0x02, // responder
            send_seq: AtomicU64::new(1),
            candidates: Mutex::new(peer_addrs),
            remote_addr: Mutex::new(None),
            last_rtt_ms: AtomicU64::new(0),
            last_rx_at: Mutex::new(Instant::now()),
            established: Arc::new(Notify::new()),
        });
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.sessions_by_id
                .insert(offer.session_id.clone(), Arc::clone(&sess));
            st.active_session_by_peer
                .insert(sender_peer_id.to_string(), offer.session_id.clone());
        }
        let mgr = Arc::clone(self);
        tokio::spawn(async move {
            mgr.burst_punch_syn(sess, Duration::from_millis(PUNCH_HANDSHAKE_TIMEOUT_MS))
                .await;
        });
        Ok(UdpPunchAnswer {
            session_id: offer.session_id,
            from_node_id: local_node_id.to_string(),
            candidates: my_candidates,
            created_at_ms: now_epoch_ms(),
        })
    }

    /// Processes an incoming `UdpPunchAnswer` and starts bursting `PunchSyn` toward peer candidates.
    pub fn accept_answer(self: &Arc<Self>, answer: UdpPunchAnswer) -> Result<(), String> {
        let sess = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.sessions_by_id.get(&answer.session_id).cloned()
        }
        .ok_or_else(|| format!("unknown UDP punch session `{}`", answer.session_id))?;
        let addrs = Self::parse_candidates(&answer.candidates);
        sess.merge_candidates(&addrs);
        let mgr = Arc::clone(self);
        tokio::spawn(async move {
            mgr.burst_punch_syn(sess, Duration::from_millis(PUNCH_HANDSHAKE_TIMEOUT_MS))
                .await;
        });
        Ok(())
    }

    async fn burst_punch_syn(self: &Arc<Self>, sess: Arc<PeerUdpSession>, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if sess.is_established() {
                return;
            }
            let cands = sess.candidate_snapshot();
            let now = now_epoch_ms();
            for addr in cands {
                let syn = UdpPunchControlMsg::PunchSyn {
                    session_id: sess.session_id.clone(),
                    sent_at_ms: now,
                };
                if let Err(err) = self.send_msg(&sess, addr, &syn).await {
                    eprintln!("[udp_punch] PunchSyn to {addr} failed: {err}");
                }
            }
            tokio::time::sleep(Duration::from_millis(PUNCH_BURST_INTERVAL_MS)).await;
        }
    }

    /// Initiates a full ZTerm-signaled UDP hole punch and waits until verified `PunchAck`.
    pub async fn initiate_udp_punch(
        self: &Arc<Self>,
        rt: &Arc<KernelRuntime>,
        target_node_id: &str,
        stun_servers: &[String],
        static_udp_override: Option<&str>,
    ) -> Result<(SocketAddr, u64), String> {
        self.bind_runtime(rt);
        if let Some((addr, rtt)) = self.active_peer_rtt_ms(target_node_id) {
            return Ok((addr, rtt));
        }
        let local_id = rt.local_node_id();
        let offer = self
            .prepare_offer(&local_id, target_node_id, stun_servers, None)
            .await?;
        let sid = offer.session_id.clone();
        if let Some(ov) = static_udp_override {
            let addrs = Self::parse_candidates(&[ov.to_string()]);
            if let Some(sess) = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .sessions_by_id
                .get(&sid)
                .cloned()
            {
                sess.merge_candidates(&addrs);
                let mgr = Arc::clone(self);
                tokio::spawn(async move {
                    mgr.burst_punch_syn(sess, Duration::from_millis(PUNCH_HANDSHAKE_TIMEOUT_MS))
                        .await;
                });
            }
        }
        let offer_val = serde_json::to_value(&offer)
            .map_err(|e| format!("failed to encode UdpPunchOffer: {e}"))?;
        rt.send_remote_envelope(
            target_node_id,
            ZTERM_UDP_OFFER_TOPIC,
            offer_val,
            "best_effort",
        )
        .await
        .map_err(|e| format!("UDP signaling offer send failed: {e}"))?;

        self.wait_for_session_established(&sid, Duration::from_millis(PUNCH_HANDSHAKE_TIMEOUT_MS))
            .await
    }

    pub async fn wait_for_session_established(
        &self,
        session_id: &str,
        timeout: Duration,
    ) -> Result<(SocketAddr, u64), String> {
        let sess = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.sessions_by_id.get(session_id).cloned()
        }
        .ok_or_else(|| format!("UDP session `{session_id}` missing"))?;
        if let Some(addr) = sess.current_remote() {
            return Ok((addr, sess.last_rtt_ms.load(Ordering::Relaxed)));
        }
        let notified = sess.established.notified();
        tokio::time::timeout(timeout, notified)
            .await
            .map_err(|_| format!("UDP hole punch timed out after {}ms", timeout.as_millis()))?;
        let addr = sess
            .current_remote()
            .ok_or_else(|| "UDP hole punch closed before verification".to_string())?;
        Ok((addr, sess.last_rtt_ms.load(Ordering::Relaxed)))
    }

    pub fn handle_zterm_offer(
        self: &Arc<Self>,
        rt: &Arc<KernelRuntime>,
        sender_dev: &str,
        offer: UdpPunchOffer,
    ) {
        self.bind_runtime(rt);
        let mgr = Arc::clone(self);
        let rt_clone = Arc::clone(rt);
        let sender = sender_dev.to_string();
        tokio::spawn(async move {
            let stun = rt_clone.connection_routes.policy_snapshot().stun_servers;
            let local_id = rt_clone.local_node_id();
            match mgr
                .accept_offer(&local_id, &sender, offer, &stun, None)
                .await
            {
                Ok(answer) => {
                    let payload = serde_json::to_value(&answer).unwrap_or_default();
                    if let Err(err) = rt_clone
                        .send_remote_envelope(
                            &sender,
                            ZTERM_UDP_ANSWER_TOPIC,
                            payload,
                            "best_effort",
                        )
                        .await
                    {
                        eprintln!("[udp_punch] failed to send UdpPunchAnswer to {sender}: {err}");
                    }
                }
                Err(err) => {
                    eprintln!("[udp_punch] failed to accept offer from {sender}: {err}");
                }
            }
        });
    }

    pub fn handle_zterm_answer(self: &Arc<Self>, answer: UdpPunchAnswer) {
        if let Err(err) = self.accept_answer(answer) {
            eprintln!("[udp_punch] failed to handle UdpPunchAnswer: {err}");
        }
    }

    /// Probes an already punched UDP session with an encrypted keepalive ping and returns RTT ms.
    pub async fn probe_active_session(&self, peer_id: &str) -> Result<u64, String> {
        let (sess, remote) = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let sid = st
                .active_session_by_peer
                .get(peer_id)
                .ok_or_else(|| "no active UDP punched session".to_string())?;
            let s = st
                .sessions_by_id
                .get(sid)
                .cloned()
                .ok_or_else(|| "missing UDP session".to_string())?;
            let r = s
                .current_remote()
                .ok_or_else(|| "UDP session not yet established".to_string())?;
            (s, r)
        };
        let seq = self.keepalive_seq.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending_keepalives
            .insert(seq, (Instant::now(), tx));
        let ping = UdpPunchControlMsg::Keepalive {
            seq,
            sent_at_ms: now_epoch_ms(),
            is_reply: false,
        };
        if let Err(err) = self.send_msg(&sess, remote, &ping).await {
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_keepalives
                .remove(&seq);
            return Err(err);
        }
        match tokio::time::timeout(Duration::from_secs(2), rx).await {
            Ok(Ok(rtt)) => {
                sess.last_rtt_ms.store(rtt, Ordering::Relaxed);
                Ok(rtt)
            }
            _ => {
                self.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .pending_keepalives
                    .remove(&seq);
                Err("UDP keepalive probe timed out".into())
            }
        }
    }

    /// Sends a reliable chunked encrypted HTTP request over the active punched UDP session.
    pub async fn proxy_http_via_udp(
        &self,
        peer_id: &str,
        req: &ZTermHttpTunnelRequest,
    ) -> Result<ZTermHttpTunnelResponse, String> {
        let (sess, remote) = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let sid = st
                .active_session_by_peer
                .get(peer_id)
                .ok_or_else(|| "no active UDP punched session".to_string())?;
            let s = st
                .sessions_by_id
                .get(sid)
                .cloned()
                .ok_or_else(|| "UDP session missing".to_string())?;
            let r = s
                .current_remote()
                .ok_or_else(|| "UDP session not verified".to_string())?;
            (s, r)
        };
        let req_bytes = serde_json::to_vec(req)
            .map_err(|e| format!("failed to serialize UDP HTTP request: {e}"))?;
        let chunks = split_udp_chunks(&req_bytes, DEFAULT_UDP_MAX_CHUNK_BYTES);
        let total = chunks.len() as u32;

        let (resp_tx, resp_rx) = oneshot::channel();
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending_http_resps
            .insert(req.request_id.clone(), resp_tx);

        for (idx, data) in chunks.into_iter().enumerate() {
            let chunk_idx = idx as u32;
            let frame = UdpPunchControlMsg::HttpReqChunk {
                request_id: req.request_id.clone(),
                chunk_index: chunk_idx,
                total_chunks: total,
                data,
            };
            if let Err(err) = self
                .send_chunk_with_ack(&sess, remote, &req.request_id, false, chunk_idx, &frame)
                .await
            {
                self.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .pending_http_resps
                    .remove(&req.request_id);
                return Err(err);
            }
        }

        match tokio::time::timeout(Duration::from_secs(HTTP_RESP_TIMEOUT_SECS), resp_rx).await {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(_)) => Err("UDP HTTP response channel closed".into()),
            Err(_) => {
                self.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .pending_http_resps
                    .remove(&req.request_id);
                Err("UDP HTTP response timed out".into())
            }
        }
    }

    async fn send_chunk_with_ack(
        &self,
        sess: &PeerUdpSession,
        target: SocketAddr,
        request_id: &str,
        is_response: bool,
        chunk_index: u32,
        frame: &UdpPunchControlMsg,
    ) -> Result<(), String> {
        let key = (request_id.to_string(), is_response, chunk_index);
        for attempt in 0..=CHUNK_MAX_RETRIES {
            let (tx, rx) = oneshot::channel();
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_chunk_acks
                .insert(key.clone(), tx);
            if let Err(err) = self.send_msg(sess, target, frame).await {
                self.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .pending_chunk_acks
                    .remove(&key);
                if attempt == CHUNK_MAX_RETRIES {
                    return Err(err);
                }
                continue;
            }
            if tokio::time::timeout(Duration::from_millis(CHUNK_ACK_TIMEOUT_MS), rx)
                .await
                .is_ok()
            {
                return Ok(());
            }
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_chunk_acks
                .remove(&key);
        }
        Err(format!(
            "UDP chunk ACK timeout (req={request_id}, idx={chunk_index}, is_resp={is_response})"
        ))
    }

    async fn recv_loop(self: Arc<Self>, sock: Arc<UdpSocket>) {
        let mut buf = vec![0u8; 4096];
        loop {
            let Ok((n, from_addr)) = sock.recv_from(&mut buf).await else {
                continue;
            };
            let packet = &buf[..n];
            let Some(sid) = parse_udp_packet_session_id(packet) else {
                continue;
            };
            let Some(sess) = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .sessions_by_id
                .get(sid)
                .cloned()
            else {
                continue;
            };
            // Fail-closed AEAD authentication: tampered or forged packets are silently dropped.
            let Some((_, plaintext)) = decrypt_udp_packet(&sess.key_bytes, packet) else {
                continue;
            };
            let Ok(msg) = serde_json::from_slice::<UdpPunchControlMsg>(&plaintext) else {
                continue;
            };
            *sess
                .last_rx_at
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Instant::now();
            self.handle_control_msg(sess, from_addr, msg).await;
        }
    }

    async fn handle_control_msg(
        self: &Arc<Self>,
        sess: Arc<PeerUdpSession>,
        from_addr: SocketAddr,
        msg: UdpPunchControlMsg,
    ) {
        match msg {
            UdpPunchControlMsg::PunchSyn {
                session_id,
                sent_at_ms,
            } => {
                if session_id != sess.session_id {
                    return;
                }
                let ack = UdpPunchControlMsg::PunchAck {
                    session_id,
                    echo_sent_at_ms: sent_at_ms,
                };
                if let Err(err) = self.send_msg(&sess, from_addr, &ack).await {
                    eprintln!("[udp_punch] PunchAck to {from_addr} failed: {err}");
                }
                sess.mark_verified(from_addr, None);
            }
            UdpPunchControlMsg::PunchAck {
                session_id,
                echo_sent_at_ms,
            } => {
                if session_id != sess.session_id {
                    return;
                }
                let rtt = now_epoch_ms().saturating_sub(echo_sent_at_ms);
                sess.mark_verified(from_addr, Some(rtt));
            }
            UdpPunchControlMsg::Keepalive {
                seq,
                sent_at_ms,
                is_reply,
            } => {
                *sess.last_rx_at.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
                if is_reply {
                    let tx = self
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .pending_keepalives
                        .remove(&seq);
                    if let Some((sent_at, ch)) = tx {
                        let rtt = sent_at.elapsed().as_millis() as u64;
                        if ch.send(rtt).is_err() {
                            // waiter dropped
                        }
                    }
                } else {
                    let reply = UdpPunchControlMsg::Keepalive {
                        seq,
                        sent_at_ms,
                        is_reply: true,
                    };
                    if let Err(err) = self.send_msg(&sess, from_addr, &reply).await {
                        eprintln!("[udp_punch] keepalive reply failed: {err}");
                    }
                }
            }
            UdpPunchControlMsg::ChunkAck {
                request_id,
                is_response,
                chunk_index,
            } => {
                let tx = self
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .pending_chunk_acks
                    .remove(&(request_id, is_response, chunk_index));
                if let Some(ch) = tx {
                    if ch.send(()).is_err() {
                        // waiter dropped
                    }
                }
            }
            UdpPunchControlMsg::HttpReqChunk {
                request_id,
                chunk_index,
                total_chunks,
                data,
            } => {
                let ack = UdpPunchControlMsg::ChunkAck {
                    request_id: request_id.clone(),
                    is_response: false,
                    chunk_index,
                };
                if let Err(err) = self.send_msg(&sess, from_addr, &ack).await {
                    eprintln!("[udp_punch] req ChunkAck failed: {err}");
                }
                let assembled = Self::store_chunk(
                    &self.state,
                    true,
                    &request_id,
                    chunk_index,
                    total_chunks,
                    data,
                );
                if let Some(bytes) = assembled {
                    let Ok(req) = serde_json::from_slice::<ZTermHttpTunnelRequest>(&bytes) else {
                        return;
                    };
                    let Some(rt) = self.runtime_weak.get().and_then(|w| w.upgrade()) else {
                        return;
                    };
                    let mgr = Arc::clone(self);
                    tokio::spawn(async move {
                        let resp = rt.execute_local_http_tunnel_request(&req).await;
                        let Ok(resp_bytes) = serde_json::to_vec(&resp) else {
                            return;
                        };
                        let chunks = split_udp_chunks(&resp_bytes, DEFAULT_UDP_MAX_CHUNK_BYTES);
                        let total = chunks.len() as u32;
                        for (idx, part) in chunks.into_iter().enumerate() {
                            let frame = UdpPunchControlMsg::HttpRespChunk {
                                request_id: resp.request_id.clone(),
                                chunk_index: idx as u32,
                                total_chunks: total,
                                data: part,
                            };
                            if let Err(err) = mgr
                                .send_chunk_with_ack(
                                    &sess,
                                    from_addr,
                                    &resp.request_id,
                                    true,
                                    idx as u32,
                                    &frame,
                                )
                                .await
                            {
                                eprintln!("[udp_punch] send resp chunk failed: {err}");
                                break;
                            }
                        }
                    });
                }
            }
            UdpPunchControlMsg::HttpRespChunk {
                request_id,
                chunk_index,
                total_chunks,
                data,
            } => {
                let ack = UdpPunchControlMsg::ChunkAck {
                    request_id: request_id.clone(),
                    is_response: true,
                    chunk_index,
                };
                if let Err(err) = self.send_msg(&sess, from_addr, &ack).await {
                    eprintln!("[udp_punch] resp ChunkAck failed: {err}");
                }
                let assembled = Self::store_chunk(
                    &self.state,
                    false,
                    &request_id,
                    chunk_index,
                    total_chunks,
                    data,
                );
                if let Some(bytes) = assembled {
                    let Ok(resp) = serde_json::from_slice::<ZTermHttpTunnelResponse>(&bytes) else {
                        return;
                    };
                    let waiter = self
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .pending_http_resps
                        .remove(&request_id);
                    if let Some(ch) = waiter {
                        if ch.send(resp).is_err() {
                            // waiter dropped
                        }
                    }
                }
            }
        }
    }

    fn store_chunk(
        state_mtx: &Mutex<UdpPunchState>,
        is_req: bool,
        request_id: &str,
        chunk_index: u32,
        total_chunks: u32,
        data: Vec<u8>,
    ) -> Option<Vec<u8>> {
        let total = total_chunks as usize;
        let idx = chunk_index as usize;
        if total == 0 || total > MAX_REASSEMBLY_CHUNKS || idx >= total {
            return None;
        }
        let mut st = state_mtx.lock().unwrap_or_else(|e| e.into_inner());
        let map = if is_req {
            &mut st.req_reassembly
        } else {
            &mut st.resp_reassembly
        };
        let buf = map
            .entry(request_id.to_string())
            .or_insert_with(|| ReassemblyBuf {
                chunks: vec![None; total],
                updated_at: Instant::now(),
            });
        if buf.chunks.len() != total {
            return None;
        }
        buf.chunks[idx] = Some(data);
        buf.updated_at = Instant::now();
        let full = reassemble_udp_chunks(&buf.chunks)?;
        map.remove(request_id);
        Some(full)
    }

    async fn keepalive_loop(self: Arc<Self>) {
        loop {
            tokio::time::sleep(Duration::from_secs(KEEPALIVE_INTERVAL_SECS)).await;
            let active: Vec<(Arc<PeerUdpSession>, SocketAddr)> = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let expired: Vec<String> = st
                    .sessions_by_id
                    .iter()
                    .filter(|(_, s)| {
                        s.last_rx_at
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .elapsed()
                            > Duration::from_secs(SESSION_IDLE_EXPIRE_SECS)
                    })
                    .map(|(k, _)| k.clone())
                    .collect();
                for sid in expired {
                    if let Some(removed) = st.sessions_by_id.remove(&sid) {
                        if st.active_session_by_peer.get(&removed.peer_id).map(String::as_str)
                            == Some(sid.as_str())
                        {
                            st.active_session_by_peer.remove(&removed.peer_id);
                        }
                    }
                }
                st.req_reassembly
                    .retain(|_, b| b.updated_at.elapsed() < Duration::from_secs(30));
                st.resp_reassembly
                    .retain(|_, b| b.updated_at.elapsed() < Duration::from_secs(30));
                st.sessions_by_id
                    .values()
                    .filter_map(|s| s.current_remote().map(|addr| (Arc::clone(s), addr)))
                    .collect()
            };
            for (sess, addr) in active {
                let seq = self.keepalive_seq.fetch_add(1, Ordering::Relaxed);
                let ping = UdpPunchControlMsg::Keepalive {
                    seq,
                    sent_at_ms: now_epoch_ms(),
                    is_reply: false,
                };
                if let Err(err) = self.send_msg(&sess, addr, &ping).await {
                    eprintln!("[udp_punch] keepalive to {addr} failed: {err}");
                }
            }
        }
    }
}

async fn probe_stun_server(host: &str) -> Option<SocketAddr> {
    let sock = UdpSocket::bind("0.0.0.0:0").await.ok()?;
    let target = tokio::net::lookup_host(host)
        .await
        .ok()?
        .find(|a| a.is_ipv4())?;
    let mut txn_id = [0u8; 12];
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    txn_id[..8].copy_from_slice(&nanos.to_le_bytes()[..8]);
    txn_id[8..12].copy_from_slice(&std::process::id().to_le_bytes());
    let req = build_stun_binding_request(txn_id);
    sock.send_to(&req, target).await.ok()?;
    let mut buf = [0u8; 512];
    let (n, _) =
        tokio::time::timeout(Duration::from_millis(STUN_PROBE_TIMEOUT_MS), sock.recv_from(&mut buf))
            .await
            .ok()?
            .ok()?;
    let (ip, port) = parse_stun_xor_mapped_ipv4(&buf[..n], &txn_id)?;
    Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::from(ip)), port))
}
