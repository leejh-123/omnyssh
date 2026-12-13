//! Backend-managed state (tech-gui.md 搂3.4). Holds the host cache, the
//! metrics/status poller, the PTY manager (with the raw-byte tap, 搂3.6), the
//! per-session terminal channels, and the session registry that maps public ids to
//! the core's inner handles. The shared engine channel feeds the bridge.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::Duration;

use omnyssh_core::ai::engine::Decision;
use omnyssh_core::ai::message::ChatMessage;
use omnyssh_core::event::{CoreEvent, SessionId, TransferId};
use omnyssh_core::ssh::client::Host;
use omnyssh_core::ssh::pool::PollManager;
use omnyssh_core::ssh::pty::PtyManager;
use omnyssh_core::ssh::sftp::{SftpCommand, SftpManager};
use omnyssh_core::ssh::tunnel::TunnelManager;
use tauri::ipc::Channel;
use tokio::sync::{mpsc, oneshot, watch};

use crate::dto::{HostDto, TerminalBytes, TunnelStatusDto};

/// Metric poll cadence. Mirrors the TUI's fixed interval; a configurable refresh
/// interval lands with settings in Stage 4.3 (tech-gui.md 搂4.3).
const POLL_INTERVAL: Duration = Duration::from_secs(30);

/// Maps frontend-facing **public** session ids to the core's **inner** handles, and
/// back for terminals (the bridge labels `terminal-exited` by inner PTY id, 搂3.4).
/// A single monotonic id space keeps terminal 鈥?and, from Stage 3.2, SFTP 鈥?ids from
/// ever colliding in the frontend.
#[derive(Default)]
pub struct SessionRegistry {
    next: SessionId,
    pty_by_public: HashMap<SessionId, SessionId>,
    public_by_pty: HashMap<SessionId, SessionId>,
    /// The host a terminal session belongs to 鈥?what the agent panel is bound to.
    host_by_public: HashMap<SessionId, String>,
}

impl SessionRegistry {
    /// Allocate a fresh public id from the shared monotonic space (搂3.4). SFTP
    /// sessions use this directly 鈥?they are keyed by their public id, with no inner
    /// mapping 鈥?so terminal and SFTP ids can never collide in the frontend.
    pub fn allocate(&mut self) -> SessionId {
        self.next += 1;
        self.next
    }

    /// Allocate a fresh public id for a terminal backed by PTY inner id `inner`.
    pub fn register_terminal(&mut self, inner: SessionId) -> SessionId {
        let public = self.allocate();
        self.pty_by_public.insert(public, inner);
        self.public_by_pty.insert(inner, public);
        public
    }

    /// Record which host a terminal belongs to (set right after registration).
    pub fn set_host(&mut self, public: SessionId, host: &str) {
        self.host_by_public.insert(public, host.to_string());
    }

    /// The host name behind a public terminal id, if the session is live.
    pub fn host_of(&self, public: SessionId) -> Option<String> {
        self.host_by_public.get(&public).cloned()
    }

    /// The PTY inner id for a public id (command 鈫?core), if the session is live.
    pub fn pty_inner(&self, public: SessionId) -> Option<SessionId> {
        self.pty_by_public.get(&public).copied()
    }

    /// Drop a terminal by public id (user-initiated close), returning its inner id.
    pub fn remove_by_public(&mut self, public: SessionId) -> Option<SessionId> {
        self.host_by_public.remove(&public);
        let inner = self.pty_by_public.remove(&public)?;
        self.public_by_pty.remove(&inner);
        Some(inner)
    }

    /// Drop a terminal by inner id (remote exit), returning its public id.
    pub fn remove_by_pty(&mut self, inner: SessionId) -> Option<SessionId> {
        let public = self.public_by_pty.remove(&inner)?;
        self.pty_by_public.remove(&public);
        self.host_by_public.remove(&public);
        Some(public)
    }
}

/// The agent's in-flight state: one run per terminal, the confirmation waiters, the
/// per-session conversation, and the commands the user allowed for the rest of the
/// session ("Allow for this host").
#[derive(Default)]
pub struct AgentRuntime {
    next_run: u64,
    /// Terminals with a turn in flight 鈫?its run id (one turn at a time per tab).
    running: HashMap<SessionId, u64>,
    /// Cancel flags by run id.
    cancels: HashMap<u64, watch::Sender<bool>>,
    /// Confirmation waiters by the model's tool-call id.
    approvals: HashMap<String, oneshot::Sender<Decision>>,
    /// Conversation per terminal session.
    history: HashMap<SessionId, Vec<ChatMessage>>,
    /// Commands the user chose to allow for the rest of the session.
    allowed: HashMap<SessionId, HashSet<String>>,
}

