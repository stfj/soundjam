use super::*;
use crate::crypto::{EphemeralKeypair, Hello};
use crate::protocol::tests::{progress, track};
use futures_util::SinkExt;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

struct Device {
    handle: ConnectHandle,
    events: mpsc::Receiver<ConnectEvent>,
}

async fn device(dir: &tempfile::TempDir) -> Device {
    am_platform::secret::use_test_keyring();
    let config = ConnectConfig {
        data_dir: dir.path().into(),
        device_name: "Device".into(),
        port: 0,
        discovery: false,
    };
    let (handle, events) = ConnectManager::spawn(config, None).await.unwrap();
    Device { handle, events }
}

impl Device {
    fn id(&self) -> String {
        self.handle.device_id().into()
    }

    /// The first event that `wanted` accepts.
    async fn until<T>(&mut self, mut wanted: impl FnMut(ConnectEvent) -> Option<T>) -> T {
        timeout(Duration::from_secs(5), async {
            loop {
                let event = self.events.recv().await.expect("the manager stopped");
                if let Some(found) = wanted(event) {
                    return found;
                }
            }
        })
        .await
        .expect("no such event")
    }

    async fn code(&mut self) -> String {
        self.until(|event| match event {
            ConnectEvent::PairingCode { pin, .. } => Some(pin),
            _ => None,
        })
        .await
    }

    async fn asks(&mut self) {
        self.until(|e| matches!(e, ConnectEvent::PairingAsks { .. }).then_some(()))
            .await;
    }

    async fn failure(&mut self) -> Failure {
        self.until(|event| match event {
            ConnectEvent::Failed { failure, .. } => Some(failure),
            _ => None,
        })
        .await
    }

    /// Until the only device of the list is as wanted.
    async fn sees(&mut self, paired: bool, connected: bool) {
        self.until(|event| match event {
            ConnectEvent::Devices(list) => list
                .first()
                .is_some_and(|d| d.paired == paired && d.connected == connected)
                .then_some(()),
            _ => None,
        })
        .await;
    }

    /// What arrived in a short time.
    async fn quiet(&mut self) -> Vec<ConnectEvent> {
        tokio::time::sleep(Duration::from_millis(150)).await;
        std::iter::from_fn(|| self.events.try_recv().ok()).collect()
    }
}

fn other_pin(pin: &str) -> String {
    let number: u32 = pin.parse().unwrap();
    format!("{:06}", (number + 1) % 1_000_000)
}

async fn paired(dir_a: &tempfile::TempDir, dir_b: &tempfile::TempDir) -> (Device, Device) {
    let (mut a, mut b) = (device(dir_a).await, device(dir_b).await);
    a.handle.found(&b.id(), b.handle.port());
    b.handle.open_pairing();
    a.handle.reach(&b.id());
    let pin = b.code().await;
    a.asks().await;
    a.handle.type_pin(&pin);
    a.sees(true, true).await;
    b.sees(true, true).await;
    (a, b)
}

fn dirs() -> (tempfile::TempDir, tempfile::TempDir) {
    (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap())
}

#[tokio::test]
async fn paired_devices_control_each_other_until_one_is_removed() {
    let (dir_a, dir_b) = dirs();
    let (mut a, mut b) = paired(&dir_a, &dir_b).await;
    assert_eq!((b.handle.peers(), b.handle.watchers()), (1, 0));
    b.quiet().await;

    // Nobody follows yet: the state stays here.
    b.handle.publish_progress(progress());
    let early = a.quiet().await;
    assert!(!early
        .iter()
        .any(|e| matches!(e, ConnectEvent::Progress { .. })));

    a.handle.watch(&b.id(), true);
    b.until(|e| matches!(e, ConnectEvent::StateWanted).then_some(()))
        .await;
    assert_eq!(b.handle.watchers(), 1);
    // A queue that needs many pieces.
    let queue: Vec<_> = (0..crate::protocol::MOST_TRACKS)
        .map(|n| track(&n.to_string()))
        .collect();
    b.handle.publish_state(PlaybackSnapshot {
        progress: progress(),
        queue: queue.clone(),
        queue_offset: 0,
        queue_source: None,
    });
    let got = a
        .until(|event| match event {
            ConnectEvent::State { snapshot, .. } => Some(snapshot.queue),
            _ => None,
        })
        .await;
    assert_eq!(got, queue);

    a.handle
        .command(&b.id(), RemoteCommand::Seek { position_ms: 9 });
    b.until(|e| match e {
        ConnectEvent::Command(RemoteCommand::Seek { position_ms: 9 }) => Some(()),
        _ => None,
    })
    .await;

    b.handle.unpair(&a.id());
    a.sees(false, false).await;
    a.handle.command(&b.id(), RemoteCommand::Next);
    let after = b.quiet().await;
    assert!(!after.iter().any(|e| matches!(e, ConnectEvent::Command(_))));
    assert_eq!(b.handle.peers(), 0);
}

#[tokio::test]
async fn a_restart_does_not_ask_for_the_code_again() {
    let (dir_a, dir_b) = dirs();
    let (mut a, b) = paired(&dir_a, &dir_b).await;
    b.handle.shutdown();
    a.sees(true, false).await;
    let mut b = device(&dir_b).await;
    // Whichever of the two has to call.
    a.handle.found(&b.id(), b.handle.port());
    b.handle.found(&a.id(), a.handle.port());
    a.sees(true, true).await;
    b.sees(true, true).await;
}

