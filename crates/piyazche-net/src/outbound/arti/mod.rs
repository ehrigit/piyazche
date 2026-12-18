//! The `arti` transport: real Tor streams from the Arti client.
//!
//! Compiled only with the `arti-transport` feature. One [`ArtiBackend`]
//! owns one Tokio runtime and one lazily bootstrapped Arti client for the
//! whole run; per connection the backend asks Arti for a stream to the
//! requested destination and bridges it onto a local TCP pair (the same
//! shape the webtunnel transport uses), so the unchanged relay — byte
//! accounting, first-flight segmentation, idle timeouts, shutdown —
//! carries the traffic. A successful return from [`open`] means Arti
//! established the Tor stream to the destination; client construction
//! alone never counts as a connection.
//!
//! Boundaries and limitations, stated plainly:
//!
//! - Bridges and pluggable transports go through Arti's own supported
//!   boundary only (the `pt-client` feature): torrc-style bridge lines
//!   plus Arti `TransportConfig`s — either *managed*, where Arti spawns
//!   an external PT binary the user provides, or *unmanaged*, where Arti
//!   connects to a loopback PT listener the user runs. This crate does
//!   not bundle or spawn anything itself, and the in-process WebTunnel
//!   bridge is *not* supplied to Arti: it is not wire-compatible with
//!   the Tor WebTunnel PT (see ADR 0008 §6). When bridge lines are
//!   configured, Arti is told to insist on them, so a bootstrap that
//!   cannot use them fails instead of silently using public relays.
//! - `.onion` destinations are not supported (no onion-service-client
//!   feature); Arti refuses them and the refusal is classified like any
//!   other stream failure.
//! - Arti refuses local-only destinations by default; such requests fail
//!   as endpoint refusals instead of connecting to local services over Tor.
//! - Bootstrap happens on demand inside the first connect attempts and is
//!   bounded by the caller's connect deadline. If a deadline fires while
//!   Arti is still bootstrapping, that attempt fails with `Timeout`;
//!   Arti's internal bootstrap continues in the background and later
//!   attempts reuse it — the client is never rebuilt per connection.
//! - Persistent state lives in Arti's own state/cache storage under the
//!   configured state directory (or Arti's OS-conventional defaults when
//!   none is configured). Nothing custom is invented here.

use std::fmt;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Instant;

use arti_client::config::pt::TransportConfigBuilder;
use arti_client::config::{
    BoolOrAuto, BridgeConfigBuilder, CfgPath, PtTransportName, TorClientConfigBuilder,
};
use arti_client::{BootstrapBehavior, ErrorKind, HasKind, TorClient, TorClientConfig};
use piyazche_core::ErrorCategory;
use tokio::io::{AsyncRead, AsyncWrite};
use tor_rtcompat::PreferredRuntime;

use super::{ConnectFailure, Destination, Host};

/// Validated Arti backend settings: where Arti keeps state, how many
/// Tokio worker threads its runtime may use, and the optional bridge /
/// pluggable-transport configuration. Built once at startup.
#[derive(Clone, PartialEq, Eq)]
pub struct ArtiSettings {
    /// Configured state directory; `None` selects Arti's defaults.
    state_dir: Option<PathBuf>,
    worker_threads: usize,
    /// Tor bridge lines, verbatim. Secrets: never logged or echoed.
    bridges: Vec<String>,
    /// Pluggable transports Arti may use for those bridges.
    pt_transports: Vec<ArtiPtTransport>,
}

impl ArtiSettings {
    /// Worker-thread bounds accepted here (configuration validates the
    /// same range first; this clamp is defence in depth for API users).
    pub const MIN_WORKER_THREADS: usize = 1;
    pub const MAX_WORKER_THREADS: usize = 16;

    /// Creates settings without bridges or pluggable transports (Arti
    /// dials the public network directly). `worker_threads` is clamped
    /// into [`Self::MIN_WORKER_THREADS`]..=[`Self::MAX_WORKER_THREADS`].
    pub fn new(state_dir: Option<PathBuf>, worker_threads: usize) -> Self {
        Self {
            state_dir,
            worker_threads: worker_threads
                .clamp(Self::MIN_WORKER_THREADS, Self::MAX_WORKER_THREADS),
            bridges: Vec::new(),
            pt_transports: Vec::new(),
        }
    }

    /// Sets the bridge lines and pluggable transports Arti should use.
    /// The lines are parsed by Arti when the client configuration is
    /// built; a line Arti cannot parse fails client construction with
    /// [`ArtiFailureKind::InvalidConfig`] before any network traffic.
    /// Transports without at least one bridge are rejected the same
    /// way, rather than being silently ignored by Arti.
    #[must_use]
    pub fn with_bridge_config(
        mut self,
        bridges: Vec<String>,
        pt_transports: Vec<ArtiPtTransport>,
    ) -> Self {
        self.bridges = bridges;
        self.pt_transports = pt_transports;
        self
    }

    /// Whether a state directory was explicitly configured. The path
    /// itself is never exposed for display.
    pub const fn has_state_dir(&self) -> bool {
        self.state_dir.is_some()
    }

    /// Tokio worker threads the backend runtime was built with.
    pub const fn worker_threads(&self) -> usize {
        self.worker_threads
    }

    /// Number of configured bridge lines. The lines themselves are
    /// secrets and are never exposed.
    pub const fn bridge_count(&self) -> usize {
        self.bridges.len()
    }

