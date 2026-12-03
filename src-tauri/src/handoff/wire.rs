use std::{
    fs::File,
    io::{self, Read, Write},
    net::TcpStream,
    sync::Arc,
    thread,
    time::Duration,
};

use base64::{prelude::BASE64_URL_SAFE_NO_PAD, Engine};
use chobiyori_core::error::{AppError, AppResult, ErrorCode};
use ring::rand::{SecureRandom, SystemRandom};
use rustls::{pki_types::ServerName, ClientConnection, ServerConnection, StreamOwned};
use sha2::{Digest, Sha256};

use super::{tls, unavailable, Mode, Pin, Session};

const EXPORT_CONTEXT: &[u8] = b"chobiyori/lan-handoff/v1";
const MAX_BYTES: u64 = 512 * 1024 * 1024;

struct Socket(TcpStream, Arc<Session>);

impl Socket {
    fn new(stream: TcpStream, session: Arc<Session>) -> AppResult<Self> {
        stream.set_nonblocking(false).map_err(|_| unavailable())?;
        stream
            .set_read_timeout(Some(Duration::from_millis(500)))
            .map_err(|_| unavailable())?;
        stream
            .set_write_timeout(Some(Duration::from_millis(500)))
            .map_err(|_| unavailable())?;
        Ok(Self(stream, session))
    }

    fn retry<T>(&mut self, mut io: impl FnMut(&mut TcpStream) -> io::Result<T>) -> io::Result<T> {
        loop {
            if self.1.check().is_err() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match io(&mut self.0) {
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::TimedOut
                            | io::ErrorKind::WouldBlock
                            | io::ErrorKind::Interrupted
                    ) => {}
                result => return result,
            }
        }
    }
}

impl Read for Socket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.retry(|stream| stream.read(buf))
    }
}
impl Write for Socket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.retry(|stream| stream.write(buf))
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

pub struct Wire {
    stream: Box<dyn Stream>,
    exporter: [u8; 32],
    peer: Pin,
}

impl Wire {
    pub fn connect(stream: TcpStream, session: Arc<Session>) -> AppResult<Self> {
        let mut socket = Socket::new(stream, session.clone())?;
        let dns = ServerName::try_from("handoff.local").map_err(|_| unavailable())?;
        let config = tls::client(session.key.clone(), session.peer, session.mode.alpn())?;
        let mut connection = ClientConnection::new(config, dns).map_err(|_| unavailable())?;
        while connection.is_handshaking() {
            connection
                .complete_io(&mut socket)
                .map_err(|_| unavailable())?;
        }
        let exporter = connection
            .export_keying_material([0; 32], EXPORT_CONTEXT, None)
            .map_err(|_| unavailable())?;
        let peer =
            session.check_peer(connection.alpn_protocol(), connection.peer_certificates())?;
        Ok(Self {
            stream: Box::new(StreamOwned::new(connection, socket)),
            exporter,
            peer,
        })
    }

    pub fn accept(stream: TcpStream, session: Arc<Session>) -> AppResult<Self> {
        let mut socket = Socket::new(stream, session.clone())?;
        let config = tls::server(session.key.clone(), session.peer, session.mode.alpn())?;
        let mut connection = ServerConnection::new(config).map_err(|_| unavailable())?;
        while connection.is_handshaking() {
            connection
                .complete_io(&mut socket)
                .map_err(|_| unavailable())?;
        }
        let exporter = connection
            .export_keying_material([0; 32], EXPORT_CONTEXT, None)
            .map_err(|_| unavailable())?;
        let peer =
            session.check_peer(connection.alpn_protocol(), connection.peer_certificates())?;
        Ok(Self {
            stream: Box::new(StreamOwned::new(connection, socket)),
            exporter,
            peer,
        })
    }

    fn send(&mut self, bytes: &[u8]) -> AppResult<()> {
        self.stream
            .write_all(bytes)
            .and_then(|()| self.stream.flush())
            .map_err(|_| unavailable())
    }

