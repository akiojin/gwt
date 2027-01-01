//! A phone as `web-mobile/link.js` is one: its code from the PC's screen, its
//! own key, and its end of a direct connection (Issue #6476).

use super::support::{hex_digest, PAGE_ORIGIN, PANE};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use ring::{
    hmac,
    rand::SystemRandom,
    signature::{EcdsaKeyPair, KeyPair as _, UnparsedPublicKey},
    signature::{ECDSA_P256_SHA256_FIXED, ECDSA_P256_SHA256_FIXED_SIGNING},
};
use serde_json::{json, Value};
use std::{
    net::Ipv4Addr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use str0m::{
    change::{SdpAnswer, SdpPendingOffer},
    channel::ChannelId,
    net::{Protocol, Receive},
    Candidate, Event, IceConnectionState, Input, Output, Rtc,
};
use tokio::{
    net::UdpSocket,
    sync::{mpsc, oneshot},
};
use uuid::Uuid;

pub const PATIENCE: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub struct Code {
    pub repository: String,
    pub issue: u64,
    pub comment: u64,
    pub token: String,
    pub fingerprint: String,
    pub secret: Vec<u8>,
    pub host_id: String,
    pub project: String,
    pub expires_at: u64,
}

impl Code {
    pub fn read(text: &str) -> Self {
        let fields = serde_json::from_str(text.strip_prefix("gwt1:").unwrap()).unwrap();
        let (repository, issue, comment, token, fingerprint, secret, host_id, project, expires_at): (
            String,
            u64,
            u64,
            String,
            String,
            String,
            String,
            String,
            u64,
        ) = fields;
        Self {
            repository,
            issue,
            comment,
            token,
            fingerprint,
            secret: URL_SAFE_NO_PAD.decode(secret).unwrap(),
            host_id,
            project,
            expires_at,
        }
    }
}

pub struct Phone {
    pub code: Code,
    pub key: EcdsaKeyPair,
    pub device_id: Option<String>,
}

impl Phone {
    pub fn new(code: Code) -> Self {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
            .unwrap();
        Self {
            code,
            key,
            device_id: None,
        }
    }

    pub fn sign(&self, message: &[u8]) -> String {
        let signature = self.key.sign(&SystemRandom::new(), message).unwrap();
        URL_SAFE_NO_PAD.encode(signature.as_ref())
    }

    pub fn offer(&self, sdp: &str, connection_id: Uuid, at: u64) -> Value {
        let message = json!([
            "gwt-mobile-offer-v1",
            self.code.host_id,
            PAGE_ORIGIN,
            self.code.issue,
            self.device_id.as_deref().unwrap_or("pair"),
            connection_id,
            at,
            hex_digest(sdp),
        ])
        .to_string();
        let sig = match self.device_id {
            Some(_) => self.sign(message.as_bytes()),
            None => {
                let key = hmac::Key::new(hmac::HMAC_SHA256, &self.code.secret);
                URL_SAFE_NO_PAD.encode(hmac::sign(&key, message.as_bytes()))
            }
        };
        json!({
            "v": 1, "type": "offer", "connection_id": connection_id, "at": at,
            "device_id": self.device_id, "sdp": sdp, "sig": sig,
        })
    }

    pub fn verify(&self, answer: &Value, line: &Line) {
        let text = |name: &str| answer[name].as_str().unwrap();
        let host_key = URL_SAFE_NO_PAD.decode(text("host_key")).unwrap();
        let fingerprint = ring::digest::digest(&ring::digest::SHA256, &host_key);
        assert_eq!(URL_SAFE_NO_PAD.encode(fingerprint), self.code.fingerprint);
        let message = json!([
            "gwt-mobile-answer-v1",
            self.code.host_id,
            PAGE_ORIGIN,
            self.code.issue,
            line.connection_id,
            hex_digest(&line.offer),
            hex_digest(text("sdp")),
        ])
        .to_string();
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, host_key)
            .verify(
                message.as_bytes(),
                &URL_SAFE_NO_PAD.decode(text("sig")).unwrap(),
            )
            .expect("the answer is the PC's");
    }
}

