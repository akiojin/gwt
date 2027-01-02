//! The phone of a rehearsal (tests/rehearsal/rig.mjs), and the GitHub through
//! which it and the real gwt find each other.
//!
//! A person lets a phone in with a window on the PC, and nothing may press that
//! for them. So the phone is let in here, by the same code over the same home,
//! before that gwt turns phone connections on and finds it in its list.
//!
//! `rehearsal_phone <home>` says the address of its GitHub. Then it takes one
//! line of JSON for each thing to do: `{"pair": <project key>}`, `{"dial": true}`,
//! and every frame for the PC as `{"send": {…}}`. What the PC sends comes back as
//! `{"frame": "…"}`.

#[allow(dead_code)]
#[path = "../tests/support/phone.rs"]
mod phone;
#[allow(dead_code)]
#[path = "../tests/support/mobile_link.rs"]
mod support;

use phone::{Code, Line, Phone, PATIENCE};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use support::{unix_now, GitHub, Pc, PAGE_ORIGIN};

fn say(line: &Value) {
    println!("{line}");
}

async fn until<T>(what: &str, mut found: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(value) = found() {
            return value;
        }
        assert!(start.elapsed() < PATIENCE, "{what} did not come");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Leave an offer, wait for the PC's signed answer and prove the phone's key.
async fn dial(github: &GitHub, phone: &Phone) -> Line {
    let mut line = Line::prepare().await;
    let offer = phone.offer(&line.offer, line.connection_id, unix_now());
    let at = phone.code.issue as usize - 1;
    {
        let mut state = github.lock();
        state.mailboxes[at].body = offer.to_string();
        state.version += 1;
    }
    let answer = until("the PC's answer", || {
        serde_json::from_str::<Value>(&github.lock().mailboxes[at].answer)
            .ok()
            .filter(|answer| answer["connection_id"] == line.connection_id.to_string())
    })
    .await;
    phone.verify(&answer, &line);
    line.open(answer["sdp"].as_str().unwrap()).await;
    line
}

/// Let a new phone in, as the person does it at the PC.
async fn pair(github: &GitHub, pc: &Pc, project: &Value) -> Phone {
    let pairing = |stage: &'static str| {
        move || {
            let view = pc.panel(json!({"action": "status"})).unwrap();
            (view["pairing"]["stage"] == stage).then(|| view["pairing"].clone())
        }
    };
    pc.panel(json!({"action": "enable"})).unwrap();
    pc.panel(json!({"action": "pair", "project": project, "create_repository": true}))
        .unwrap();
    let code = until("the code", pairing("scan")).await["code"].clone();
    let mut phone = Phone::new(Code::read(code.as_str().unwrap()));
    let mut line = dial(github, &phone).await;
    let request_id = line.prove_pairing(&phone).await;
    until("the phone's request", pairing("waiting")).await;
    pc.panel(json!({"action": "approve", "request_id": request_id}))
        .unwrap();
    let paired = line.next("paired").await.unwrap();
    phone.device_id = paired["device_id"].as_str().map(str::to_owned);
    line.authenticate(&phone).await;
    line.hang_up();
    line.ended().await;
    phone
}

#[tokio::main]
async fn main() {
    let home = std::env::args_os().nth(1).expect("the home of the PC");
    let github = GitHub::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let router = github.router();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    say(&json!({"github": endpoint, "app": format!("Iv1.test,gwt-test,{PAGE_ORIGIN}")}));

    let (mut phone, mut line) = (None, None::<Line>);
    let (ask, mut asked) = tokio::sync::mpsc::unbounded_channel::<Value>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let _ = ask.send(serde_json::from_str(&line.unwrap()).unwrap());
        }
    });
    loop {
        let frame = async {
            match line.as_mut() {
                Some(line) => line.frames.recv().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            ask = asked.recv() => {
                // The rehearsal is over.
                let Some(ask) = ask else { return };
                if !ask["pair"].is_null() {
                    let pc = Pc::at(home.clone().into(), endpoint.clone(), unix_now);
                    phone = Some(pair(&github, &pc, &ask["pair"]).await);
                    // The gwt of this home takes the list of phones over, once
                    // the last work of this one has let go of it.
                    pc.end();
                    let list = std::path::Path::new(&home).join(".gwt/mobile/host/registry.lock");
                    let list = std::fs::File::open(list).unwrap();
                    until("the end of this PC's own connection", || {
                        fs2::FileExt::try_lock_exclusive(&list).ok()
                    })
                    .await;
                    drop(list);
                    say(&json!({"paired": true}));
                } else if !ask["dial"].is_null() {
                    let phone = phone.as_ref().expect("a phone that was let in");
                    let mut next = dial(&github, phone).await;
                    next.authenticate(phone).await;
                    line = Some(next);
                    say(&json!({"connected": true}));
                } else {
                    line.as_ref().expect("a connection").send(&ask["send"]);
                }
            }
            frame = frame => match frame {
                Some(frame) => {
                    // A long rehearsal is asked for the phone's key again. Only
                    // this program has it, so it answers, and the page's code
                    // that hears every other frame does not.
                    let asked = serde_json::from_str::<Value>(&frame)
                        .ok()
                        .filter(|frame| frame["type"] == "auth_challenge");
                    match (asked, &line, &phone) {
                        (Some(challenge), Some(line), Some(phone)) => {
                            line.prove(phone, &challenge);
                        }
                        _ => say(&json!({"frame": frame})),
                    }
                }
                None => {
                    line = None;
                    say(&json!({"ended": true}));
                }
            },
        }
    }
}
