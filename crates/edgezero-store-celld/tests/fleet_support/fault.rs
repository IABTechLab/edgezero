//! Observe one acknowledged-reply fault at a time on B's internal tunnel.
use std::net::SocketAddr;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use tokio::io::{self, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, sleep_until};

pub(super) enum Hold {
    None,
    Second,
    Until(Instant),
}

struct Fault {
    marker: Vec<u8>,
    drop_first_reply: bool,
    hold: Hold,
    deliveries: usize,
    dropped_after_reply: bool,
    release: Option<oneshot::Sender<()>>,
}

type State = Arc<Mutex<Option<Fault>>>;

pub(super) struct FaultProxy {
    address: SocketAddr,
    state: State,
    task: JoinHandle<()>,
}

impl FaultProxy {
    pub(super) async fn start(target: SocketAddr) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let state = State::default();
        let shared = Arc::clone(&state);
        let task = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    _ = connections.join_next(), if !connections.is_empty() => {},
                    accepted = listener.accept() => {
                        let Ok((client, _)) = accepted else { break };
                        connections.spawn(relay(client, target, Arc::clone(&shared)));
                    }
                }
            }
        });
        Ok(Self {
            address,
            state,
            task,
        })
    }

    pub(super) fn address(&self) -> SocketAddr {
        self.address
    }

    pub(super) fn arm(&self, marker: &str, drop_first_reply: bool, hold: Hold) {
        assert_ne!(marker, "", "fault marker must not be empty");
        *self.state.lock().unwrap() = Some(Fault {
            marker: marker.as_bytes().to_vec(),
            drop_first_reply,
            hold,
            deliveries: 0,
            dropped_after_reply: false,
            release: None,
        });
    }

    pub(super) fn observations(&self) -> (usize, bool, bool) {
        let state = self.state.lock().unwrap();
        let fault = state.as_ref().unwrap();
        (
            fault.deliveries,
            fault.dropped_after_reply,
            fault.release.is_some(),
        )
    }

    pub(super) fn release(&self) {
        self.state
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .release
            .take()
            .unwrap()
            .send(())
            .expect("held tunnel remains connected");
    }

    pub(super) async fn close(&mut self) {
        self.task.abort();
        let _stopped = (&mut self.task).await;
    }
}

impl Drop for FaultProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

enum Gate {
    Pass,
    Held(oneshot::Receiver<()>),
    Until(Instant),
}

/// Retain only a trailing prefix of an armed marker, so TCP segmentation can't
/// hide the marker. Once it matches, hold before delivering its final bytes.
fn inspect(state: &State, bytes: &[u8], drop_reply: &AtomicBool) -> (usize, Gate) {
    let mut active = state.lock().unwrap();
    let Some(fault) = active.as_mut() else {
        return (bytes.len(), Gate::Pass);
    };
    if bytes
        .windows(fault.marker.len())
        .any(|part| part == fault.marker)
    {
        fault.deliveries += 1;
        if fault.deliveries == 1 && fault.drop_first_reply {
            drop_reply.store(true, Ordering::Release);
        }
        let gate = match fault.hold {
            Hold::Second if fault.deliveries == 2 => {
                let (send, receive) = oneshot::channel();
                fault.release = Some(send);
                Gate::Held(receive)
            }
            Hold::Until(when) => Gate::Until(when),
            Hold::None | Hold::Second => Gate::Pass,
        };
        return (bytes.len(), gate);
    }
    let prefix = (1..fault.marker.len().min(bytes.len() + 1))
        .rev()
        .find(|length| bytes.ends_with(&fault.marker[..*length]))
        .unwrap_or_default();
    (bytes.len() - prefix, Gate::Pass)
}