#[tokio::test]
async fn nobody_pairs_unless_the_person_opened_it() {
    let (dir_a, dir_b) = dirs();
    let (mut a, mut b) = (device(&dir_a).await, device(&dir_b).await);
    a.handle.found(&b.id(), b.handle.port());
    a.handle.reach(&b.id());
    assert_eq!(a.failure().await, Failure::Closed);
    let seen = b.quiet().await;
    assert!(!seen
        .iter()
        .any(|e| matches!(e, ConnectEvent::PairingCode { .. })));
}

#[tokio::test]
async fn wrong_codes_run_out() {
    let (dir_a, dir_b) = dirs();
    let (mut a, mut b) = (device(&dir_a).await, device(&dir_b).await);
    a.handle.found(&b.id(), b.handle.port());
    b.handle.open_pairing();
    a.handle.reach(&b.id());
    for _ in 0..MOST_WRONG_CODES {
        // Each try is against a code that was never used.
        let pin = b.code().await;
        a.asks().await;
        a.handle.type_pin(&other_pin(&pin));
        assert_eq!(a.failure().await, Failure::WrongCode);
    }
    assert_eq!(a.failure().await, Failure::Closed);
    b.until(|e| matches!(e, ConnectEvent::PairingClosed).then_some(()))
        .await;
    assert_eq!((a.handle.peers(), b.handle.peers()), (0, 0));
}

/// Someone on the network with a program of their own.
struct Stranger {
    id: String,
    port: u16,
    out: mpsc::Sender<Wire>,
    events: mpsc::Receiver<(u64, LinkEvent)>,
}

async fn stranger() -> Stranger {
    let identity = Arc::new(DeviceIdentity::generate());
    let id = identity.device_id();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (out, outgoing) = mpsc::channel(16);
    let (tx, events) = mpsc::channel(16);
    let link = Link {
        id: 0,
        identity,
        name: "Living room".into(),
        called: None,
        paired: Arc::new(AtomicBool::new(false)),
        outgoing,
        events: tx,
    };
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        link.answer(tcp).await;
    });
    Stranger {
        id,
        port,
        out,
        events,
    }
}

impl Stranger {
    async fn hears<T>(&mut self, mut wanted: impl FnMut(Wire) -> Option<T>) -> T {
        timeout(Duration::from_secs(5), async {
            loop {
                if let (_, LinkEvent::Message(message)) = self.events.recv().await.unwrap() {
                    if let Some(found) = wanted(message) {
                        return found;
                    }
                }
            }
        })
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn a_device_that_does_not_know_the_code_is_not_trusted() {
    // It says yes at once, or after the code was typed.
    for early in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut a = device(&dir).await;
        let mut fake = stranger().await;
        a.handle.found(&fake.id, fake.port);
        a.handle.reach(&fake.id);
        fake.out.send(Wire::Ready).await.unwrap();
        fake.hears(|m| matches!(m, Wire::PairRequest).then_some(()))
            .await;
        if !early {
            let (_, message) = show_pin("000000", &a.id(), &fake.id);
            let challenge = Wire::PairChallenge { message };
            fake.out.send(challenge).await.unwrap();
            a.asks().await;
            a.handle.type_pin("123456");
            fake.hears(|m| matches!(m, Wire::PairProof { .. }).then_some(()))
                .await;
        }
        let command = Wire::Command(RemoteCommand::Next);
        fake.out.send(command).await.unwrap();
        let answer = vec![0; 32];
        fake.out.send(Wire::PairAccepted { answer }).await.unwrap();
        let mut seen = Vec::new();
        let failure = a
            .until(|event| match event {
                ConnectEvent::Failed { failure, .. } => Some(failure),
                other => {
                    seen.push(other);
                    None
                }
            })
            .await;
        assert_eq!(failure, Failure::NotGenuine);
        seen.extend(a.quiet().await);
        assert!(!seen
            .iter()
            .any(|e| matches!(e, ConnectEvent::Command(_) | ConnectEvent::Paired { .. })));
        assert_eq!(a.handle.peers(), 0);
        let store = TrustedStore::load(dir.path().join(PEERS_FILE)).unwrap();
        assert!(store.list().is_empty());
    }
}

#[tokio::test]
async fn a_repeated_hello_does_not_take_the_place_of_a_device() {
    let (dir_a, dir_b) = dirs();
    let (a, mut b) = paired(&dir_a, &dir_b).await;
    // The hello of `a`, seen on the network, without the secret of its key.
    let identity = DeviceIdentity::load_or_create(&dir_a.path().join(KEY_FILE)).unwrap();
    let eph = EphemeralKeypair::generate();
    let hello = Hello::build(&identity, "Device", DevicePlatform::Linux, &eph);
    let url = format!("ws://127.0.0.1:{}/", b.handle.port());
    let tcp = TcpStream::connect(("127.0.0.1", b.handle.port()))
        .await
        .unwrap();
    let (mut socket, _) = tokio_tungstenite::client_async(url, tcp).await.unwrap();
    let hello = serde_json::to_vec(&hello).unwrap();
    socket.send(Message::Binary(hello.into())).await.unwrap();
    b.quiet().await;
    assert_eq!(b.handle.peers(), 1);
    a.handle.command(&b.id(), RemoteCommand::Next);
    b.until(|e| matches!(e, ConnectEvent::Command(RemoteCommand::Next)).then_some(()))
        .await;
}

#[tokio::test]
async fn shutting_down_closes_the_port_and_the_connections() {
    let (dir_a, dir_b) = dirs();
    let (mut a, mut b) = paired(&dir_a, &dir_b).await;
    b.handle.shutdown();
    a.sees(true, false).await;
    while b.events.recv().await.is_some() {}
    assert!(TcpStream::connect(("127.0.0.1", b.handle.port()))
        .await
        .is_err());
    assert_eq!(b.handle.peers(), 0);
}
