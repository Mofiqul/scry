//! A host's link (client-server.md 6A): its current connection, the heartbeat that notices a
//! connection gone quiet, and the reconnecting with backoff that replaces one that's gone. It also
//! keeps what the client holds across connections: the terminals and unsaved text waiting for a
//! project tab to pick them up.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use scry_proto::{Request, TerminalInfo};

use crate::connection::Connection;

/// How often the heartbeat pings, and how long a connection may stay silent before it's closed.
pub const HEARTBEAT: Duration = Duration::from_secs(10);
pub const SILENCE_LIMIT: Duration = Duration::from_secs(30);
/// Reconnect attempts start after this and double up to `MAX_BACKOFF`.
const FIRST_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(30);

type Connect = Box<dyn Fn() -> Result<Arc<Connection>, String> + Send + Sync>;

#[derive(Clone, Debug, PartialEq)]
pub enum LinkState {
    Connected,
    /// Lost; trying again (`attempt` from 1), with the last error.
    Reconnecting { attempt: u32, error: String },
    /// Told to stop (Quit Server): no more reconnecting.
    Stopped,
}

pub struct Link {
    connect: Connect,
    current: Mutex<Arc<Connection>>,
    state: Mutex<LinkState>,
    /// Bumped by every new connection.
    generation: AtomicU64,
    subscribers: Mutex<Vec<UnboundedSender<()>>>,
    stopped: AtomicBool,
    heartbeat: Duration,
    silence_limit: Duration,
    restored_terminals: Mutex<Vec<TerminalInfo>>,
    restored_buffers: Mutex<HashMap<PathBuf, String>>,
}

impl Link {
    /// A link over a connection just made; `connect` makes the next one after it's lost.
    pub fn new(connection: Arc<Connection>, connect: impl Fn() -> Result<Arc<Connection>, String> + Send + Sync + 'static) -> Arc<Link> {
        Self::with_timing(connection, connect, HEARTBEAT, SILENCE_LIMIT)
    }

    /// With the heartbeat's timing given (tests use short ones).
    pub fn with_timing(
        connection: Arc<Connection>,
        connect: impl Fn() -> Result<Arc<Connection>, String> + Send + Sync + 'static,
        heartbeat: Duration,
        silence_limit: Duration,
    ) -> Arc<Link> {
        let welcome = &connection.welcome;
        let link = Arc::new(Link {
            connect: Box::new(connect),
            // An agent's terminals show in its thread, not as tabs (4.9).
            restored_terminals: Mutex::new(welcome.terminals.iter().filter(|t| t.thread.is_none()).cloned().collect()),
            restored_buffers: Mutex::new(welcome.buffers.iter().map(|b| (b.path.clone(), b.text.clone())).collect()),
            current: Mutex::new(connection.clone()),
            state: Mutex::new(LinkState::Connected),
            generation: AtomicU64::new(1),
            subscribers: Mutex::default(),
            stopped: AtomicBool::new(false),
            heartbeat,
            silence_limit,
        });
        link.watch(&connection);
        let weak = Arc::downgrade(&link);
        let _ = std::thread::Builder::new().name("scry-heartbeat".into()).spawn(move || heartbeat_loop(weak));
        link
    }

    /// The connection to use now (it may be closed while reconnecting: requests then fail at once).
    pub fn connection(&self) -> Arc<Connection> {
        self.current.lock().unwrap().clone()
    }

    pub fn state(&self) -> LinkState {
        self.state.lock().unwrap().clone()
    }

    pub fn is_connected(&self) -> bool {
        self.state() == LinkState::Connected
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    /// Hears every change: lost, each failed attempt, back.
    pub fn subscribe(&self) -> UnboundedReceiver<()> {
        let (tx, rx) = unbounded();
        self.subscribers.lock().unwrap().push(tx);
        rx
    }

    /// No more reconnecting (Quit Server is about to stop the daemon).
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        self.set_state(LinkState::Stopped);
    }

    fn set_state(&self, state: LinkState) {
        *self.state.lock().unwrap() = state;
        self.subscribers.lock().unwrap().retain(|tx| tx.unbounded_send(()).is_ok());
    }

    /// When `connection` ends, reconnect.
    fn watch(self: &Arc<Self>, connection: &Connection) {
        let weak = Arc::downgrade(self);
        connection.on_closed(move |error| {
            if let Some(link) = weak.upgrade() {
                link.lost(error);
            }
        });
    }

    fn lost(self: Arc<Self>, error: String) {
        if self.stopped.load(Ordering::Relaxed) {
            return;
        }
        self.set_state(LinkState::Reconnecting { attempt: 1, error });
        let _ = std::thread::Builder::new().name("scry-reconnect".into()).spawn(move || {
            let mut backoff = FIRST_BACKOFF;
            let mut attempt = 1;
            loop {
                std::thread::sleep(backoff);
                if self.stopped.load(Ordering::Relaxed) {
                    return;
                }
                match (self.connect)() {
                    Ok(connection) => {
                        self.install(connection);
                        return;
                    }
                    Err(error) => {
                        attempt += 1;
                        self.set_state(LinkState::Reconnecting { attempt, error });
                        backoff = (backoff * 2).min(MAX_BACKOFF);
                    }
                }
            }
        });
    }

