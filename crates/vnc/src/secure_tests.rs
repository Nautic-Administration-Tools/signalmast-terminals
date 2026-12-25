//! Encrypted sign-ins against small servers in this process.
use super::{
    secure::{self, tests::rsa_accept},
    security::{handshake, response, Init, Login, Need, Safety, WithoutVencrypt},
    *,
};
use crate::trust::Question;
use anyhow::Result;
use rustls::{
    pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer},
    ServerConfig, ServerConnection, StreamOwned,
};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    thread,
};

// Throwaway certificates that only these tests use.
const ONE: (&str, &str) = (
    "-----BEGIN CERTIFICATE-----\n\
MIIBfjCCASWgAwIBAgIUfVCB1rSsmBPryDChUUsgj5sGTdMwCgYIKoZIzj0EAwIw\n\
FDESMBAGA1UEAwwJbG9jYWxob3N0MCAXDTI2MTIyMjIyMDkwNVoYDzIxMjYxMTI4\n\
MjIwOTA1WjAUMRIwEAYDVQQDDAlsb2NhbGhvc3QwWTATBgcqhkjOPQIBBggqhkjO\n\
PQMBBwNCAATHkeRg0X2RK3DRf68zoVRg/c2KMkiPGNIOXrDSYwgJMCBu3cdnkcwO\n\
ofXpSnLTN5LW02gOG2k8KK+Y/AUqc79Io1MwUTAdBgNVHQ4EFgQUMP+J1WLMse5M\n\
TQU9HnTLLws9cDgwHwYDVR0jBBgwFoAUMP+J1WLMse5MTQU9HnTLLws9cDgwDwYD\n\
VR0TAQH/BAUwAwEB/zAKBggqhkjOPQQDAgNHADBEAiAg9/76vqRFCSWNQNvKMMhs\n\
enJtY8/gCErE8sg+Zlp71AIgPwiWY1cHXzdBq0ktOdXX+4RsZei11SBAYAl3BED4\n\
FSE=\n\
-----END CERTIFICATE-----\n",
    "-----BEGIN PRIVATE KEY-----\n\
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQg46i/od5wuEKziKiX\n\
1noj1ze5COUC0EL/wLl4Lw9PdSahRANCAATHkeRg0X2RK3DRf68zoVRg/c2KMkiP\n\
GNIOXrDSYwgJMCBu3cdnkcwOofXpSnLTN5LW02gOG2k8KK+Y/AUqc79I\n\
-----END PRIVATE KEY-----\n",
);
const TWO: (&str, &str) = (
    "-----BEGIN CERTIFICATE-----\n\
MIIBfzCCASWgAwIBAgIUNaodZDjceS5VhXyg0t2kAgd4XrkwCgYIKoZIzj0EAwIw\n\
FDESMBAGA1UEAwwJbG9jYWxob3N0MCAXDTI2MTIyMjIyMDkwNVoYDzIxMjYxMTI4\n\
MjIwOTA1WjAUMRIwEAYDVQQDDAlsb2NhbGhvc3QwWTATBgcqhkjOPQIBBggqhkjO\n\
PQMBBwNCAARfNy0F3Hd/c/uL89K2c8VvrHx51DcjA2KvsL9/7z/CTxEn7mz8ZOVs\n\
iPPh0fquut8Uy6KuU0h8y83TJZL44lKTo1MwUTAdBgNVHQ4EFgQUMaskusnEcOSI\n\
/lYjLcGCL7UNaEMwHwYDVR0jBBgwFoAUMaskusnEcOSI/lYjLcGCL7UNaEMwDwYD\n\
VR0TAQH/BAUwAwEB/zAKBggqhkjOPQQDAgNIADBFAiAYeJPP2SoQc6PaTbAg+fij\n\
xh2WGg2sFG0FSKdFcBCocwIhAMEEKL8PjqHoRNQokJgYJDVwe6DBkhbBu+pomK6q\n\
VUm6\n\
-----END CERTIFICATE-----\n",
    "-----BEGIN PRIVATE KEY-----\n\
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgJ07YWMU8WY0vpgwY\n\
no55BoC7b/56XV/p5kVGZYtcSlehRANCAARfNy0F3Hd/c/uL89K2c8VvrHx51Dcj\n\
A2KvsL9/7z/CTxEn7mz8ZOVsiPPh0fquut8Uy6KuU0h8y83TJZL44lKT\n\
-----END PRIVATE KEY-----\n",
);