    /// Number of configured pluggable transports.
    pub const fn pt_transport_count(&self) -> usize {
        self.pt_transports.len()
    }
}

impl fmt::Debug for ArtiSettings {
    /// Redacted on purpose: the state directory may sit under a personal
    /// path and bridge lines are secrets, so neither may reach logs or
    /// diagnostics.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ArtiSettings")
            .field(
                "state_dir",
                &if self.state_dir.is_some() {
                    "<configured>"
                } else {
                    "<arti-default>"
                },
            )
            .field("worker_threads", &self.worker_threads)
            .field("bridges", &format!("<{} lines>", self.bridges.len()))
            .field("pt_transports", &self.pt_transports.len())
            .finish()
    }
}

/// One pluggable transport Arti can use to reach its bridges: the
/// protocol names it provides, and how Arti contacts it. Mirrors Arti's
/// own managed/unmanaged `TransportConfig` split exactly.
#[derive(Clone, PartialEq, Eq)]
pub struct ArtiPtTransport {
    protocols: Vec<String>,
    kind: ArtiPtTransportKind,
}

impl ArtiPtTransport {
    /// A managed transport: Arti launches `path` (with `arguments`) and
    /// speaks the PT protocol to it. The binary is the user's to provide
    /// and trust; this crate never bundles one.
    pub fn managed(
        protocols: Vec<String>,
        path: PathBuf,
        arguments: Vec<String>,
        run_on_startup: bool,
    ) -> Self {
        Self {
            protocols,
            kind: ArtiPtTransportKind::Managed {
                path,
                arguments,
                run_on_startup,
            },
        }
    }

    /// An unmanaged transport: Arti connects to a PT listener the user
    /// already runs at `proxy_addr`. Callers must pass a loopback
    /// address (the configuration layer enforces this).
    pub const fn unmanaged(protocols: Vec<String>, proxy_addr: SocketAddr) -> Self {
        Self {
            protocols,
            kind: ArtiPtTransportKind::Unmanaged { proxy_addr },
        }
    }

    /// Protocol names this transport provides.
    pub fn protocols(&self) -> &[String] {
        &self.protocols
    }

    /// How Arti contacts this transport.
    pub const fn kind(&self) -> &ArtiPtTransportKind {
        &self.kind
    }
}

impl fmt::Debug for ArtiPtTransport {
    /// The managed binary's path is redacted; protocol names and the
    /// loopback proxy address are not secrets.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ArtiPtTransport")
            .field("protocols", &self.protocols)
            .field("kind", &self.kind)
            .finish()
    }
}

/// How Arti contacts a pluggable transport (see [`ArtiPtTransport`]).
#[derive(Clone, PartialEq, Eq)]
pub enum ArtiPtTransportKind {
    /// Arti spawns and monitors the binary at `path`.
    Managed {
        path: PathBuf,
        arguments: Vec<String>,
        run_on_startup: bool,
    },
    /// Arti connects to an externally run listener at `proxy_addr`.
    Unmanaged { proxy_addr: SocketAddr },
}

impl fmt::Debug for ArtiPtTransportKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Managed {
                arguments,
                run_on_startup,
                ..
            } => f
                .debug_struct("Managed")
                .field("path", &"<configured>")
                .field("arguments", &arguments.len())
                .field("run_on_startup", run_on_startup)
                .finish(),
            Self::Unmanaged { proxy_addr } => f
                .debug_struct("Unmanaged")
                .field("proxy_addr", proxy_addr)
                .finish(),
        }
    }
}

/// Why Arti client initialization failed, classified for status and for
/// the transport-health record. Carries no paths, hosts, or Arti's own
/// error text (which may embed sensitive values).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtiFailureKind {
    /// The configuration Arti was built from is invalid or unusable
    /// (including a missing home directory for the default locations).
    InvalidConfig,
    /// Arti could not access its persistent state or cache storage.
    Filesystem,
    /// Anything else about building the client.
    Client,
}

impl ArtiFailureKind {
    /// Stable identifier for logs and status.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidConfig => "invalid_config",
            Self::Filesystem => "filesystem",
            Self::Client => "client",
        }
    }

    /// Maps an Arti error to a failure kind by its public error kind —
    /// never by parsing Arti's message text.
    fn from_kind(kind: ErrorKind) -> Self {
        match kind {
            ErrorKind::InvalidConfig
            | ErrorKind::InvalidConfigTransition
            | ErrorKind::NoHomeDirectory => Self::InvalidConfig,
            ErrorKind::FsPermissions
            | ErrorKind::PersistentStateAccessFailed
            | ErrorKind::PersistentStateCorrupted
            | ErrorKind::CacheAccessFailed
            | ErrorKind::CacheCorrupted
            | ErrorKind::KeystoreAccessFailed
            | ErrorKind::KeystoreCorrupted
            | ErrorKind::LocalResourceAlreadyInUse => Self::Filesystem,
            _ => Self::Client,
        }
    }
}

/// Backend lifecycle state, as reported by `status`-adjacent surfaces and
/// by the Arti transport health probe.
///
/// `Ready` means the Arti client object was created successfully. It does
/// **not** mean bootstrapped to the Tor network and it is not proof that
/// any destination is reachable: bootstrap happens on demand inside
/// connect attempts, and only an established stream proves connectivity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtiState {
    /// No client has been created yet (startup, or no connection tried).
    NotStarted,
    /// The client exists and connect attempts may use it.
    Ready,
    /// The most recent initialization attempt failed; the next attempt
    /// retries creation, so this state is a report, not a latch.
    Failed(ArtiFailureKind),
}