    fn read<const N: usize>(&mut self) -> AppResult<[u8; N]> {
        let mut buf = [0; N];
        self.stream
            .read_exact(&mut buf)
            .map_err(|_| unavailable())?;
        Ok(buf)
    }

    pub fn pair(&mut self, session: &Session, initiator: bool) -> AppResult<Pin> {
        if session.mode != Mode::Pair {
            return Err(unavailable());
        }
        // Commit to the initiator nonce before learning the responder nonce.
        // This binds the comparison to both contributions and to this TLS channel.
        let nonce = random::<32>()?;
        let (a, b) = if initiator {
            self.send(&commit(&self.exporter, &nonce))?;
            let b = self.read::<32>()?;
            self.send(&nonce)?;
            (nonce, b)
        } else {
            let commitment = self.read::<32>()?;
            self.send(&nonce)?;
            let a = self.read::<32>()?;
            if commitment != commit(&self.exporter, &a) {
                return Err(unavailable());
            }
            (a, nonce)
        };
        session.ask_confirmation(&comparison(&self.exporter, &a, &b))?;
        while !session.confirmed()? {
            thread::sleep(Duration::from_millis(50));
        }
        self.send(&[1])?;
        if self.read::<1>()? != [1] {
            return Err(unavailable());
        }
        Ok(self.peer)
    }

    pub fn transfer_key(&self) -> String {
        BASE64_URL_SAFE_NO_PAD.encode(
            Sha256::new()
                .chain_update(b"chobiyori/lan-handoff/file/v1")
                .chain_update(self.exporter)
                .finalize(),
        )
    }

    pub fn send_file(&mut self, mut file: File) -> AppResult<()> {
        let len = file.metadata().map_err(|_| unavailable())?.len();
        validate_size(len)?;
        self.send(&len.to_be_bytes())?;
        if io::copy(&mut (&mut file).take(len), &mut self.stream).map_err(|_| unavailable())? != len
        {
            return Err(unavailable());
        }
        self.send(b"done")?;
        if self.read::<1>()? != [1] {
            return Err(unavailable());
        }
        Ok(())
    }

    pub fn receive_file(&mut self, mut file: File) -> AppResult<()> {
        let len = u64::from_be_bytes(self.read()?);
        validate_size(len)?;
        if io::copy(&mut Read::by_ref(&mut self.stream).take(len), &mut file)
            .map_err(|_| unavailable())?
            != len
            || self.read::<4>()? != *b"done"
        {
            return Err(unavailable());
        }
        file.sync_all().map_err(|_| unavailable())
    }

    pub fn acknowledge(&mut self) {
        // A disconnect after applying cannot undo a successful local import.
        let _ = self.send(&[1]);
    }
}

fn validate_size(len: u64) -> AppResult<()> {
    if len == 0 || len > MAX_BYTES {
        return Err(AppError::new(ErrorCode::HandoffTooLarge));
    }
    Ok(())
}

pub fn random<const N: usize>() -> AppResult<[u8; N]> {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| unavailable())?;
    Ok(bytes)
}

fn commit(exporter: &[u8; 32], nonce: &[u8; 32]) -> [u8; 32] {
    Sha256::new()
        .chain_update(b"chobiyori/lan-handoff/commit/v1")
        .chain_update(exporter)
        .chain_update(nonce)
        .finalize()
        .into()
}

