//! The hand-over of a second start to the copy of the program that holds the
//! lock of the same settings folder: the second start asks it to show its
//! window, and ends. Only the user reaches the endpoint: a Unix domain socket
//! in a folder with the mode 0700, or on Windows a named pipe that refuses
//! remote clients. Its default access control list gives the right to write
//! only to the user, the administrators and the system. The running copy
//! accepts only two fixed requests: show the window, and show the window
//! with the tab "Einstellungen".
//!
//! The name of the endpoint contains a hash of the path of the settings
//! folder, not the path: the path contains the name of the user.

use std::future::Future;
use std::io;
use std::path::Path;
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc::UnboundedSender;
use tokio::time::timeout;

use crate::window_request::WindowRequest;

/// The version in a request lets a later program accept more requests
const OPEN_WINDOW_REQUEST: &[u8] = b"sam-desktop-companion open_window 1\n";
const OPEN_SETTINGS_REQUEST: &[u8] = b"sam-desktop-companion open_settings 1\n";

const ANSWER: &[u8] = b"ok\n";

/// Above the length of the request and of the answer. A longer message is
/// not valid.
const MAXIMUM_MESSAGE_BYTES: usize = 64;

/// For the full exchange of one connection
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(2);

/// After a failed accept, for example without free file handles
const ACCEPT_RETRY_DELAY: Duration = Duration::from_millis(500);

/// 128 bits of the hash: the name stays short, and two settings folders do
/// not get the same name
const HASH_BYTES_IN_NAME: usize = 16;

/// Each user and each SAM address has its own settings folder, thus its own
/// endpoint
fn endpoint_name(settings_folder: &Path) -> String {
    let hash = Sha256::digest(settings_folder.as_os_str().as_encoded_bytes());
    let hex: String = hash
        .iter()
        .take(HASH_BYTES_IN_NAME)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("sam-desktop-companion-{hex}")
}

fn parse_request(message: &[u8]) -> Option<WindowRequest> {
    match message {
        OPEN_WINDOW_REQUEST => Some(WindowRequest::Show),
        OPEN_SETTINGS_REQUEST => Some(WindowRequest::ShowSettings),
        _ => None,
    }
}

fn request_message(request: WindowRequest) -> &'static [u8] {
    match request {
        WindowRequest::Show => OPEN_WINDOW_REQUEST,
        WindowRequest::ShowSettings => OPEN_SETTINGS_REQUEST,
    }
}

/// Reads to the first line end, to the end of the stream, or to the limit
async fn read_message(stream: &mut (impl AsyncRead + Unpin)) -> io::Result<Vec<u8>> {
    let mut message = Vec::with_capacity(MAXIMUM_MESSAGE_BYTES);
    let mut buffer = [0_u8; MAXIMUM_MESSAGE_BYTES];
    while !message.contains(&b'\n') && message.len() < MAXIMUM_MESSAGE_BYTES {
        let count = stream
            .read(&mut buffer[..MAXIMUM_MESSAGE_BYTES - message.len()])
            .await?;
        if count == 0 {
            break;
        }
        message.extend_from_slice(&buffer[..count]);
    }
    Ok(message)
}

async fn handle_connection(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    requests: &UnboundedSender<WindowRequest>,
) {
    let exchange = async {
        let message = read_message(&mut stream).await?;
        let Some(request) = parse_request(&message) else {
            return Ok(false);
        };
        // The program can end before the window opens
        let _ = requests.send(request);
        stream.write_all(ANSWER).await?;
        Ok::<bool, io::Error>(true)
    };
    match timeout(CONNECTION_TIMEOUT, exchange).await {
        Ok(Ok(true)) => tracing::info!("a second start asked for the window"),
        Ok(Ok(false)) => tracing::warn!("the hand-over refused a message that is not valid"),
        Ok(Err(_)) | Err(_) => tracing::info!("a connection of the hand-over failed"),
    }
}

/// Opens the endpoint of the settings folder. The future accepts the
/// requests until the program ends, and sends each request to `requests`.
/// Call it in a tokio runtime, only in the copy with the lock.
pub fn listen(
    settings_folder: &Path,
    requests: UnboundedSender<WindowRequest>,
) -> io::Result<impl Future<Output = ()> + Send + 'static> {
    let mut endpoint = platform::Endpoint::open(settings_folder)?;
    Ok(async move {
        loop {
            match endpoint.accept().await {
                Ok(stream) => handle_connection(stream, &requests).await,
                Err(error) => {
                    tracing::warn!(%error, "the hand-over did not accept a connection");
                    tokio::time::sleep(ACCEPT_RETRY_DELAY).await;
                }
            }
        }
    })
}

/// Asks the running copy of the settings folder to show its window
pub async fn request_open_window(settings_folder: &Path, request: WindowRequest) -> io::Result<()> {
    let exchange = async {
        let mut stream = platform::connect(settings_folder).await?;
        stream.write_all(request_message(request)).await?;
        if read_message(&mut stream).await? == ANSWER {
            Ok(())
        } else {
            Err(io::Error::other(
                "the running copy did not confirm the request",
            ))
        }
    };
    timeout(CONNECTION_TIMEOUT, exchange)
        .await
        .unwrap_or_else(|_| Err(io::Error::from(io::ErrorKind::TimedOut)))
}

#[cfg(unix)]
mod platform {
    use std::fs::{self, DirBuilder, Permissions};
    use std::io;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use std::path::{Path, PathBuf};

    use tokio::net::{UnixListener, UnixStream};

    use super::endpoint_name;

