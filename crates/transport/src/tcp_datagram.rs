//! Datagram-over-TCP adapter for QUIC on the ADB loopback tunnel.
//!
//! `adb forward`/`adb reverse` only forward TCP streams, while QUIC needs
//! a datagram socket. Each direction of the TCP stream carries
//! `u32 BE length | datagram bytes` frames; this module implements
//! [`quinn::AsyncUdpSocket`] on top of that stream so `quinn` and TLS run
//! unchanged. On real UDP links (LAN / future USB transports) the
//! endpoints use a normal UDP socket instead.
//!
//! Framing is a thin transport shim: packets stay QUIC-encrypted, and the
//! tunnel is intended for a single point-to-point peer (the ADB link).
//! Bounded queues propagate backpressure to quinn (and thus to the frame
//! sender) instead of buffering frames in memory.

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, IoSliceMut};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use quinn::udp::{RecvMeta, Transmit};
use quinn::{AsyncUdpSocket, UdpPoller};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

/// Maximum datagram payload accepted from or written to the tunnel.
const MAX_DATAGRAM: usize = 65_535;
/// Maximum queued datagrams per direction. Each QUIC packet is ~1.2 KB,
/// so ~512 packets ≈ 600 KB; when full, quinn's `try_send` gets
/// `WouldBlock` and its congestion control waits for TCP drain.
const QUEUE_CAP: usize = 512;

/// Synthetic address the host side uses for its tunnel socket.
pub fn server_local_addr() -> SocketAddr {
    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 47000))
}

/// Synthetic address the phone side uses for its tunnel socket.
pub fn client_local_addr() -> SocketAddr {
    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 47001))
}

fn closed_err() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, "tcp tunnel closed")
}

struct OutState {
    queue: VecDeque<Vec<u8>>,
    waiters: Vec<Waker>,
    closed: bool,
}

struct InState {
    queue: VecDeque<Vec<u8>>,
    waiters: Vec<Waker>,
    closed: bool,
}

struct Shared {
    out: Mutex<OutState>,
    incoming: Mutex<InState>,
    out_notify: Notify,
    in_space: Notify,
    closed: AtomicBool,
    closed_waiters: Mutex<Vec<Waker>>,
    bytes_tx: AtomicU64,
    bytes_rx: AtomicU64,
}

impl Shared {
    fn new() -> Self {
        Self {
            out: Mutex::new(OutState {
                queue: VecDeque::new(),
                waiters: Vec::new(),
                closed: false,
            }),
            incoming: Mutex::new(InState {
                queue: VecDeque::new(),
                waiters: Vec::new(),
                closed: false,
            }),
            out_notify: Notify::new(),
            in_space: Notify::new(),
            closed: AtomicBool::new(false),
            closed_waiters: Mutex::new(Vec::new()),
            bytes_tx: AtomicU64::new(0),
            bytes_rx: AtomicU64::new(0),
        }
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// Mark the tunnel closed and wake every waiter. Idempotent.
    fn close(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let out_waiters = {
            let mut st = self.out.lock().unwrap();
            st.closed = true;
            std::mem::take(&mut st.waiters)
        };
        let in_waiters = {
            let mut st = self.incoming.lock().unwrap();
            st.closed = true;
            std::mem::take(&mut st.waiters)
        };
        let closed_waiters = std::mem::take(&mut *self.closed_waiters.lock().unwrap());
        for w in out_waiters
            .into_iter()
            .chain(in_waiters)
            .chain(closed_waiters)
        {
            w.wake();
        }
        self.out_notify.notify_one();
    }

    async fn push_incoming(&self, data: Vec<u8>) {
        loop {
            {
                let mut st = self.incoming.lock().unwrap();
                if st.closed {
                    return;
                }
                if st.queue.len() < QUEUE_CAP {
                    st.queue.push_back(data);
                    let waiters = std::mem::take(&mut st.waiters);
                    drop(st);
                    for w in waiters {
                        w.wake();
                    }
                    return;
                }
            }
            // `notify_one` stores a permit when nobody is waiting, so a pop
            // between the check above and this await cannot be lost.
            self.in_space.notified().await;
        }
    }
}

/// A `quinn::AsyncUdpSocket` backed by a single TCP stream.
pub struct TcpDatagramSocket {
    shared: Arc<Shared>,
    local: SocketAddr,
    peer: SocketAddr,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl fmt::Debug for Shared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shared")
            .field("closed", &self.is_closed())
            .field("bytes_tx", &self.bytes_tx.load(Ordering::Relaxed))
            .field("bytes_rx", &self.bytes_rx.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl TcpDatagramSocket {
    /// Wrap an established TCP stream. `local`/`peer` are synthetic
    /// addresses quinn associates with this single point-to-point peer.
    pub fn new(stream: TcpStream, local: SocketAddr, peer: SocketAddr) -> io::Result<Arc<Self>> {
        stream.set_nodelay(true)?;
        let (mut reader, mut writer) = stream.into_split();
        let shared = Arc::new(Shared::new());
        let socket = Arc::new(Self {
            shared: shared.clone(),
            local,
            peer,
            tasks: Mutex::new(Vec::new()),
        });

        let reader_shared = shared.clone();
        let reader_task = tokio::spawn(async move {
            let _ = read_loop(&mut reader, &reader_shared).await;
            reader_shared.close();
        });
        let writer_shared = shared.clone();
        let writer_task = tokio::spawn(async move {
            let _ = write_loop(&mut writer, &writer_shared).await;
            writer_shared.close();
        });
        socket
            .tasks
            .lock()
            .unwrap()
            .extend([reader_task, writer_task]);
        Ok(socket)
    }

    /// Raw bytes written into the TCP tunnel (framing included).
    pub fn bytes_tx(&self) -> u64 {
        self.shared.bytes_tx.load(Ordering::Relaxed)
    }

    /// Raw bytes read from the TCP tunnel (framing included).
    pub fn bytes_rx(&self) -> u64 {
        self.shared.bytes_rx.load(Ordering::Relaxed)
    }

    /// True once either direction of the tunnel hit EOF or an error.
    pub fn is_closed(&self) -> bool {
        self.shared.is_closed()
    }

    /// Resolves when the tunnel closes (peer closed, error, or dropped).
    pub async fn wait_closed(&self) {
        std::future::poll_fn(|cx| {
            if self.shared.is_closed() {
                return Poll::Ready(());
            }
            self.shared
                .closed_waiters
                .lock()
                .unwrap()
                .push(cx.waker().clone());
            if self.shared.is_closed() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await
    }
}

impl Drop for TcpDatagramSocket {
    fn drop(&mut self) {
        self.shared.close();
        let tasks = std::mem::take(&mut *self.tasks.lock().unwrap());
        for task in tasks {
            task.abort();
        }
    }
}

impl fmt::Debug for TcpDatagramSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TcpDatagramSocket")
            .field("local", &self.local)
            .field("peer", &self.peer)
            .field("closed", &self.is_closed())
            .finish_non_exhaustive()
    }
}

async fn read_loop(reader: &mut OwnedReadHalf, shared: &Arc<Shared>) -> io::Result<()> {
    loop {
        let mut len_buf = [0u8; 4];
        match reader.read_exact(&mut len_buf).await {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e),
        }
        let len = u32::from_be_bytes(len_buf) as usize;
        if len == 0 || len > MAX_DATAGRAM {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "bad tunnel frame length",
            ));
        }
        let mut buf = vec![0u8; len];
        reader.read_exact(&mut buf).await?;
        shared
            .bytes_rx
            .fetch_add((4 + len) as u64, Ordering::Relaxed);
        shared.push_incoming(buf).await;
    }
}

