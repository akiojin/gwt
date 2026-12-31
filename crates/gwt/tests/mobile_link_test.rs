//! A phone and a PC finding each other through a GitHub stand-in, then
//! talking directly over real sockets (Issue #6476, AC-022 to AC-026).
#![cfg(any(unix, windows))]

#[path = "support/mobile_link.rs"]
mod support;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use gwt::{
    mobile_host::handshake::check_code,
    project_transport::{ClientScope, DispatchTarget, OutboundEvent},
    protocol::{BackendEvent, FrontendEvent},
};
use gwt_core::repo_hash::ProjectKey;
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
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use str0m::{
    change::{SdpAnswer, SdpPendingOffer},
    channel::ChannelId,
    net::{Protocol, Receive},
    Candidate, Event, IceConnectionState, Input, Output, Rtc,
};
use support::{
    hex_digest, own_repository, unix_now, GitHub, Pc, NEW_NAME, PAGE_ORIGIN, PANE, PROJECT,
};
use tokio::{
    net::UdpSocket,
    sync::{mpsc, oneshot},
};
use uuid::Uuid;

const PATIENCE: Duration = Duration::from_secs(30);

struct Stage {
    github: GitHub,
    pc: Pc,
    http: reqwest::Client,
    endpoint: String,
}

async fn stage(now: fn() -> u64) -> Stage {
    let github = GitHub::default();
    let endpoint = serve(&github).await;
    Stage {
        github,
        pc: Pc::new(endpoint.clone(), now),
        http: reqwest::Client::builder().no_proxy().build().unwrap(),
        endpoint,
    }
}

async fn serve(github: &GitHub) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let router = github.router();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    endpoint
}

impl Stage {
    /// Another computer of the same person, turned on.
    fn another(&self, now: fn() -> u64) -> Self {
        let pc = Pc::new(self.endpoint.clone(), now);
        pc.panel(json!({"action": "enable"})).unwrap();
        Self {
            github: self.github.clone(),
            pc,
            http: self.http.clone(),
            endpoint: self.endpoint.clone(),
        }
    }

    fn end_access(&self, phone: &Phone) -> Value {
        self.pc
            .panel(json!({"action": "revoke", "device_id": phone.device_id}))
            .unwrap()
    }

