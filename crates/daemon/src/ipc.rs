//! Current-user local history transport. On Windows the endpoint is a real
//! named pipe created with a protected DACL that grants only the current user;
//! Unix uses a Unix domain socket in a 0700 directory. Requests and replies
//! are bounded length-prefixed frames, and one client connection can carry
//! multiple sequential queries.

use crate::{ExecutionError, SessionHistory, history::Response};
use flint_core::NativeToolCancellationToken;
use flint_protocol::BackendError;
use interprocess::{
    ConnectWaitMode,
    local_socket::{
        tokio::{Listener, Stream},
        traits::tokio::Listener as _,
    },
};
use private_fs::PrivateDir;
use std::{
    future::Future,
    io,
    path::{Path, PathBuf},
    sync::Arc,
    thread::{self, JoinHandle},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    runtime::{Builder, Runtime},
    sync::watch,
    task::JoinSet,
    time::timeout,
};

mod transport;
use transport::{LocalTransport, Platform};

const MAX_REQUEST_BYTES: usize = 1024;
// A 64 KiB prompt may expand sixfold under JSON escaping.
const DESKTOP_REQUEST_BYTES: usize = 400 * 1024;
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_CONNECTIONS: usize = 8;
const CLIENT_TIMEOUT: Duration = Duration::from_secs(5);

type IpcResult<T> = std::result::Result<T, LocalIpcError>;

#[derive(Debug, thiserror::Error)]
pub enum LocalIpcError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    History(#[from] ExecutionError),
    #[error(transparent)]
    Private(#[from] private_fs::Error),
    #[error("invalid local history endpoint")]
    InvalidEndpoint,
    #[error("local history frame exceeds its byte budget")]
    FrameTooLarge,
    #[error("local history connection closed before a complete response")]
    Closed,
    #[error("invalid local history response frame")]
    InvalidFrame,
    #[error("local history request rejected: {0:?}")]
    Backend(BackendError),
    #[error("local history worker failed")]
    Worker,
}

/// A validated filesystem path on Unix or named-pipe path on Windows for one
/// local history endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalHistoryEndpoint {
    path: PathBuf,
    directory: Option<PathBuf>,
}

impl LocalHistoryEndpoint {
    /// The same per-user address for both desktop and command-line clients.
    /// Resolving it never opens the store or starts a second execution owner.
    pub fn default_desktop() -> IpcResult<Self> {
        let mut endpoint = Self::new(Platform::desktop_address()?)?;
        endpoint.directory = Self::default_store_directory();
        Ok(endpoint)
    }

    /// Offline operations do not need a valid pipe name or Unix socket path.
    pub fn default_store_directory() -> Option<PathBuf> {
        Platform::desktop_store()
            .ok()
            .filter(|path| Self::is_local_store(path))
    }

    pub fn new(path: impl Into<PathBuf>) -> IpcResult<Self> {
        let path = path.into();
        Platform::validate(&path)?;
        Ok(Self {
            path,
            directory: None,
        })
    }

    /// Derives the endpoint a trusted client should connect to from the same
    /// private directory passed to [`LocalHistoryServer::bind`].
    pub fn for_directory(directory: &Path) -> IpcResult<Self> {
        if !directory.is_absolute() {
            return Err(LocalIpcError::InvalidEndpoint);
        }
        let mut endpoint = Self::new(Platform::address(directory)?)?;
        endpoint.directory = Some(directory.to_owned());
        Ok(endpoint)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the private store when this endpoint was derived from a
    /// directory. Custom named endpoints deliberately have no inferred path.
    pub fn store_directory(&self) -> Option<&Path> {
        self.directory
            .as_deref()
            .filter(|path| Self::is_local_store(path))
    }

    fn is_local_store(path: &Path) -> bool {
        #[cfg(windows)]
        {
            use std::path::{Component, Prefix};
            if !matches!(path.components().next(), Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            {
                return false;
            }
        }
        path.is_absolute()
    }
}

fn frame_length(header: [u8; 4], max: usize) -> io::Result<usize> {
    let length = u32::from_be_bytes(header) as usize;
    if length == 0 || length > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame length outside allowed bounds",
        ));
    }
    Ok(length)
}