async fn write_loop(writer: &mut OwnedWriteHalf, shared: &Arc<Shared>) -> io::Result<()> {
    loop {
        let next = {
            let mut st = shared.out.lock().unwrap();
            if let Some(data) = st.queue.pop_front() {
                let waiters = std::mem::take(&mut st.waiters);
                drop(st);
                for w in waiters {
                    w.wake();
                }
                Some(data)
            } else if st.closed || shared.is_closed() {
                return Ok(());
            } else {
                None
            }
        };
        match next {
            Some(data) => {
                writer.write_all(&(data.len() as u32).to_be_bytes()).await?;
                writer.write_all(&data).await?;
                shared
                    .bytes_tx
                    .fetch_add((4 + data.len()) as u64, Ordering::Relaxed);
            }
            None => shared.out_notify.notified().await,
        }
    }
}

impl AsyncUdpSocket for TcpDatagramSocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        Box::pin(TcpUdpPoller { socket: self })
    }

    fn try_send(&self, transmit: &Transmit) -> io::Result<()> {
        if self.shared.is_closed() {
            return Err(closed_err());
        }
        let data = transmit.contents;
        if data.len() > MAX_DATAGRAM {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "datagram larger than tunnel frame limit",
            ));
        }
        let mut st = self.shared.out.lock().unwrap();
        if st.closed {
            return Err(closed_err());
        }
        if st.queue.len() >= QUEUE_CAP {
            return Err(io::Error::from(io::ErrorKind::WouldBlock));
        }
        st.queue.push_back(data.to_vec());
        drop(st);
        self.shared.out_notify.notify_one();
        Ok(())
    }

    fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        if bufs.is_empty() || meta.is_empty() {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "no receive buffers",
            )));
        }
        let mut st = self.shared.incoming.lock().unwrap();
        if let Some(data) = st.queue.pop_front() {
            let len = data.len();
            if len > bufs[0].len() {
                drop(st);
                self.shared.in_space.notify_one();
                return Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "receive buffer smaller than tunnel datagram",
                )));
            }
            bufs[0][..len].copy_from_slice(&data);
            drop(st);
            self.shared.in_space.notify_one();
            meta[0] = RecvMeta {
                addr: self.peer,
                dst_ip: None,
                len,
                stride: len,
                ecn: None,
            };
            Poll::Ready(Ok(1))
        } else if st.closed || self.shared.is_closed() {
            Poll::Ready(Err(closed_err()))
        } else {
            st.waiters.push(cx.waker().clone());
            Poll::Pending
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        if self.shared.is_closed() {
            return Err(closed_err());
        }
        Ok(self.local)
    }
}

struct TcpUdpPoller {
    socket: Arc<TcpDatagramSocket>,
}

impl fmt::Debug for TcpUdpPoller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TcpUdpPoller").finish_non_exhaustive()
    }
}

impl UdpPoller for TcpUdpPoller {
    fn poll_writable(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let shared = &self.socket.shared;
        if shared.is_closed() {
            return Poll::Ready(Err(closed_err()));
        }
        let mut st = shared.out.lock().unwrap();
        if st.closed {
            return Poll::Ready(Err(closed_err()));
        }
        if st.queue.len() < QUEUE_CAP {
            return Poll::Ready(Ok(()));
        }
        st.waiters.push(cx.waker().clone());
        Poll::Pending
    }
}
