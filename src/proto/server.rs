//! TCP listener for the LibreOffice protocol.
//!
//! The reference accepts connections through a listening socket with a queue
//! of one and reads each request with a single `recv(512)`. This listener keeps
//! both properties: the listening socket queue is set to 1, and one read
//! supplies the whole request. Each accepted connection is served on its own
//! short-lived thread so a client that connects and stalls cannot block the
//! next macro; the main session loop answers accepted requests through a
//! channel, so protocol handling never races the player.

use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use socket2::{Domain, Protocol, Socket, Type};

/// The reference reads at most 512 bytes of a request.
const MAX_REQUEST: usize = 512;
/// A client that connects but sends nothing must not wedge the session.
const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// The session loop polls every few milliseconds; this only catches shutdown.
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);
const ACCEPT_PAUSE: Duration = Duration::from_millis(5);

/// A request read from one connection.
pub struct Inbound {
    /// Decoded UTF-8 request bytes.
    pub request: String,
    reply: Sender<Option<Vec<u8>>>,
}

impl Inbound {
    /// Send the reply and close the connection. `None` closes without bytes.
    pub fn respond(self, reply: Option<Vec<u8>>) {
        let _ = self.reply.send(reply);
    }
}

/// A loopback listener that hands decoded requests to the session loop.
pub struct ProtocolServer {
    requests: Receiver<Inbound>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    local_addr: SocketAddr,
}

impl ProtocolServer {
    /// Bind the listener. The address must be loopback; anything else is an
    /// error so the session can warn and keep working without the protocol.
    pub fn bind(server: &str, port: u16) -> io::Result<Self> {
        let address = loopback_address(server, port)?;
        let socket = bind_loopback(address)?;
        let listener: TcpListener = socket.into();
        listener.set_nonblocking(true)?;
        let local_addr = listener.local_addr()?;

        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let (sender, requests) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("stenora-protocol".to_string())
            .spawn(move || accept_loop(listener, sender, stop_flag))?;

        Ok(Self {
            requests,
            stop,
            thread: Some(thread),
            local_addr,
        })
    }

    /// The address actually bound, useful in tests and logs.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Take the next accepted request, if any.
    pub fn try_recv(&self) -> Option<Inbound> {
        self.requests.try_recv().ok()
    }
}

impl Drop for ProtocolServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn loopback_address(server: &str, port: u16) -> io::Result<SocketAddr> {
    if let Ok(ip) = server.parse::<IpAddr>() {
        return if ip.is_loopback() {
            Ok(SocketAddr::new(ip, port))
        } else {
            Err(non_loopback(server))
        };
    }

    let addresses: Vec<SocketAddr> = (server, port).to_socket_addrs()?.collect();
    // The shipped macros use AF_INET sockets, so `localhost` must prefer
    // 127.0.0.1 over ::1 when both resolve.
    if let Some(address) = addresses
        .iter()
        .find(|address| address.ip().is_loopback() && address.is_ipv4())
    {
        return Ok(*address);
    }
    if let Some(address) = addresses.iter().find(|address| address.ip().is_loopback()) {
        return Ok(*address);
    }
    Err(non_loopback(server))
}

/// Bind with the reference's `SO_REUSEADDR` and queue size 1.
fn bind_loopback(address: SocketAddr) -> io::Result<Socket> {
    let domain = if address.is_ipv4() {
        Domain::IPV4
    } else {
        Domain::IPV6
    };
    let socket = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))?;
    socket.set_reuse_address(true)?;
    socket.bind(&address.into())?;
    socket.listen(1)?;
    Ok(socket)
}

fn non_loopback(server: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("protocol.server {server:?} does not resolve to a loopback address"),
    )
}

fn accept_loop(listener: TcpListener, sender: Sender<Inbound>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _peer)) => {
                let sender = sender.clone();
                // A client that connects and then stalls must not prevent the
                // next macro from being served.
                let _ = thread::Builder::new()
                    .name("stenora-protocol-client".to_string())
                    .spawn(move || serve_connection(stream, &sender));
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::sleep(ACCEPT_PAUSE),
            Err(_) => break,
        }
    }
}

fn serve_connection(mut stream: TcpStream, sender: &Sender<Inbound>) {
    if stream.set_read_timeout(Some(READ_TIMEOUT)).is_err() {
        return;
    }

    let mut buffer = [0u8; MAX_REQUEST];
    let read = match stream.read(&mut buffer) {
        Ok(0) | Err(_) => return,
        Ok(read) => read,
    };
    let Ok(request) = std::str::from_utf8(&buffer[..read]) else {
        // The reference raises in its reader thread and never runs the
        // handler. Stenora closes the connection (docs/protocol.md §13).
        return;
    };

    let (reply_sender, reply_receiver) = mpsc::channel();
    let inbound = Inbound {
        request: request.to_string(),
        reply: reply_sender,
    };
    if sender.send(inbound).is_err() {
        return;
    }

    if let Ok(Some(reply)) = reply_receiver.recv_timeout(REPLY_TIMEOUT) {
        let _ = stream.write_all(&reply);
        let _ = stream.shutdown(std::net::Shutdown::Write);
    }
}
