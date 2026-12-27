//! The socket for voice. On Linux many packets go in and out with one call into the system: these calls are most of
//! what passing on voice costs.

use std::net::SocketAddr;

use duskhope_protocol::voice::MAX_PACKET;
use socket2::{Domain, Protocol, Socket, Type};

/// Expedited forwarding: routers and Wi-Fi that care let voice go first.
const VOICE_CLASS: u32 = 0xb8;

/// So many packets are taken at once. More only wait in the system.
const TAKE: usize = 16;

pub fn bind(addr: SocketAddr, reuse_port: bool) -> std::io::Result<Socket> {
    let s = Socket::new(Domain::for_address(addr), Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    #[cfg(unix)]
    if reuse_port {
        s.set_reuse_port(true)?;
    }
    let _ = reuse_port;
    // Big kernel buffers absorb bursts without drops.
    let _ = s.set_recv_buffer_size(4 << 20);
    let _ = s.set_send_buffer_size(4 << 20);
    let _ = if addr.is_ipv4() { s.set_tos_v4(VOICE_CLASS) } else { set_class_v6(&s) };
    s.bind(&addr.into())?;
    Ok(s)
}

#[cfg(unix)]
fn set_class_v6(s: &Socket) -> std::io::Result<()> {
    // For those who come over IPv4 to an IPv6 socket.
    let _ = s.set_tos_v4(VOICE_CLASS);
    s.set_tclass_v6(VOICE_CLASS)
}

#[cfg(not(unix))]
fn set_class_v6(_: &Socket) -> std::io::Result<()> {
    Ok(())
}

/// Packets to be sent, in one piece of memory.
#[derive(Default)]
pub struct Outgoing {
    pub data: Vec<u8>,
    /// Where each ends, and where it goes.
    to: Vec<(usize, SocketAddr)>,
}

impl Outgoing {
    /// For one packet to each of many people.
    pub fn with_room() -> Self {
        Self { data: Vec::with_capacity(16 << 10), to: Vec::with_capacity(128) }
    }

    /// What was added to `data` since the last one goes there.
    pub fn end(&mut self, to: SocketAddr) {
        self.to.push((self.data.len(), to));
    }

    pub fn clear(&mut self) {
        self.data.clear();
        self.to.clear();
    }

    fn packets(&self) -> impl Iterator<Item = (std::ops::Range<usize>, SocketAddr)> + '_ {
        let mut start = 0;
        self.to.iter().map(move |&(end, to)| (std::mem::replace(&mut start, end)..end, to))
    }
}

#[cfg(target_os = "linux")]
pub use linux::Port;

#[cfg(target_os = "linux")]
mod linux {
    use std::{io::Error, mem::zeroed, os::fd::AsRawFd, ptr::null_mut};

    use socket2::{SockAddr, SockAddrStorage};

    use super::*;

    pub struct Port {
        socket: Socket,
        buffers: Box<[[u8; MAX_PACKET]; TAKE]>,
        from: Box<[SockAddrStorage; TAKE]>,
        /// Kept, so that there is no asking for memory while people talk.
        addresses: Vec<SockAddr>,
        parts: Vec<libc::iovec>,
        heads: Vec<libc::mmsghdr>,
    }

    // SAFETY: the pointers in `parts` and `heads` are written right before each use and mean nothing between.
    unsafe impl Send for Port {}

    impl Port {
        pub fn new(socket: Socket) -> Self {
            let from = Box::new(std::array::from_fn(|_| SockAddrStorage::zeroed()));
            Self { socket, buffers: Box::new([[0; MAX_PACKET]; TAKE]), from, addresses: Vec::with_capacity(128), parts: Vec::with_capacity(128), heads: Vec::with_capacity(128) }
        }