    /// Only the user can enter the folder, thus only the user reaches the
    /// socket
    const FOLDER_MODE: u32 = 0o700;
    const SOCKET_MODE: u32 = 0o600;

    /// In the runtime folder of the user (`XDG_RUNTIME_DIR`), because the path
    /// of a socket can have only 107 bytes, and the settings folder can be
    /// longer. Without a runtime folder, in the settings folder.
    pub fn socket_path(settings_folder: &Path) -> PathBuf {
        let runtime_folder = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|folder| folder.is_absolute());
        let folder = match runtime_folder {
            Some(runtime_folder) => runtime_folder.join("sam-desktop-companion"),
            None => settings_folder.join("handover"),
        };
        folder.join(format!("{}.sock", endpoint_name(settings_folder)))
    }

    pub struct Endpoint {
        listener: UnixListener,
    }

    impl Endpoint {
        pub fn open(settings_folder: &Path) -> io::Result<Self> {
            let path = socket_path(settings_folder);
            if let Some(folder) = path.parent() {
                DirBuilder::new()
                    .recursive(true)
                    .mode(FOLDER_MODE)
                    .create(folder)?;
                // The mode of a folder that already exists
                fs::set_permissions(folder, Permissions::from_mode(FOLDER_MODE))?;
            }

            // Only the copy with the lock listens, thus a socket file is from
            // a copy that ended without a cleanup
            if let Err(error) = fs::remove_file(&path)
                && error.kind() != io::ErrorKind::NotFound
            {
                return Err(error);
            }
            let listener = UnixListener::bind(&path)?;
            fs::set_permissions(&path, Permissions::from_mode(SOCKET_MODE))?;
            Ok(Self { listener })
        }

        pub async fn accept(&mut self) -> io::Result<UnixStream> {
            self.listener.accept().await.map(|(stream, _)| stream)
        }
    }

    pub async fn connect(settings_folder: &Path) -> io::Result<UnixStream> {
        UnixStream::connect(socket_path(settings_folder)).await
    }
}

#[cfg(windows)]
mod platform {
    use std::io;
    use std::path::Path;
    use std::time::Duration;

    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    };

    use windows::Win32::Foundation::ERROR_PIPE_BUSY;

    use super::endpoint_name;

    /// After `ERROR_PIPE_BUSY`: each instance of the pipe has a client
    const BUSY_RETRY_DELAY: Duration = Duration::from_millis(50);

    fn pipe_name(settings_folder: &Path) -> String {
        format!(r"\\.\pipe\{}", endpoint_name(settings_folder))
    }

    fn create_instance(name: &str, is_first: bool) -> io::Result<NamedPipeServer> {
        ServerOptions::new()
            // A pipe of a different process with the same name makes the
            // start of the endpoint fail
            .first_pipe_instance(is_first)
            .reject_remote_clients(true)
            .create(name)
    }

    pub struct Endpoint {
        name: String,
        server: NamedPipeServer,
    }

    impl Endpoint {
        pub fn open(settings_folder: &Path) -> io::Result<Self> {
            let name = pipe_name(settings_folder);
            let server = create_instance(&name, true)?;
            Ok(Self { name, server })
        }

        /// The next instance waits for the next client
        pub async fn accept(&mut self) -> io::Result<NamedPipeServer> {
            self.server.connect().await?;
            let next = create_instance(&self.name, false)?;
            Ok(std::mem::replace(&mut self.server, next))
        }
    }

    pub async fn connect(settings_folder: &Path) -> io::Result<NamedPipeClient> {
        let name = pipe_name(settings_folder);
        loop {
            match ClientOptions::new().open(&name) {
                Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) => {
                    tokio::time::sleep(BUSY_RETRY_DELAY).await;
                }
                result => return result,
            }
        }
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    use tokio::net::UnixStream;
    use tokio::sync::mpsc;

    use super::*;

    fn create_settings_folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!(
            "sam-desktop-companion-handover-{}-{name}",
            std::process::id()
        ));
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[tokio::test]
    async fn a_second_start_asks_the_running_copy_for_the_window() {
        let folder = create_settings_folder("request");
        let (requests, mut received) = mpsc::unbounded_channel();
        tokio::spawn(listen(&folder, requests).unwrap());

        request_open_window(&folder, WindowRequest::Show)
            .await
            .unwrap();
        assert_eq!(received.recv().await, Some(WindowRequest::Show));
        request_open_window(&folder, WindowRequest::ShowSettings)
            .await
            .unwrap();
        assert_eq!(received.recv().await, Some(WindowRequest::ShowSettings));

        let socket_path = platform::socket_path(&folder);
        let mode = fs::metadata(socket_path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
        let _ = fs::remove_file(platform::socket_path(&folder));
        fs::remove_dir_all(&folder).unwrap();
    }

    #[tokio::test]
    async fn refuses_each_other_message() {
        let folder = create_settings_folder("other");
        let (requests, mut received) = mpsc::unbounded_channel();
        tokio::spawn(listen(&folder, requests).unwrap());

        let mut stream = UnixStream::connect(platform::socket_path(&folder))
            .await
            .unwrap();
        stream
            .write_all(b"sam-desktop-companion log_in 1\n")
            .await
            .unwrap();
        assert!(read_message(&mut stream).await.unwrap().is_empty());
        assert!(received.try_recv().is_err());

        assert_eq!(parse_request(&OPEN_WINDOW_REQUEST.repeat(2)), None);
        assert_eq!(parse_request(b""), None);
        let _ = fs::remove_file(platform::socket_path(&folder));
        fs::remove_dir_all(&folder).unwrap();
    }
}