trait Duplex: Read + Write + std::marker::Send {}
impl<T: Read + Write + std::marker::Send> Duplex for T {}
type Peer = Box<dyn Duplex>;

fn accept_tls(s: Peer, (cert, key): (&str, &str)) -> Peer {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from_pem_slice(cert.as_bytes()).unwrap()],
            PrivateKeyDer::from_pem_slice(key.as_bytes()).unwrap(),
        )
        .unwrap();
    let conn = ServerConnection::new(Arc::new(config)).unwrap();
    Box::new(StreamOwned::new(conn, s))
}
fn take<const N: usize>(s: &mut impl Read) -> [u8; N] {
    let mut b = [0; N];
    let _ = s.read_exact(&mut b);
    b
}
/// Finishes the handshake and reports a desktop of 8 x 6.
fn finish(s: &mut Peer) {
    let _ = s.write_all(&[0; 4]);
    if take::<1>(s) == [1] {
        let mut b = vec![0, 8, 0, 6];
        b.extend([0; 19]);
        b.extend([3, b'L', b'a', b'b']);
        let _ = s.write_all(&b);
        let _ = s.flush();
        // The answer proves that both directions still work.
        let line = take::<4>(s);
        let _ = s.write_all(&line);
        let _ = s.flush();
        take::<1>(s);
    }
}
/// The VeNCrypt start: version, one list of types, and the choice of the client.
fn vencrypt(s: &mut Peer, types: &[u32]) -> u32 {
    s.write_all(&[0, 2]).unwrap();
    assert_eq!(take(s), [0, 2]);
    let mut b = vec![0, types.len() as u8];
    b.extend(types.iter().flat_map(|n| n.to_be_bytes()));
    s.write_all(&b).unwrap();
    let kind = u32::from_be_bytes(take(s));
    if kind > 256 {
        let _ = s.write_all(&[1]);
    }
    kind
}

struct User<'a> {
    name: &'a str,
    password: &'a str,
    local: bool,
    vencrypt: bool,
}
const PLAIN_USER: User = User {
    name: "",
    password: "secret",
    local: true,
    vencrypt: true,
};
/// Runs `server` after it offered `types`, and gives the result of the client.
fn meet<T>(
    known: &Path,
    user: &User,
    types: &[u8],
    server: impl FnOnce(Peer, u8) + std::marker::Send + 'static,
    client: impl FnOnce(Result<Init>) -> T,
) -> T {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let offer = [&[types.len() as u8], types].concat();
    let peer = thread::spawn(move || {
        let (s, _) = listener.accept().unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut s: Peer = Box::new(s);
        s.write_all(b"RFB 003.008\n").unwrap();
        take::<12>(&mut s);
        s.write_all(&offer).unwrap();
        let [choice] = take(&mut s);
        if choice != 0 {
            server(s, choice)
        }
    });
    let stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let login = Login {
        host: "localhost",
        user: user.name,
        password: user.password,
        key: "vnc localhost:5900",
        known,
        local: user.local,
        vencrypt: user.vencrypt,
    };
    let (r, w) = (stream.try_clone().unwrap(), stream);
    let result = client(handshake(Box::new(r), Box::new(w), &login, || Ok(())));
    peer.join().unwrap();
    result
}
/// The connection works in both directions. Returns what protects it.
fn works(init: Result<Init>) -> Safety {
    let mut init = init.unwrap_or_else(|e| panic!("{e:#}"));
    assert_eq!((init.w, init.h, &*init.name), (8, 6, "Lab"));
    init.output.write_all(b"ping").unwrap();
    init.output.flush().unwrap();
    assert_eq!(&take::<4>(&mut init.input), b"ping");
    init.safety
}
fn question(init: Result<Init>) -> Question {
    let e = init.err().expect("must ask");
    e.downcast().unwrap_or_else(|e| panic!("{e:#}"))
}
fn need(init: Result<Init>) -> Need {
    let e = init.err().expect("must ask");
    e.downcast().unwrap_or_else(|e| panic!("{e:#}"))
}
fn file(folder: &tempfile::TempDir) -> std::path::PathBuf {
    folder.path().join("known_servers.json")
}