/// The phone's end of one direct connection.
pub struct Line {
    pub prepared: Option<(Rtc, UdpSocket, ChannelId, SdpPendingOffer)>,
    pub offer: String,
    pub connection_id: Uuid,
    pub write: mpsc::UnboundedSender<String>,
    pub frames: mpsc::UnboundedReceiver<String>,
    /// The PC said that it ended the connection.
    pub told: Arc<AtomicBool>,
}

impl Line {
    pub async fn prepare() -> Self {
        // The address the PC's own candidates are reachable from.
        let probe = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await.unwrap();
        probe.connect("192.0.2.1:9").await.unwrap();
        let ip = probe.local_addr().unwrap().ip();
        let socket = UdpSocket::bind((ip, 0)).await.unwrap();
        let mut rtc = Rtc::new(Instant::now());
        rtc.add_local_candidate(Candidate::host(socket.local_addr().unwrap(), "udp").unwrap())
            .unwrap();
        let mut changes = rtc.sdp_api();
        let channel = changes.add_channel("gwt".to_owned());
        let (offer, pending) = changes.apply().unwrap();
        Self {
            prepared: Some((rtc, socket, channel, pending)),
            offer: offer.to_sdp_string(),
            connection_id: Uuid::new_v4(),
            write: mpsc::unbounded_channel().0,
            frames: mpsc::unbounded_channel().1,
            told: Arc::default(),
        }
    }

    /// Connect with the PC's answer; the connection then runs by itself until
    /// either side ends it.
    pub async fn open(&mut self, answer: &str) {
        let (mut rtc, socket, channel, pending) = self.prepared.take().unwrap();
        rtc.sdp_api()
            .accept_answer(pending, SdpAnswer::from_sdp_string(answer).unwrap())
            .unwrap();
        let (opened, open) = oneshot::channel();
        let (write, written) = mpsc::unbounded_channel();
        let (read, frames) = mpsc::unbounded_channel();
        (self.write, self.frames) = (write, frames);
        tokio::spawn(drive(
            rtc,
            socket,
            channel,
            opened,
            written,
            read,
            self.told.clone(),
        ));
        // test-hygiene: allow-wall-clock-deadline Hang guard only; the opened channel decides.
        tokio::time::timeout(PATIENCE, open)
            .await
            .expect("no direct connection")
            .expect("closed before it opened");
    }

    pub fn send(&self, frame: &Value) {
        self.write
            .send(frame.to_string())
            .expect("the connection is open");
    }

    /// End the connection as a person's Cancel does.
    pub fn hang_up(&self) {
        self.write.send(String::new()).unwrap();
    }

    /// The next frame, or `None` when the PC ended the connection.
    pub async fn frame(&mut self) -> Option<Value> {
        // test-hygiene: allow-wall-clock-deadline Hang guard only; the received frame decides.
        let next = tokio::time::timeout(PATIENCE, self.frames.recv());
        let frame = next.await.expect("the PC went silent")?;
        Some(serde_json::from_str(&frame).unwrap())
    }

    pub async fn next(&mut self, kind: &str) -> Option<Value> {
        let frame = self.frame().await?;
        assert_eq!(frame["type"], kind, "{frame}");
        Some(frame)
    }

    /// Prove the phone's new key; returns the request the PC approves.
    pub async fn prove_pairing(&mut self, phone: &Phone) -> String {
        self.send(&json!({
            "type": "pair_request",
            "name": "Test phone",
            "public_key": URL_SAFE_NO_PAD.encode(phone.key.public_key()),
            "project": phone.code.project,
        }));
        let challenge = self.next("pair_challenge").await.unwrap();
        let payload = challenge["signing_payload"].as_str().unwrap();
        self.send(&json!({
            "type": "pair_proof",
            "request_id": challenge["request_id"],
            "signature": phone.sign(payload.as_bytes()),
        }));
        challenge["request_id"].as_str().unwrap().to_owned()
    }

    pub async fn authenticate(&mut self, phone: &Phone) {
        let challenge = self.next("auth_challenge").await.unwrap();
        self.prove(phone, &challenge);
    }

    pub fn prove(&self, phone: &Phone, challenge: &Value) {
        let payload = challenge["signing_payload"].as_str().unwrap();
        self.send(&json!({
            "type": "auth_proof",
            "challenge_id": challenge["challenge_id"],
            "signature": phone.sign(payload.as_bytes()),
        }));
    }