impl ArtiState {
    /// Stable identifier for logs and status.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotStarted => "not_started",
            Self::Ready => "ready",
            Self::Failed(_) => "failed",
        }
    }
}

/// Why the Arti backend could not be built or initialized. Messages are
/// fixed phrases; no configured path or Arti error text is included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArtiBackendError {
    /// The configured state directory or the resulting Arti configuration
    /// is unusable.
    InvalidConfig(&'static str),
    /// Arti's state/cache storage could not be accessed.
    Filesystem(&'static str),
    /// The Tokio runtime could not be created.
    Runtime(&'static str),
    /// The Arti client could not be constructed.
    Client(&'static str),
}

impl ArtiBackendError {
    /// Exit-code category for the CLI, mirroring the net crate's errors.
    pub fn category(&self) -> ErrorCategory {
        match self {
            Self::InvalidConfig(_) | Self::Filesystem(_) => ErrorCategory::Config,
            Self::Runtime(_) | Self::Client(_) => ErrorCategory::Unavailable,
        }
    }

    fn from_failure(kind: ArtiFailureKind) -> Self {
        match kind {
            ArtiFailureKind::InvalidConfig => {
                Self::InvalidConfig("arti configuration cannot be built from the settings")
            }
            ArtiFailureKind::Filesystem => {
                Self::Filesystem("arti state storage cannot be accessed")
            }
            ArtiFailureKind::Client => Self::Client("arti client cannot be constructed"),
        }
    }
}

impl fmt::Display for ArtiBackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (what, why) = match self {
            Self::InvalidConfig(why) => ("invalid arti configuration", why),
            Self::Filesystem(why) => ("arti state storage unavailable", why),
            Self::Runtime(why) => ("arti runtime unavailable", why),
            Self::Client(why) => ("arti client unavailable", why),
        };
        write!(f, "{what}: {why}")
    }
}

impl std::error::Error for ArtiBackendError {}

/// One Arti client plus the runtime it lives on, for the whole run.
///
/// The runtime is a multi-thread Tokio runtime owned here; the engine's
/// synchronous connection threads enter it with `block_on` per attempt,
/// and each established stream is pumped by one bridge thread that also
/// blocks on the runtime. No lock is held across a network operation:
/// the only serialized step is one-time client construction, which does
/// local filesystem setup and no Tor network traffic.
pub struct ArtiBackend {
    settings: ArtiSettings,
    /// Declared before `runtime` so dropping the backend stops Arti (its
    /// tasks wind down) before the runtime itself is dropped; bridge
    /// threads may still hold runtime clones and finish on their own.
    client: Mutex<Option<Arc<TorClient<PreferredRuntime>>>>,
    runtime: Arc<tokio::runtime::Runtime>,
    /// Serializes client construction so concurrent first connections
    /// build the client once, not once per thread.
    init_lock: Mutex<()>,
    state: Mutex<ArtiState>,
}

impl ArtiBackend {
    /// Creates the backend and its runtime. This is cheap and touches
    /// neither the filesystem nor the Tor network; call [`Self::init`]
    /// to construct the Arti client eagerly.
    pub fn new(settings: ArtiSettings) -> Result<Self, ArtiBackendError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(settings.worker_threads)
            .thread_name("piyazche-arti")
            .enable_all()
            .build()
            .map_err(|_| ArtiBackendError::Runtime("tokio runtime cannot be created"))?;
        Ok(Self {
            settings,
            runtime: Arc::new(runtime),
            client: Mutex::new(None),
            init_lock: Mutex::new(()),
            state: Mutex::new(ArtiState::NotStarted),
        })
    }

    /// The settings this backend was built from (paths stay redacted in
    /// `Debug` output).
    pub const fn settings(&self) -> &ArtiSettings {
        &self.settings
    }

    /// Current lifecycle state. Never blocks on network I/O.
    pub fn state(&self) -> ArtiState {
        *lock(&self.state)
    }

    /// Eagerly constructs the Arti client (idempotent: a ready client is
    /// reused, a failed attempt is retried). `run` calls this before
    /// binding the listener so an unusable state directory fails fast,
    /// the same way webtunnel trust material loads before bind. Success
    /// means the client object exists — not that Tor was reached.
    pub fn init(&self) -> Result<(), ArtiBackendError> {
        self.ensure_client()
            .map(|_| ())
            .map_err(ArtiBackendError::from_failure)
    }

    /// Returns the shared client, constructing it on first use. Creation
    /// is serialized; concurrent callers wait for the one construction
    /// and then share its result (success or failure).
    fn ensure_client(&self) -> Result<Arc<TorClient<PreferredRuntime>>, ArtiFailureKind> {
        if let Some(client) = lock(&self.client).clone() {
            return Ok(client);
        }
        let _guard = lock(&self.init_lock);
        if let Some(client) = lock(&self.client).clone() {
            return Ok(client);
        }
        let built = self.build_client();
        match built {
            Ok(client) => {
                *lock(&self.state) = ArtiState::Ready;
                *lock(&self.client) = Some(Arc::clone(&client));
                Ok(client)
            }
            Err(kind) => {
                *lock(&self.state) = ArtiState::Failed(kind);
                Err(kind)
            }
        }
    }

    fn build_client(&self) -> Result<Arc<TorClient<PreferredRuntime>>, ArtiFailureKind> {
        let config = self.build_config()?;
        // `PreferredRuntime::current` needs a runtime context, so client
        // construction runs inside our own runtime. The builder itself
        // is the documented library entry point; bootstrap behaviour is
        // OnDemand (the default), named explicitly so a future default
        // change upstream cannot surprise us.
        self.runtime.block_on(async {
            let runtime = PreferredRuntime::current().map_err(|_| ArtiFailureKind::Client)?;
            TorClient::with_runtime(runtime)
                .config(config)
                .bootstrap_behavior(BootstrapBehavior::OnDemand)
                .create_unbootstrapped()
                .map_err(|error| ArtiFailureKind::from_kind(error.kind()))
        })
    }

    fn build_config(&self) -> Result<TorClientConfig, ArtiFailureKind> {
        let mut builder = match &self.settings.state_dir {
            Some(state_dir) => {
                // Arti's supported, explicit-directory entry point. The
                // cache directory lives inside the configured state
                // directory so one configured path owns all Arti files.
                let cache_dir = state_dir.join("cache");
                std::fs::create_dir_all(state_dir).map_err(|_| ArtiFailureKind::Filesystem)?;
                std::fs::create_dir_all(&cache_dir).map_err(|_| ArtiFailureKind::Filesystem)?;
                TorClientConfigBuilder::from_directories(state_dir.clone(), cache_dir)
            }
            // Arti's defaults: OS-conventional state/cache locations,
            // resolved by Arti itself (and its failure reported by kind).
            None => TorClientConfig::builder(),
        };
        self.apply_bridge_config(&mut builder)?;
        builder.build().map_err(|_| ArtiFailureKind::InvalidConfig)
    }

    /// Folds the configured bridge lines and pluggable transports into
    /// Arti's `BridgesConfig`. Lines are parsed with Arti's own bridge-line
    /// grammar; any parse failure is [`ArtiFailureKind::InvalidConfig`]
    /// with no part of the line included. When bridges are configured,
    /// Arti is told to *insist* on them (`BoolOrAuto::Explicit(true)`):
    /// a bootstrap that cannot use them fails instead of silently
    /// falling back to public relays, matching this transport's
    /// no-silent-substitution rule. The in-process WebTunnel bridge is
    /// never involved here (see the module docs and ADR 0008 §6).
    fn apply_bridge_config(
        &self,
        builder: &mut TorClientConfigBuilder,
    ) -> Result<(), ArtiFailureKind> {
        let settings = &self.settings;
        if settings.bridges.is_empty() && settings.pt_transports.is_empty() {
            return Ok(());
        }
        if settings.bridges.is_empty() {
            // Transports without bridges would be silently inert in
            // Arti (bridges are auto-enabled only when lines exist).
            // Refuse the pointless configuration instead. The config
            // schema rejects this too; this is defence in depth for
            // direct API users.
            return Err(ArtiFailureKind::InvalidConfig);
        }
        let bridges = builder.bridges();
        bridges.enabled(BoolOrAuto::Explicit(true));
        for line in &settings.bridges {
            let parsed: BridgeConfigBuilder =
                line.parse().map_err(|_| ArtiFailureKind::InvalidConfig)?;
            bridges.bridges().push(parsed);
        }
        for transport in &settings.pt_transports {
            let mut transport_builder = TransportConfigBuilder::default();
            let mut protocols: Vec<PtTransportName> = Vec::with_capacity(transport.protocols.len());
            for protocol in &transport.protocols {
                let parsed: PtTransportName = protocol
                    .parse()
                    .map_err(|_| ArtiFailureKind::InvalidConfig)?;
                protocols.push(parsed);
            }
            transport_builder.protocols(protocols);
            match &transport.kind {
                ArtiPtTransportKind::Managed {
                    path,
                    arguments,
                    run_on_startup,
                } => {
                    transport_builder.path(CfgPath::new_literal(path.clone()));
                    if !arguments.is_empty() {
                        transport_builder.arguments(arguments.clone());
                    }
                    transport_builder.run_on_startup(*run_on_startup);
                }
                ArtiPtTransportKind::Unmanaged { proxy_addr } => {
                    transport_builder.proxy_addr(*proxy_addr);
                }
            }
            bridges.transports().push(transport_builder);
        }
        Ok(())
    }
}