pub struct GuiState {
    /// Cached host list, mapped to `HostDto` on demand for `list_hosts`.
    hosts: RwLock<Vec<Host>>,
    /// Metrics/status/discovery poller; replaced on reload, dropped on exit.
    poll: Mutex<Option<PollManager>>,
    /// All terminal sessions; constructed with the raw-byte tap (搂3.6).
    pty: Mutex<PtyManager>,
    /// Terminal output routing: PTY inner id -> that tab's frontend channel.
    term_channels: Mutex<HashMap<SessionId, Channel<TerminalBytes>>>,
    /// One SFTP manager per tab, keyed by its public session id (搂3.4).
    sftp: Mutex<HashMap<SessionId, SftpManager>>,
    /// SFTP progress routing: GUI-allocated transfer id -> owning session (搂3.4).
    transfer_owner: Mutex<HashMap<TransferId, SessionId>>,
    /// Monotonic source for GUI-allocated transfer ids (搂3.4).
    next_transfer_id: AtomicU64,
    /// One-shot latch so the startup update check fires once, on the frontend's first
    /// `reload_hosts` 鈥?i.e. only after its event bridge is listening (搂3.4).
    update_check_started: AtomicBool,
    /// The host with a key-setup in flight, if any. One run at a time, mirroring the
    /// TUI's single-popup model 鈥?a second run would race a second `hosts.toml` write
    /// and clobber the progress panel (搂4.2).
    key_setup: Mutex<Option<String>>,
    /// Public id <-> inner handle mapping for all sessions.
    sessions: Mutex<SessionRegistry>,
    /// Live per-session copies of the raw PTY stream, so the agent can watch a
    /// command's output without stealing the bytes the terminal tab receives.
    terminal_taps: Mutex<HashMap<SessionId, Vec<mpsc::UnboundedSender<Vec<u8>>>>>,
    /// The agent panel's runs, approvals and per-session conversations.
    agent: Mutex<AgentRuntime>,
    /// Every host's port-forwarding tunnel. Unlike the pollers it is never rebuilt on
    /// reload 鈥?that would drop live tunnels on each save 鈥?only reconciled.
    tunnels: Mutex<TunnelManager>,
    /// One-shot latch so tunnels autostart once, on the first successful host load.
    tunnels_autostarted: AtomicBool,
    /// The last status of every tunnel that has not stopped, replayed to a
    /// frontend that reloads while its tunnels keep running.
    tunnel_statuses: Mutex<HashMap<String, TunnelStatusDto>>,
    /// Shared engine channel the bridge drains; cloned to `PollManager`/`PtyManager`.
    engine_tx: mpsc::Sender<CoreEvent>,
}

impl GuiState {
    pub fn new(engine_tx: mpsc::Sender<CoreEvent>, pty: PtyManager) -> Self {
        Self {
            hosts: RwLock::new(Vec::new()),
            poll: Mutex::new(None),
            pty: Mutex::new(pty),
            term_channels: Mutex::new(HashMap::new()),
            sftp: Mutex::new(HashMap::new()),
            transfer_owner: Mutex::new(HashMap::new()),
            next_transfer_id: AtomicU64::new(0),
            update_check_started: AtomicBool::new(false),
            key_setup: Mutex::new(None),
            sessions: Mutex::new(SessionRegistry::default()),
            terminal_taps: Mutex::new(HashMap::new()),
            agent: Mutex::new(AgentRuntime::default()),
            tunnels: Mutex::new(TunnelManager::new(engine_tx.clone())),
            tunnels_autostarted: AtomicBool::new(false),
            tunnel_statuses: Mutex::new(HashMap::new()),
            engine_tx,
        }
    }

    /// Replace the host cache with a freshly loaded list.
    pub fn set_hosts(&self, hosts: Vec<Host>) {
        *self.hosts.write().expect("hosts lock poisoned") = hosts;
    }

    /// Clone the shared engine sender for a command that drives the core directly and
    /// reports via `CoreEvent` on the bridge 鈥?key setup (搂4.2) and the startup update
    /// check (搂4.3). Same channel the pollers and PTY sessions use (搂3.4).
    pub fn engine_sender(&self) -> mpsc::Sender<CoreEvent> {
        self.engine_tx.clone()
    }

    /// Snapshot the cached hosts as wire DTOs (secret fields dropped by the map).
    pub fn host_dtos(&self) -> Vec<HostDto> {
        self.hosts
            .read()
            .expect("hosts lock poisoned")
            .iter()
            .map(HostDto::from)
            .collect()
    }

    /// Resolve `names` to their full `Host` records for a backend-only op (snippet
    /// execute, key setup). Secret material rides along here and never crosses the
    /// IPC boundary. Unknown names are skipped; order follows `names`.
    pub fn hosts_by_name(&self, names: &[String]) -> Vec<Host> {
        let hosts = self.hosts.read().expect("hosts lock poisoned");
        names
            .iter()
            .filter_map(|name| hosts.iter().find(|h| &h.name == name).cloned())
            .collect()
    }

    /// Clone one host record for a backend-only connect (SFTP `connect` needs the full
    /// `Host`, secrets included; they stay backend-side, 搂3.4).
    pub fn host_by_name(&self, name: &str) -> Option<Host> {
        self.hosts
            .read()
            .expect("hosts lock poisoned")
            .iter()
            .find(|h| h.name == name)
            .cloned()
    }

    /// Trigger an immediate metric poll of every host (tech-gui.md 搂4.2). A no-op if
    /// the pollers have not started yet. Non-blocking 鈥?it only nudges the poller tasks.
    pub fn refresh_metrics(&self) {
        if let Some(poll) = self.poll.lock().expect("poll lock poisoned").as_ref() {
            poll.refresh_all();
        }
    }

    /// Reserve the single key-setup slot for `host`. `Ok` starts the run; `Err` names the
    /// host already running one, so a concurrent start is rejected instead of racing a
    /// second `hosts.toml` write and clobbering the progress panel (搂4.2). Paired with
    /// `end_key_setup`, called on every terminal outcome of the run.
    pub fn try_begin_key_setup(&self, host: &str) -> Result<(), String> {
        let mut slot = self.key_setup.lock().expect("key_setup lock poisoned");
        if let Some(active) = slot.as_ref() {
            return Err(format!("Key setup is already running for '{active}'"));
        }
        *slot = Some(host.to_string());
        Ok(())
    }