    /// Read until the terminal has shown `text`.
    pub async fn shows(&mut self, text: &str) {
        while !Self::shown(&self.frame().await.expect("the PC closed the session")).contains(text) {
        }
    }

    /// The terminal text one frame carries.
    pub fn shown(frame: &Value) -> String {
        use base64::engine::general_purpose::STANDARD;
        let decode = |value: &Value| {
            let data = value["data_base64"].as_str().unwrap_or_default();
            STANDARD.decode(data).unwrap()
        };
        let bytes = decode(frame);
        let bytes = match serde_json::from_slice::<Value>(&bytes) {
            Ok(event) if event.is_object() => decode(&event),
            _ => bytes,
        };
        String::from_utf8(bytes).unwrap()
    }

    pub fn size(&self, cols: u16, rows: u16) {
        self.send(&json!({"type": "terminal_size", "window": PANE, "cols": cols, "rows": rows}));
    }

    /// The next size of the terminal, with what it showed until then.
    pub async fn sized(&mut self) -> (u64, u64, String) {
        let mut text = String::new();
        loop {
            let frame = self.frame().await.expect("the PC closed the session");
            if frame["type"] == "pane_grid" {
                let number = |name: &str| frame[name].as_u64().unwrap();
                return (number("cols"), number("rows"), text);
            }
            text.push_str(&Self::shown(&frame));
        }
    }

    pub fn type_in(&self, data: &str, sequence: u64) {
        self.send(&json!({
            "type": "terminal_input", "window": PANE, "data": data,
            "sequence": sequence.to_string(),
        }));
    }

    pub async fn ended(&mut self) {
        while self.frame().await.is_some() {}
    }

    /// The PC ended the connection and said so, instead of falling silent.
    pub async fn heard_the_end(&mut self) {
        self.ended().await;
        assert!(self.told.load(Ordering::Acquire), "the PC only fell silent");
    }
}

async fn drive(
    mut rtc: Rtc,
    socket: UdpSocket,
    channel: ChannelId,
    opened: oneshot::Sender<()>,
    mut written: mpsc::UnboundedReceiver<String>,
    read: mpsc::UnboundedSender<String>,
    told: Arc<AtomicBool>,
) {
    let local = socket.local_addr().unwrap();
    let mut opened = Some(opened);
    let mut datagram = [0; 2048];
    while rtc.is_alive() {
        let deadline = loop {
            match rtc.poll_output().unwrap() {
                Output::Transmit(packet) => {
                    let _ = socket.send_to(&packet.contents, packet.destination).await;
                }
                Output::Timeout(deadline) => break deadline,
                Output::Event(Event::ChannelOpen(_, _)) => {
                    let _ = opened.take().unwrap().send(());
                }
                Output::Event(Event::Closed | Event::ChannelClose(_)) => {
                    told.store(true, Ordering::Release);
                    return;
                }
                Output::Event(Event::IceConnectionStateChange(
                    IceConnectionState::Disconnected,
                )) => return,
                Output::Event(Event::ChannelData(data)) => {
                    let _ = read.send(String::from_utf8(data.data).unwrap());
                }
                Output::Event(_) => {}
            }
        };
        tokio::select! {
            frame = written.recv() => match frame {
                Some(frame) if frame.is_empty() => rtc.close().unwrap(),
                Some(frame) => {
                    let mut channel = rtc.channel(channel).unwrap();
                    assert!(channel.write(false, frame.as_bytes()).unwrap());
                }
                None if opened.is_none() => return,
                None => {}
            },
            received = socket.recv_from(&mut datagram) => {
                // Windows reports an earlier send's ICMP refusal here.
                let (len, source) = match received {
                    Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => continue,
                    received => received.unwrap(),
                };
                let received = Receive {
                    proto: Protocol::Udp,
                    source,
                    destination: local,
                    contents: datagram[..len].try_into().unwrap(),
                };
                rtc.handle_input(Input::Receive(Instant::now(), received)).unwrap();
            }
            () = tokio::time::sleep_until(deadline.into()) => {
                rtc.handle_input(Input::Timeout(Instant::now())).unwrap();
            }
        }
    }
}