/// X509Vnc with the given certificate. The server sees an answer only after trust.
fn x509_vnc(cert: (&'static str, &'static str)) -> impl FnOnce(Peer, u8) {
    move |mut s, choice| {
        assert_eq!(choice, 19);
        assert_eq!(vencrypt(&mut s, &[258, 261, 2, 1]), 261, "strongest type");
        let mut s = accept_tls(s, cert);
        let _ = s.write_all(&[7; 16]);
        let _ = s.flush();
        let answer = take::<16>(&mut s);
        if answer != [0; 16] {
            assert_eq!(answer, response("secret", [7; 16]));
            finish(&mut s);
        }
    }
}

#[test]
fn vnc_x509_asks_once_and_stops_when_the_certificate_changes() {
    let folder = tempfile::tempdir().unwrap();
    let known = &file(&folder);
    let offer = &[2, 19];
    let first = meet(known, &PLAIN_USER, offer, x509_vnc(ONE), question);
    assert!(!first.changed);
    assert!(first.fingerprint.as_ref().unwrap().contains("SHA-256"));
    first.accept(known).unwrap();
    let safety = meet(known, &PLAIN_USER, offer, x509_vnc(ONE), works);
    assert!(matches!(safety, Safety::Encrypted(how) if how.contains("TLS 1.3")));

    let other = meet(known, &PLAIN_USER, offer, x509_vnc(TWO), question);
    assert!(other.changed);
    assert_eq!(other.before, first.fingerprint);
    // Without the certificate the server is not the one that was trusted.
    let remote = User {
        local: false,
        ..PLAIN_USER
    };
    let open = meet(known, &remote, &[2], |_, _| {}, question);
    assert!(open.changed && open.title.contains("no longer"));
    let open = meet(known, &remote, &[1], |_, _| {}, question);
    assert!(open.changed, "also without a password");
}

#[test]
fn vnc_on_this_computer_asks_only_when_encryption_is_gone() {
    let folder = tempfile::tempdir().unwrap();
    let known = &file(&folder);
    let server = |mut s: Peer, _| {
        s.write_all(&[7; 16]).unwrap();
        take::<16>(&mut s);
        finish(&mut s);
    };
    let safety = meet(known, &PLAIN_USER, &[2], server, works);
    assert!(matches!(safety, Safety::Open(_)));
    assert!(!known.exists(), "nothing to remember");

    meet(known, &PLAIN_USER, &[19], x509_vnc(ONE), question)
        .accept(known)
        .unwrap();
    // Another user of this computer can take over the port of the server.
    for kind in [1, 2] {
        let open = meet(known, &PLAIN_USER, &[kind], |_, _| {}, question);
        assert!(open.changed && open.title.contains("no longer"));
    }
    let inside = |mut s: Peer, _| {
        vencrypt(&mut s, &[256]);
    };
    let user = User {
        name: "lab",
        ..PLAIN_USER
    };
    let open = meet(known, &user, &[19], inside, question);
    assert!(open.changed);
    // The answer counts from then on.
    open.accept(known).unwrap();
    meet(known, &PLAIN_USER, &[2], server, works);
}

