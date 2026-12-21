//! Thin non-blocking UDP socket that speaks `Packet`s and drops anything that isn't one.

use std::io;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};

use revived_proto::{Packet, MAX_PACKET};

/// Windows' WSAEMSGSIZE.
const TOO_LONG: i32 = 10040;

pub struct Socket {
    inner: UdpSocket,
    buf: Box<[u8; MAX_PACKET + 1]>,
    /// Datagrams dropped because they weren't valid packets of our `PROTO`.
    pub rejected: u64,
    /// A139: status queries (`info::query`) waiting for an answer: (nonce, from). At most 64 kept; a client
    /// socket never answers them (the server drains them).
    pub queries: Vec<(u32, SocketAddr)>,
}

impl Socket {
    pub fn bind(addr: impl ToSocketAddrs) -> io::Result<Self> {
        let inner = UdpSocket::bind(addr)?;
        inner.set_nonblocking(true)?;
        Ok(Self { inner, buf: Box::new([0; MAX_PACKET + 1]), rejected: 0, queries: Vec::new() })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.inner.local_addr()
    }

    /// A second handle on the same OS socket (same local port), e.g. for a send from another
    /// thread or from `DllMain` after this one's thread is gone.
    pub fn try_clone_std(&self) -> io::Result<UdpSocket> {
        self.inner.try_clone()
    }

    pub fn send(&self, p: &Packet, to: SocketAddr) -> io::Result<usize> {
        let bytes = p.encode().map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        self.inner.send_to(&bytes, to)
    }

    /// A139: a raw datagram (a status answer).
    pub fn send_raw(&self, bytes: &[u8], to: SocketAddr) -> io::Result<usize> {
        self.inner.send_to(bytes, to)
    }

    /// The next valid packet, or `None` when nothing is waiting. Invalid datagrams are counted
    /// in `rejected` and skipped.
    pub fn recv(&mut self) -> io::Result<Option<(Packet, SocketAddr)>> {
        loop {
            match self.inner.recv_from(&mut self.buf[..]) {
                Ok((n, from)) => match Packet::decode(&self.buf[..n]) {
                    Ok(p) => return Ok(Some((p, from))),
                    Err(_) => match revived_proto::info::parse_query(&self.buf[..n]) {
                        Some(nonce) => {
                            if self.queries.len() >= 64 {
                                self.queries.remove(0);
                            }
                            self.queries.push((nonce, from));
                        }
                        None => self.rejected += 1,
                    },
                },
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                // Windows reports an ICMP port-unreachable from an earlier send as a recv error.
                Err(e) if e.kind() == io::ErrorKind::ConnectionReset => continue,
                // A datagram longer than any of ours, which Windows reports instead of cutting it.
                Err(e) if e.raw_os_error() == Some(TOO_LONG) => self.rejected += 1,
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use revived_proto::{Header, Message};

    #[test]
    fn loopback_round_trip_and_garbage_is_skipped() {
        let a = Socket::bind("127.0.0.1:0").unwrap();
        let mut b = Socket::bind("127.0.0.1:0").unwrap();
        let to = b.local_addr().unwrap();
        a.inner.send_to(b"not a packet", to).unwrap();
        a.inner.send_to(&[7; 3 * MAX_PACKET], to).unwrap();
        let p = Packet { header: Header { seq: 7, ..Default::default() }, events: vec![], msg: Message::Ping { t0: 5 } };
        a.send(&p, to).unwrap();
        let mut got = None;
        for _ in 0..200 {
            if let Some((q, _)) = b.recv().unwrap() {
                got = Some(q);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(got, Some(p));
        assert_eq!(b.rejected, 2);
    }
}