    /// Release the key-setup slot when a run reaches any terminal outcome.
    pub fn end_key_setup(&self) {
        *self.key_setup.lock().expect("key_setup lock poisoned") = None;
    }

    /// Claim the one-shot startup update check: `true` exactly once, on the first call.
    /// Driven from `reload_hosts` so the check runs only after the frontend's event
    /// bridge is listening, never dropping `update-available` on a listener race (搂3.4).
    pub fn claim_update_check(&self) -> bool {
        self.update_check_started
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    /// Start (or restart) the pollers for the cached hosts. Must run inside the
    /// Tauri async runtime 鈥?`PollManager::start` spawns tokio tasks (搂3.4).
    pub fn restart_pollers(&self) {
        let hosts = self.hosts.read().expect("hosts lock poisoned").clone();
        let mut poll = self.poll.lock().expect("poll lock poisoned");
        if let Some(old) = poll.take() {
            old.shutdown();
        }
        *poll = Some(PollManager::start(
            hosts,
            self.engine_tx.clone(),
            POLL_INTERVAL,
        ));
    }

    /// Start (or restart) `name`'s tunnel. Must run inside the Tauri async runtime 鈥?    /// the tunnel is a tokio task.
    pub fn start_tunnel(&self, name: &str) -> Result<(), String> {
        let host = self
            .host_by_name(name)
            .ok_or_else(|| format!("unknown host '{name}'"))?;
        if host.local_forwards.is_empty() {
            return Err(format!("'{name}' has no port forwards"));
        }
        self.tunnels
            .lock()
            .expect("tunnels lock poisoned")
            .start(host);
        Ok(())
    }

    /// Stop `name`'s tunnel; a no-op when none runs.
    pub fn stop_tunnel(&self, name: &str) {
        self.tunnels
            .lock()
            .expect("tunnels lock poisoned")
            .stop(name);
    }

    /// Apply a reloaded host list to the running tunnels: restart the ones whose
    /// connection or rules changed, stop the ones whose host or rules are gone.
    pub fn sync_tunnels(&self) {
        let hosts = self.hosts.read().expect("hosts lock poisoned").clone();
        self.tunnels
            .lock()
            .expect("tunnels lock poisoned")
            .sync(&hosts);
    }

    /// Start every tunnel marked to start on launch 鈥?once, on the first call that
    /// finds hosts loaded. Driven from `reload_hosts`, so the statuses reach a
    /// frontend that is already listening (搂3.4).
    pub fn autostart_tunnels(&self) {
        if self
            .tunnels_autostarted
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let hosts = self.hosts.read().expect("hosts lock poisoned").clone();
        self.tunnels
            .lock()
            .expect("tunnels lock poisoned")
            .autostart(&hosts);
    }

    /// Record a tunnel's status and `emit` it under one lock, so a replay can never
    /// deliver an older status after a newer one.
    pub fn tunnel_status_changed(
        &self,
        host_name: &str,
        status: &TunnelStatusDto,
        emit: impl FnOnce(),
    ) {
        let mut statuses = self
            .tunnel_statuses
            .lock()
            .expect("tunnel_statuses lock poisoned");
        if matches!(status, TunnelStatusDto::Stopped) {
            statuses.remove(host_name);
        } else {
            statuses.insert(host_name.to_string(), status.clone());
        }
        emit();
    }

    /// `emit` the last status of every tunnel of a host still in the list 鈥?the
    /// frontend's store is empty after a reload (搂3.4). A status left by a host
    /// that is gone is dropped here.
    pub fn replay_tunnel_statuses(&self, mut emit: impl FnMut(&str, &TunnelStatusDto)) {
        let names: Vec<String> = self
            .hosts
            .read()
            .expect("hosts lock poisoned")
            .iter()
            .map(|h| h.name.clone())
            .collect();
        let mut statuses = self
            .tunnel_statuses
            .lock()
            .expect("tunnel_statuses lock poisoned");
        statuses.retain(|name, _| names.contains(name));
        for (name, status) in statuses.iter() {
            emit(name, status);
        }
    }

    /// Open a terminal for `host_name`, wiring its raw-output `channel`, and return
    /// the public session id. The session task starts here but cannot emit output
    /// until it connects, so registering the channel right after `open` beats the
    /// first byte (搂3.4). Locks are taken un-nested to stay deadlock-free.
    pub fn open_terminal(
        &self,
        host_name: &str,
        cols: u16,
        rows: u16,
        channel: Channel<TerminalBytes>,
    ) -> Result<SessionId, String> {
        let host = self
            .hosts
            .read()
            .expect("hosts lock poisoned")
            .iter()
            .find(|h| h.name == host_name)
            .cloned()
            .ok_or_else(|| format!("unknown host '{host_name}'"))?;
        let inner = self
            .pty
            .lock()
            .expect("pty lock poisoned")
            .open(&host, cols, rows, self.engine_tx.clone())
            .map_err(|e| e.to_string())?;
        self.term_channels
            .lock()
            .expect("term_channels lock poisoned")
            .insert(inner, channel);
        let mut sessions = self.sessions.lock().expect("sessions lock poisoned");
        let public = sessions.register_terminal(inner);
        sessions.set_host(public, host_name);
        Ok(public)
    }

    /// The PTY inner id behind a public terminal id, for the agent's shell bridge.
    pub fn inner_of(&self, public: SessionId) -> Option<SessionId> {
        self.sessions
            .lock()
            .expect("sessions lock poisoned")
            .pty_inner(public)
    }

    /// The host a terminal is connected to (the agent's binding).
    pub fn session_host(&self, public: SessionId) -> Option<String> {
        self.sessions
            .lock()
            .expect("sessions lock poisoned")
            .host_of(public)
    }

    /// Write bytes straight to a PTY session by its inner id (the agent's channel).
    /// Unknown ids are a no-op, like `write_terminal`.
    pub fn write_inner(&self, inner: SessionId, data: &[u8]) {
        let _ = self
            .pty
            .lock()
            .expect("pty lock poisoned")
            .write(inner, data);
    }

    /// The last `max_lines` of a session's rendered screen, for the agent's context
    /// and its `terminal_snapshot` tool.
    pub fn snapshot_screen(&self, inner: SessionId, max_lines: usize) -> String {
        let parser = self
            .pty
            .lock()
            .expect("pty lock poisoned")
            .parser_for(inner);
        let Some(parser) = parser else {
            return String::new();
        };
        let contents = parser
            .lock()
            .expect("parser lock poisoned")
            .screen()
            .contents();
        let lines: Vec<&str> = contents.lines().collect();
        let start = lines.len().saturating_sub(max_lines);
        lines[start..].join("\n").trim_end().to_string()
    }

    /// Subscribe to a session's raw output. The bytes still flow to the tab; the tap
    /// is an extra copy, so a command the agent runs is visible to the user too.
    /// Unbounded on purpose: a dropped chunk could contain the end marker and turn a
    /// finished command into a timeout.
    pub fn tap_terminal_output(&self, inner: SessionId) -> mpsc::UnboundedReceiver<Vec<u8>> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.terminal_taps
            .lock()
            .expect("terminal_taps lock poisoned")
            .entry(inner)
            .or_default()
            .push(tx);
        rx
    }