// No manual Drop impl: field declaration order (client before runtime above)
// stops Arti first, and the runtime is dropped when the last bridge thread
// releases its clone. (tokio's `shutdown_background` consumes the Runtime
// and cannot be called through the shared Arc<Runtime>.)

impl fmt::Debug for ArtiBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ArtiBackend")
            .field("settings", &self.settings)
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

/// Opens one Arti stream to `destination` and returns the local stream
/// the relay will use, mirroring `webtunnel::open`'s contract. The whole
/// establishment (client creation if needed, bootstrap on demand, circuit
/// and stream setup) shares the engine's connect deadline.
///
/// Failure classification follows what Arti's public error kinds can
/// actually distinguish (see [`map_kind`]): exit-side refusals and
/// remote name failures are endpoint evidence; bootstrap, directory, and
/// circuit failures are transport evidence.
pub(crate) fn open(
    backend: &ArtiBackend,
    destination: &Destination,
    deadline: Instant,
) -> Result<TcpStream, ConnectFailure> {
    // Fail fast on an already-expired deadline, before any client work.
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or(ConnectFailure::Timeout)?;
    // Client construction failure is a backend problem, not a destination
    // problem: transport-dimension `Failed`, exactly like a webtunnel
    // settings failure at dial time. `run` normally surfaces this earlier
    // via `init`, before the listener binds.
    let client = backend
        .ensure_client()
        .map_err(|_| ConnectFailure::Failed)?;
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or(ConnectFailure::Timeout)?;
    let target: (String, u16) = match &destination.host {
        Host::Domain(name) => (name.clone(), destination.port),
        Host::Ip(ip) => (ip.to_string(), destination.port),
    };
    let connect = client.connect(target);
    let stream = backend.runtime.block_on(async move {
        match tokio::time::timeout(remaining, connect).await {
            Ok(Ok(stream)) => Ok(stream),
            Ok(Err(error)) => Err(map_kind(error.kind())),
            Err(_) => Err(ConnectFailure::Timeout),
        }
    })?;
    let (relay_end, bridge_end) = local_pair()?;
    bridge(&backend.runtime, stream, bridge_end)?;
    Ok(relay_end)
}