    /// Wait until the mailbox of this code is closed with the PC's own word.
    async fn told_the_end(&self, code: &Code) {
        wait_for(|| !self.github.lock().mailboxes[code.issue as usize - 1].open).await;
        let state = self.github.lock();
        let mailbox = &state.mailboxes[code.issue as usize - 1];
        assert_eq!(mailbox.body, "{}");
        let ended: Value = serde_json::from_str(&mailbox.answer).unwrap();
        assert_eq!((&ended["v"], &ended["type"]), (&json!(1), &json!("ended")));
        let bytes = |name: &str| {
            URL_SAFE_NO_PAD
                .decode(ended[name].as_str().unwrap())
                .unwrap()
        };
        let host_key = bytes("host_key");
        let fingerprint = ring::digest::digest(&ring::digest::SHA256, &host_key);
        assert_eq!(URL_SAFE_NO_PAD.encode(fingerprint), code.fingerprint);
        let message = json!(["gwt-mobile-ended-v1", code.host_id, PAGE_ORIGIN, code.issue]);
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, host_key)
            .verify(message.to_string().as_bytes(), &bytes("sig"))
            .expect("the PC's own word");
    }

    async fn nothing_left(&self) -> Value {
        let view = self
            .view(|view| (view["link"]["revocations_left"] == 0).then(|| view.clone()))
            .await;
        // The PC notes the end of a removal of every key right after the last one.
        let noted = self.pc.refused_keys();
        wait_for(|| {
            let notes = std::fs::read(&noted).unwrap_or_default();
            let notes: Value = serde_json::from_slice(&notes).unwrap_or_default();
            notes["remove_all"] != true
        })
        .await;
        view
    }

    async fn resting(&self, keys: u64) {
        self.view(|view| (view["link"]["keys_resting"] == keys).then_some(()))
            .await;
    }

    /// Ask the PC until `found` accepts its view.
    async fn view<T>(&self, found: impl Fn(&Value) -> Option<T>) -> T {
        // test-hygiene: allow-wall-clock-deadline Hang guard only; the PC's reported state ends the loop.
        let deadline = Instant::now() + PATIENCE;
        loop {
            let view = self.pc.panel(json!({"action": "status"})).unwrap();
            if let Some(value) = found(&view) {
                return value;
            }
            // test-hygiene: allow-wall-clock-deadline Hang guard only; the PC's reported state ends the loop.
            assert!(Instant::now() < deadline, "the PC stayed at {view}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn pairing(&self, stage: &str) -> Value {
        self.view(|view| {
            let pairing = &view["pairing"];
            (pairing["stage"] == stage).then(|| pairing.clone())
        })
        .await
    }

    async fn code(&self) -> Code {
        self.pc
            .panel(json!({"action": "pair", "project": PROJECT, "create_repository": true}))
            .unwrap();
        Code::read(self.pairing("scan").await["code"].as_str().unwrap())
    }

    async fn paired(&self) -> (Phone, Line) {
        let code = self.code().await;
        let mut phone = Phone::new(code);
        let mut line = self.dial(&phone).await.unwrap();
        let request_id = line.prove_pairing(&phone).await;
        let waiting = self.pairing("waiting").await;
        assert_eq!(waiting["request_id"], request_id.as_str());
        self.pc
            .panel(json!({"action": "approve", "request_id": request_id}))
            .unwrap();
        let paired = line.next("paired").await.unwrap();
        phone.device_id = paired["device_id"].as_str().map(str::to_owned);
        line.authenticate(&phone).await;
        (phone, line)
    }

    /// Leave an offer, wait for the PC's signed answer and open the channel.
    async fn dial(&self, phone: &Phone) -> Result<Line, String> {
        let mut line = Line::prepare().await;
        let body = phone.offer(&line.offer, line.connection_id, unix_now());
        self.write_offer(&phone.code, &body).await?;
        let answer = self.answer(&phone.code, line.connection_id).await?;
        phone.verify(&answer, &line);
        line.open(answer["sdp"].as_str().unwrap()).await;
        Ok(line)
    }

    async fn write_offer(&self, code: &Code, body: &Value) -> Result<(), String> {
        let url = format!(
            "{}/repos/{}/issues/{}",
            self.endpoint, code.repository, code.issue
        );
        let response = self
            .http
            .patch(url)
            .bearer_auth(&code.token)
            .json(&json!({"body": body.to_string()}))
            .send()
            .await
            .unwrap();
        match response.status().as_u16() {
            200 => Ok(()),
            status => Err(format!("GitHub answered {status}")),
        }
    }

    async fn answer(&self, code: &Code, connection_id: Uuid) -> Result<Value, String> {
        // test-hygiene: allow-wall-clock-deadline Hang guard only; the answer in the mailbox ends the loop.
        let deadline = Instant::now() + PATIENCE;
        // test-hygiene: allow-wall-clock-deadline Hang guard only; the answer in the mailbox ends the loop.
        while Instant::now() < deadline {
            if let Some(answer) = self.answered(code, connection_id) {
                return Ok(answer);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err("no answer".into())
    }

    fn answered(&self, code: &Code, connection_id: Uuid) -> Option<Value> {
        let state = self.github.lock();
        let mailbox = &state.mailboxes[code.issue as usize - 1];
        serde_json::from_str::<Value>(&mailbox.answer)
            .ok()
            .filter(|answer| answer["connection_id"] == connection_id.to_string())
    }

    fn list_calls(&self) -> usize {
        let calls = &self.github.lock().calls;
        calls
            .iter()
            .filter(|call| call.starts_with("GET /repos/") && call.contains("/issues "))
            .count()
    }
}

#[derive(Clone)]
struct Code {
    repository: String,
    issue: u64,
    comment: u64,
    token: String,
    fingerprint: String,
    secret: Vec<u8>,
    host_id: String,
    project: String,
    expires_at: u64,
}

impl Code {
    fn read(text: &str) -> Self {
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

struct Phone {
    code: Code,
    key: EcdsaKeyPair,
    device_id: Option<String>,
}

impl Phone {
    fn new(code: Code) -> Self {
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

    fn sign(&self, message: &[u8]) -> String {
        let signature = self.key.sign(&SystemRandom::new(), message).unwrap();
        URL_SAFE_NO_PAD.encode(signature.as_ref())
    }

    fn offer(&self, sdp: &str, connection_id: Uuid, at: u64) -> Value {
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

    fn verify(&self, answer: &Value, line: &Line) {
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
struct Line {
    prepared: Option<(Rtc, UdpSocket, ChannelId, SdpPendingOffer)>,
    offer: String,
    connection_id: Uuid,
    write: mpsc::UnboundedSender<String>,
    frames: mpsc::UnboundedReceiver<String>,
    /// The PC said that it ended the connection.
    told: Arc<AtomicBool>,
}

impl Line {
    async fn prepare() -> Self {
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
    async fn open(&mut self, answer: &str) {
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

    fn send(&self, frame: &Value) {
        self.write
            .send(frame.to_string())
            .expect("the connection is open");
    }

    /// End the connection as a person's Cancel does.
    fn hang_up(&self) {
        self.write.send(String::new()).unwrap();
    }

    /// The next frame, or `None` when the PC ended the connection.
    async fn frame(&mut self) -> Option<Value> {
        // test-hygiene: allow-wall-clock-deadline Hang guard only; the received frame decides.
        let next = tokio::time::timeout(PATIENCE, self.frames.recv());
        let frame = next.await.expect("the PC went silent")?;
        Some(serde_json::from_str(&frame).unwrap())
    }

    async fn next(&mut self, kind: &str) -> Option<Value> {
        let frame = self.frame().await?;
        assert_eq!(frame["type"], kind, "{frame}");
        Some(frame)
    }

    /// Prove the phone's new key; returns the request the PC approves.
    async fn prove_pairing(&mut self, phone: &Phone) -> String {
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

    async fn authenticate(&mut self, phone: &Phone) {
        let challenge = self.next("auth_challenge").await.unwrap();
        self.prove(phone, &challenge);
    }

    fn prove(&self, phone: &Phone, challenge: &Value) {
        let payload = challenge["signing_payload"].as_str().unwrap();
        self.send(&json!({
            "type": "auth_proof",
            "challenge_id": challenge["challenge_id"],
            "signature": phone.sign(payload.as_bytes()),
        }));
    }

    /// Read until the terminal has shown `text`.
    async fn shows(&mut self, text: &str) {
        while !Self::shown(&self.frame().await.expect("the PC closed the session")).contains(text) {
        }
    }

    /// The terminal text one frame carries.
    fn shown(frame: &Value) -> String {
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

    fn size(&self, cols: u16, rows: u16) {
        self.send(&json!({"type": "terminal_size", "window": PANE, "cols": cols, "rows": rows}));
    }

    /// The next size of the terminal, with what it showed until then.
    async fn sized(&mut self) -> (u64, u64, String) {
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

    fn type_in(&self, data: &str, sequence: u64) {
        self.send(&json!({
            "type": "terminal_input", "window": PANE, "data": data,
            "sequence": sequence.to_string(),
        }));
    }

    async fn ended(&mut self) {
        while self.frame().await.is_some() {}
    }

    /// The PC ended the connection and said so, instead of falling silent.
    async fn heard_the_end(&mut self) {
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

/// Between two routers that let in only answers, each side's first packet opens
/// its own router. A PC that waits for the phone's packet never gets one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_pc_sends_first_without_hearing_from_the_phone() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let phone = Phone::new(stage.code().await);
    let line = Line::prepare().await;
    let body = phone.offer(&line.offer, line.connection_id, unix_now());
    stage.write_offer(&phone.code, &body).await.unwrap();
    stage.answer(&phone.code, line.connection_id).await.unwrap();

    let (_, socket, _, _) = line.prepared.as_ref().unwrap();
    let mut datagram = [0; 2048];
    // Well before the 30 seconds after which the PC gives the phone up.
    // test-hygiene: allow-wall-clock-deadline Hang guard only; the received datagram decides.
    let heard = tokio::time::timeout(PATIENCE / 3, socket.recv_from(&mut datagram));
    heard
        .await
        .expect("the PC sent nothing on its own")
        .unwrap();
    assert_eq!(datagram[..2], [0, 1], "a STUN binding request");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_phone_pairs_by_code_and_later_reconnects_without_one() {
    let stage = stage(unix_now).await;
    assert_eq!(
        stage.pc.panel(json!({"action": "status"})).unwrap()["enabled"],
        false,
        "phone connections start turned off"
    );
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    // The private repository is made only after the person agreed to it.
    stage
        .pc
        .panel(json!({"action": "pair", "project": PROJECT}))
        .unwrap();
    assert_eq!(
        stage.pairing("ask_repository").await["name"],
        "gwt-mobile-link"
    );
    assert!(stage.github.lock().repository.is_none());

    let code = stage.code().await;
    assert_eq!(code.comment, 9_001);
    assert!(code.expires_at <= unix_now() + 300);
    let mut phone = Phone::new(code);
    let mut line = stage.dial(&phone).await.unwrap();
    line.send(&json!({
        "type": "pair_request",
        "name": "Test phone",
        "public_key": URL_SAFE_NO_PAD.encode(phone.key.public_key()),
        "project": PROJECT,
    }));
    let challenge = line.next("pair_challenge").await.unwrap();
    let payload = challenge["signing_payload"].as_str().unwrap().to_owned();
    line.send(&json!({
        "type": "pair_proof",
        "request_id": challenge["request_id"],
        "signature": phone.sign(payload.as_bytes()),
    }));
    let waiting = stage.pairing("waiting").await;
    assert_eq!(waiting["name"], "Test phone");
    assert_eq!(waiting["check_code"], check_code(payload.as_bytes()));
    stage
        .pc
        .panel(json!({"action": "approve", "request_id": challenge["request_id"]}))
        .unwrap();
    let paired = line.next("paired").await.unwrap();
    phone.device_id = paired["device_id"].as_str().map(str::to_owned);
    line.authenticate(&phone).await;
    // The terminal's text and its size arrive in either order.
    let (mut size, mut text) = (None, false);
    while size.is_none() || !text {
        let frame = line.frame().await.unwrap();
        text |= Line::shown(&frame).contains("ready$ ");
        if frame["type"] == "pane_grid" {
            size = Some(frame);
        }
    }
    let expected = json!({"type": "pane_grid", "id": PANE, "cols": 100, "rows": 30});
    assert_eq!(size, Some(expected));
    line.type_in("type-check\r", 0);
    line.shows("type-check").await;
    drop(line);

    // GitHub never carried the project's name, a key press or the output.
    {
        let state = stage.github.lock();
        for mailbox in &state.mailboxes {
            for text in [&mailbox.body, &mailbox.answer] {
                for private in ["Kitchen garden", "type-check", "ready$", "Test phone"] {
                    assert!(!text.contains(private));
                }
            }
        }
    }

    stage.pc.turn_off_and_on().await;
    let mut line = stage.dial(&phone).await.unwrap();
    line.authenticate(&phone).await;
    line.shows("ready$ ").await;
    line.type_in("again\r", 0);
    line.shows("again").await;
    assert_eq!(stage.github.lock().mailboxes.len(), 1, "no new mailbox");
}

// mobile-remote-access FR-006
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_try_that_was_given_up_is_no_failure_once_the_phone_is_connected() {
    let stage = stage(unix_now).await;
    stage.pc.turn_on().await;
    let (phone, line) = stage.paired().await;
    drop(line);
    // The phone tries again before the PC gave up on its last try.
    let mut given_up = stage.dial(&phone).await.unwrap();
    let mut line = stage.dial(&phone).await.unwrap();
    line.authenticate(&phone).await;
    line.shows("ready$ ").await;
    given_up.hang_up();
    given_up.ended().await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let view = stage.pc.panel(json!({"action": "status"})).unwrap();
    assert_eq!(view["link"]["last_failure"], Value::Null);
}

// mobile-remote-access FR-030, AC-041
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_terminal_has_the_size_of_the_screen_that_used_it_last() {
    let stage = stage(unix_now).await;
    stage.pc.turn_on().await;
    let (_phone, mut line) = stage.paired().await;
    let (cols, rows, _) = line.sized().await;
    assert_eq!((cols, rows), (100, 30));

    line.size(45, 28);
    // Again, as after a tap: the program is not made to draw a second time.
    line.size(45, 28);
    line.size(46, 28);
    let (cols, rows, before) = line.sized().await;
    assert_eq!((cols, rows), (45, 28));
    assert!(
        !before.contains("drawn at"),
        "the size comes before the text made for it"
    );
    let (cols, rows, text) = line.sized().await;
    assert_eq!((cols, rows), (46, 28));
    assert_eq!(text.matches("drawn at 45x28").count(), 1, "{text}");
    line.shows("drawn at 46x28").await;

    // A browser that only shows it is told the phone's size and changes nothing.
    let hub = &stage.pc.hub;
    assert_eq!(
        hub.record_pane_grid("browser", PANE, 100, 30),
        Err((46, 28))
    );
    // It is used there again.
    assert!(hub.release_phone_grid("browser", PANE));
    assert_eq!(hub.record_pane_grid("browser", PANE, 100, 30), Ok(()));
    assert!(!hub.release_phone_grid("browser", PANE), "no phone has it");
    let (cols, rows, text) = line.sized().await;
    assert_eq!((cols, rows, text.as_str()), (100, 30, ""));

    // A size no terminal can have is held to one it can.
    line.size(1, 60_000);
    let (cols, rows, _) = line.sized().await;
    assert_eq!((cols, rows), (20, 200));
}

/// The next frame about the PC's own screens; the terminals go on meanwhile.
async fn screen_frame(line: &mut Line) -> Value {
    loop {
        let frame = line.frame().await.expect("the PC closed the session");
        let kind = frame["type"].as_str().unwrap_or_default();
        if kind.starts_with("screen_") {
            return frame;
        }
    }
}

/// The next event of the PC for its screens, put together from its parts.
async fn screen_event(line: &mut Line) -> Value {
    serde_json::from_slice(&screen_parts(line, None).await).unwrap()
}

async fn screen_parts(line: &mut Line, id: Option<&str>) -> Vec<u8> {
    use base64::engine::general_purpose::STANDARD;
    use std::io::Read as _;
    let mut bytes = Vec::new();
    loop {
        let part = screen_frame(line).await;
        assert_eq!(part["type"], "screen_chunk", "{part}");
        assert!(id.is_none_or(|id| part["id"] == id), "{part}");
        bytes.extend(
            STANDARD
                .decode(part["data_base64"].as_str().unwrap())
                .unwrap(),
        );
        if part["index"].as_u64().unwrap() + 1 < part["count"].as_u64().unwrap() {
            continue;
        }
        if id.is_none() && part["gzip"] == true {
            let mut whole = Vec::new();
            flate2::read::GzDecoder::new(bytes.as_slice())
                .read_to_end(&mut whole)
                .unwrap();
            return whole;
        }
        return bytes;
    }
}

fn toast(message: &str) -> BackendEvent {
    BackendEvent::SchedulerToast {
        notification_transition_id: None,
        notification_transition: None,
        level: "info".into(),
        message: message.into(),
        issue_number: None,
        host_notice: false,
    }
}

/// The PC's own screens on a phone (Issue #6476, FR-048 to FR-051).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_phone_shows_the_pcs_screens_of_its_one_project() {
    let stage = stage(unix_now).await;
    stage.pc.turn_on().await;
    let (phone, mut line) = stage.paired().await;
    let hub = &stage.pc.hub;
    let own = ProjectKey::parse(PROJECT).unwrap();
    let other = ProjectKey::parse("fedcba9876543210").unwrap();
    let ask = |line: &Line, event: Value| {
        line.send(&json!({"type": "screen_ask", "part": event.to_string(), "more": false}));
    };

    // Nothing is asked for a page that is not shown.
    ask(&line, json!({"kind": "load_themes", "request_id": 1}));

    // The files come whole, under the name of their content, and only once.
    line.send(&json!({"type": "screen_files", "have": null}));
    let files = screen_frame(&mut line).await;
    assert_eq!(
        (&files["type"], &files["same"]),
        (&json!("screen_files"), &json!(false))
    );
    let bytes = screen_parts(&mut line, Some("files")).await;
    assert_eq!(hex_digest(&bytes), files["hash"].as_str().unwrap());
    line.send(&json!({"type": "screen_files", "have": files["hash"]}));
    let again = screen_frame(&mut line).await;
    assert_eq!(
        (&again["hash"], &again["same"]),
        (&files["hash"], &json!(true))
    );

    line.send(&json!({"type": "screen", "on": true}));
    assert_eq!(screen_frame(&mut line).await["type"], "screen_opened");

    // Only what is about this project comes, without its terminals, and of a
    // list that names every project only the part about this one.
    let count = |project: &ProjectKey| gwt::DecisionCountView {
        project_key: project.to_string(),
        waiting_count: Some(1),
        checks_count: 0,
        asking_count: 0,
    };
    let event = |target, event| OutboundEvent {
        target,
        event,
        knowledge_wire_metadata: None,
        terminal_stream_seq: None,
        terminal_project: None,
        error_origin: None,
        knowledge_load_timing: None,
    };
    hub.dispatch(vec![
        event(DispatchTarget::All, toast("for every page")),
        event(DispatchTarget::Hub, toast("for Home")),
        OutboundEvent::project(other.clone(), toast("of another project")),
        OutboundEvent::project(
            own.clone(),
            BackendEvent::TerminalPreview {
                id: PANE.into(),
                text: "a terminal".into(),
            },
        ),
        OutboundEvent::project(own.clone(), toast("its own")),
        OutboundEvent::project(
            own.clone(),
            BackendEvent::DecisionCounts {
                request_id: 1,
                projects: vec![count(&other), count(&own)],
            },
        ),
        OutboundEvent::project(own.clone(), toast(&"long ".repeat(20_000))),
    ]);
    assert_eq!(screen_event(&mut line).await["message"], "its own");
    let counts = screen_event(&mut line).await;
    assert_eq!(counts["projects"].as_array().unwrap().len(), 1);
    assert_eq!(counts["projects"][0]["project_key"], PROJECT);
    let long = screen_event(&mut line).await;
    assert_eq!(long["message"].as_str().unwrap().len(), 100_000);

    // A request can come in parts. What a phone does not get is not passed on.
    line.send(&json!({"type": "screen_ask", "part": r#"{"kind":"load_themes","#, "more": true}));
    line.send(&json!({"type": "screen_ask", "part": r#""request_id":7}"#, "more": false}));
    ask(&line, json!({"kind": "get_system_settings"}));
    ask(&line, json!({"kind": "not_a_kind"}));
    ask(
        &line,
        json!({"kind": "start_github_sign_in", "add_permission": false}),
    );
    let refused = screen_frame(&mut line).await;
    assert_eq!(refused["type"], "screen_refused");
    assert_eq!(
        (&refused["kind"], &refused["why"]),
        (&json!("start_github_sign_in"), &json!("computer"))
    );
    ask(
        &line,
        json!({"kind": "stop_task", "request_id": 8, "issue_number": 2, "how": "now"}),
    );
    wait_for(|| stage.pc.asked.lock().unwrap().len() == 2).await;
    let asked = stage.pc.asked.lock().unwrap().clone();
    assert!(matches!(
        asked[0].event,
        FrontendEvent::LoadThemes { request_id: 7, .. }
    ));
    assert!(matches!(
        asked[1].event,
        FrontendEvent::StopTask { request_id: 8, .. }
    ));
    assert!(asked.iter().all(|request| stage.pc.still_allows(request)));
    assert_eq!(asked[0].access.project(), &own);
    // It is a client of that project, and nobody who looks at the PC.
    let client = asked[0].client_id.clone();
    assert_eq!(hub.scope(&client), Some(ClientScope::Project(own.clone())));
    assert!(hub.browser_session_state().1, "the PC's own page");
    hub.dispatch(vec![
        OutboundEvent::reply("browser", toast("for the PC's page")),
        OutboundEvent::reply(&client, toast("the answer")),
    ]);
    assert_eq!(screen_event(&mut line).await["message"], "the answer");

    // A file for one of those pages comes whole, in parts.
    let words = vec![b'w'; 30_000];
    line.send(&json!({"type": "screen_upload", "id": 1, "name": "a.txt", "mime_type": null, "size": words.len()}));
    for part in words.chunks(12_000) {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        line.send(
            &json!({"type": "screen_upload_part", "id": 1, "data_base64": STANDARD.encode(part)}),
        );
    }
    for written in [12_000, 24_000, 30_000] {
        let step = screen_frame(&mut line).await;
        assert_eq!(
            step,
            json!({"type": "screen_upload", "id": 1, "written": written})
        );
    }
    let kept = screen_frame(&mut line).await;
    assert_eq!(kept["type"], "screen_uploaded");
    assert_eq!(kept["upload_id"], format!("a.txt {}", hex_digest(&words)));

    // Another page of the phone starts anew: nothing of the last one comes.
    line.send(&json!({"type": "screen", "on": true}));
    assert_eq!(screen_frame(&mut line).await["type"], "screen_opened");
    assert_eq!(hub.scope(&client), None);
    line.send(&json!({"type": "screen", "on": false}));
    ask(&line, json!({"kind": "load_themes", "request_id": 9}));
    line.type_in("still here\r", 0);
    line.shows("still here").await;
    assert_eq!(stage.pc.asked.lock().unwrap().len(), 2);

    // What was asked before the access ended is not done afterwards.
    stage.end_access(&phone);
    line.ended().await;
    assert!(!asked.iter().any(|request| stage.pc.still_allows(request)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ending_a_phones_access_cuts_it_off_here_and_at_github() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let (first, mut first_line) = stage.paired().await;
    let (second, mut second_line) = stage.paired().await;
    first_line.shows("ready$ ").await;
    second_line.shows("ready$ ").await;

    // GitHub is away while the person ends the access.
    stage.github.lock().down = true;
    let view = stage
        .pc
        .panel(json!({"action": "revoke", "device_id": first.device_id}))
        .unwrap();
    assert_eq!(view["link"]["revocations_left"], 1);
    first_line.heard_the_end().await;
    stage
        .view(|view| view["link"]["github_problem"].as_str().map(str::to_owned))
        .await;
    second_line.type_in("still here\r", 0);
    second_line.shows("still here").await;

    stage.github.lock().down = false;
    stage
        .view(|view| (view["link"]["revocations_left"] == 0).then_some(()))
        .await;
    {
        let state = stage.github.lock();
        assert!(state.mailboxes[1].open);
        assert!(state.revoked.is_empty(), "it would end the second one too");
    }
    stage.told_the_end(&first.code).await;
    assert_eq!(stage.nothing_left().await["link"]["keys_resting"], 1);
    assert!(stage.dial(&second).await.is_ok());

    // Nobody needs a key any more: both go.
    stage.end_access(&second);
    stage.told_the_end(&second.code).await;
    let view = stage.nothing_left().await;
    assert_eq!(view["link"]["keys_resting"], 0);
    let state = stage.github.lock();
    assert!(state.tokens.is_empty());
    for phone in [&first, &second] {
        assert!(state.revoked.contains(&phone.code.token));
    }
}

/// GitHub ends every key of the person together with one (AC-049).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_ends_at_one_computer_leaves_the_phones_of_the_others_alone() {
    static AHEAD: AtomicU64 = AtomicU64::new(0);
    fn later() -> u64 {
        unix_now() + AHEAD.load(Ordering::Acquire)
    }
    let first = stage(unix_now).await;
    first.pc.panel(json!({"action": "enable"})).unwrap();
    let (second, third) = (first.another(unix_now), first.another(later));
    let (phone, mut line) = first.paired().await;
    let (other, _) = second.paired().await;
    let (old, _) = third.paired().await;
    let unharmed = async |by: &str| {
        assert!(first.github.lock().revoked.is_empty(), "{by}");
        assert!(second.dial(&other).await.is_ok(), "{by}");
    };

    // A QR code that is put away, and one that is left until it expires.
    let code = first.code().await;
    first.pc.panel(json!({"action": "cancel_pairing"})).unwrap();
    first.told_the_end(&code).await;
    unharmed("a QR code put away").await;
    let next = first.code().await;
    assert_eq!(next.token, code.token, "no new key for the next QR code");
    assert_ne!(next.issue, code.issue);
    let code = third.code().await;
    AHEAD.store(301, Ordering::Release);
    third.told_the_end(&code).await;
    unharmed("an expired QR code").await;

    first.pc.panel(json!({"action": "cancel_pairing"})).unwrap();
    first.end_access(&phone);
    line.ended().await;
    first.told_the_end(&phone.code).await;
    // No phone is left at this computer, but others need their keys.
    first.resting(2).await;
    unharmed("an ended access").await;

    AHEAD.store(90 * 24 * 60 * 60, Ordering::Release);
    third.told_the_end(&old.code).await;
    third.resting(2).await;
    unharmed("an access whose time is over").await;

    second.end_access(&other);
    wait_for(|| first.github.lock().tokens.is_empty()).await;
    assert!(first.github.lock().revoked.contains(&other.code.token));
}

/// Keys that rest go once no other computer has a phone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_rests_only_as_long_as_another_computer_has_a_phone() {
    static AHEAD: AtomicU64 = AtomicU64::new(0);
    fn later() -> u64 {
        unix_now() + AHEAD.load(Ordering::Acquire)
    }
    let first = stage(later).await;
    first.pc.panel(json!({"action": "enable"})).unwrap();
    let second = first.another(unix_now);
    let (phone, _) = first.paired().await;
    // A QR code of another computer counts, too.
    let code = second.code().await;
    first.end_access(&phone);
    first.told_the_end(&phone.code).await;
    first.resting(1).await;
    let lists = first.list_calls();

    // It ends there with a gwt that takes no key back.
    first.github.lock().withdrawals_limited = Some(600);
    second
        .pc
        .panel(json!({"action": "cancel_pairing"}))
        .unwrap();
    second.told_the_end(&code).await;
    second.pc.panel(json!({"action": "disable"})).unwrap();
    first.pc.turn_off_and_on().await;
    first.resting(1).await;
    assert!(first.github.lock().revoked.is_empty());
    first.github.lock().withdrawals_limited = None;
    AHEAD.store(60 * 60, Ordering::Release);
    first.pc.turn_off_and_on().await;
    wait_for(|| first.github.lock().revoked.contains(&phone.code.token)).await;
    assert!(first.list_calls() > lists);
    assert_eq!(first.nothing_left().await["link"]["keys_resting"], 0);
}

/// A key outlives the access it was for (AC-049). It opens nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_that_still_works_at_github_lets_nobody_in() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let (stays, _line) = stage.paired().await;
    let (ended, _) = stage.paired().await;
    stage.end_access(&ended);
    stage.told_the_end(&ended.code).await;
    let read = Phone::new(stage.code().await);
    stage.pc.panel(json!({"action": "cancel_pairing"})).unwrap();
    stage.told_the_end(&read.code).await;
    // The next code shows the same key.
    let next = stage.code().await;
    assert_eq!(next.token, read.code.token);

    let in_place_of = |code: &Code, phone: Phone| Phone {
        code: code.clone(),
        ..phone
    };
    let mut old_secret = Phone::new(next.clone());
    old_secret.code.secret = read.code.secret.clone();
    let again = |phone: &Phone| {
        // Whoever has a key can open a closed mailbox again.
        let mut state = stage.github.lock();
        state.mailboxes[phone.code.issue as usize - 1].open = true;
        state.version += 1;
    };
    for phone in [&ended, &read, &old_secret] {
        again(phone);
        unanswered(&stage, phone, unix_now()).await;
    }
    // In the mailbox of the phone that stays, by its own name or by that one's.
    let mut thief = in_place_of(&stays.code, ended);
    unanswered(&stage, &thief, unix_now()).await;
    thief.device_id = stays.device_id.clone();
    unanswered(&stage, &thief, unix_now()).await;
    assert!(stage.dial(&stays).await.is_ok());
}

/// GitHub tells another account that there is no such repository.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_sign_in_takes_nothing_for_gone() {
    static AHEAD: AtomicU64 = AtomicU64::new(0);
    fn later() -> u64 {
        unix_now() + AHEAD.load(Ordering::Acquire)
    }
    let first = stage(later).await;
    first.pc.panel(json!({"action": "enable"})).unwrap();
    let second = first.another(unix_now);
    let (phone, _) = first.paired().await;
    let (other, _) = second.paired().await;
    let code = first.code().await;
    first.pc.panel(json!({"action": "cancel_pairing"})).unwrap();
    first.told_the_end(&code).await;

    first.pc.other_account.store(true, Ordering::Release);
    first.pc.turn_off_and_on().await;
    let says = async || {
        first
            .view(|view| {
                let problem = view["link"]["github_problem"].as_str().unwrap_or_default();
                problem.contains("GitHub account cannot see").then_some(())
            })
            .await;
    };
    says().await;
    // Another QR code would hide the phones of this account.
    let pair = json!({"action": "pair", "project": PROJECT, "create_repository": true});
    first.pc.panel(pair).unwrap();
    let failed = first.pairing("failed").await;
    let reason = failed["reason"].as_str().unwrap();
    assert!(
        reason.contains("sign in to GitHub with the account that has it"),
        "{reason}"
    );
    // An access that ends here stays on the list, and takes no other with it.
    first.end_access(&phone);
    says().await;
    let view = first.pc.panel(json!({"action": "status"})).unwrap();
    assert_eq!(view["link"]["revocations_left"], 2);
    assert!(first.github.lock().mailboxes[0].open);
    AHEAD.store(3 * 60 * 60, Ordering::Release);
    first.pc.turn_off_and_on().await;
    says().await;
    assert!(first.github.lock().revoked.is_empty());
    assert!(second.dial(&other).await.is_ok());

    // Signed in as before, it goes on by itself.
    first.pc.other_account.store(false, Ordering::Release);
    first.told_the_end(&phone.code).await;
    first.resting(2).await;
    assert!(second.dial(&other).await.is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_name_at_github_keeps_the_same_repository() {
    let first = stage(unix_now).await;
    first.pc.panel(json!({"action": "enable"})).unwrap();
    let second = first.another(unix_now);
    let (phone, _) = first.paired().await;
    let (_other, _) = second.paired().await;
    first.github.lock().renamed = true;

    // The mailbox is found at the new address, by a PC that knew the old one.
    first.end_access(&phone);
    first.told_the_end(&phone.code).await;
    first.resting(1).await;
    let view = first.pc.panel(json!({"action": "status"})).unwrap();
    let address = format!("{NEW_NAME}/gwt-mobile-link");
    assert_eq!(view["link"]["repository"], address);
    assert!(first.github.lock().revoked.is_empty());

    // A new phone is added there, by the other PC, too.
    for stage in [&first, &second] {
        let (added, _) = stage.paired().await;
        assert_eq!(added.code.repository, address);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mailbox_at_an_old_address_is_not_taken_for_closed() {
    let first = stage(unix_now).await;
    first.pc.panel(json!({"action": "enable"})).unwrap();
    let second = first.another(unix_now);
    let (phone, _) = first.paired().await;
    let (_other, _) = second.paired().await;
    {
        let mut state = first.github.lock();
        state.renamed = true;
        state.name_taken = true;
    }
    first.end_access(&phone);
    first.told_the_end(&phone.code).await;
    first.resting(1).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mailbox_that_was_moved_away_holds_up_nothing() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let (moved, _) = stage.paired().await;
    let (stays, _) = stage.paired().await;
    let (ends, _) = stage.paired().await;
    stage.github.lock().transferred = Some(moved.code.issue);
    stage.end_access(&moved);
    stage.end_access(&ends);
    stage.told_the_end(&ends.code).await;
    stage.resting(2).await;
    assert!(stage.dial(&stays).await.is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mailbox_that_is_gone_or_still_listed_keeps_no_key() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let (first, _) = stage.paired().await;
    let (second, _) = stage.paired().await;
    // Somebody deleted it at GitHub: nothing is left to close.
    stage.github.lock().deleted = Some(first.code.issue);
    stage.end_access(&first);
    stage.resting(1).await;
    stage.nothing_left().await;
    {
        let mut state = stage.github.lock();
        state.mailboxes[first.code.issue as usize - 1].open = false;
        state.list_lags = true;
    }
    // GitHub's list still shows what gwt just closed.
    stage.end_access(&second);
    wait_for(|| stage.github.lock().revoked.contains(&second.code.token)).await;
    assert_eq!(stage.nothing_left().await["link"]["keys_resting"], 0);
}

/// For a phone that was lost: every key goes, wherever it is used.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_person_can_have_every_key_removed() {
    let first = stage(unix_now).await;
    first.pc.panel(json!({"action": "enable"})).unwrap();
    let second = first.another(unix_now);
    let (lost, mut line) = first.paired().await;
    let (other, _) = second.paired().await;
    // It needs neither the PC's sign-in nor an answer at once.
    first.pc.signed_out.store(true, Ordering::Release);
    first.github.lock().withdrawals_limited = Some(3);
    let remove = json!({"action": "remove_keys"});
    let view = first.pc.panel(remove.clone()).unwrap();
    assert_eq!(view["devices"][0]["revoked"], true);
    assert_eq!(view["link"]["keys_left"], 1);
    line.ended().await;
    let pair = json!({"action": "pair", "project": PROJECT, "create_repository": true});
    let refused = first.pc.panel(pair).unwrap_err();
    assert!(refused.contains("still removing"), "{refused}");
    // It goes on after gwt starts again.
    first.pc.turn_off_and_on().await;
    first.github.lock().withdrawals_limited = None;
    wait_for(|| first.github.lock().tokens.is_empty()).await;
    assert!(first.github.lock().revoked.contains(&lost.code.token));
    assert_eq!(
        second.dial(&other).await.err().unwrap(),
        "GitHub answered 401"
    );
    first.pc.signed_out.store(false, Ordering::Release);
    first.told_the_end(&lost.code).await;
    first.nothing_left().await;
    let (again, _) = first.paired().await;

    // Also while phone connections are off, and with nothing to remove.
    first.pc.panel(json!({"action": "disable"})).unwrap();
    first.pc.panel(remove.clone()).unwrap();
    wait_for(|| first.github.lock().revoked.contains(&again.code.token)).await;
    first.nothing_left().await;
    first.pc.panel(remove.clone()).unwrap();
    first.pc.turn_on().await;

    // Not saved, nothing is removed, and gwt says so.
    let (last, _) = first.paired().await;
    first.pc.block_device_list(true);
    let view = first.pc.panel(remove.clone()).unwrap();
    assert_eq!(view["stopped"]["unsaved"], "removed_keys");
    assert!(!first.github.lock().revoked.contains(&last.code.token));
    first.pc.block_device_list(false);
    first.pc.turn_on().await;
    first.pc.panel(remove).unwrap();
    wait_for(|| first.github.lock().revoked.contains(&last.code.token)).await;
}

/// B4: an ended access that cannot be saved cuts every phone off, and no phone
/// comes back before it is saved.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ended_access_that_cannot_be_saved_stops_everything_until_it_is() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let (first, mut first_line) = stage.paired().await;
    let (second, mut second_line) = stage.paired().await;

    stage.pc.refuse_writes(true);
    let view = stage
        .pc
        .panel(json!({"action": "revoke", "device_id": first.device_id}))
        .unwrap();
    assert_eq!(view["enabled"], false);
    assert_eq!(view["stopped"]["unsaved"], "ended_access");
    assert!(!view["stopped"]["cause"].as_str().unwrap().is_empty());
    assert!(
        !stage.pc.stays_on(),
        "a restart would let that phone in again"
    );
    first_line.ended().await;
    second_line.ended().await;

    assert!(stage.pc.panel(json!({"action": "enable"})).is_err());
    assert!(stage.pc.panel(json!({"action": "disable"})).is_ok());
    let view = stage.pc.panel(json!({"action": "status"})).unwrap();
    assert_eq!(view["stopped"]["unsaved"], "ended_access", "still to save");

    stage.pc.refuse_writes(false);
    stage.pc.turn_on().await;
    let view = stage
        .view(|view| (view["link"]["revocations_left"] == 0).then(|| view.clone()))
        .await;
    assert_eq!(
        (&view["enabled"], &view["stopped"]),
        (&json!(true), &Value::Null)
    );
    let revoked: Vec<_> = view["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|device| {
            (
                device["device_id"] == json!(first.device_id),
                device["revoked"] == true,
            )
        })
        .collect();
    assert_eq!(revoked.len(), 2);
    assert!(revoked.iter().all(|(ended, revoked)| ended == revoked));
    assert!(stage.dial(&first).await.is_err());
    let mut line = stage.dial(&second).await.unwrap();
    line.authenticate(&second).await;
}

/// FR-063: what the person turned on is on again after an update, with the same
/// phones and the same port, and what they turned off stays off.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phone_connections_are_as_the_person_left_them_after_a_restart() {
    let stage = stage(unix_now).await;
    let status = || stage.pc.panel(json!({"action": "status"})).unwrap();
    stage.pc.restart().await;
    assert_eq!(status()["enabled"], false, "off until a person turns it on");

    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let (first, mut line) = stage.paired().await;
    let (second, _second_line) = stage.paired().await;
    stage
        .pc
        .panel(json!({"action": "fixed_port", "on": true}))
        .unwrap();
    let port = status()["link"]["udp_port"].clone();
    assert!(port.is_u64());
    stage.pc.restart().await;
    line.ended().await;
    let view = status();
    assert_eq!(
        [&view["enabled"], &view["resuming"], &view["unsaved_choice"]],
        [&json!(true), &Value::Null, &Value::Null]
    );
    assert_eq!(
        view["link"]["udp_port"], port,
        "the router lets this one in"
    );
    let mut line = stage.dial(&first).await.unwrap();
    line.authenticate(&first).await;

    // Only the phones on the list come back.
    stage.end_access(&second);
    stage.pc.restart().await;
    assert!(stage.dial(&second).await.is_err());

    stage.pc.panel(json!({"action": "disable"})).unwrap();
    stage.pc.restart().await;
    assert_eq!(status()["enabled"], false);
    assert_eq!(status()["resuming"], Value::Null);
}

/// FR-063: gwt waits for the one before it, and gives up in words.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_port_or_storage_that_is_taken_is_said_after_a_restart() {
    let stage = stage(unix_now).await;
    let status = || stage.pc.panel(json!({"action": "status"})).unwrap();
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    stage
        .pc
        .panel(json!({"action": "fixed_port", "on": true}))
        .unwrap();
    let port = status()["link"]["udp_port"].as_u64().unwrap() as u16;
    stage.pc.end();
    let taken = std::net::UdpSocket::bind(("0.0.0.0", port)).unwrap();
    stage.pc.start().await;
    let view = status();
    assert_eq!(view["enabled"], true, "phones at home still get in");
    assert_eq!(view["link"]["udp_port"], port, "never another number");
    assert_eq!(
        view["link"]["udp_port_problem"],
        "Another program on this computer uses this port."
    );
    drop(taken);

    stage.pc.end();
    // The storage of the phones cannot be used.
    stage.pc.refuse_writes(true);
    assert!(!stage.pc.resume(true), "no use to try that again");
    let view = status();
    assert_eq!(view["enabled"], false);
    assert_eq!(view["resuming"]["again"], false);
    assert!(!view["resuming"]["problem"].as_str().unwrap().is_empty());
    stage.pc.refuse_writes(false);
    stage.pc.turn_on().await;
    assert_eq!(status()["resuming"], Value::Null);

    // Another gwt holds the storage: this one waits, and goes by what the
    // person chose there meanwhile.
    let other = stage.pc.other_gwt();
    stage.pc.end();
    other.start().await;
    assert!(stage.pc.resume(true), "it tries again");
    assert_eq!(status()["resuming"]["again"], true);
    other.panel(json!({"action": "disable"})).unwrap();
    stage.pc.start_again().await;
    assert_eq!(status()["enabled"], false);
    assert_eq!(status()["resuming"], Value::Null);
    stage.pc.turn_on().await;

    // The person changes their mind while gwt still tries.
    stage.pc.end();
    stage.pc.refuse_writes(true);
    stage.pc.resume(true);
    stage.pc.panel(json!({"action": "disable"})).unwrap();
    stage.pc.refuse_writes(false);
    stage.pc.restart().await;
    assert_eq!(status()["enabled"], false);
}

/// B4 and FR-063: the list on disk still holds that phone, so gwt does not come
/// back by itself, and the person's "Turn on" saves nothing it does not know.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_after_an_ended_access_was_not_saved_lets_nobody_in() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let (phone, mut line) = stage.paired().await;
    stage.pc.refuse_writes(true);
    stage.end_access(&phone);
    line.ended().await;
    stage.pc.end();
    stage.pc.refuse_writes(false);
    stage.pc.start().await;
    let view = stage.pc.panel(json!({"action": "status"})).unwrap();
    assert_eq!(
        (&view["enabled"], &view["resuming"]),
        (&json!(false), &Value::Null)
    );
}

/// The access that could not be saved was ended once more, and saved, before
/// the person turned phone connections on again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phone_connections_come_back_after_the_ended_access_was_saved_another_way() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let (phone, mut line) = stage.paired().await;
    let end = json!({"action": "revoke", "device_id": phone.device_id});
    stage.pc.refuse_writes(true);
    let view = stage.pc.panel(end.clone()).unwrap();
    assert_eq!(view["stopped"]["unsaved"], "ended_access");
    line.ended().await;

    stage.pc.refuse_writes(false);
    stage.pc.panel(end).unwrap();
    stage.pc.turn_on().await;
    let view = stage.pc.panel(json!({"action": "status"})).unwrap();
    assert_eq!(
        (&view["enabled"], &view["stopped"]),
        (&json!(true), &Value::Null)
    );
    assert!(stage.dial(&phone).await.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_phone_that_cannot_be_saved_is_not_allowed() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let code = stage.code().await;
    let phone = Phone::new(code);
    let mut line = stage.dial(&phone).await.unwrap();
    let request_id = line.prove_pairing(&phone).await;
    stage.pairing("waiting").await;

    // The window's answer counts after the panel's own reply, which has no
    // list of phones to show while the store is refused.
    let allow = || {
        let _ = stage
            .pc
            .panel(json!({"action": "approve", "request_id": request_id}));
    };
    let status = || stage.pc.panel(json!({"action": "status"})).unwrap();
    // Found out before anything changed: the phone goes on waiting.
    stage.pc.refuse_writes(true);
    allow();
    stage.pc.refuse_writes(false);
    let view = status();
    assert_eq!(
        (&view["enabled"], &view["pairing"]["stage"]),
        (&json!(true), &json!("waiting"))
    );
    assert!(view["pairing"]["problem"].is_string());

    stage.pc.block_device_list(true);
    allow();
    let view = status();
    assert_eq!(view["enabled"], false);
    assert_eq!(view["stopped"]["unsaved"], "allowed_phone");
    line.ended().await;

    stage.pc.block_device_list(false);
    stage.pc.turn_on().await;
    let view = status();
    assert_eq!(
        (&view["stopped"], &view["devices"]),
        (&Value::Null, &json!([]))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_forged_moved_or_repeated_offer_is_never_answered() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let (phone, line) = stage.paired().await;
    drop(line);
    let line = Line::prepare().await;
    let now = unix_now();
    let genuine = phone.offer(&line.offer, line.connection_id, now);
    let stranger = Phone {
        device_id: phone.device_id.clone(),
        ..Phone::new(phone.code.clone())
    };
    let changed = |name: &str, value: Value| {
        let mut body = phone.offer(&line.offer, Uuid::new_v4(), now);
        body[name] = value;
        body
    };
    let refused = [
        stranger.offer(&line.offer, Uuid::new_v4(), now),
        phone.offer(&line.offer, Uuid::new_v4(), now - 600),
        phone.offer(&line.offer, Uuid::new_v4(), now + 600),
        changed("sdp", json!(line.offer.replace("a=setup", "a=x-setup"))),
        changed("device_id", json!(Uuid::new_v4())),
        changed("device_id", Value::Null),
    ];
    for body in &refused {
        let id: Uuid = serde_json::from_value(body["connection_id"].clone()).unwrap();
        stage.write_offer(&phone.code, body).await.unwrap();
        let seen = stage.list_calls();
        wait_for(|| stage.list_calls() > seen + 2).await;
        // The list calls are counted as they arrive, before the PC has judged
        // what they returned, so wait for the refusal itself.
        stage
            .view(|view| view["link"]["last_failure"].is_string().then_some(()))
            .await;
        assert!(stage.answered(&phone.code, id).is_none(), "{body}");
    }
    // The genuine one is answered once; written again it is not.
    stage.write_offer(&phone.code, &genuine).await.unwrap();
    let answer = stage.answer(&phone.code, line.connection_id).await.unwrap();
    stage.write_offer(&phone.code, &refused[0]).await.unwrap();
    let seen = stage.list_calls();
    wait_for(|| stage.list_calls() > seen + 1).await;
    stage.write_offer(&phone.code, &genuine).await.unwrap();
    let seen = stage.list_calls();
    wait_for(|| stage.list_calls() > seen + 1).await;
    assert_eq!(
        stage.answered(&phone.code, line.connection_id),
        Some(answer)
    );
}

/// A phone may lose its first connection as soon as it is paired. GitHub sends
/// an unchanged mailbox only once, so the offer must survive that one look.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_offer_left_while_pairing_ends_is_answered_afterwards() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let mut phone = Phone::new(stage.code().await);
    let mut line = stage.dial(&phone).await.unwrap();
    let request_id = line.prove_pairing(&phone).await;
    stage.pairing("waiting").await;
    stage
        .pc
        .panel(json!({"action": "approve", "request_id": request_id}))
        .unwrap();
    let paired = line.next("paired").await.unwrap();
    phone.device_id = paired["device_id"].as_str().map(str::to_owned);
    // The code is spent and its connection not over yet.
    let again = Line::prepare().await;
    let offer = phone.offer(&again.offer, again.connection_id, unix_now());
    stage.write_offer(&phone.code, &offer).await.unwrap();
    let seen = stage.list_calls();
    wait_for(|| stage.list_calls() > seen + 2).await;
    assert!(stage.answered(&phone.code, again.connection_id).is_none());
    line.authenticate(&phone).await;
    let answer = stage.answer(&phone.code, again.connection_id).await;
    phone.verify(&answer.unwrap(), &again);
}

/// The person looks at this PC on the phone itself, so that the phone stops
/// gwt's page until it is in front again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phone_put_aside_before_the_answer_finds_its_way_back() {
    tokio::join!(
        returning_after_the_approval(),
        declined_while_put_aside(),
        too_late_while_put_aside(),
        ended_by_the_phone(),
    );
}

/// A phone that proved its key and then fell silent, with its request.
async fn put_aside(stage: &Stage) -> (Phone, String) {
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let phone = Phone::new(stage.code().await);
    let mut line = stage.dial(&phone).await.unwrap();
    let request_id = line.prove_pairing(&phone).await;
    assert_eq!(stage.pairing("waiting").await["away"], false);
    drop(line);
    stage
        .view(|view| (view["pairing"]["away"] == true).then_some(()))
        .await;
    (phone, request_id)
}

async fn unanswered(stage: &Stage, phone: &Phone, at: u64) {
    let line = Line::prepare().await;
    let body = phone.offer(&line.offer, line.connection_id, at);
    stage.write_offer(&phone.code, &body).await.unwrap();
    let seen = stage.list_calls();
    wait_for(|| stage.list_calls() > seen + 2).await;
    assert!(stage.answered(&phone.code, line.connection_id).is_none());
}

async fn returning_after_the_approval() {
    let stage = stage(unix_now).await;
    let (mut phone, request_id) = put_aside(&stage).await;
    // Waiting is no permission, and leaves no room for another phone that
    // read the same code, whichever way it asks.
    let mut other = Phone::new(phone.code.clone());
    unanswered(&stage, &other, unix_now()).await;
    other.device_id = Some(request_id.clone());
    unanswered(&stage, &other, unix_now()).await;
    phone.device_id = Some(request_id.clone());
    unanswered(&stage, &phone, unix_now()).await;
    let view = stage.pc.panel(json!({"action": "status"})).unwrap();
    assert_eq!(view["devices"], json!([]));
    assert_eq!(view["pairing"]["request_id"], request_id.as_str());

    stage
        .pc
        .panel(json!({"action": "approve", "request_id": request_id}))
        .unwrap();
    assert_eq!(stage.pairing("paired").await["device_id"], request_id);
    unanswered(&stage, &other, unix_now()).await;
    let mut line = stage.dial(&phone).await.unwrap();
    line.authenticate(&phone).await;
    line.shows("ready$ ").await;
}

async fn declined_while_put_aside() {
    let stage = stage(unix_now).await;
    let (phone, request_id) = put_aside(&stage).await;
    stage
        .pc
        .panel(json!({"action": "refuse", "request_id": request_id}))
        .unwrap();
    wait_for(|| stage.github.lock().revoked.contains(&phone.code.token)).await;
    let view = stage.pc.panel(json!({"action": "status"})).unwrap();
    assert_eq!(view["devices"], json!([]));
}

async fn too_late_while_put_aside() {
    static AHEAD: AtomicU64 = AtomicU64::new(0);
    fn now() -> u64 {
        unix_now() + AHEAD.load(Ordering::Acquire)
    }
    let stage = stage(now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let phone = Phone::new(stage.code().await);
    // The phone reads the code late. Its silence takes less than what is left.
    AHEAD.store(260, Ordering::Release);
    let mut line = Line::prepare().await;
    let body = phone.offer(&line.offer, line.connection_id, now());
    stage.write_offer(&phone.code, &body).await.unwrap();
    let answer = stage.answer(&phone.code, line.connection_id).await.unwrap();
    line.open(answer["sdp"].as_str().unwrap()).await;
    let request_id = line.prove_pairing(&phone).await;
    let waiting = stage.pairing("waiting").await;
    assert_eq!(waiting["expires_at"], phone.code.expires_at);
    drop(line);
    stage
        .view(|view| (view["pairing"]["away"] == true).then_some(()))
        .await;
    stage.pairing("failed").await;
    assert!(now() >= phone.code.expires_at);
    let late = json!({"action": "approve", "request_id": request_id});
    assert!(stage.pc.panel(late).is_err());
    wait_for(|| stage.github.lock().revoked.contains(&phone.code.token)).await;
    let view = stage.pc.panel(json!({"action": "status"})).unwrap();
    assert_eq!(view["devices"], json!([]));
}

async fn ended_by_the_phone() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let phone = Phone::new(stage.code().await);
    let mut line = stage.dial(&phone).await.unwrap();
    let request_id = line.prove_pairing(&phone).await;
    stage.pairing("waiting").await;
    line.hang_up();
    stage.pairing("failed").await;
    let approve = json!({"action": "approve", "request_id": request_id});
    assert!(stage.pc.panel(approve).is_err());
    wait_for(|| stage.github.lock().revoked.contains(&phone.code.token)).await;
}

async fn wait_for(met: impl Fn() -> bool) {
    // test-hygiene: allow-wall-clock-deadline Hang guard only; the awaited condition ends the loop.
    let deadline = Instant::now() + PATIENCE;
    while !met() {
        // test-hygiene: allow-wall-clock-deadline Hang guard only; the awaited condition ends the loop.
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_code_admits_one_phone_and_only_in_its_time() {
    static AHEAD: AtomicU64 = AtomicU64::new(0);
    fn now() -> u64 {
        unix_now() + AHEAD.load(Ordering::Acquire)
    }
    let stage = stage(now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();

    // Refused on the PC: the phone is cut off and its key is dead.
    let code = stage.code().await;
    let phone = Phone::new(code.clone());
    let mut line = stage.dial(&phone).await.unwrap();
    let request_id = line.prove_pairing(&phone).await;
    stage.pairing("waiting").await;
    // The same code in a second phone gets no answer meanwhile.
    let second = Phone::new(code.clone());
    let other = Line::prepare().await;
    let body = second.offer(&other.offer, other.connection_id, unix_now());
    stage.write_offer(&code, &body).await.unwrap();
    let seen = stage.list_calls();
    wait_for(|| stage.list_calls() > seen + 1).await;
    assert!(stage.answered(&code, other.connection_id).is_none());
    stage
        .pc
        .panel(json!({"action": "refuse", "request_id": request_id}))
        .unwrap();
    line.heard_the_end().await;
    wait_for(|| stage.github.lock().revoked.contains(&code.token)).await;

    // Never used: it expires, and its key with it.
    stage.code().await;
    AHEAD.store(301, Ordering::Release);
    stage.pairing("failed").await;
    wait_for(|| {
        let state = stage.github.lock();
        state.tokens.is_empty() && state.mailboxes.iter().all(|mailbox| !mailbox.open)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repository_or_token_that_is_not_right_is_never_used() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let pair = json!({"action": "pair", "project": PROJECT, "create_repository": true});
    for repository in [
        support::existing_repository(false, own_repository()["description"].as_str()),
        support::existing_repository(true, Some("My own notes")),
        support::existing_repository(true, None),
    ] {
        stage.github.lock().repository = Some(repository);
        stage.pc.panel(pair.clone()).unwrap();
        stage.pairing("failed").await;
    }
    assert!(stage.github.lock().mailboxes.is_empty());

    stage.github.lock().repository = Some(own_repository());
    for (too_broad, expiring) in [(true, false), (false, true)] {
        {
            let mut state = stage.github.lock();
            state.too_broad = too_broad;
            state.expiring_tokens = expiring;
        }
        stage.pc.panel(pair.clone()).unwrap();
        stage.pairing("failed").await;
        wait_for(|| stage.github.lock().tokens.is_empty()).await;
    }
    stage.github.lock().declined = true;
    stage.pc.panel(pair).unwrap();
    stage.pairing("failed").await;
    assert!(stage.github.lock().mailboxes.is_empty());
}

/// What gwt logs on the thread that listens.
#[derive(Clone, Default)]
struct Logged(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Logged {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// One thread, so that the log of every task is heard.
#[tokio::test]
async fn a_refusal_names_its_step_and_githubs_own_word_only() {
    let logged = Logged::default();
    let writer = logged.clone();
    let _heard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish(),
    );
    // With one listener alone, a line that another test's thread reaches first
    // is judged there, where nobody listens, and stays silent here, too.
    let _second = tracing::Dispatch::new(tracing_subscriber::registry());
    let log = || String::from_utf8(logged.0.lock().unwrap().clone()).unwrap();
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let pair = json!({"action": "pair", "project": PROJECT, "create_repository": true});
    const SECRET: &str = "ghu_never-shown https://never.shown.test";
    let named = |name: &str| json!({"error": name, "error_description": SECRET});
    let detail = json!({"message": SECRET, "errors": [{"field": SECRET, "code": "invalid"}]});
    let text = json!({"message": SECRET, "documentation_url": SECRET});
    let key = "POST /login/oauth/access_token";
    // Only answers that tell nothing are asked for again, and not forever.
    for (times, call, status, body, reason) in [
        (
            1,
            "GET /user",
            400,
            text.clone(),
            "(HTTP 400, no reason given) while gwt was looking for the connection repository",
        ),
        (
            1,
            "POST /user/repos",
            422,
            detail.clone(),
            "(HTTP 422, invalid) while gwt was creating the connection repository",
        ),
        (
            1,
            "POST /login/device/code",
            400,
            named("device_flow_disabled"),
            "(HTTP 400, device_flow_disabled) while gwt was asking for the approval code",
        ),
        (
            1,
            "POST /login/device/code",
            200,
            named("device_flow_disabled"),
            "(HTTP 200, device_flow_disabled) while gwt was asking for the approval code",
        ),
        (
            1,
            "POST /login/device/code",
            404,
            text.clone(),
            "(HTTP 404, no reason given) while gwt was asking for the approval code",
        ),
        (
            1,
            key,
            400,
            named("incorrect_device_code"),
            "(HTTP 400, incorrect_device_code) while gwt was asking for the phone's key",
        ),
        (
            1,
            key,
            200,
            named("incorrect_device_code"),
            "(HTTP 200, incorrect_device_code) while gwt was asking for the phone's key",
        ),
        (
            1,
            key,
            200,
            named(SECRET),
            "(HTTP 200, a reason gwt does not know) while gwt was asking for the phone's key",
        ),
        // A name GitHub does not document could hold anything.
        (
            4,
            key,
            400,
            named(SECRET),
            "(HTTP 400, a reason gwt does not know) while gwt was asking for the phone's key",
        ),
        (
            4,
            key,
            400,
            json!(SECRET),
            "(HTTP 400, not a JSON answer) while gwt was asking for the phone's key",
        ),
        (
            1,
            "GET /user/installations",
            400,
            text.clone(),
            "(HTTP 400, no reason given) while gwt was checking what the phone's key reaches",
        ),
        (
            1,
            "POST /repos/",
            400,
            text,
            "(HTTP 400, no reason given) while gwt was opening the phone's mailbox",
        ),
    ] {
        stage.github.lock().answers = vec![(call, status, body); times];
        let before = log().len();
        stage.pc.panel(pair.clone()).unwrap();
        let shown = stage.pairing("failed").await;
        assert_eq!(
            shown["reason"],
            format!("GitHub refused the request {reason}"),
            "{call}"
        );
        let step = reason.split(" while gwt was ").nth(1).unwrap();
        assert!(log()[before..].contains(step), "{call}: {step}");
        assert!(stage.github.lock().answers.is_empty(), "{call} was made");
        // No key outlives a refusal.
        wait_for(|| stage.github.lock().tokens.is_empty()).await;
    }
    let log = log();
    assert!(log.contains("incorrect_device_code"));
    for secret in [
        "ghu_",
        "never",
        "http://",
        "https://",
        "device-code",
        "WXYZ",
    ] {
        assert!(!log.contains(secret), "{secret}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn githubs_words_for_not_yet_count_whatever_the_status() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let pair = json!({"action": "pair", "project": PROJECT, "create_repository": true});
    let key = "POST /login/oauth/access_token";
    stage.github.lock().answers = vec![
        (key, 400, json!({"message": "told nothing"})),
        (key, 502, json!({})),
        (key, 200, Value::Null),
        (key, 400, json!({"error": "authorization_pending"})),
        (key, 400, Value::Null),
        (key, 400, json!({"message": "told nothing"})),
        (key, 400, json!({"error": "authorization_pending"})),
        (key, 400, json!({"message": "told nothing"})),
        (key, 400, json!({"error": "slow_down"})),
        (key, 400, json!({"error": "authorization_pending"})),
    ];
    stage.pc.panel(pair.clone()).unwrap();
    // Approved after all: the same code goes on to the QR code.
    stage.pairing("scan").await;
    assert!(stage.github.lock().answers.is_empty());

    for (status, name) in [
        (400, "access_denied"),
        (400, "expired_token"),
        (200, "token_expired"),
    ] {
        {
            // The key of the QR code before does not work any more: the next
            // one needs a new approval.
            let mut state = stage.github.lock();
            state.tokens.clear();
            state.answers = vec![(key, status, json!({"error": name}))];
        }
        stage.pc.panel(pair.clone()).unwrap();
        let shown = stage.pairing("failed").await;
        assert_eq!(
            shown["reason"],
            "the GitHub approval was declined or expired"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn waiting_for_a_phone_spends_nothing() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(stage.github.lock().calls.is_empty(), "no phone, no call");

    let (_phone, mut line) = stage.paired().await;
    line.shows("ready$ ").await;
    // The answer to the pairing itself changed the mailbox list once more.
    let seen = stage.list_calls();
    wait_for(|| stage.list_calls() > seen + 1).await;
    let (spent, seen) = (*stage.pc.spent.lock().unwrap(), stage.list_calls());
    wait_for(|| stage.list_calls() > seen + 1).await;
    assert_eq!(*stage.pc.spent.lock().unwrap(), spent);
    assert!(stage.github.lock().calls.last().unwrap().ends_with(" 304"));

    stage.pc.panel(json!({"action": "disable"})).unwrap();
    line.ended().await;
    let seen = stage.list_calls();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(stage.list_calls(), seen, "turned off, no call");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_lives_on_only_while_the_phone_proves_its_key() {
    static AHEAD: AtomicU64 = AtomicU64::new(0);
    fn now() -> u64 {
        unix_now() + AHEAD.load(Ordering::Acquire)
    }
    let stage = stage(now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let (phone, mut line) = stage.paired().await;
    line.shows("ready$ ").await;
    AHEAD.store(200, Ordering::Release);
    let challenge = loop {
        let frame = line.frame().await.unwrap();
        if frame["type"] == "auth_challenge" {
            break frame;
        }
    };
    line.prove(&phone, &challenge);
    line.type_in("kept\r", 0);
    line.shows("kept").await;
    // Past the first session's end, and no further proof is given.
    AHEAD.store(400, Ordering::Release);
    line.type_in("alive\r", 1);
    line.shows("alive").await;
    AHEAD.store(600, Ordering::Release);
    line.ended().await;
}

/// The screen opens the PC's own window; only the answer there counts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_window_on_the_pc_answers_for_a_phone() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    *stage.pc.window.lock().unwrap() = None;
    let mut phone = Phone::new(stage.code().await);
    let mut line = stage.dial(&phone).await.unwrap();
    let request_id = line.prove_pairing(&phone).await;
    assert_eq!(stage.pairing("waiting").await["asking"], false);
    let approve = json!({"action": "approve", "request_id": request_id});
    for _ in 0..2 {
        let view = stage.pc.panel(approve.clone()).unwrap();
        assert_eq!(view["pairing"]["asking"], true);
        assert_eq!(view["devices"], json!([]));
    }
    // Closed without an answer: the person may open it again.
    stage.pc.answer(&request_id, Err("no display".into()));
    let view = stage.pc.panel(json!({"action": "status"})).unwrap();
    assert_eq!(view["pairing"]["asking"], false);
    assert_eq!(view["link"]["last_failure"], "no display");
    stage.pc.panel(approve).unwrap();
    // An answer for another phone changes nothing.
    stage.pc.answer(&Uuid::new_v4().to_string(), Ok(true));
    let view = stage.pc.panel(json!({"action": "status"})).unwrap();
    assert_eq!(view["devices"], json!([]));
    stage.pc.answer(&request_id, Ok(true));
    let paired = line.next("paired").await.unwrap();
    phone.device_id = paired["device_id"].as_str().map(str::to_owned);
    line.authenticate(&phone).await;
    line.shows("ready$ ").await;

    // Declined there: the phone is cut off.
    *stage.pc.window.lock().unwrap() = Some(Ok(false));
    let other = Phone::new(stage.code().await);
    let mut line = stage.dial(&other).await.unwrap();
    let request_id = line.prove_pairing(&other).await;
    stage.pairing("waiting").await;
    stage
        .pc
        .panel(json!({"action": "approve", "request_id": request_id}))
        .unwrap();
    line.ended().await;
    let view = stage.pc.panel(json!({"action": "status"})).unwrap();
    assert_eq!(view["devices"].as_array().unwrap().len(), 1);
}

/// Mailboxes are put away independently of each other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mailboxes_are_put_away_one_by_one() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let (first, _) = stage.paired().await;
    let (second, _) = stage.paired().await;
    let (third, _) = stage.paired().await;
    stage.github.lock().frozen = Some(first.code.issue);
    for phone in [&first, &second] {
        stage
            .pc
            .panel(json!({"action": "revoke", "device_id": phone.device_id}))
            .unwrap();
    }
    stage.told_the_end(&second.code).await;
    let view = stage
        .view(|view| {
            let done = view["link"]["revocations_left"] == 1;
            (done && view["link"]["github_problem"].is_string()).then(|| view.clone())
        })
        .await;
    assert_eq!(view["link"]["keys_resting"], 2);
    assert!(view["link"]["github_problem"].is_string());
    assert!(stage.dial(&third).await.is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phones_stay_listed_while_turned_off() {
    let stage = stage(unix_now).await;
    let view = stage.pc.panel(json!({"action": "status"})).unwrap();
    assert_eq!(view["devices"], json!([]), "never turned on");
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let (phone, mut line) = stage.paired().await;
    let view = stage.pc.panel(json!({"action": "disable"})).unwrap();
    assert_eq!(view["enabled"], false);
    assert_eq!(view["devices"][0]["name"], "Test phone");
    line.ended().await;
    tokio::time::sleep(Duration::from_millis(500)).await;

    // GitHub is away at first: opening the settings again finishes it.
    stage.github.lock().down = true;
    let view = stage
        .pc
        .panel(json!({"action": "revoke", "device_id": phone.device_id}))
        .unwrap();
    assert_eq!(view["devices"][0]["revoked"], true);
    assert_eq!(view["link"]["revocations_left"], 1);
    stage.github.lock().down = false;
    stage
        .view(|view| (view["link"]["revocations_left"] == 0).then_some(()))
        .await;
    assert!(stage.github.lock().revoked.contains(&phone.code.token));
    stage.pc.turn_off_and_on().await;
    let view = stage.pc.panel(json!({"action": "status"})).unwrap();
    assert_eq!(view["devices"][0]["revoked"], true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_pc_shows_which_phone_is_connected_and_when_it_last_was() {
    static AHEAD: AtomicU64 = AtomicU64::new(0);
    fn now() -> u64 {
        unix_now() + AHEAD.load(Ordering::Acquire)
    }
    let stage = stage(now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let (first, first_line) = stage.paired().await;
    let (second, mut second_line) = stage.paired().await;
    let of =
        |view: &Value, phone: &Phone| view["presence"][phone.device_id.as_ref().unwrap()].clone();
    let start = stage
        .view(|view| {
            let first = of(view, &first);
            (first["connected"] == 1 && of(view, &second)["connected"] == 1)
                .then(|| first["last"].as_u64().unwrap())
        })
        .await;

    AHEAD.store(60, Ordering::Release);
    first_line.hang_up();
    drop(first_line);
    let left = stage
        .view(|view| {
            let phone = of(view, &first);
            (phone["connected"] == 0).then(|| phone["last"].as_u64().unwrap())
        })
        .await;
    assert!(
        left >= start + 60,
        "{left} is the end, not the start {start}"
    );
    let view = stage.pc.panel(json!({"action": "status"})).unwrap();
    assert_eq!(of(&view, &second)["connected"], 1);

    // Turned off, and on again as after a restart, the times are still known.
    stage.pc.panel(json!({"action": "disable"})).unwrap();
    second_line.ended().await;
    stage
        .view(|view| {
            let (first, second) = (of(view, &first), of(view, &second));
            (first["last"] == left
                && second["connected"] == 0
                && second["last"].as_u64() >= Some(left))
            .then_some(())
        })
        .await;
    stage.pc.turn_off_and_on().await;
    let view = stage.pc.panel(json!({"action": "status"})).unwrap();
    assert_eq!(of(&view, &first), json!({"connected": 0, "last": left}));

    // An ended access takes its time along.
    stage
        .pc
        .panel(json!({"action": "revoke", "device_id": first.device_id}))
        .unwrap();
    let view = stage.pc.panel(json!({"action": "status"})).unwrap();
    assert!(of(&view, &first).is_null());
    // Well within the time an offer counts, however late the PC reads it.
    AHEAD.store(90, Ordering::Release);
    let mut line = stage.dial(&second).await.unwrap();
    line.authenticate(&second).await;
    let view = stage
        .view(|view| (of(view, &second)["connected"] == 1).then(|| view.clone()))
        .await;
    assert!(of(&view, &second)["last"].as_u64() > Some(left));

    // gwt stopped before it could take the time away.
    let times = stage.pc.kept_times();
    let ended = first.device_id.as_deref().unwrap();
    std::fs::write(&times, json!({ ended: left }).to_string()).unwrap();
    stage.pc.turn_off_and_on().await;
    let kept = std::fs::read_to_string(&times).unwrap();
    assert!(!kept.contains(ended), "{kept}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_person_can_have_github_asked_again_but_not_before_github_allows_it() {
    static AHEAD: AtomicU64 = AtomicU64::new(0);
    fn now() -> u64 {
        unix_now() + AHEAD.load(Ordering::Acquire)
    }
    let stage = stage(now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let (_phone, _line) = stage.paired().await;
    // Without a problem there is nothing to ask again.
    let view = stage.pc.panel(json!({"action": "look_again"})).unwrap();
    assert_eq!(view["link"]["looking_again"], false);

    stage.github.lock().limited = Some(1800);
    let until = stage
        .view(|view| view["link"]["github_wait_until"].as_u64())
        .await;
    assert!(until > unix_now() + 1700);
    let calls = stage.github.lock().calls.len();
    let view = stage.pc.panel(json!({"action": "look_again"})).unwrap();
    assert_eq!(view["link"]["looking_again"], false);
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(stage.github.lock().calls.len(), calls);

    // That time is over; gwt's own wait still runs, and a press ends it.
    AHEAD.store(1800, Ordering::Release);
    stage.pc.panel(json!({"action": "look_again"})).unwrap();
    stage
        .view(|view| {
            let link = &view["link"];
            (link["looking_again"] == false && link["github_wait_until"].as_u64() > Some(until))
                .then_some(())
        })
        .await;
    stage.github.lock().limited = None;
    AHEAD.store(3700, Ordering::Release);
    stage.pc.panel(json!({"action": "look_again"})).unwrap();
    stage
        .view(|view| {
            let link = &view["link"];
            (link["github_problem"].is_null() && link["looking_again"] == false).then_some(())
        })
        .await;
}

/// How often the PC called with its own sign-in or asked for a phone's key.
fn calls_held_back(stage: &Stage) -> usize {
    let state = stage.github.lock();
    let calls = state.calls.iter();
    calls
        .filter(|call| !call.contains("/credentials/revoke"))
        .count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_qr_code_waits_as_long_as_github_asked() {
    static AHEAD: AtomicU64 = AtomicU64::new(0);
    fn now() -> u64 {
        unix_now() + AHEAD.load(Ordering::Acquire)
    }
    let stage = stage(now).await;
    let pair = json!({"action": "pair", "project": PROJECT, "create_repository": true});
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    // No phone yet, so that nothing but the press itself asks GitHub.
    stage.github.lock().limited = Some(1800);
    stage.pc.panel(pair.clone()).unwrap();
    let view = stage
        .view(|view| (view["pairing"]["stage"] == "failed").then(|| view.clone()))
        .await;
    let until = view["link"]["pairing_wait_until"].as_u64().unwrap();
    assert!(until > unix_now() + 1700 && until <= unix_now() + 1800);

    // Turned off and on, the wait is still known.
    let calls = calls_held_back(&stage);
    stage.pc.turn_off_and_on().await;
    let refused = stage.pc.panel(pair.clone()).unwrap_err();
    assert!(refused.contains("in 30 min"), "{refused}");
    let view = stage.pc.panel(json!({"action": "status"})).unwrap();
    assert_eq!(view["pairing"]["stage"], "none");
    assert_eq!(view["link"]["pairing_wait_until"], until);
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(calls_held_back(&stage), calls);

    AHEAD.store(1800, Ordering::Release);
    stage.github.lock().limited = None;
    let view = stage.pc.panel(pair).unwrap();
    assert!(view["link"]["pairing_wait_until"].is_null());
    stage
        .view(|view| (view["pairing"]["stage"] == "scan").then_some(()))
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ended_access_is_cut_off_at_once_and_settled_after_the_wait() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let (phone, mut line) = stage.paired().await;
    stage.github.lock().limited = Some(6);
    stage
        .view(|view| view["link"]["github_wait_until"].as_u64())
        .await;
    let calls = calls_held_back(&stage);
    let end = json!({"action": "revoke", "device_id": phone.device_id});
    stage.pc.panel(end).unwrap();
    // Whether another phone needs its key can only be seen after the wait.
    let view = stage.pc.panel(json!({"action": "status"})).unwrap();
    assert_eq!(view["link"]["keys_left"], 1);
    assert_eq!(view["link"]["revocations_left"], 1);
    assert!(view["link"]["withdrawal_wait_until"].is_u64(), "{view}");
    assert!(stage.github.lock().mailboxes[0].open);
    assert_eq!(calls_held_back(&stage), calls);

    // Nobody presses anything: the rest follows by itself.
    stage.github.lock().limited = None;
    line.ended().await;
    stage.told_the_end(&phone.code).await;
    wait_for(|| stage.github.lock().revoked.contains(&phone.code.token)).await;
    stage
        .view(|view| (view["link"]["revocations_left"] == 0).then_some(()))
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_is_withdrawn_once_github_takes_it_again() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let (phone, mut line) = stage.paired().await;
    stage.github.lock().withdrawals_limited = Some(6);
    let end = json!({"action": "revoke", "device_id": phone.device_id});
    stage.pc.panel(end).unwrap();
    let tries = || {
        let state = stage.github.lock();
        let calls = state.calls.iter();
        calls
            .filter(|call| call.contains("/credentials/revoke"))
            .count()
    };
    let view = stage
        .view(|view| {
            view["link"]["withdrawal_wait_until"]
                .is_u64()
                .then(|| view.clone())
        })
        .await;
    assert_eq!(view["link"]["keys_left"], 1);
    // Neither turning it off and on nor looking again asks sooner.
    let tried = tries();
    stage.pc.turn_off_and_on().await;
    stage.pc.panel(json!({"action": "look_again"})).unwrap();
    assert_eq!(tries(), tried);
    stage.github.lock().withdrawals_limited = None;
    line.ended().await;
    wait_for(|| stage.github.lock().revoked.contains(&phone.code.token)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_no_phone_got_is_withdrawn_until_github_took_it() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    for refused in ["GET /user/installations", "POST /repos/"] {
        {
            let mut state = stage.github.lock();
            state.answers = vec![(refused, 400, json!({}))];
            state.withdrawals_limited = Some(3);
        }
        stage
            .pc
            .panel(json!({"action": "pair", "project": PROJECT, "create_repository": true}))
            .unwrap();
        stage.pairing("failed").await;
        let view = stage.pc.panel(json!({"action": "status"})).unwrap();
        assert_eq!(view["link"]["keys_left"], 1, "{refused}: {view}");
        let left = stage.github.lock().tokens.clone();
        assert_eq!(left.len(), 1);

        // It is on the PC's disk, not only in its memory.
        stage.pc.turn_off_and_on().await;
        stage.github.lock().withdrawals_limited = None;
        wait_for(|| stage.github.lock().revoked.contains(&left[0])).await;
        stage
            .view(|view| (view["link"]["revocations_left"] == 0).then_some(()))
            .await;
    }
    let state = stage.github.lock();
    assert!(state.tokens.is_empty() && state.mailboxes.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_key_is_on_the_list_until_it_is_a_phones() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    // Another access that ends, so that gwt goes through the list meanwhile.
    let (first, mut line) = stage.paired().await;
    line.shows("ready$ ").await;
    let (second, mut second_line) = stage.paired().await;
    second_line.shows("ready$ ").await;
    stage.github.lock().stalled = Some("GET /user/installations");
    let pair = json!({"action": "pair", "project": PROJECT, "create_repository": true});
    stage.pc.panel(pair).unwrap();
    wait_for(|| stage.github.lock().tokens.len() == 3).await;
    let new = stage.github.lock().tokens[2].clone();
    let kept = || std::fs::read(stage.pc.kept_keys()).unwrap();
    let has = |bytes: &[u8], list: &str| {
        let kept: Value = serde_json::from_slice(bytes).unwrap();
        kept[list].to_string().contains(&new)
    };
    wait_for(|| has(&kept(), "withdrawn")).await;
    let ended_here = kept();

    stage.end_access(&first);
    stage.told_the_end(&first.code).await;
    let link = stage.nothing_left().await["link"].clone();
    assert_eq!(
        (&link["keys_left"], &link["keys_resting"]),
        (&json!(0), &json!(1))
    );

    stage.github.lock().stalled = None;
    stage.pairing("scan").await;
    assert!(has(&kept(), "phones") && !has(&kept(), "withdrawn"));
    stage.pc.panel(json!({"action": "look_again"})).unwrap();
    let seen = stage.list_calls();
    wait_for(|| stage.list_calls() > seen + 1).await;
    assert!(stage.github.lock().revoked.is_empty());
    second_line.type_in("still here\r", 0);
    second_line.shows("still here").await;

    // Had gwt ended there instead, that key would wait to be withdrawn, and
    // take no other with it.
    stage.pc.turn_off_and_on().await;
    stage.pc.panel(json!({"action": "disable"})).unwrap();
    std::fs::write(stage.pc.kept_keys(), &ended_here).unwrap();
    stage.pc.turn_on().await;
    assert_eq!(stage.nothing_left().await["link"]["keys_resting"], 2);
    assert!(stage.dial(&second).await.is_ok());
    stage.end_access(&second);
    wait_for(|| stage.github.lock().revoked.contains(&new)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_github_keeps_refusing_is_left_to_the_person() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let (phone, mut line) = stage.paired().await;
    let revoke = "POST /credentials/revoke";
    // Trouble on the way says nothing of the key and is never counted.
    let mut answers = vec![(revoke, 502, json!({})); 3];
    answers.extend(vec![(revoke, 422, json!({})); 3]);
    answers.extend(vec![(revoke, 404, json!({})); 5]);
    stage.github.lock().answers = answers;
    let end = json!({"action": "revoke", "device_id": phone.device_id});
    stage.pc.panel(end).unwrap();
    line.ended().await;
    let told = json!([1, 0]);
    stage
        .view(|view| {
            let link = &view["link"];
            (json!([link["keys_unconfirmed"], link["keys_left"]]) == told).then_some(())
        })
        .await;
    // The mailbox is closed all the same, and nobody asks again.
    wait_for(|| !stage.github.lock().mailboxes[0].open).await;
    let left = stage.github.lock().answers.len();
    assert_eq!(left, 2, "six refusals, and three troubles on the way");
    let kept = stage.pc.kept_keys();
    wait_for(|| !(std::fs::read_to_string(&kept).unwrap()).contains(&phone.code.token)).await;

    // gwt ended before the list without the key was saved: no new count, and
    // the person is not told twice.
    let counted = stage.pc.refused_keys();
    wait_for(|| {
        let kept: Value = serde_json::from_slice(&std::fs::read(&counted).unwrap()).unwrap();
        kept["keys"] == json!([])
    })
    .await;
    let before = std::fs::read(stage.pc.kept_keys()).unwrap();
    let mut before: Value = serde_json::from_slice(&before).unwrap();
    let slot = json!({"issue": 1, "comment": 9_001});
    before["withdrawn"] = json!([{"slot": slot, "token": phone.code.token}]);
    stage.pc.turn_off_and_on().await;
    stage.pc.panel(json!({"action": "disable"})).unwrap();
    let told = json!({"unconfirmed": 1, "keys": [{"slot": slot, "times": 6, "again": 0}]});
    std::fs::write(stage.pc.kept_keys(), before.to_string()).unwrap();
    std::fs::write(&counted, told.to_string()).unwrap();
    stage.pc.turn_on().await;
    stage
        .view(|view| (view["link"]["revocations_left"] == 0).then_some(()))
        .await;
    assert_eq!(stage.github.lock().answers.len(), left, "not asked again");

    // It stays until the person looked, also after gwt starts again.
    stage.pc.turn_off_and_on().await;
    let status = json!({"action": "status"});
    let view = stage.pc.panel(status.clone()).unwrap();
    assert_eq!(view["link"]["keys_unconfirmed"], 1);
    // What cannot be saved is not taken as done.
    let checked = json!({"action": "keys_checked"});
    stage.pc.refuse_writes(true);
    assert!(stage.pc.panel(checked.clone()).is_err());
    stage.pc.refuse_writes(false);
    let view = stage.pc.panel(status.clone()).unwrap();
    assert_eq!(view["link"]["keys_unconfirmed"], 1);
    stage.pc.panel(json!({"action": "disable"})).unwrap();
    let view = stage.pc.panel(checked).unwrap();
    assert_eq!(view["link"]["keys_unconfirmed"], 0);
    stage.pc.turn_on().await;
    assert_eq!(
        stage.pc.panel(status).unwrap()["link"]["keys_unconfirmed"],
        0
    );
    assert_eq!(stage.github.lock().answers.len(), left);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_does_not_wait_for_what_github_counts_apart() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let (phone, _line) = stage.paired().await;
    {
        let mut state = stage.github.lock();
        state.limited = Some(1800);
        state.withdrawals_limited = Some(2);
    }
    stage.pc.panel(json!({"action": "remove_keys"})).unwrap();
    stage
        .view(|view| (view["link"]["withdrawal_wait_until"].is_u64()).then_some(()))
        .await;
    stage.github.lock().withdrawals_limited = None;
    wait_for(|| stage.github.lock().revoked.contains(&phone.code.token)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_phone_is_put_away_when_its_time_is_over() {
    static AHEAD: AtomicU64 = AtomicU64::new(0);
    fn now() -> u64 {
        unix_now() + AHEAD.load(Ordering::Acquire)
    }
    let stage = stage(now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let (phone, _) = stage.paired().await;
    AHEAD.store(90 * 24 * 60 * 60, Ordering::Release);
    wait_for(|| {
        let state = stage.github.lock();
        state.revoked.contains(&phone.code.token) && !state.mailboxes[0].open
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_phone_is_put_away_while_the_pc_is_signed_out() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let (phone, _) = stage.paired().await;
    stage.pc.signed_out.store(true, Ordering::Release);
    stage.pc.turn_off_and_on().await;
    let view = stage.end_access(&phone);
    assert_eq!(view["devices"][0]["revoked"], true);
    stage
        .view(|view| view["link"]["github_problem"].as_str().map(str::to_owned))
        .await;
    let view = stage.pc.panel(json!({"action": "status"})).unwrap();
    assert_eq!(view["link"]["keys_left"], 1, "it is shown as left");
    stage.pc.signed_out.store(false, Ordering::Release);
    wait_for(|| stage.github.lock().revoked.contains(&phone.code.token)).await;
    stage.told_the_end(&phone.code).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_repository_is_looked_at_again_after_turning_on() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let (phone, _) = stage.paired().await;
    stage.github.lock().repository.as_mut().unwrap()["private"] = json!(false);
    stage.pc.turn_off_and_on().await;
    let line = Line::prepare().await;
    let body = phone.offer(&line.offer, line.connection_id, unix_now());
    stage.write_offer(&phone.code, &body).await.unwrap();
    stage
        .view(|view| view["link"]["github_problem"].as_str().map(str::to_owned))
        .await;
    assert!(stage.answered(&phone.code, line.connection_id).is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turning_off_ends_the_preparation_too() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    stage.github.lock().undecided = true;
    stage
        .pc
        .panel(json!({"action": "pair", "project": PROJECT, "create_repository": true}))
        .unwrap();
    stage.pairing("approve_at_github").await;
    stage.pc.turn_off_and_on().await;
    let asked = || stage.github.lock().calls.len();
    let seen = asked();
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(asked(), seen, "nobody waits for this approval any more");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn key_presses_are_handed_on_in_order() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let (_phone, mut line) = stage.paired().await;
    line.shows("ready$ ").await;
    *stage.pc.held.lock().unwrap() = Some(Vec::new());
    for sequence in 0..600 {
        line.type_in(&"x".repeat(200), sequence);
        if sequence % 50 == 0 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    // Each one done lets the next one follow.
    let mut next = 0;
    while next < 600 {
        let held = stage.pc.held.lock().unwrap().replace(Vec::new()).unwrap();
        assert!(held.len() <= 16, "{} at once", held.len());
        for request in held {
            request
                .dispatch(|| ProjectKey::parse(PROJECT).ok(), unix_now, |_, _| Ok(()))
                .unwrap();
            next += 1;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Far more than anybody types ends the session, not the PC.
    for sequence in 600..800 {
        if line
            .write
            .send(
                json!({
                    "type": "terminal_input", "window": PANE, "data": "x".repeat(12_000),
                    "sequence": sequence.to_string(),
                })
                .to_string(),
            )
            .is_err()
        {
            break;
        }
        if sequence % 10 == 0 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    line.ended().await;
}

/// A mobile network that shows every server another number leaves the PC with
/// addresses it cannot reach. One port let through the PC's router is enough:
/// the phone comes first and the PC answers where it came from.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_fixed_port_is_enough_for_phones_the_pc_cannot_reach() {
    let stage = stage(unix_now).await;
    stage.pc.panel(json!({"action": "enable"})).unwrap();
    let (phone, line) = stage.paired().await;
    drop(line);
    let port = |view: &Value| view["link"]["udp_port"].as_u64();
    let on = json!({"action": "fixed_port", "on": true});
    let status = stage.pc.panel(json!({"action": "status"})).unwrap();
    assert_eq!(port(&status), None, "off until the person turns it on");
    let chosen = port(&stage.pc.panel(on.clone()).unwrap()).unwrap();
    // Kept while phone connections are off, and by a second press.
    stage.pc.turn_off_and_on().await;
    assert_eq!(port(&stage.pc.panel(on).unwrap()), Some(chosen));

    let mut lines = Vec::new();
    for round in 0..2 {
        let mut line = Line::prepare().await;
        let candidate = line.offer.find("a=candidate:").unwrap();
        let end = candidate + line.offer[candidate..].find("\r\n").unwrap();
        line.offer.replace_range(
            candidate..end,
            "a=candidate:1 1 udp 1694498815 203.0.113.9 4242 typ srflx raddr 0.0.0.0 rport 0",
        );
        let body = phone.offer(&line.offer, line.connection_id, unix_now());
        stage.write_offer(&phone.code, &body).await.unwrap();
        let answer = stage.answer(&phone.code, line.connection_id).await.unwrap();
        let sdp = answer["sdp"].as_str().unwrap();
        let address = sdp
            .lines()
            .filter_map(|line| line.strip_prefix("a=candidate:"))
            .map(|line| line.split(' ').collect::<Vec<_>>())
            .find(|fields| fields[5] == chosen.to_string())
            .map(|fields| format!("{}:{chosen}", fields[4]))
            .unwrap_or_else(|| panic!("port {chosen} is not in {sdp}"));
        // Whatever strangers send there disturbs nobody.
        let stranger = UdpSocket::bind("0.0.0.0:0").await.unwrap();
        let noise = tokio::spawn(async move {
            let mut reply = [0; 64];
            loop {
                for datagram in [
                    &[22, 254, 253, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4, 1, 2, 3, 4][..],
                    &[21, 254, 253, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 2, 0],
                    &[
                        0, 1, 0, 0, 0x21, 0x12, 0xa4, 0x42, 1, 2, 3, 4, 5, 6, 7, 8, 9, 1, 2, 3,
                    ],
                    b"hello",
                ] {
                    let _ = stranger.send_to(datagram, &address).await;
                }
                assert!(stranger.try_recv_from(&mut reply).is_err(), "no answer");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        });
        line.open(sdp).await;
        line.authenticate(&phone).await;
        line.shows("ready$ ").await;
        let word = format!("round-{round}");
        line.type_in(&format!("{word}\r"), 0);
        line.shows(&word).await;
        assert!(!noise.is_finished());
        lines.push((line, noise));
    }
    for (_, noise) in lines {
        noise.abort();
    }
    let off = json!({"action": "fixed_port", "on": false});
    assert_eq!(port(&stage.pc.panel(off).unwrap()), None);
}

/// For trying the phone's page by hand or from a browser test: serves the
/// stand-in and the PC's controls (`POST /panel`) until stopped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "runs until stopped"]
async fn serve_a_trial() {
    let github = GitHub::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let pc = Pc::new(endpoint.clone(), unix_now);
    let router = github.router().route(
        "/login/trial/panel",
        axum::routing::post(move |axum::Json(action): axum::Json<Value>| {
            let pc = pc.clone();
            async move {
                axum::Json(
                    pc.panel(action)
                        .unwrap_or_else(|error| json!({"error": error})),
                )
            }
        }),
    );
    println!("trial at {endpoint}");
    axum::serve(listener, router).await.unwrap();
}