#[test]
fn vnc_x509_plain_sends_the_account_inside_tls() {
    let folder = tempfile::tempdir().unwrap();
    let known = &file(&folder);
    let user = User {
        name: "lab",
        ..PLAIN_USER
    };
    let server = |mut s: Peer, _| {
        assert_eq!(vencrypt(&mut s, &[256, 261, 262]), 262);
        let mut s = accept_tls(s, ONE);
        let login = take::<17>(&mut s);
        if login != [0; 17] {
            assert_eq!(&login, b"\0\0\0\x03\0\0\0\x06labsecret");
            finish(&mut s);
        }
    };
    meet(known, &user, &[19], server, question)
        .accept(known)
        .unwrap();
    meet(known, &user, &[19], server, works);
    // The certificate comes first, then the question for the account.
    let only = |mut s: Peer, _| {
        vencrypt(&mut s, &[262]);
        accept_tls(s, ONE).read_exact(&mut [0]).unwrap_err();
    };
    let need = meet(known, &PLAIN_USER, &[19], only, need);
    assert!(need.user && !need.eight);
}

#[test]
fn vnc_leaves_vencrypt_when_the_plain_list_is_better() {
    let folder = tempfile::tempdir().unwrap();
    let known = &file(&folder);
    let server = |mut s: Peer, _| {
        s.write_all(&[0, 2]).unwrap();
        take::<2>(&mut s);
        s.write_all(&[&[0, 1][..], &258u32.to_be_bytes()].concat())
            .unwrap();
        assert_eq!(take::<4>(&mut s), [0; 4], "no choice");
    };
    meet(known, &PLAIN_USER, &[19, 2], server, |init| {
        assert!(init.err().unwrap().is::<WithoutVencrypt>());
    });
    let again = User {
        vencrypt: false,
        ..PLAIN_USER
    };
    let server = |mut s: Peer, choice| {
        assert_eq!(choice, 2);
        s.write_all(&[7; 16]).unwrap();
        assert_eq!(take::<16>(&mut s), response("secret", [7; 16]));
        finish(&mut s);
    };
    assert!(matches!(
        meet(known, &again, &[19, 2], server, works),
        Safety::Open(_)
    ));
}

#[test]
fn vnc_warns_once_before_an_open_password() {
    let folder = tempfile::tempdir().unwrap();
    let known = &file(&folder);
    let remote = User {
        local: false,
        ..PLAIN_USER
    };
    let server = |mut s: Peer, _| {
        s.write_all(&[7; 16]).unwrap();
        take::<16>(&mut s);
        finish(&mut s);
    };
    let first = meet(known, &remote, &[2], |_, _| {}, question);
    assert!(!first.changed && first.title.contains("not encrypted"));
    first.accept(known).unwrap();
    for _ in 0..2 {
        let safety = meet(known, &remote, &[2], server, works);
        assert!(matches!(safety, Safety::Open(_)));
    }
}

#[test]
fn vnc_rsa_aes_encrypts_the_session_or_only_the_sign_in() {
    let folder = tempfile::tempdir().unwrap();
    for (kind, name) in [(5, ""), (6, "lab"), (129, "lab"), (130, "")] {
        let known = &folder.path().join(kind.to_string());
        let user = User { name, ..PLAIN_USER };
        let server = move |s: Peer, choice: u8| {
            assert_eq!(choice, kind);
            let Some(s) = rsa_accept(s, kind >= 129, !name.is_empty(), "secret", name) else {
                return;
            };
            if matches!(kind, 5 | 129) {
                let mut s: Peer = Box::new(s);
                finish(&mut s);
            } else {
                finish(&mut s.into_inner());
            }
        };
        let first = meet(known, &user, &[2, kind], server, question);
        assert!(
            first.text.contains('-'),
            "the short form that VNC programs show"
        );
        first.accept(known).unwrap();
        let safety = meet(known, &user, &[2, kind], server, works);
        assert_eq!(
            matches!(safety, Safety::Encrypted(_)),
            matches!(kind, 5 | 129)
        );
    }
}