    /// Drop every tap for a session that closed.
    fn clear_taps(&self, inner: SessionId) {
        self.terminal_taps
            .lock()
            .expect("terminal_taps lock poisoned")
            .remove(&inner);
    }

    // -----------------------------------------------------------------------
    // Agent runtime
    // -----------------------------------------------------------------------

    /// Claim a turn for `session`: errors when one is already running, and hands back
    /// the run id plus the cancel receiver the task waits on.
    pub fn begin_agent_run(
        &self,
        session: SessionId,
    ) -> Result<(u64, watch::Receiver<bool>), String> {
        let mut agent = self.agent.lock().expect("agent lock poisoned");
        if let Some(run) = agent.running.get(&session) {
            return Err(format!(
                "the assistant is already answering in this tab (run {run})"
            ));
        }
        agent.next_run += 1;
        let run = agent.next_run;
        agent.running.insert(session, run);
        let (tx, rx) = watch::channel(false);
        agent.cancels.insert(run, tx);
        Ok((run, rx))
    }

    /// Release a turn (any outcome): the tab can be asked again.
    pub fn end_agent_run(&self, session: SessionId, run: u64) {
        let mut agent = self.agent.lock().expect("agent lock poisoned");
        if agent.running.get(&session) == Some(&run) {
            agent.running.remove(&session);
        }
        agent.cancels.remove(&run);
        agent.approvals.retain(|_, sender| !sender.is_closed());
    }

    /// Ask a run to stop. `false` when it already finished.
    pub fn cancel_agent_run(&self, run: u64) -> bool {
        match self
            .agent
            .lock()
            .expect("agent lock poisoned")
            .cancels
            .get(&run)
        {
            Some(tx) => tx.send(true).is_ok(),
            None => false,
        }
    }

    /// Register a confirmation waiter for one tool-call id.
    pub fn register_approval(&self, call_id: String) -> oneshot::Receiver<Decision> {
        let (tx, rx) = oneshot::channel();
        self.agent
            .lock()
            .expect("agent lock poisoned")
            .approvals
            .insert(call_id, tx);
        rx
    }

    /// Answer a pending confirmation. `false` when it is no longer waiting (the run
    /// was cancelled or timed out).
    pub fn resolve_approval(&self, call_id: &str, decision: Decision) -> bool {
        match self
            .agent
            .lock()
            .expect("agent lock poisoned")
            .approvals
            .remove(call_id)
        {
            Some(sender) => sender.send(decision).is_ok(),
            None => false,
        }
    }

    /// The conversation so far for a terminal.
    pub fn agent_history(&self, session: SessionId) -> Vec<ChatMessage> {
        self.agent
            .lock()
            .expect("agent lock poisoned")
            .history
            .get(&session)
            .cloned()
            .unwrap_or_default()
    }

    pub fn set_agent_history(&self, session: SessionId, history: Vec<ChatMessage>) {
        self.agent
            .lock()
            .expect("agent lock poisoned")
            .history
            .insert(session, history);
    }

    pub fn clear_agent_history(&self, session: SessionId) {
        self.agent
            .lock()
            .expect("agent lock poisoned")
            .history
            .remove(&session);
    }

    /// Remember a command the user allowed for the rest of the session.
    pub fn remember_agent_command(&self, session: SessionId, command: &str) {
        self.agent
            .lock()
            .expect("agent lock poisoned")
            .allowed
            .entry(session)
            .or_default()
            .insert(command.trim().to_string());
    }

