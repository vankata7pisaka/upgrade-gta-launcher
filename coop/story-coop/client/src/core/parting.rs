//! B92 clean leave: a Bye the DLL can still send when the process ends.
//!
//! larp ends the process without unloading mods, so the net thread never gets to say Bye and the
//! others keep our frozen body until the server's 10 s timeout. While joined, the net thread keeps
//! a ready-made Bye here (`ClientLink::parting_bye`, numbered ahead so it stays valid) next to a
//! second handle on its socket. `DllMain(DLL_PROCESS_DETACH)` calls [`send`]: on `ExitProcess`
//! every other thread is already gone and ws2_32 detaches after us (we import it), so one
//! `sendto` still goes out. If larp kills itself with `TerminateProcess`, no DLL code runs and the
//! server's timeout covers it, as before.
//!
//! Everything here is best effort and never waits: [`send`] uses `try_lock`, because a thread that
//! was killed while holding the lock would otherwise hang the exit.

use std::net::{SocketAddr, UdpSocket};
use std::sync::Mutex;

use revived_net::proto::Packet;

struct Armed {
    sock: UdpSocket,
    to: SocketAddr,
    bytes: Vec<u8>,
}

static PARTING: Mutex<Option<Armed>> = Mutex::new(None);

/// Keeps `bye` ready to send to `to` through `sock`. Called by the net thread while joined.
pub fn arm(sock: UdpSocket, to: SocketAddr, bye: &Packet) {
    let Ok(bytes) = bye.encode() else { return };
    if let Ok(mut g) = PARTING.lock() {
        *g = Some(Armed { sock, to, bytes });
    }
}

/// Refreshes the ready Bye (same socket and server). Returns false if nothing is armed.
pub fn refresh(bye: &Packet) -> bool {
    let Ok(bytes) = bye.encode() else { return false };
    match PARTING.lock() {
        Ok(mut g) => match g.as_mut() {
            Some(a) => {
                a.bytes = bytes;
                true
            }
            None => false,
        },
        Err(_) => false,
    }
}

/// Forgets the ready Bye: the link said Bye itself or closed.
pub fn disarm() {
    if let Ok(mut g) = PARTING.lock() {
        *g = None;
    }
}

/// True while a Bye is ready.
pub fn is_armed() -> bool {
    PARTING.lock().map(|g| g.is_some()).unwrap_or(false)
}

/// Sends the ready Bye once, if one is armed and the lock is free. Never blocks.
pub fn send() -> bool {
    let Ok(mut g) = PARTING.try_lock() else { return false };
    match g.take() {
        Some(a) => a.sock.send_to(&a.bytes, a.to).is_ok(),
        None => false,
    }
}

#[cfg(test)]
pub(crate) static TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use revived_net::proto::Message;
    use revived_net::raw;

    #[test]
    fn sends_once_and_only_when_armed() {
        let _l = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        disarm();
        assert!(!send(), "nothing armed");
        let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
        let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
        arm(tx, rx.local_addr().unwrap(), &raw(Message::Bye { reason: 0 }));
        assert!(refresh(&raw(Message::Bye { reason: 7 })));
        assert!(send());
        assert!(!send(), "only once");
        let mut buf = [0u8; 64];
        let (n, _) = rx.recv_from(&mut buf).unwrap();
        assert_eq!(Packet::decode(&buf[..n]).unwrap().msg, Message::Bye { reason: 7 });
        assert!(!refresh(&raw(Message::Bye { reason: 0 })), "refresh doesn't re-arm");
    }

    #[test]
    fn a_held_lock_skips_instead_of_waiting() {
        let _l = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
        arm(UdpSocket::bind("127.0.0.1:0").unwrap(), rx.local_addr().unwrap(), &raw(Message::Bye { reason: 0 }));
        let held = PARTING.lock().unwrap();
        assert!(!send());
        drop(held);
        assert!(send());
    }
}