#[test]
fn vnc_apple_login_uses_the_shared_secret() {
    use aes::cipher::{generic_array::GenericArray, BlockDecrypt, KeyInit};
    use rsa::BigUint;
    let folder = tempfile::tempdir().unwrap();
    // The 1024 bit group of RFC 2409, which Apple's servers use a group like.
    let prime = "FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7EDEE386BFB5A899FA5AE9F24117C4B1FE649286651ECE65381FFFFFFFFFFFFFFFF";
    let server = move |mut s: Peer, choice| {
        assert_eq!(choice, 30);
        let prime = BigUint::parse_bytes(prime.as_bytes(), 16).unwrap();
        let secret = BigUint::from(0x1234_5678_9abc_def1u64);
        let public = BigUint::from(2u8).modpow(&secret, &prime).to_bytes_be();
        s.write_all(&[&[0, 2, 0, 128][..], &prime.to_bytes_be(), &public].concat())
            .unwrap();
        let mut login = take::<128>(&mut s);
        let client = BigUint::from_bytes_be(&take::<128>(&mut s));
        let shared = client.modpow(&secret, &prime).to_bytes_be();
        let shared = [vec![0; 128 - shared.len()], shared].concat();
        let key = <md5::Md5 as sha2::Digest>::digest(shared);
        let cipher = aes::Aes128::new(&key);
        for block in login.chunks_exact_mut(16) {
            cipher.decrypt_block(GenericArray::from_mut_slice(block));
        }
        assert_eq!(&login[..4], b"lab\0");
        assert_eq!(&login[64..71], b"secret\0");
        finish(&mut s);
    };
    let user = User {
        name: "lab",
        ..PLAIN_USER
    };
    let safety = meet(&file(&folder), &user, &[30, 2, 33], server, works);
    assert!(matches!(safety, Safety::Login(_)));
    // Without an account name the classic password is the better choice.
    let server = |mut s: Peer, choice| {
        assert_eq!(choice, 2);
        s.write_all(&[7; 16]).unwrap();
        take::<16>(&mut s);
        finish(&mut s);
    };
    meet(&file(&folder), &PLAIN_USER, &[30, 2, 33], server, works);
    // Weak numbers would reveal the password.
    for public in [0u8, 1] {
        let mut numbers = vec![0, 2, 0, 128];
        numbers.extend([0xff; 128]);
        numbers.extend([0; 127]);
        numbers.push(public);
        let mut sent = vec![];
        assert!(secure::apple(&mut &numbers[..], &mut sent, "lab", "secret").is_err());
        assert!(sent.is_empty());
    }
}

#[test]
fn vnc_extended_clipboard_carries_utf8() {
    let text = "Gr\u{fc}\u{df}e \u{20ac}\n\u{65e5}\u{672c}";
    let sent = clip::provide(text);
    assert_eq!(sent[..4], [6, 0, 0, 0]);
    let len = i32::from_be_bytes(sent[4..8].try_into().unwrap());
    assert_eq!(-len as usize, sent.len() - 8);
    assert_eq!(
        clip::parse(&sent[8..]).unwrap(),
        clip::Message::Text(text.into())
    );
    assert_eq!(
        clip::parse(&clip::request()[8..]).unwrap(),
        clip::Message::Request
    );
    assert_eq!(
        clip::parse(&clip::notify(true)[8..]).unwrap(),
        clip::Message::Notify(true)
    );
    assert!(clip::parse(&[1, 2]).is_err());
    assert!(clip::parse(&[0x10, 0, 0, 1, 9, 9, 9]).is_err());
    // A length beyond the limit is not decompressed.
    let mut z = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::fast());
    z.write_all(&[0xff; 4]).unwrap();
    let huge = [&[0x10, 0, 0, 1][..], &z.finish().unwrap()].concat();
    assert_eq!(clip::parse(&huge).unwrap(), clip::Message::Other);
}