fn comparison(exporter: &[u8; 32], a: &[u8; 32], b: &[u8; 32]) -> String {
    let hash = Sha256::new()
        .chain_update(b"chobiyori/lan-handoff/compare/v1")
        .chain_update(exporter)
        .chain_update(a)
        .chain_update(b)
        .finalize();
    let number = u64::from_be_bytes(hash[..8].try_into().expect("SHA-256 has 32 bytes"));
    format!("{:06}", number % 1_000_000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handoff::{guard, Phase};
    use std::net::{Ipv4Addr, TcpListener};

    fn session(mode: Mode, key: Arc<rustls::sign::CertifiedKey>, pin: Option<Pin>) -> Arc<Session> {
        let mut session = Session::new(mode, key, pin).unwrap();
        session.deadline = std::time::Instant::now() + Duration::from_secs(5);
        Arc::new(session)
    }

    fn key() -> Arc<rustls::sign::CertifiedKey> {
        tls::key(tls::generate().unwrap()).unwrap()
    }

    fn confirm(session: &Session) -> String {
        let until = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let mut phase = guard(&session.phase);
            if let Phase::Compare { code } = &*phase {
                let code = code.clone();
                *phase = Phase::Confirmed;
                return code;
            }
            assert!(std::time::Instant::now() < until);
            drop(phase);
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn pairing_compares_the_same_six_digits_over_mutually_verified_tls() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let a = session(Mode::Pair, key(), None);
        let b = session(Mode::Pair, key(), None);
        thread::scope(|scope| {
            let a_thread = scope.spawn(|| {
                let mut wire = Wire::connect(TcpStream::connect(addr).unwrap(), a.clone()).unwrap();
                wire.pair(&a, true).unwrap()
            });
            let b_thread = scope.spawn(|| {
                let mut wire = Wire::accept(listener.accept().unwrap().0, b.clone()).unwrap();
                wire.pair(&b, false).unwrap()
            });
            let a_code = confirm(&a);
            assert_eq!(a_code.len(), 6);
            assert!(a_code.bytes().all(|digit| digit.is_ascii_digit()));
            assert_eq!(a_code, confirm(&b));
            assert_eq!(a_thread.join().unwrap(), b.own_pin());
            assert_eq!(b_thread.join().unwrap(), a.own_pin());
        });
    }

    #[test]
    fn transfer_requires_matching_pins_in_both_directions() {
        for (wrong_server, wrong_client) in [(false, false), (true, false), (false, true)] {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let addr = listener.local_addr().unwrap();
            let a = key();
            let b = key();
            let a_pin = if wrong_client {
                [1; 32]
            } else {
                tls::pin(a.cert[0].as_ref())
            };
            let b_pin = if wrong_server {
                [2; 32]
            } else {
                tls::pin(b.cert[0].as_ref())
            };
            let receiver = session(Mode::Receive, a, Some(b_pin));
            let sender = session(Mode::Send, b, Some(a_pin));
            thread::scope(|scope| {
                let server = scope.spawn(|| {
                    let mut wire = Wire::accept(listener.accept().unwrap().0, sender.clone())?;
                    wire.send(b"only after mutual authentication")
                });
                let authorized = Wire::connect(TcpStream::connect(addr).unwrap(), receiver.clone())
                    .and_then(|mut wire| wire.read::<32>())
                    .is_ok();
                assert_eq!(authorized, !wrong_client && !wrong_server);
                assert_eq!(server.join().unwrap().is_ok(), authorized);
            });
        }
    }

    #[test]
    fn transfer_needs_the_entire_file_and_end_marker() {
        let bytes = b"test snapshot";
        for (suffix, complete) in [(&b"done"[..], true), (&b""[..], false)] {
            let mut message = (bytes.len() as u64).to_be_bytes().to_vec();
            message.extend(bytes);
            message.extend(suffix);
            let mut wire = Wire {
                stream: Box::new(io::Cursor::new(message)),
                exporter: [0; 32],
                peer: [0; 32],
            };
            let file = tempfile::NamedTempFile::new().unwrap();
            assert_eq!(wire.receive_file(file.reopen().unwrap()).is_ok(), complete);
        }
    }

    #[test]
    fn transport_rejects_oversized_files_before_reading_them() {
        assert_eq!(
            validate_size(MAX_BYTES + 1).unwrap_err().code,
            ErrorCode::HandoffTooLarge
        );
        assert!(validate_size(MAX_BYTES).is_ok());
        assert!(validate_size(0).is_err());
    }
}