        /// Waits for a packet, and gives `each` that and those that wait behind it.
        pub fn receive(&mut self, mut each: impl FnMut(&mut [u8], SocketAddr)) -> std::io::Result<()> {
            self.parts.clear();
            self.heads.clear();
            self.parts.extend(self.buffers.iter_mut().map(|b| libc::iovec { iov_base: b.as_mut_ptr().cast(), iov_len: MAX_PACKET }));
            for (part, from) in self.parts.iter_mut().zip(self.from.iter_mut()) {
                // SAFETY: all zero is a valid empty header.
                let mut head: libc::mmsghdr = unsafe { zeroed() };
                head.msg_hdr.msg_name = std::ptr::from_mut(from).cast();
                head.msg_hdr.msg_namelen = from.size_of();
                head.msg_hdr.msg_iov = part;
                head.msg_hdr.msg_iovlen = 1;
                self.heads.push(head);
            }
            // SAFETY: every header points to a buffer and an address that belong to `self` and are as long as it says.
            let got = unsafe { libc::recvmmsg(self.socket.as_raw_fd(), self.heads.as_mut_ptr(), TAKE as _, libc::MSG_WAITFORONE as _, null_mut()) };
            if got < 0 {
                return Err(Error::last_os_error());
            }
            for i in 0..got as usize {
                let (len, size) = (self.heads[i].msg_len as usize, self.heads[i].msg_hdr.msg_namelen);
                let from = std::mem::replace(&mut self.from[i], SockAddrStorage::zeroed());
                // SAFETY: the system wrote an address of this size there.
                let from = unsafe { SockAddr::new(from, size) };
                if let Some(from) = from.as_socket() {
                    each(&mut self.buffers[i][..len.min(MAX_PACKET)], from);
                }
            }
            Ok(())
        }

        /// Sends all of it. Realtime: what does not fit into the buffer of the system is dropped, not queued.
        pub fn send(&mut self, out: &Outgoing) {
            self.parts.clear();
            self.heads.clear();
            self.addresses.clear();
            for (range, to) in out.packets() {
                let data = &out.data[range];
                self.parts.push(libc::iovec { iov_base: data.as_ptr().cast_mut().cast(), iov_len: data.len() });
                self.addresses.push(to.into());
            }
            // Only now, as the lists don't move any more.
            for (part, to) in self.parts.iter_mut().zip(&self.addresses) {
                // SAFETY: all zero is a valid empty header.
                let mut head: libc::mmsghdr = unsafe { zeroed() };
                head.msg_hdr.msg_name = to.as_ptr().cast_mut().cast();
                head.msg_hdr.msg_namelen = to.len();
                head.msg_hdr.msg_iov = part;
                head.msg_hdr.msg_iovlen = 1;
                self.heads.push(head);
            }
            let mut rest = &mut self.heads[..];
            while !rest.is_empty() {
                // SAFETY: every header points to data and an address that outlive the call, which only reads them.
                let sent = unsafe { libc::sendmmsg(self.socket.as_raw_fd(), rest.as_mut_ptr(), rest.len().min(1024) as _, libc::MSG_DONTWAIT as _) };
                let done = match sent {
                    // The first one failed. Unless there is no room, that is only about whoever it was for.
                    ..=0 if Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock => return,
                    ..=0 => 1,
                    n => n as usize,
                };
                rest = &mut rest[done..];
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub struct Port {
    socket: std::net::UdpSocket,
    buffer: [u8; MAX_PACKET],
}

#[cfg(not(target_os = "linux"))]
impl Port {
    pub fn new(socket: Socket) -> Self {
        Self { socket: socket.into(), buffer: [0; MAX_PACKET] }
    }

    /// Waits for a packet, and gives it to `each`.
    pub fn receive(&mut self, mut each: impl FnMut(&mut [u8], SocketAddr)) -> std::io::Result<()> {
        let _ = TAKE;
        let (n, from) = self.socket.recv_from(&mut self.buffer)?;
        each(&mut self.buffer[..n], from);
        Ok(())
    }

    pub fn send(&mut self, out: &Outgoing) {
        for (range, to) in out.packets() {
            let _ = self.socket.send_to(&out.data[range], to);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_go_out_and_come_in_whole() {
        let local = "127.0.0.1:0".parse().unwrap();
        let (mut a, b) = (Port::new(bind(local, false).unwrap()), bind(local, false).unwrap());
        let to = b.local_addr().unwrap().as_socket().unwrap();
        let mut b = Port::new(b);
        let mut out = Outgoing::default();
        for round in 0..3u8 {
            out.clear();
            for i in 0..50u8 {
                out.data.extend(std::iter::repeat_n(i + round, usize::from(i) + 1));
                // One that can't be reached holds up nobody.
                out.end(if i == 7 { "255.255.255.255:9".parse().unwrap() } else { to });
            }
            a.send(&out);
            let mut got = Vec::new();
            while got.len() < 49 {
                b.receive(|p, _| got.push(p.to_vec())).unwrap();
            }
            let want: Vec<Vec<u8>> = (0..50u8).filter(|i| *i != 7).map(|i| vec![i + round; usize::from(i) + 1]).collect();
            assert_eq!(got, want);
        }
    }
}