    pub fn agent_command_allowed(&self, session: SessionId, command: &str) -> bool {
        self.agent
            .lock()
            .expect("agent lock poisoned")
            .allowed
            .get(&session)
            .is_some_and(|set| set.contains(command.trim()))
    }

    /// Resolve a public id to its live PTY inner id and run `f` on the manager. The
    /// un-nested lock order (sessions dropped before pty is taken) lives here alone so
    /// write/resize can't drift apart. Unknown/closed ids are a no-op.
    fn on_pty_inner(&self, public: SessionId, f: impl FnOnce(&mut PtyManager, SessionId)) {
        let inner = self
            .sessions
            .lock()
            .expect("sessions lock poisoned")
            .pty_inner(public);
        if let Some(inner) = inner {
            let mut pty = self.pty.lock().expect("pty lock poisoned");
            f(&mut pty, inner);
        }
    }

    /// Forward keystrokes to a terminal. Unknown/closed ids are a no-op.
    pub fn write_terminal(&self, public: SessionId, data: &[u8]) {
        self.on_pty_inner(public, |pty, inner| {
            let _ = pty.write(inner, data);
        });
    }

    /// Relay a resize (window_change) to a terminal. Unknown/closed ids are a no-op.
    pub fn resize_terminal(&self, public: SessionId, cols: u16, rows: u16) {
        self.on_pty_inner(public, |pty, inner| {
            let _ = pty.resize(inner, cols, rows);
        });
    }

    /// User-initiated close: tear down the core session and drop its routing state,
    /// so the task's later `PtyExited` finds no mapping and emits no `terminal-exited`
    /// (the frontend already tore the tab down, 搂3.4).
    pub fn close_terminal(&self, public: SessionId) {
        let inner = self
            .sessions
            .lock()
            .expect("sessions lock poisoned")
            .remove_by_public(public);
        if let Some(inner) = inner {
            self.pty.lock().expect("pty lock poisoned").close(inner);
            self.term_channels
                .lock()
                .expect("term_channels lock poisoned")
                .remove(&inner);
            self.clear_taps(inner);
        }
        self.agent
            .lock()
            .expect("agent lock poisoned")
            .allowed
            .remove(&public);
    }

    /// Route a raw PTY chunk (keyed by inner id) into its tab's channel and every
    /// agent tap. Called by the raw-output forwarder; unknown/closed ids are dropped
    /// (搂3.6). `true` when a tab took it.
    pub fn send_terminal_output(&self, inner: SessionId, bytes: Vec<u8>) -> bool {
        // Fan out to the agent first: cheap clones, dead receivers pruned.
        let mut taps = self
            .terminal_taps
            .lock()
            .expect("terminal_taps lock poisoned");
        if let Some(list) = taps.get_mut(&inner) {
            list.retain(|tx| tx.send(bytes.clone()).is_ok());
            if list.is_empty() {
                taps.remove(&inner);
            }
        }
        drop(taps);

        let channel = self
            .term_channels
            .lock()
            .expect("term_channels lock poisoned")
            .get(&inner)
            .cloned();
        channel.is_some_and(|channel| channel.send(TerminalBytes(bytes)).is_ok())
    }

    /// Remote-side exit: map the inner id to its public id and drop all routing
    /// state. Returns the public id to emit `terminal-exited` for, or `None` if the
    /// user already closed it (搂3.4). The ended task never prunes its own
    /// `PtyManager` slot, so 鈥?like the TUI's `PtyExited` handler 鈥?we `close` it
    /// here (a no-op control send to a dead task) to avoid leaking the session Vec
    /// entry on every remote exit or failed connect.
    pub fn terminal_exited(&self, inner: SessionId) -> Option<SessionId> {
        let public = self
            .sessions
            .lock()
            .expect("sessions lock poisoned")
            .remove_by_pty(inner);
        self.pty.lock().expect("pty lock poisoned").close(inner);
        self.term_channels
            .lock()
            .expect("term_channels lock poisoned")
            .remove(&inner);
        self.clear_taps(inner);
        public
    }

    /// Store a freshly connected SFTP manager under a new public session id (搂3.4).
    /// The id comes from the shared registry so it never collides with a terminal id.
    pub fn register_sftp(&self, manager: SftpManager) -> SessionId {
        let id = self
            .sessions
            .lock()
            .expect("sessions lock poisoned")
            .allocate();
        self.sftp
            .lock()
            .expect("sftp lock poisoned")
            .insert(id, manager);
        id
    }

    /// Enqueue a command to a live SFTP session. Unknown/closed ids are a no-op
    /// (fire-and-forget, mirroring the core's own model, 搂3.4).
    pub fn send_sftp(&self, session_id: SessionId, cmd: SftpCommand) {
        if let Some(manager) = self
            .sftp
            .lock()
            .expect("sftp lock poisoned")
            .get(&session_id)
        {
            manager.send(cmd);
        }
    }

    /// Cancel the transfer a live SFTP session is running; unknown ids are a no-op.
    pub fn cancel_sftp(&self, session_id: SessionId) {
        if let Some(manager) = self
            .sftp
            .lock()
            .expect("sftp lock poisoned")
            .get(&session_id)
        {
            manager.cancel();
        }
    }