async fn relay(mut client: TcpStream, target: SocketAddr, state: State) -> io::Result<()> {
    let mut upstream = TcpStream::connect(target).await?;
    let (mut from_client, mut to_client) = client.split();
    let (mut from_target, mut to_target) = upstream.split();
    let drop_reply = AtomicBool::new(false);
    let forward = async {
        let mut buf = [0; 8192];
        let mut pending = Vec::new();
        loop {
            let count = from_client.read(&mut buf).await?;
            if count == 0 {
                to_target.write_all(&pending).await?;
                return to_target.shutdown().await;
            }
            pending.extend_from_slice(&buf[..count]);
            let (send, gate) = inspect(&state, &pending, &drop_reply);
            match gate {
                Gate::Pass => {}
                Gate::Held(released) => {
                    if released.await.is_err() {
                        return Ok(());
                    }
                }
                Gate::Until(when) => sleep_until(when).await,
            }
            to_target.write_all(&pending[..send]).await?;
            pending.drain(..send);
        }
    };
    let reply = async {
        let mut bytes = [0; 8192];
        loop {
            let count = from_target.read(&mut bytes).await?;
            if count == 0 {
                return to_client.shutdown().await;
            }
            if drop_reply.load(Ordering::Acquire) {
                if let Some(fault) = state.lock().unwrap().as_mut() {
                    fault.dropped_after_reply = true;
                }
                return Ok(());
            }
            to_client.write_all(&bytes[..count]).await?;
        }
    };
    tokio::pin!(reply);
    tokio::select! {
        sent = forward => { sent?; reply.await }
        received = &mut reply => received,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::timeout;
    const WAIT: Duration = Duration::from_secs(4);

    #[tokio::test]
    async fn split_marker_drops_only_a_real_reply_and_holds_the_second_delivery() {
        timeout(WAIT, async {
            let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut proxy = FaultProxy::start(backend.local_addr().unwrap())
                .await
                .unwrap();
            proxy.arm("marker", true, Hold::Second);
            let mut first = TcpStream::connect(proxy.address()).await.unwrap();
            let (mut target, _) = backend.accept().await.unwrap();
            first.write_all(b"a mar").await.unwrap();
            let mut visible = [0; 2];
            target.read_exact(&mut visible).await.unwrap();
            assert_eq!(&visible, b"a ");
            first.write_all(b"ker").await.unwrap();
            let mut matched = [0; 6];
            target.read_exact(&mut matched).await.unwrap();
            assert_eq!(&matched, b"marker");
            assert_eq!(proxy.observations(), (1, false, false));
            let _no_reply = timeout(Duration::from_millis(50), first.read(&mut [0]))
                .await
                .expect_err("first reply must wait for B");
            target.write_all(b"ack").await.unwrap();
            assert_eq!(first.read(&mut [0]).await.unwrap(), 0);
            assert_eq!(proxy.observations(), (1, true, false));

            let mut retry = TcpStream::connect(proxy.address()).await.unwrap();
            let (mut retry_target, _) = backend.accept().await.unwrap();
            retry.write_all(b"marker").await.unwrap();
            let _held = timeout(Duration::from_millis(50), retry_target.read(&mut [0]))
                .await
                .expect_err("retry must remain held");
            assert_eq!(proxy.observations(), (2, true, true));
            proxy.release();
            retry_target.read_exact(&mut matched).await.unwrap();
            assert_eq!(&matched, b"marker");
            retry_target.write_all(b"ack").await.unwrap();
            let mut ack = [0; 3];
            retry.read_exact(&mut ack).await.unwrap();
            assert_eq!(&ack, b"ack");
            proxy.close().await;
            assert_eq!(retry_target.read(&mut [0]).await.unwrap(), 0);
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn delay_holds_delivery_until_shared_deadline() {
        timeout(WAIT, async {
            let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let proxy = FaultProxy::start(backend.local_addr().unwrap())
                .await
                .unwrap();
            let until = Instant::now() + Duration::from_millis(100);
            proxy.arm("marker", false, Hold::Until(until));
            let mut client = TcpStream::connect(proxy.address()).await.unwrap();
            let (mut target, _) = backend.accept().await.unwrap();
            client.write_all(b"marker").await.unwrap();
            let mut matched = [0; 6];
            target.read_exact(&mut matched).await.unwrap();
            assert_eq!(&matched, b"marker");
            assert!(Instant::now() >= until);
        })
        .await
        .unwrap();
    }
}