/// Maps Arti's public error kinds onto the engine's failure taxonomy.
///
/// Only kinds Arti can establish honestly are given endpoint meaning:
/// - `RemoteConnectionRefused` — the exit relay connected to the target
///   and the target refused: the path carried the attempt, so this is
///   endpoint evidence ([`ConnectFailure::Refused`]).
/// - `RemoteHostNotFound` / `InvalidStreamTarget` — the name/target could
///   not be used at the far side: endpoint evidence
///   ([`ConnectFailure::ResolutionFailed`]).
/// - `ForbiddenStreamTarget` — Arti's own policy refused the target form
///   (local-only or unsupported address kinds): endpoint evidence. The
///   destination was never contacted, but this classification keeps a
///   target-form refusal from being recorded as backend ill-health —
///   the safe side to err on, and consistent with refusing a name.
/// - exit/remote timeouts become [`ConnectFailure::Timeout`] (transport
///   dimension, as with direct TCP timeouts). `RemoteNetworkTimeout` is
///   genuinely ambiguous upstream — it can mean an overloaded exit or a
///   silent destination — and is not forced into endpoint evidence.
///
/// Everything else — Tor access failures, directory and bootstrap
/// problems, circuit collapse, state/cache/keystore access, shutdown —
/// is a transport failure. A destination failure therefore never marks
/// the whole Arti backend unhealthy, and a ready client never proves a
/// destination reachable.
#[must_use]
pub(crate) fn map_kind(kind: ErrorKind) -> ConnectFailure {
    match kind {
        ErrorKind::RemoteConnectionRefused | ErrorKind::ForbiddenStreamTarget => {
            ConnectFailure::Refused
        }
        ErrorKind::RemoteHostNotFound | ErrorKind::InvalidStreamTarget => {
            ConnectFailure::ResolutionFailed
        }
        ErrorKind::RemoteNetworkTimeout | ErrorKind::ExitTimeout | ErrorKind::TorNetworkTimeout => {
            ConnectFailure::Timeout
        }
        _ => ConnectFailure::Failed,
    }
}

/// The local TCP pair the relay talks to (same shape as webtunnel's):
/// one end returned to the caller, the other pumped to the far stream.
fn local_pair() -> Result<(TcpStream, TcpStream), ConnectFailure> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(map_local_failure)?;
    let relay_end = TcpStream::connect(listener.local_addr().map_err(map_local_failure)?)
        .map_err(map_local_failure)?;
    let (bridge_end, _) = listener.accept().map_err(map_local_failure)?;
    relay_end.set_nodelay(true).map_err(map_local_failure)?;
    bridge_end.set_nodelay(true).map_err(map_local_failure)?;
    Ok((relay_end, bridge_end))
}

fn map_local_failure(error: io::Error) -> ConnectFailure {
    let _ = error;
    ConnectFailure::Failed
}