    /// Allocate a transfer id owned by `session_id`, so its `FileTransferProgress`
    /// events route back to the right tab via `transfer_owner` (搂3.4).
    pub fn next_transfer(&self, session_id: SessionId) -> TransferId {
        let id = self.next_transfer_id.fetch_add(1, Ordering::Relaxed) + 1;
        self.transfer_owner
            .lock()
            .expect("transfer_owner lock poisoned")
            .insert(id, session_id);
        id
    }

    /// The session that owns a transfer id, for progress routing (搂3.4/搂4.1).
    pub fn transfer_session(&self, transfer_id: TransferId) -> Option<SessionId> {
        self.transfer_owner
            .lock()
            .expect("transfer_owner lock poisoned")
            .get(&transfer_id)
            .copied()
    }

    /// User-initiated SFTP close: drop the manager (its transfer cancelled, a graceful
    /// `Disconnect` to its task) and prune this session's transfer-owner entries (搂3.4).
    pub fn close_sftp(&self, session_id: SessionId) {
        if let Some(manager) = self
            .sftp
            .lock()
            .expect("sftp lock poisoned")
            .remove(&session_id)
        {
            manager.disconnect();
        }
        self.transfer_owner
            .lock()
            .expect("transfer_owner lock poisoned")
            .retain(|_, owner| *owner != session_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_ids_are_unique_and_monotonic() {
        let mut reg = SessionRegistry::default();
        let a = reg.register_terminal(1);
        let b = reg.register_terminal(2);
        let c = reg.register_terminal(3);
        assert_eq!((a, b, c), (1, 2, 3));
    }

    #[test]
    fn distinct_inner_ids_get_distinct_public_ids() {
        // Two PTY sessions that (hypothetically) reused an inner id space still map
        // to unique public ids 鈥?the frontend never sees a collision (搂3.4).
        let mut reg = SessionRegistry::default();
        let first = reg.register_terminal(1);
        let second = reg.register_terminal(1);
        assert_ne!(first, second);
    }

    #[test]
    fn maps_public_to_inner_both_ways() {
        let mut reg = SessionRegistry::default();
        let public = reg.register_terminal(7);
        assert_eq!(reg.pty_inner(public), Some(7));
    }

    #[test]
    fn remove_by_public_clears_both_directions() {
        let mut reg = SessionRegistry::default();
        let public = reg.register_terminal(7);
        assert_eq!(reg.remove_by_public(public), Some(7));
        assert_eq!(reg.pty_inner(public), None);
        // The reverse mapping is gone too: a late exit finds nothing to emit.
        assert_eq!(reg.remove_by_pty(7), None);
    }

    #[test]
    fn remove_by_pty_returns_public_for_the_exit_event() {
        let mut reg = SessionRegistry::default();
        let public = reg.register_terminal(9);
        assert_eq!(reg.remove_by_pty(9), Some(public));
        assert_eq!(reg.pty_inner(public), None);
    }

    #[test]
    fn removing_one_session_leaves_others_intact() {
        let mut reg = SessionRegistry::default();
        let a = reg.register_terminal(10);
        let b = reg.register_terminal(20);
        reg.remove_by_public(a);
        assert_eq!(reg.pty_inner(b), Some(20));
    }

    #[test]
    fn unknown_ids_resolve_to_none() {
        let reg = SessionRegistry::default();
        assert_eq!(reg.pty_inner(999), None);
    }

    #[test]
    fn sftp_and_terminal_ids_share_one_monotonic_space() {
        // An SFTP `allocate` and a terminal `register` draw from the same counter, so
        // the frontend never sees a terminal id collide with an SFTP id (搂3.4).
        let mut reg = SessionRegistry::default();
        let term = reg.register_terminal(1);
        let sftp = reg.allocate();
        let term2 = reg.register_terminal(1);
        assert_eq!((term, sftp, term2), (1, 2, 3));
        // The SFTP id has no inner PTY mapping 鈥?it is keyed by its public id directly.
        assert_eq!(reg.pty_inner(sftp), None);
    }

    #[test]
    fn transfer_ids_are_unique_and_route_to_their_owning_session() {
        let (engine_tx, _engine_rx) = mpsc::channel::<CoreEvent>(8);
        let state = GuiState::new(engine_tx, PtyManager::new());

        // Two concurrent SFTP tabs (public ids 1 and 2) each issue transfers.
        let (a, b) = (1, 2);
        let t1 = state.next_transfer(a);
        let t2 = state.next_transfer(b);
        let t3 = state.next_transfer(a);
        assert!(
            t1 != t2 && t2 != t3 && t1 != t3,
            "transfer ids must be unique"
        );
        assert_eq!(state.transfer_session(t1), Some(a));
        assert_eq!(state.transfer_session(t2), Some(b));
        assert_eq!(state.transfer_session(t3), Some(a));
        assert_eq!(state.transfer_session(999), None);

        // Closing one session prunes only its transfers; the other tab is untouched.
        state.close_sftp(a);
        assert_eq!(state.transfer_session(t1), None);
        assert_eq!(state.transfer_session(t3), None);
        assert_eq!(state.transfer_session(t2), Some(b));
    }

    // A remote exit must prune the core PtyManager slot (the ended task never removes
    // its own entry). Without `pty.close` in `terminal_exited` this leaks per exit.
    #[tokio::test]
    async fn remote_exit_prunes_the_pty_session() {
        let (engine_tx, _engine_rx) = mpsc::channel::<CoreEvent>(8);
        let (raw_tx, _raw_rx) = mpsc::channel(8);
        let state = GuiState::new(engine_tx, PtyManager::with_raw_output(raw_tx));
        state.set_hosts(vec![Host {
            name: "h".to_string(),
            ..Host::default()
        }]);

        // A no-op output channel is enough 鈥?this asserts lifecycle, not bytes.
        let channel = Channel::new(|_| Ok(()));
        let public = state.open_terminal("h", 80, 24, channel).unwrap();
        let inner = state
            .sessions
            .lock()
            .unwrap()
            .pty_inner(public)
            .expect("registered");

        // Live session: `parser_for` is Some only while the manager holds the slot.
        assert!(state.pty.lock().unwrap().parser_for(inner).is_some());

        assert_eq!(state.terminal_exited(inner), Some(public));
        // Pruned 鈥?no leaked PtyManager.sessions entry.
        assert!(state.pty.lock().unwrap().parser_for(inner).is_none());
    }

    #[test]
    fn key_setup_runs_one_at_a_time() {
        // A second start while one is in flight is rejected (no racing hosts.toml write /
        // panel clobber); the slot frees on the terminal outcome so a retry succeeds (搂4.2).
        let (engine_tx, _engine_rx) = mpsc::channel::<CoreEvent>(8);
        let state = GuiState::new(engine_tx, PtyManager::new());

        assert!(state.try_begin_key_setup("web-1").is_ok());
        let busy = state.try_begin_key_setup("web-2").unwrap_err();
        assert!(
            busy.contains("web-1"),
            "rejection names the busy host: {busy}"
        );
        // The same host cannot double-start either.
        assert!(state.try_begin_key_setup("web-1").is_err());

        state.end_key_setup();
        assert!(state.try_begin_key_setup("web-2").is_ok());
    }

    #[test]
    fn update_check_is_claimed_exactly_once() {
        // The startup update check must fire once (the first reload), never again 鈥?so a
        // later `reload_hosts` (after a host edit) does not re-hit GitHub (搂3.4).
        let (engine_tx, _engine_rx) = mpsc::channel::<CoreEvent>(8);
        let state = GuiState::new(engine_tx, PtyManager::new());
        assert!(state.claim_update_check());
        assert!(!state.claim_update_check());
        assert!(!state.claim_update_check());
    }

    #[test]
    fn open_terminal_rejects_an_unknown_host() {
        let (engine_tx, _engine_rx) = mpsc::channel::<CoreEvent>(8);
        let state = GuiState::new(engine_tx, PtyManager::new());
        let channel = Channel::new(|_| Ok(()));
        assert!(state.open_terminal("nope", 80, 24, channel).is_err());
    }

    fn tunnel_host(name: &str, autostart: bool, forwards: &[&str]) -> Host {
        Host {
            name: name.to_string(),
            // Nothing answers on port 1, so a started tunnel just keeps retrying.
            hostname: "127.0.0.1".to_string(),
            port: 1,
            local_forwards: forwards.iter().map(|f| f.parse().expect("rule")).collect(),
            tunnel_autostart: autostart,
            ..Host::default()
        }
    }

    /// A loopback port nothing listens on right now.
    fn free_port() -> u16 {
        let probe = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        probe.local_addr().expect("addr").port()
    }

    #[tokio::test]
    async fn start_tunnel_needs_a_known_host_with_forwards() {
        let (engine_tx, _engine_rx) = mpsc::channel::<CoreEvent>(8);
        let state = GuiState::new(engine_tx, PtyManager::new());
        state.set_hosts(vec![tunnel_host("bare", false, &[])]);
        assert!(state
            .start_tunnel("ghost")
            .unwrap_err()
            .contains("unknown host"));
        assert!(state
            .start_tunnel("bare")
            .unwrap_err()
            .contains("no port forwards"));
    }

    #[tokio::test]
    async fn tunnels_autostart_once_and_only_where_asked() {
        let (engine_tx, _engine_rx) = mpsc::channel::<CoreEvent>(64);
        let state = GuiState::new(engine_tx, PtyManager::new());
        let rule = |port: u16| format!("{port}:localhost:80");
        state.set_hosts(vec![
            tunnel_host("auto", true, &[&rule(free_port())]),
            tunnel_host("manual", false, &[&rule(free_port())]),
            tunnel_host("empty", true, &[]),
        ]);

        state.autostart_tunnels();
        let running = |name| state.tunnels.lock().unwrap().is_running(name);
        assert!(running("auto"));
        assert!(!running("manual") && !running("empty"));

        // A later reload must not start what the user has since stopped.
        state.stop_tunnel("auto");
        state.autostart_tunnels();
        assert!(!running("auto"));
    }

    #[test]
    fn a_reloaded_frontend_gets_the_live_tunnel_statuses_back() {
        let (engine_tx, _engine_rx) = mpsc::channel::<CoreEvent>(8);
        let state = GuiState::new(engine_tx, PtyManager::new());
        state.set_hosts(vec![
            tunnel_host("up", false, &[]),
            tunnel_host("down", false, &[]),
        ]);

        let mut emitted = 0;
        let retrying = TunnelStatusDto::Retrying {
            message: "connection lost".to_string(),
        };
        state.tunnel_status_changed("up", &TunnelStatusDto::Up, || emitted += 1);
        state.tunnel_status_changed("down", &retrying, || emitted += 1);
        state.tunnel_status_changed("down", &TunnelStatusDto::Stopped, || emitted += 1);
        state.tunnel_status_changed("gone", &TunnelStatusDto::Up, || emitted += 1);
        assert_eq!(emitted, 4, "every change still goes out live");

        // Only a tunnel that has not stopped, of a host still listed, comes back.
        let mut replayed = Vec::new();
        state.replay_tunnel_statuses(|name, status| {
            replayed.push((name.to_string(), status.clone()))
        });
        assert_eq!(replayed.len(), 1);
        assert_eq!(replayed[0].0, "up");
        assert!(matches!(replayed[0].1, TunnelStatusDto::Up));
    }

    // --- terminal taps (the agent reads the stream the tab also receives) ---

    #[tokio::test]
    async fn a_tap_receives_every_chunk_the_tab_receives() {
        let (engine_tx, _engine_rx) = mpsc::channel::<CoreEvent>(8);
        let (raw_tx, _raw_rx) = mpsc::channel(8);
        let state = GuiState::new(engine_tx, PtyManager::with_raw_output(raw_tx));
        state.set_hosts(vec![Host {
            name: "h".to_string(),
            ..Host::default()
        }]);
        let channel = Channel::new(|_| Ok(()));
        let public = state.open_terminal("h", 80, 24, channel).unwrap();
        let inner = state.inner_of(public).expect("registered");

        let mut tap = state.tap_terminal_output(inner);
        assert!(state.send_terminal_output(inner, b"hello".to_vec()));
        assert_eq!(tap.try_recv().unwrap(), b"hello".to_vec());
        // The tab channel still got it too (the tap is a copy, not a steal).
        assert!(state.send_terminal_output(inner, b"world".to_vec()));
        assert_eq!(tap.try_recv().unwrap(), b"world".to_vec());
    }

    #[tokio::test]
    async fn a_dropped_tap_is_pruned_without_affecting_the_tab() {
        let (engine_tx, _engine_rx) = mpsc::channel::<CoreEvent>(8);
        let (raw_tx, _raw_rx) = mpsc::channel(8);
        let state = GuiState::new(engine_tx, PtyManager::with_raw_output(raw_tx));
        state.set_hosts(vec![Host {
            name: "h".to_string(),
            ..Host::default()
        }]);
        let channel = Channel::new(|_| Ok(()));
        let public = state.open_terminal("h", 80, 24, channel).unwrap();
        let inner = state.inner_of(public).unwrap();

        let tap = state.tap_terminal_output(inner);
        drop(tap);
        // Closing the session also clears any tap that outlived its receiver.
        state.close_terminal(public);
        assert!(state.terminal_taps.lock().unwrap().is_empty());
    }

    // --- agent runtime ---

    fn state_with_host() -> GuiState {
        let (engine_tx, _engine_rx) = mpsc::channel::<CoreEvent>(8);
        let state = GuiState::new(engine_tx, PtyManager::new());
        state.set_hosts(vec![Host {
            name: "web".to_string(),
            ..Host::default()
        }]);
        state
    }

    #[test]
    fn only_one_turn_runs_per_terminal() {
        let state = state_with_host();
        let (run, _cancel) = state.begin_agent_run(7).unwrap();
        let busy = state.begin_agent_run(7).unwrap_err();
        assert!(busy.contains("already answering"), "{busy}");
        // A different tab is independent.
        assert!(state.begin_agent_run(8).is_ok());

        state.end_agent_run(7, run);
        assert!(state.begin_agent_run(7).is_ok());
    }

    #[tokio::test]
    async fn an_approval_reaches_its_waiter_exactly_once() {
        let state = state_with_host();
        let rx = state.register_approval("call_1".to_string());
        assert!(state.resolve_approval("call_1", Decision::AllowOnce));
        assert_eq!(rx.await, Ok(Decision::AllowOnce));
        // A second answer for the same call finds nothing waiting.
        assert!(!state.resolve_approval("call_1", Decision::Deny));
        assert!(!state.resolve_approval("never_seen", Decision::Deny));
    }

    #[test]
    fn cancelling_a_run_flips_its_flag() {
        let state = state_with_host();
        let (run, cancel) = state.begin_agent_run(1).unwrap();
        assert!(state.cancel_agent_run(run));
        assert!(*cancel.borrow());
        // A finished run cannot be cancelled.
        state.end_agent_run(1, run);
        assert!(!state.cancel_agent_run(run));
    }

    #[test]
    fn an_allowed_command_is_remembered_per_terminal() {
        let state = state_with_host();
        assert!(!state.agent_command_allowed(1, "systemctl restart nginx"));
        state.remember_agent_command(1, "systemctl restart nginx");
        assert!(state.agent_command_allowed(1, "systemctl restart nginx"));
        // Exact match only: a different command still asks.
        assert!(!state.agent_command_allowed(1, "systemctl stop nginx"));
        // Other tabs are unaffected.
        assert!(!state.agent_command_allowed(2, "systemctl restart nginx"));
    }

    #[tokio::test]
    async fn the_session_host_is_recorded_and_dropped() {
        let (engine_tx, _engine_rx) = mpsc::channel::<CoreEvent>(8);
        let (raw_tx, _raw_rx) = mpsc::channel(8);
        let state = GuiState::new(engine_tx, PtyManager::with_raw_output(raw_tx));
        state.set_hosts(vec![Host {
            name: "web".to_string(),
            ..Host::default()
        }]);
        let channel = Channel::new(|_| Ok(()));
        let public = state.open_terminal("web", 80, 24, channel).unwrap();
        assert_eq!(state.session_host(public).as_deref(), Some("web"));
        state.close_terminal(public);
        assert_eq!(state.session_host(public), None);
    }
}
