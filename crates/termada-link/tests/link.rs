//! Pairing and pinned connections over loopback.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::SocketAddr;

use termada_link::{
    ALPN_PAIR, ALPN_SESSION, Identity, Invitation, LinkError, Offer, PairAnswer, accept_pairing,
    dial, pair_with, server_config,
};

struct Machine {
    identity: Identity,
    endpoint: quinn::Endpoint,
    address: SocketAddr,
    _home: tempfile::TempDir,
}

fn machine() -> Machine {
    let home = tempfile::tempdir().expect("temp dir");
    let identity = Identity::load_or_create(home.path()).expect("identity");
    let endpoint = quinn::Endpoint::server(
        server_config(&identity).expect("server config"),
        "127.0.0.1:0".parse().expect("address"),
    )
    .expect("endpoint");
    let address = endpoint.local_addr().expect("address");
    Machine {
        identity,
        endpoint,
        address,
        _home: home,
    }
}

fn device() -> (Identity, tempfile::TempDir) {
    let home = tempfile::tempdir().expect("temp dir");
    (
        Identity::load_or_create(home.path()).expect("identity"),
        home,
    )
}

fn offer() -> Offer {
    Offer {
        name: "host".into(),
        machine_id: "m1".into(),
    }
}

fn answer() -> PairAnswer {
    PairAnswer {
        view: true,
        user: "u".into(),
        host_keys: vec!["ssh-ed25519 AAAA".into()],
        back: false,
    }
}

/// Runs the machine's side of one pairing with `code`, offering `offer`
/// and answering `answer`.
fn accept(
    machine: &Machine,
    code: String,
    offer: Offer,
    answer: PairAnswer,
) -> tokio::task::JoinHandle<Result<String, LinkError>> {
    let endpoint = machine.endpoint.clone();
    let fp = machine.identity.fingerprint();
    tokio::spawn(async move {
        let incoming = endpoint.accept().await.expect("incoming");
        let conn = incoming.await.expect("handshake");
        let proven = accept_pairing(&conn, &fp, &code, &offer).await?;
        let fingerprint = proven.request.fingerprint.clone();
        proven.answer(Ok(answer)).await?;
        Ok(fingerprint)
    })
}

#[tokio::test]
async fn pairing_with_the_code_records_both_keys() {
    let machine = machine();
    let (device, _home) = device();
    let code = Invitation::new(true).expect("code").code;
    let side = accept(&machine, code.clone(), offer(), answer());
    let (_endpoint, conn) = dial(&device, None, ALPN_PAIR, "host", &[machine.address])
        .await
        .expect("dial");
    let paired = pair_with(&conn, &device.fingerprint(), &code, "mac", None, None, &[])
        .await
        .expect("paired");
    assert_eq!(paired.fingerprint, machine.identity.fingerprint());
    assert_eq!(paired.machine_id, "m1");
    assert_eq!(paired.answer, answer());
    let recorded = side.await.expect("task").expect("accepted");
    assert_eq!(recorded, device.fingerprint());
}

/// Regression: the machine's name, user and host keys went into the
/// device's ssh command line and `known_hosts` unchecked, so a machine
/// answering a user like `-oProxyCommand=...` ran a command on the device.
#[tokio::test]
async fn an_answer_that_could_reach_ssh_as_options_is_refused() {
    let hostile = [
        (
            offer(),
            PairAnswer {
                user: "-oProxyCommand=touch /tmp/owned".into(),
                ..answer()
            },
        ),
        (
            offer(),
            PairAnswer {
                host_keys: vec!["ssh-ed25519 AAAA\n@cert-authority * ssh-ed25519 BBBB".into()],
                ..answer()
            },
        ),
        (
            Offer {
                name: "host\n* ssh-ed25519 CCCC".into(),
                ..offer()
            },
            answer(),
        ),
    ];
    for (offer, answer) in hostile {
        let machine = machine();
        let (device, _home) = device();
        let code = Invitation::new(true).expect("code").code;
        let side = accept(&machine, code.clone(), offer, answer);
        let (_endpoint, conn) = dial(&device, None, ALPN_PAIR, "host", &[machine.address])
            .await
            .expect("dial");
        let paired = pair_with(&conn, &device.fingerprint(), &code, "mac", None, None, &[]).await;
        assert!(
            matches!(&paired, Err(LinkError::Pairing(r)) if r.contains("cannot be used")),
            "{paired:?}"
        );
        let _ = side.await;
    }
}

#[tokio::test]
async fn a_wrong_code_is_refused_on_both_sides() {
    let machine = machine();
    let (device, _home) = device();
    let code = Invitation::new(false).expect("code").code;
    let side = accept(&machine, code, offer(), answer());
    let (_endpoint, conn) = dial(&device, None, ALPN_PAIR, "host", &[machine.address])
        .await
        .expect("dial");
    let wrong = Invitation::new(false).expect("code").code;
    let refused = pair_with(&conn, &device.fingerprint(), &wrong, "mac", None, None, &[]).await;
    assert!(
        matches!(&refused, Err(LinkError::Pairing(r)) if r.contains("wrong code")),
        "{refused:?}"
    );
    // The machine counts it as a wrong proof and keeps nothing.
    let kept = side.await.expect("task");
    assert!(
        matches!(&kept, Err(LinkError::Pairing(r)) if r == "wrong code"),
        "{kept:?}"
    );
}

#[tokio::test]
async fn a_session_needs_the_paired_machine_key() {
    let machine = machine();
    let (device, _home) = device();
    let accepting = machine.endpoint.clone();
    tokio::spawn(async move {
        while let Some(incoming) = accepting.accept().await {
            let _ = incoming.await;
        }
    });
    let right = dial(
        &device,
        Some(&machine.identity.fingerprint()),
        ALPN_SESSION,
        "host",
        &[machine.address],
    )
    .await;
    assert!(right.is_ok(), "{right:?}");
    let other = "0".repeat(64);
    let wrong = dial(
        &device,
        Some(&other),
        ALPN_SESSION,
        "host",
        &[machine.address],
    )
    .await;
    assert!(
        matches!(&wrong, Err(LinkError::Connection(r)) if r.contains("not the paired one")),
        "{wrong:?}"
    );
}

#[tokio::test]
async fn no_handshake_in_two_seconds_says_udp_may_be_blocked() {
    let (device, _home) = device();
    // A bound socket that never answers.
    let silent = std::net::UdpSocket::bind("127.0.0.1:0").expect("socket");
    let address = silent.local_addr().expect("address");
    let started = std::time::Instant::now();
    let result = dial(&device, Some("x"), ALPN_SESSION, "host", &[address]).await;
    assert!(
        matches!(result, Err(LinkError::NoHandshake { .. })),
        "{result:?}"
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
}