/// Pumps bytes between an established stream and the local pair's bridge
/// end, on a named thread blocking on the backend runtime.
///
/// `copy_bidirectional` provides the half-close semantics the relay
/// expects: when either side finishes, the other side's write half is
/// shut down, and the thread (and the Arti stream) ends. The thread is
/// detached like webtunnel's bridge threads: the relay closing its
/// sockets is what ends it; if the backend goes away first, the runtime
/// is dropped when the last bridge thread releases its clone.
fn bridge<S>(
    runtime: &Arc<tokio::runtime::Runtime>,
    stream: S,
    local: TcpStream,
) -> Result<(), ConnectFailure>
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    // tokio's from_std requires a non-blocking socket and a runtime
    // context; the conversion therefore happens inside block_on below.
    local.set_nonblocking(true).map_err(map_local_failure)?;
    let mut stream = Box::pin(stream);
    let runtime = Arc::clone(runtime);
    thread::Builder::new()
        .name("piyazche-arti-bridge".into())
        .spawn(move || {
            runtime.block_on(async move {
                if let Ok(mut local) = tokio::net::TcpStream::from_std(local) {
                    let _ = tokio::io::copy_bidirectional(&mut stream, &mut local).await;
                }
            });
        })
        .map_err(map_local_failure)?;
    Ok(())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::time::Duration;

    #[test]
    fn error_kinds_map_to_the_documented_failures() {
        // Endpoint evidence: the path carried the attempt; the far side
        // refused or could not use the target.
        assert_eq!(
            map_kind(ErrorKind::RemoteConnectionRefused),
            ConnectFailure::Refused
        );
        assert_eq!(
            map_kind(ErrorKind::ForbiddenStreamTarget),
            ConnectFailure::Refused
        );
        assert_eq!(
            map_kind(ErrorKind::RemoteHostNotFound),
            ConnectFailure::ResolutionFailed
        );
        assert_eq!(
            map_kind(ErrorKind::InvalidStreamTarget),
            ConnectFailure::ResolutionFailed
        );
        // Timeouts stay transport evidence (documented ambiguity of the
        // remote timeout kind).
        assert_eq!(
            map_kind(ErrorKind::RemoteNetworkTimeout),
            ConnectFailure::Timeout
        );
        assert_eq!(map_kind(ErrorKind::ExitTimeout), ConnectFailure::Timeout);
        assert_eq!(
            map_kind(ErrorKind::TorNetworkTimeout),
            ConnectFailure::Timeout
        );
        // Backend/network problems are transport failures — a ready or
        // broken Arti client must never be blamed on, or credited to, a
        // destination.
        for kind in [
            ErrorKind::TorAccessFailed,
            ErrorKind::BootstrapRequired,
            ErrorKind::DirectoryExpired,
            ErrorKind::TorDirectoryError,
            ErrorKind::CircuitCollapse,
            ErrorKind::LocalNetworkError,
            ErrorKind::RemoteStreamClosed,
            ErrorKind::RemoteStreamReset,
            ErrorKind::RemoteStreamError,
            ErrorKind::RemoteNetworkFailed,
            ErrorKind::ExitPolicyRejected,
            ErrorKind::ReactorShuttingDown,
            ErrorKind::ArtiShuttingDown,
            ErrorKind::InvalidConfig,
            ErrorKind::FsPermissions,
            ErrorKind::PersistentStateAccessFailed,
            ErrorKind::CacheAccessFailed,
            ErrorKind::KeystoreAccessFailed,
        ] {
            assert_eq!(map_kind(kind), ConnectFailure::Failed, "{kind:?}");
        }
    }

    #[test]
    fn settings_clamp_worker_threads_and_redact_the_path() {
        assert_eq!(ArtiSettings::new(None, 0).worker_threads(), 1);
        assert_eq!(ArtiSettings::new(None, 999).worker_threads(), 16);
        let planted = "planted-secret-state-dir";
        let settings = ArtiSettings::new(Some(PathBuf::from(planted)), 2);
        let debug = format!("{settings:?}");
        assert!(
            !debug.contains(planted),
            "settings debug leaked the path: {debug}"
        );
        assert!(debug.contains("<configured>"));
    }

    #[test]
    fn settings_redact_bridge_lines_and_pt_paths() {
        let planted_line = "Bridge webtunnel 192.0.2.55:443 SECRETBRIDGEFINGERPRINT";
        let planted_path = "planted-secret-pt-path";
        let settings = ArtiSettings::new(None, 2).with_bridge_config(
            vec![planted_line.to_string()],
            vec![ArtiPtTransport::managed(
                vec!["webtunnel".to_string()],
                PathBuf::from(planted_path),
                vec![],
                false,
            )],
        );
        assert_eq!(settings.bridge_count(), 1);
        assert_eq!(settings.pt_transport_count(), 1);
        let debug = format!("{settings:?}");
        assert!(
            !debug.contains("SECRETBRIDGEFINGERPRINT"),
            "settings debug leaked the bridge line: {debug}"
        );
        assert!(
            !debug.contains(planted_path),
            "settings debug leaked the pt binary path: {debug}"
        );
    }

    #[test]
    fn build_config_accepts_bridges_and_pt_transports() {
        // Building the configuration performs no network traffic and
        // spawns nothing: managed binaries launch on demand inside
        // bootstrap, which these tests never trigger. The obfs4 line is
        // Arti's own documentation example (fictitious, well-formed).
        let backend = ArtiBackend::new(
            ArtiSettings::new(None, 1).with_bridge_config(
                vec!["Bridge obfs4 192.0.2.55:38114 316E643333645F6D79216558614D3931657A5F5F cert=YXJlIGZyZXF1ZW50bHkgZnVsbCBvZiBsaXR0bGUgbWVzc2FnZXMgeW91IGNhbiBmaW5kLg iat-mode=0".into()],
                vec![ArtiPtTransport::managed(
                    vec!["obfs4".into()],
                    PathBuf::from("/bin/true"),
                    vec![],
                    false,
                )],
            ),
        )
        .expect("backend");
        backend.build_config().expect("managed config builds");
        drop(backend);

        // Unmanaged loopback form, with a WebTunnel-shaped bridge line.
        let backend = ArtiBackend::new(
            ArtiSettings::new(None, 1).with_bridge_config(
                vec!["Bridge webtunnel 192.0.2.55:443 0123456789ABCDEF0123456789ABCDEF01234567 url=https://example.invalid/tunnel ver=1.0.0".into()],
                vec![ArtiPtTransport::unmanaged(
                    vec!["webtunnel".into()],
                    "127.0.0.1:11080".parse().expect("loopback addr"),
                )],
            ),
        )
        .expect("backend");
        backend.build_config().expect("unmanaged config builds");
        drop(backend);
    }

    #[test]
    fn build_config_rejects_unparseable_bridge_lines_without_echoing() {
        let planted = "planted-bridge-secret-garbage";
        let backend = ArtiBackend::new(ArtiSettings::new(None, 1).with_bridge_config(
            vec![format!("Bridge obfs4 not-an-address {planted}")],
            vec![],
        ))
        .expect("backend");
        assert!(matches!(
            backend.build_config(),
            Err(ArtiFailureKind::InvalidConfig)
        ));
        let error = backend.init().expect_err("init must fail");
        let text = error.to_string();
        assert!(
            !text.contains(planted),
            "error echoed the bridge line: {text}"
        );
    }

    #[test]
    fn build_config_rejects_transports_without_bridges() {
        // Arti would silently ignore transports when no bridges are
        // configured; the backend refuses instead (see
        // `apply_bridge_config`). The config schema rejects this too.
        let backend = ArtiBackend::new(ArtiSettings::new(None, 1).with_bridge_config(
            vec![],
            vec![ArtiPtTransport::unmanaged(
                vec!["webtunnel".into()],
                "127.0.0.1:11080".parse().expect("loopback addr"),
            )],
        ))
        .expect("backend");
        assert!(matches!(
            backend.build_config(),
            Err(ArtiFailureKind::InvalidConfig)
        ));
    }

    /// A unique empty directory under the OS temp dir, removed on drop.
    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "piyazche-arti-test-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            std::fs::create_dir_all(&dir).expect("temp dir");
            Self(dir)
        }
        fn path(&self) -> &PathBuf {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn init_constructs_once_and_is_idempotent() {
        let state = TempDir::new("init");
        let backend =
            ArtiBackend::new(ArtiSettings::new(Some(state.path().clone()), 1)).expect("backend");
        assert_eq!(backend.state(), ArtiState::NotStarted);
        backend.init().expect("first init");
        assert_eq!(backend.state(), ArtiState::Ready);
        // Repeated initialization reuses the same client; it does not
        // construct a second one (no Tor network traffic either way).
        backend.init().expect("second init");
        assert_eq!(backend.state(), ArtiState::Ready);
        let first = backend.ensure_client().expect("client");
        let second = backend.ensure_client().expect("client again");
        assert!(
            Arc::ptr_eq(&first, &second),
            "one shared client per backend"
        );
        // Dropping the backend shuts the runtime down in the background;
        // reaching this line after the drop is the assertion.
        drop(backend);
    }

    #[test]
    fn init_failure_is_classified_and_leaks_no_path() {
        // A regular file where a directory is required: deterministic,
        // offline, and independent of filesystem permissions. The holder
        // directory name carries the planted marker, so any leak of the
        // configured path into errors or Debug output is caught here.
        let holder = TempDir::new("planted-secret");
        let file = holder.path().join("not-a-directory");
        std::fs::write(&file, b"x").expect("plant file");
        let configured = file.join("state");
        let backend = ArtiBackend::new(ArtiSettings::new(Some(configured), 1)).expect("backend");
        let error = backend.init().expect_err("init must fail");
        assert_eq!(
            backend.state(),
            ArtiState::Failed(ArtiFailureKind::Filesystem)
        );
        let shown = format!("{error} {backend:?}");
        assert!(
            !shown.contains("planted-secret"),
            "init diagnostics leaked the configured path: {shown}"
        );
    }

    #[test]
    fn bridge_pumps_bytes_both_ways_over_a_local_pair() {
        // The far side is a Tokio duplex stream standing in for an Arti
        // DataStream: this proves the adapter's byte plumbing, not Tor
        // connectivity (which only a real stream can prove).
        let backend = ArtiBackend::new(ArtiSettings::new(None, 1)).expect("backend");
        let (far, mut peer) = tokio::io::duplex(64);
        let (mut relay_end, bridge_end) = local_pair().expect("local pair");
        bridge(&backend.runtime, far, bridge_end).expect("bridge spawns");
        // Up: relay -> bridge -> far side.
        relay_end.write_all(b"hello upstream").expect("write up");
        let mut up = [0u8; 14];
        backend
            .runtime
            .block_on(tokio::io::AsyncReadExt::read_exact(&mut peer, &mut up))
            .expect("read far side");
        assert_eq!(&up, b"hello upstream");
        // Down: far side -> bridge -> relay.
        backend
            .runtime
            .block_on(tokio::io::AsyncWriteExt::write_all(
                &mut peer,
                b"hello downstream",
            ))
            .expect("write down");
        let mut down = [0u8; 16];
        relay_end.read_exact(&mut down).expect("read relay side");
        assert_eq!(&down, b"hello downstream");
        // Closing the relay end ends the bridge thread and the far side.
        drop(relay_end);
        let mut tail = [0u8; 1];
        let read = backend.runtime.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(5),
                tokio::io::AsyncReadExt::read(&mut peer, &mut tail),
            )
            .await
        });
        assert!(
            matches!(read, Ok(Ok(0))),
            "far side sees EOF after relay close, got {read:?}"
        );
        drop(backend);
    }

    #[test]
    fn open_with_an_expired_deadline_is_timeout_before_any_work() {
        let state = TempDir::new("deadline");
        let backend =
            ArtiBackend::new(ArtiSettings::new(Some(state.path().clone()), 1)).expect("backend");
        let destination = Destination {
            host: Host::Domain("example.com".into()),
            port: 80,
        };
        let past = Instant::now() - Duration::from_secs(1);
        assert_eq!(
            open(&backend, &destination, past).err(),
            Some(ConnectFailure::Timeout)
        );
        assert_eq!(
            backend.state(),
            ArtiState::NotStarted,
            "an expired deadline must not construct a client"
        );
    }

    /// Live-network smoke test: establishes a REAL Tor stream through
    /// Arti and exchanges bytes with the destination. Ignored by default
    /// because CI must be deterministic and must not require the public
    /// Tor network; run manually with
    /// `cargo test -p piyazche-net --features arti-transport -- --ignored live_stream`.
    /// This is the only test whose success proves Tor connectivity; every
    /// other arti test is offline and proves plumbing or classification.
    #[test]
    #[ignore = "live Tor network test; run explicitly with --ignored"]
    fn live_stream_reaches_a_real_destination() {
        let state = TempDir::new("live");
        let backend =
            ArtiBackend::new(ArtiSettings::new(Some(state.path().clone()), 2)).expect("backend");
        backend.init().expect("init constructs the client");
        let destination = Destination {
            host: Host::Domain("example.com".into()),
            port: 80,
        };
        // A cold Arti cache may need minutes to bootstrap; the deadline
        // bounds the whole establishment, exactly as under `run`.
        let deadline = Instant::now() + Duration::from_secs(180);
        let mut stream = open(&backend, &destination, deadline).expect("real Tor stream");
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .expect("read timeout");
        stream
            .write_all(b"GET / HTTP/1.0\r\nHost: example.com\r\n\r\n")
            .expect("write request");
        let mut buf = [0u8; 64];
        let n = stream.read(&mut buf).expect("read response");
        assert!(n > 0, "destination sent no bytes");
        assert!(
            buf[..n].windows(4).any(|w| w == b"HTTP"),
            "response does not look like HTTP"
        );
    }

    /// Live bridge smoke test, manual only: Arti over a real bridge
    /// through a real pluggable-transport binary the operator provides.
    /// The bridge line is a secret supplied by environment, never by
    /// repository files or CI:
    ///
    /// - `PIYAZCHE_LIVE_ARTI_BRIDGE_LINE`: one torrc-style bridge line.
    /// - `PIYAZCHE_LIVE_ARTI_PT_PATH`: absolute path to the PT binary;
    ///   for a WebTunnel bridge this must be a WebTunnel-capable PT
    ///   client binary (this crate bundles none).
    /// - `PIYAZCHE_LIVE_ARTI_PT_PROTOCOL`: the protocol name the bridge
    ///   line uses (default `webtunnel`).
    ///
    /// Run explicitly, for example:
    /// `PIYAZCHE_LIVE_ARTI_BRIDGE_LINE='Bridge webtunnel …' \
    ///  PIYAZCHE_LIVE_ARTI_PT_PATH=/absolute/path/to/pt-binary \
    ///  cargo test -p piyazche-net --features arti-transport -- --ignored live_stream_over_a_bridge`
    #[test]
    #[ignore = "live bridge Tor test; needs operator-provided bridge line and PT binary via env"]
    fn live_stream_over_a_bridge_reaches_a_real_destination() {
        let bridge_line = std::env::var("PIYAZCHE_LIVE_ARTI_BRIDGE_LINE")
            .expect("set PIYAZCHE_LIVE_ARTI_BRIDGE_LINE to a torrc-style bridge line");
        let pt_path = std::env::var("PIYAZCHE_LIVE_ARTI_PT_PATH")
            .expect("set PIYAZCHE_LIVE_ARTI_PT_PATH to an absolute PT binary path");
        let protocol = std::env::var("PIYAZCHE_LIVE_ARTI_PT_PROTOCOL")
            .unwrap_or_else(|_| "webtunnel".to_string());
        let state = TempDir::new("live-bridge");
        let backend = ArtiBackend::new(
            ArtiSettings::new(Some(state.path().clone()), 2).with_bridge_config(
                vec![bridge_line],
                vec![ArtiPtTransport::managed(
                    vec![protocol],
                    PathBuf::from(pt_path),
                    vec![],
                    false,
                )],
            ),
        )
        .expect("backend");
        backend.init().expect("init constructs the client");
        let destination = Destination {
            host: Host::Domain("example.com".into()),
            port: 80,
        };
        // Bridge bootstrap can be slow; the deadline bounds the whole
        // establishment exactly as under `run`. Failure here is honest
        // evidence about the bridge/PT path, never about plumbing.
        let deadline = Instant::now() + Duration::from_secs(300);
        let mut stream =
            open(&backend, &destination, deadline).expect("real Tor stream over bridge");
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .expect("read timeout");
        stream
            .write_all(b"GET / HTTP/1.0\r\nHost: example.com\r\n\r\n")
            .expect("write request");
        let mut buf = [0u8; 64];
        let n = stream.read(&mut buf).expect("read response");
        assert!(n > 0, "destination sent no bytes");
        assert!(
            buf[..n].windows(4).any(|w| w == b"HTTP"),
            "response does not look like HTTP"
        );
    }
}