fn frame_header(payload_len: usize, max: usize) -> io::Result<[u8; 4]> {
    if payload_len == 0 || payload_len > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "frame length outside allowed bounds",
        ));
    }
    let length = u32::try_from(payload_len)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame too large"))?;
    Ok(length.to_be_bytes())
}

async fn with_timeout<T>(future: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    match timeout(CLIENT_TIMEOUT, future).await {
        Ok(result) => result,
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "local history I/O timed out",
        )),
    }
}

async fn read_rest_after_first<R: AsyncRead + Unpin>(
    reader: &mut R,
    first: u8,
    max: usize,
) -> io::Result<Vec<u8>> {
    let mut header = [0_u8; 4];
    header[0] = first;
    reader.read_exact(&mut header[1..]).await?;
    let length = frame_length(header, max)?;
    let mut payload = vec![0_u8; length];
    reader.read_exact(&mut payload).await?;
    Ok(payload)
}

async fn read_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
    max: usize,
) -> io::Result<Option<Vec<u8>>> {
    let mut first = [0_u8; 1];
    loop {
        match reader.read(&mut first).await {
            Ok(0) => return Ok(None),
            Ok(1) => break,
            Ok(_) => {
                return Err(io::Error::other("one-byte read returned too many bytes"));
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    read_rest_after_first(reader, first[0], max).await.map(Some)
}

async fn read_request_frame(stream: &mut Stream, max: usize) -> io::Result<Option<Vec<u8>>> {
    let mut first = [0_u8; 1];
    loop {
        match stream.read(&mut first).await {
            Ok(0) => return Ok(None),
            Ok(1) => break,
            Ok(_) => {
                return Err(io::Error::other("one-byte read returned too many bytes"));
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    with_timeout(read_rest_after_first(stream, first[0], max))
        .await
        .map(Some)
}

async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    payload: &[u8],
    max: usize,
) -> io::Result<()> {
    let header = frame_header(payload.len(), max)?;
    writer.write_all(&header).await?;
    writer.write_all(payload).await?;
    writer.flush().await
}

fn error_payload(error: BackendError) -> Vec<u8> {
    let mut payload = vec![1_u8];
    match serde_json::to_vec(&error) {
        Ok(encoded) => payload.extend_from_slice(&encoded),
        Err(_) => payload.extend_from_slice(
            br#"{"type":"Unavailable","reason":"history error serialization failed"}"#,
        ),
    }
    payload
}

struct ResponseFrame(Vec<u8>);

impl io::Write for ResponseFrame {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_RESPONSE_BYTES - self.0.len() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        // A large string can leave a non-power-of-two capacity. Avoid doubling
        // that allocation past the frame budget on the next small write.
        let capacity = self.0.capacity();
        if capacity > MAX_RESPONSE_BYTES / 2 && self.0.len() + bytes.len() > capacity {
            self.0.reserve_exact(MAX_RESPONSE_BYTES - self.0.len());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn encode_page(page: &impl serde::Serialize) -> Response {
    // Include the success byte in the budget. JSON escaping can expand text sixfold.
    let mut frame = ResponseFrame(vec![0]);
    serde_json::to_writer(&mut frame, page).map_err(|error| {
        if error.io_error_kind() == Some(io::ErrorKind::FileTooLarge) {
            BackendError::Rejected {
                reason: "history page too large for local delivery; request fewer turns".into(),
            }
        } else {
            BackendError::Unavailable {
                reason: "history page serialization failed".into(),
            }
        }
    })?;
    Ok(frame.0)
}

async fn send_response(stream: &mut Stream, response: Response) -> io::Result<()> {
    let payload = response.unwrap_or_else(error_payload);
    with_timeout(write_frame(stream, &payload, MAX_RESPONSE_BYTES)).await
}

fn dispose_history(history: Arc<SessionHistory>) {
    if let Ok(history) = Arc::try_unwrap(history) {
        let _ = history.shutdown_blocking();
    }
}

/// Trusted, scoped local endpoint. `directory` must be absolute and its parent
/// must already exist; the final directory is created or verified as private.
pub struct LocalHistoryServer {
    endpoint: LocalHistoryEndpoint,
    history: Option<Arc<SessionHistory>>,
    stop: watch::Sender<bool>,
    accept: Option<JoinHandle<IpcResult<()>>>,
    private_dir: Option<PrivateDir>,
    #[cfg(unix)]
    lease: transport::SocketLease,
}

impl LocalHistoryServer {
    pub fn bind(store: &Path, session: &str, directory: &Path) -> IpcResult<Self> {
        Self::start(store, session, directory, None)
    }

    pub(crate) fn start(
        store: &Path,
        session: &str,
        directory: &Path,
        owner: Option<NativeToolCancellationToken>,
    ) -> IpcResult<Self> {
        Self::launch(store, Some(session), directory, owner, None)
    }

    pub fn desktop(store: &Path) -> IpcResult<Self> {
        Self::launch(store, None, store, None, None)
    }

    pub fn default_desktop() -> IpcResult<Self> {
        let endpoint = LocalHistoryEndpoint::default_desktop()?;
        let store = Platform::desktop_store()?;
        Self::launch(&store, None, &store, None, Some(endpoint))
    }

    fn launch(
        store: &Path,
        session: Option<&str>,
        directory: &Path,
        owner: Option<NativeToolCancellationToken>,
        endpoint: Option<LocalHistoryEndpoint>,
    ) -> IpcResult<Self> {
        if !directory.is_absolute() || directory.parent().is_none_or(|parent| !parent.is_dir()) {
            return Err(LocalIpcError::InvalidEndpoint);
        }
        let private = Platform::private_dir(directory, session.is_none())?;
        #[cfg(unix)]
        let mut lease = transport::SocketLease::acquire(directory)?;
        // A standalone Unix daemon must unlink its socket on Ctrl+C.
        let interruptible = owner.is_some() || (cfg!(unix) && endpoint.is_some());
        let history = Arc::new(SessionHistory::bind_with_encoder(
            store,
            session,
            encode_page,
            Some(encode_page),
        )?);
        let prepared = (|| -> IpcResult<(PrivateDir, LocalHistoryEndpoint, Runtime, Listener)> {
            let endpoint = match endpoint {
                Some(value) => value,
                None => LocalHistoryEndpoint::for_directory(directory)?,
            };
            let runtime = Builder::new_current_thread().enable_all().build()?;
            #[cfg(unix)]
            lease.prepare(&runtime, endpoint.path())?;
            let listener = runtime.block_on(Platform::listen(endpoint.path()))?;
            #[cfg(unix)]
            lease.remember(endpoint.path())?;
            Ok((private, endpoint, runtime, listener))
        })();
        let (private, endpoint, runtime, listener) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                dispose_history(history);
                return Err(error);
            }
        };
        let (stop, stop_rx) = watch::channel(false);
        let accept_history = Arc::clone(&history);
        let accept = thread::Builder::new()
            .name("flint-history-ipc".into())
            .spawn(move || {
                runtime.block_on(serve_loop(
                    listener,
                    accept_history,
                    stop_rx,
                    owner,
                    interruptible,
                ))
            });
        let accept = match accept {
            Ok(accept) => accept,
            Err(error) => {
                #[cfg(unix)]
                let released = lease
                    .verify(endpoint.path())
                    .and_then(|()| Platform::release(endpoint.path()));
                #[cfg(windows)]
                let released = Platform::release(endpoint.path());
                drop(private);
                dispose_history(history);
                released?;
                return Err(error.into());
            }
        };
        Ok(Self {
            endpoint,
            history: Some(history),
            stop,
            accept: Some(accept),
            private_dir: Some(private),
            #[cfg(unix)]
            lease,
        })
    }

    pub fn endpoint(&self) -> &LocalHistoryEndpoint {
        &self.endpoint
    }

    fn cleanup(&mut self) -> IpcResult<()> {
        let mut failure = None;
        let _ = self.stop.send(true);
        if let Some(handle) = self.accept.take() {
            match handle.join() {
                Ok(Ok(())) => {}
                Ok(Err(error)) => failure = Some(error),
                Err(_) => failure = Some(LocalIpcError::Worker),
            }
        }
        if let Some(private) = self.private_dir.take() {
            #[cfg(unix)]
            let released = self
                .lease
                .verify(self.endpoint.path())
                .and_then(|()| Platform::release(self.endpoint.path()));
            #[cfg(windows)]
            let released = Platform::release(self.endpoint.path());
            if let Err(error) = released
                && failure.is_none()
            {
                failure = Some(error.into());
            }
            drop(private);
        }
        if let Some(history) = self.history.take() {
            match Arc::try_unwrap(history) {
                Ok(history) => {
                    if let Err(error) = history.shutdown_blocking()
                        && failure.is_none()
                    {
                        failure = Some(error.into());
                    }
                }
                Err(_) => {
                    if failure.is_none() {
                        failure = Some(LocalIpcError::Worker);
                    }
                }
            }
        }
        match failure {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    pub fn shutdown(mut self) -> IpcResult<()> {
        self.cleanup()
    }

    /// Own the listener independently of any single client or stdin handle.
    pub fn wait(mut self) -> IpcResult<()> {
        let handle = self.accept.take().ok_or(LocalIpcError::Worker)?;
        let result = handle.join().map_err(|_| LocalIpcError::Worker)?;
        self.cleanup()?;
        result
    }
}

impl Drop for LocalHistoryServer {
    fn drop(&mut self) {
        let _ = self.cleanup();
    }
}

async fn serve_loop(
    listener: Listener,
    history: Arc<SessionHistory>,
    mut stop: watch::Receiver<bool>,
    owner: Option<NativeToolCancellationToken>,
    interruptible: bool,
) -> IpcResult<()> {
    let mut tasks = JoinSet::new();
    let mut failure = None;
    let interrupt = tokio::signal::ctrl_c();
    tokio::pin!(interrupt);
    loop {
        while let Some(joined) = tasks.try_join_next() {
            if let Err(error) = joined
                && !error.is_cancelled()
                && failure.is_none()
            {
                failure = Some(LocalIpcError::Worker);
            }
        }
        if *stop.borrow() {
            break;
        }
        tokio::select! {
            biased;
            result = &mut interrupt, if interruptible => {
                failure = result.err().map(LocalIpcError::Io);
                break;
            }
            changed = stop.changed() => {
                if changed.is_err() || *stop.borrow() {
                    break;
                }
            }
            _ = history.stopping() => break,
            accepted = listener.accept() => {
                match accepted {
                    Ok(stream) => {
                        if tasks.len() >= MAX_CONNECTIONS {
                            drop(stream);
                            continue;
                        }
                        let connection_history = Arc::clone(&history);
                        let connection_stop = stop.clone();
                        tasks.spawn(serve_connection(stream, connection_history, connection_stop));
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => {
                        failure = Some(LocalIpcError::Io(error));
                        break;
                    }
                }
            }
        }
    }
    // Cancel the pending accept while the I/O driver is still running.
    drop(listener);
    if let Some(token) = owner {
        token.cancel();
    }
    tasks.abort_all();
    while let Some(joined) = tasks.join_next().await {
        if let Err(error) = joined
            && !error.is_cancelled()
            && failure.is_none()
        {
            failure = Some(LocalIpcError::Worker);
        }
    }
    // Give pending accept cancellation one turn before dropping the I/O driver.
    tokio::task::yield_now().await;
    match failure {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

async fn serve_connection(
    mut stream: Stream,
    history: Arc<SessionHistory>,
    mut stop: watch::Receiver<bool>,
) {
    // Unforgeable, process-local lifetime for one-shot desktop decisions.
    let connection = Arc::new(());
    let limit = if history.is_desktop() {
        DESKTOP_REQUEST_BYTES
    } else {
        MAX_REQUEST_BYTES
    };
    loop {
        if *stop.borrow() {
            break;
        }
        let request = tokio::select! {
            biased;
            _ = stop.changed() => break,
            request = read_request_frame(&mut stream, limit) => request,
        };
        match request {
            Ok(Some(request)) => {
                let (response, shutdown) = tokio::select! {
                    biased;
                    _ = stop.changed() => break,
                    response = history.query_ipc(&request, Arc::downgrade(&connection)) => response,
                };
                if *stop.borrow() {
                    break;
                }
                let sent = tokio::select! {
                    biased;
                    _ = stop.changed() => false,
                    result = send_response(&mut stream, response) => result.is_ok(),
                };
                if !sent || shutdown.is_some() {
                    break;
                }
            }
            Ok(None) => break,
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                let payload = error_payload(BackendError::Rejected {
                    reason: "invalid or oversized local history frame".into(),
                });
                let _ = tokio::select! {
                    biased;
                    _ = stop.changed() => false,
                    result = with_timeout(write_frame(&mut stream, &payload, MAX_RESPONSE_BYTES)) => result.is_ok(),
                };
                break;
            }
            Err(_) => break,
        }
    }
}

fn decode_response(frame: Vec<u8>) -> IpcResult<Vec<u8>> {
    let Some((&status, rest)) = frame.split_first() else {
        return Err(LocalIpcError::InvalidFrame);
    };
    match status {
        0 => Ok(rest.to_vec()),
        1 => {
            let error: BackendError =
                serde_json::from_slice(rest).map_err(|_| LocalIpcError::InvalidFrame)?;
            Err(LocalIpcError::Backend(error))
        }
        _ => Err(LocalIpcError::InvalidFrame),
    }
}

/// Blocking local client. Use one connection for sequential warm queries or a
/// new connection for cold connection measurements.
pub struct LocalHistoryClient {
    stream: Option<Stream>,
    runtime: Runtime,
}

impl LocalHistoryClient {
    pub fn connect(endpoint: &LocalHistoryEndpoint) -> IpcResult<Self> {
        // Verify the socket directory without creating it or opening a database.
        #[cfg(unix)]
        let _private = PrivateDir::open(
            endpoint
                .path()
                .parent()
                .ok_or(LocalIpcError::InvalidEndpoint)?,
        )?;
        let runtime = Builder::new_current_thread().enable_all().build()?;
        let wait = ConnectWaitMode::Timeout(CLIENT_TIMEOUT);
        let stream = runtime.block_on(with_timeout(Platform::connect(endpoint.path(), wait)))?;
        Ok(Self {
            stream: Some(stream),
            runtime,
        })
    }

    /// Reconnect after I/O or framing errors. Only a complete, recognized reply
    /// restores the request/response boundary for the next query.
    pub fn query(&mut self, request_json: &[u8]) -> IpcResult<Vec<u8>> {
        self.exchange(request_json, MAX_REQUEST_BYTES)
    }

    pub fn command(
        &mut self,
        command: &flint_protocol::DesktopCommand,
    ) -> IpcResult<flint_protocol::DesktopReply> {
        let request = serde_json::to_vec(command).map_err(|_| LocalIpcError::InvalidFrame)?;
        let reply = self.exchange(&request, DESKTOP_REQUEST_BYTES)?;
        serde_json::from_slice(&reply).map_err(|_| LocalIpcError::InvalidFrame)
    }

    fn exchange(&mut self, request_json: &[u8], limit: usize) -> IpcResult<Vec<u8>> {
        if request_json.is_empty() || request_json.len() > limit {
            return Err(LocalIpcError::FrameTooLarge);
        }
        let mut stream = self.stream.take().ok_or(LocalIpcError::Closed)?;
        let frame = self.runtime.block_on(async {
            with_timeout(write_frame(&mut stream, request_json, limit)).await?;
            with_timeout(read_frame(&mut stream, MAX_RESPONSE_BYTES))
                .await?
                .ok_or(LocalIpcError::Closed)
        })?;
        let response = decode_response(frame);
        if matches!(response, Ok(_) | Err(LocalIpcError::Backend(_))) {
            self.stream = Some(stream);
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_requires_a_local_absolute_name() {
        assert!(LocalHistoryEndpoint::for_directory(Path::new("relative")).is_err());
        assert!(LocalHistoryEndpoint::new("relative").is_err());
        #[cfg(windows)]
        {
            for invalid in [r"\\host\pipe\remote", r"\\.\pipe\", r"\\.\pipe\bad/name"] {
                assert!(LocalHistoryEndpoint::new(invalid).is_err());
            }
            assert!(LocalHistoryEndpoint::new(format!(r"\\.\pipe\{}", "x".repeat(201))).is_err());
            assert!(LocalHistoryEndpoint::new(r"\\.\pipe\flint-test").is_ok());
        }
        #[cfg(unix)]
        {
            assert!(LocalHistoryEndpoint::new(format!("/{}", "x".repeat(99))).is_err());
            assert!(LocalHistoryEndpoint::new("/tmp/bad\0socket").is_err());
            assert!(LocalHistoryEndpoint::new("/tmp/flint-test").is_ok());
        }
    }

    #[cfg(unix)]
    #[test]
    fn default_desktop_socket_uses_the_private_store() -> IpcResult<()> {
        let store = Platform::desktop_store()?;
        assert_eq!(store.file_name().and_then(|s| s.to_str()), Some(".flint"));
        assert_eq!(
            LocalHistoryEndpoint::default_desktop()?,
            LocalHistoryEndpoint::for_directory(&store)?
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn socket_cleanup_refuses_a_replacement_file() -> IpcResult<()> {
        let temp = tempfile::tempdir()?;
        let endpoint = LocalHistoryEndpoint::for_directory(temp.path())?;
        std::fs::write(endpoint.path(), b"replacement")?;
        assert!(Platform::release(endpoint.path()).is_err());
        assert_eq!(std::fs::read(endpoint.path())?, b"replacement");
        Ok(())
    }

    #[test]
    fn invalid_response_cannot_leave_stale_bytes_for_the_next_query() -> IpcResult<()> {
        let temp = tempfile::tempdir()?;
        let directory = temp.path().join("ipc");
        let _private = PrivateDir::ensure(&directory)?;
        let endpoint = LocalHistoryEndpoint::for_directory(&directory)?;
        let runtime = Builder::new_current_thread().enable_all().build()?;
        let listener = runtime.block_on(Platform::listen(endpoint.path()))?;
        let peer = thread::spawn(move || {
            runtime.block_on(async {
                let mut socket = with_timeout(listener.accept()).await?;
                let request = with_timeout(read_frame(&mut socket, MAX_REQUEST_BYTES)).await?;
                assert_eq!(request.as_deref(), Some(b"first".as_slice()));
                // Invalid length followed by bytes resembling a successful response.
                with_timeout(socket.write_all(&[0, 0, 0, 0, 0, 0, 0, 2, 0, b'x'])).await?;
                with_timeout(read_frame(&mut socket, MAX_REQUEST_BYTES)).await
            })
        });
        let mut client = LocalHistoryClient::connect(&endpoint)?;
        assert!(
            matches!(client.query(b"first"), Err(LocalIpcError::Io(error)) if error.kind() == io::ErrorKind::InvalidData)
        );
        let retry = client.query(b"second");
        drop(client);
        let received = peer.join().expect("peer finished");
        assert!(
            matches!(retry, Err(LocalIpcError::Closed)),
            "unexpected retry: {retry:?}"
        );
        match received {
            Ok(request) => assert!(request.is_none()),
            Err(error) => assert!(matches!(
                error.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
            )),
        }
        Ok(())
    }

    #[test]
    fn response_writer_counts_status_and_rejects_overflow_before_appending() {
        use std::io::Write;

        let mut frame = ResponseFrame(vec![0; MAX_RESPONSE_BYTES - 1]);
        assert_eq!(
            frame.write_all(b"ab").expect_err("crosses limit").kind(),
            io::ErrorKind::FileTooLarge
        );
        assert_eq!(frame.0.len(), MAX_RESPONSE_BYTES - 1);
        frame.write_all(b"a").expect("exact frame size");
        assert_eq!(frame.0.len(), MAX_RESPONSE_BYTES);
        assert_eq!(frame.0.capacity(), MAX_RESPONSE_BYTES);
        assert_eq!(
            frame.write_all(b"b").expect_err("frame full").kind(),
            io::ErrorKind::FileTooLarge
        );
        assert_eq!(frame.0.len(), MAX_RESPONSE_BYTES);
    }

    #[tokio::test]
    async fn frames_round_trip_and_reject_empty_oversized_or_truncated_inputs() {
        let (mut writer, mut reader) = tokio::io::duplex(128);
        write_frame(&mut writer, b"hello", MAX_REQUEST_BYTES)
            .await
            .expect("write frame");
        assert_eq!(
            read_frame(&mut reader, MAX_REQUEST_BYTES)
                .await
                .expect("read frame"),
            Some(b"hello".to_vec())
        );
        drop(writer);
        assert_eq!(
            read_frame(&mut reader, MAX_REQUEST_BYTES)
                .await
                .expect("clean EOF"),
            None
        );
        let (mut writer, _reader) = tokio::io::duplex(16);
        assert!(
            write_frame(&mut writer, b"", MAX_REQUEST_BYTES)
                .await
                .is_err()
        );
        assert!(
            write_frame(
                &mut writer,
                &vec![0_u8; MAX_REQUEST_BYTES + 1],
                MAX_REQUEST_BYTES
            )
            .await
            .is_err()
        );
        let (mut writer, mut reader) = tokio::io::duplex(16);
        writer.write_all(&[0_u8; 4]).await.expect("zero length");
        drop(writer);
        assert_eq!(
            read_frame(&mut reader, MAX_REQUEST_BYTES)
                .await
                .expect_err("zero length")
                .kind(),
            io::ErrorKind::InvalidData
        );
        let (mut writer, mut reader) = tokio::io::duplex(16);
        writer
            .write_all(&(MAX_REQUEST_BYTES as u32 + 1).to_be_bytes())
            .await
            .expect("oversized header");
        drop(writer);
        assert_eq!(
            read_frame(&mut reader, MAX_REQUEST_BYTES)
                .await
                .expect_err("oversized")
                .kind(),
            io::ErrorKind::InvalidData
        );
        let (mut writer, mut reader) = tokio::io::duplex(16);
        writer
            .write_all(&[0, 0, 0, 4, b'a'])
            .await
            .expect("truncated frame");
        drop(writer);
        assert_eq!(
            read_frame(&mut reader, MAX_REQUEST_BYTES)
                .await
                .expect_err("truncated")
                .kind(),
            io::ErrorKind::UnexpectedEof
        );
    }
}