    fn install(self: &Arc<Self>, connection: Arc<Connection>) {
        // Terminals waiting to be picked up that the server no longer has are gone.
        let running: Vec<u64> = connection.welcome.terminals.iter().map(|t| t.id).collect();
        self.restored_terminals.lock().unwrap().retain(|t| running.contains(&t.id));
        *self.current.lock().unwrap() = connection.clone();
        self.generation.fetch_add(1, Ordering::Relaxed);
        self.watch(&connection);
        self.set_state(LinkState::Connected);
    }

    // MARK: Waiting for a project tab (4.6, 4.7, 5.2)

    /// The unsaved text kept for `path`, once.
    pub fn take_buffer(&self, path: &Path) -> Option<String> {
        self.restored_buffers.lock().unwrap().remove(path)
    }

    /// The terminals waiting in `root`, oldest first, once.
    pub fn take_terminals(&self, root: &Path) -> Vec<u64> {
        let mut terminals = self.restored_terminals.lock().unwrap();
        let (taken, kept) = terminals.drain(..).partition::<Vec<_>, _>(|t| t.root == root);
        *terminals = kept;
        taken.into_iter().map(|t| t.id).collect()
    }

    /// A project tab detached: its terminals and unsaved text wait for the folder to reopen.
    pub fn keep_for_later(&self, root: &Path, terminals: Vec<u64>, buffers: Vec<(PathBuf, String)>) {
        self.restored_terminals.lock().unwrap().extend(terminals.into_iter().map(|id| TerminalInfo { id, root: root.to_path_buf(), thread: None }));
        self.restored_buffers.lock().unwrap().extend(buffers);
    }
}

/// Pings the current connection; one that has said nothing for too long is closed, which starts
/// a reconnect (6A.2). Ends with the link.
fn heartbeat_loop(link: Weak<Link>) {
    loop {
        let Some(period) = link.upgrade().map(|l| l.heartbeat) else { return };
        std::thread::sleep(period);
        let Some(link) = link.upgrade() else { return };
        if link.stopped.load(Ordering::Relaxed) {
            return;
        }
        let connection = link.connection();
        if connection.is_closed() {
            continue;
        }
        if connection.silent_for() > link.silence_limit {
            connection.close();
        } else {
            connection.notify(Request::Ping);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;
    use std::time::Instant;

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn reconnects_after_the_connection_drops() {
        let server = scry_server::Server::new(None);
        let link = crate::backend::test_link(&server);
        let changes = link.subscribe();
        let first = link.connection();
        first.close();
        wait_until("the reconnect", || link.generation() == 2 && link.is_connected());
        assert!(!Arc::ptr_eq(&first, &link.connection()));
        assert!(link.connection().request_blocking(Request::Ping).is_ok());
        let mut changes = changes;
        assert!(changes.try_recv().is_ok(), "subscribers heard about it");
    }

    #[test]
    fn keeps_trying_with_the_last_error_then_stops_when_told() {
        let server = scry_server::Server::new(None);
        let attempts = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counted = attempts.clone();
        let link = Link::new(crate::backend::test_connection(&server), move || {
            counted.fetch_add(1, Ordering::Relaxed);
            Err("host unreachable".into())
        });
        link.connection().close();
        wait_until("a failed attempt", || matches!(link.state(), LinkState::Reconnecting { attempt: 2, ref error } if error == "host unreachable"));
        assert!(link.connection().request_blocking(Request::Ping).is_err(), "requests fail at once meanwhile");
        link.stop();
        let tried = attempts.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(2500));
        assert!(attempts.load(Ordering::Relaxed) <= tried + 1, "stopped trying");
        assert_eq!(link.state(), LinkState::Stopped);
    }

    /// A server that says hello and then nothing at all: the heartbeat closes it and the link
    /// reconnects (6A.2).
    #[test]
    fn the_heartbeat_closes_a_silent_connection() {
        let silent = || {
            let (ours, mut theirs) = UnixStream::pair().unwrap();
            std::thread::spawn(move || {
                let _ = scry_proto::Frame::read_from(&mut theirs);
                scry_proto::Frame::message(&scry_proto::ServerMessage::Welcome(Default::default())).write_to(&mut theirs).unwrap();
                // Read (and ignore) everything, answer nothing.
                while let Ok(Some(_)) = scry_proto::Frame::read_from(&mut theirs) {}
            });
            Connection::handshake(ours)
        };
        let server = scry_server::Server::new(None);
        let link = Link::with_timing(silent().unwrap(), move || Ok(crate::backend::test_connection(&server)), Duration::from_millis(50), Duration::from_millis(300));
        let first = link.connection();
        wait_until("the silent connection to be replaced", || link.generation() == 2);
        assert!(first.is_closed());
        assert!(link.connection().request_blocking(Request::Ping).is_ok());
    }
}
