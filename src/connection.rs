use std::ffi::{OsStr, OsString};
use std::io::{self, IsTerminal, Read, Seek};
use std::os::unix::{fs::PermissionsExt, process::CommandExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use crossterm::event::{Event, EventStream};
use futures::StreamExt;
use iocraft::prelude::AnyElement;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::{
    UnixListener, UnixStream,
    unix::{OwnedReadHalf, OwnedWriteHalf},
};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};

use crate::rex::Rex;
use crate::runtime::{Host, Message, QuitPolicy, run_controller};
use crate::surface::{Size, Surface};
use crate::terminal::{self, Terminal};

const CLIENT: &str = "--umux-client";
const CONTROLLER: &str = "--umux-controller";
const STARTUP: Duration = Duration::from_secs(10);

/// Handle a native pane client or return the context for an application entry point.
///
/// Call this before parsing command-line arguments. `Ok(None)` means the pane client
/// finished and the entry point can return successfully.
pub fn bootstrap() -> io::Result<Option<Launch>> {
    match invocation(std::env::args_os())? {
        Invocation::App(launch) => Ok(Some(launch)),
        Invocation::Client { socket, ticket } => {
            require_terminal()?;
            block_on(async { client(UnixStream::connect(socket).await?, ticket).await })?;
            Ok(None)
        }
    }
}

/// The original application arguments and the workspace startup context.
pub struct Launch {
    args: Vec<OsString>,
    controller: Option<ControllerLaunch>,
}

impl Launch {
    /// The original arguments, starting with `argv[0]` as in [`std::env::args_os`].
    pub fn args_os(&self) -> impl Iterator<Item = &OsStr> {
        self.args.iter().map(OsString::as_os_str)
    }

    /// Run the workspace, constructing the app in its owning process.
    pub fn run(
        self,
        host: Host,
        quit: QuitPolicy,
        app: impl FnOnce() -> io::Result<AnyElement<'static>>,
    ) -> io::Result<()> {
        if self.controller.is_none() {
            require_terminal()?;
        }
        block_on(async move {
            if let Some(ControllerLaunch { socket, quit }) = self.controller {
                let directory = socket_directory(&socket)?;
                let rex = Rex::discover().await?;
                let app = app()?;
                let listener = UnixListener::bind(&socket)?;
                let _directory = SocketDirectory(directory);
                run_controller(app, Some((rex, socket, listener)), quit).await
            } else if host == Host::Rex
                || (host == Host::Auto
                    && std::env::var_os("REX_BLOCK").is_some_and(|block| !block.is_empty()))
            {
                launch(&self.args, quit).await
            } else {
                run_controller(app()?, None, quit).await
            }
        })
    }
}

struct ControllerLaunch {
    socket: PathBuf,
    quit: QuitPolicy,
}

enum Invocation {
    App(Launch),
    Client { socket: PathBuf, ticket: u64 },
}

fn invocation(args: impl IntoIterator<Item = OsString>) -> io::Result<Invocation> {
    let mut args = args.into_iter();
    let executable = args.next();
    let mut args = args.peekable();
    let controller = match args.peek() {
        Some(role) if role == CLIENT => {
            args.next();
            let socket = argument(args.next(), "socket")?;
            let ticket = argument(args.next(), "ticket")?;
            let ticket = ticket.to_str().and_then(|ticket| ticket.parse().ok());
            let ticket = ticket.ok_or_else(|| invalid_input("invalid pane ticket"))?;
            if args.next().is_some() {
                return Err(invalid_input("unexpected pane client argument"));
            }
            return Ok(Invocation::Client {
                socket: socket.into(),
                ticket,
            });
        }
        Some(role) if role == CONTROLLER => {
            args.next();
            let socket = argument(args.next(), "socket")?;
            let quit = argument(args.next(), "quit policy")?;
            let quit = match quit.to_str() {
                Some("host") => QuitPolicy::HostShortcut,
                Some("application") => QuitPolicy::Application,
                _ => return Err(invalid_input("invalid quit policy")),
            };
            Some(ControllerLaunch {
                socket: socket.into(),
                quit,
            })
        }
        _ => None,
    };
    Ok(Invocation::App(Launch {
        args: executable.into_iter().chain(args).collect(),
        controller,
    }))
}

pub(crate) fn run_legacy(host: Host, app: impl FnOnce() -> AnyElement<'static>) -> io::Result<()> {
    match bootstrap()? {
        Some(launch) => launch.run(host, QuitPolicy::HostShortcut, || Ok(app())),
        None => Ok(()),
    }
}

fn block_on(future: impl Future<Output = io::Result<()>>) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    tokio::task::LocalSet::new().block_on(&runtime, future)
}

fn require_terminal() -> io::Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(io::Error::other("umux requires a terminal"));
    }
    Ok(())
}

fn invalid_input(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn argument(value: Option<OsString>, name: &str) -> io::Result<OsString> {
    value.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("missing {name}")))
}

fn socket_directory(socket: &Path) -> io::Result<PathBuf> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid umux socket path");
    let directory = socket.parent().ok_or_else(invalid)?;
    if socket.file_name().and_then(|name| name.to_str()) != Some("socket")
        || directory.parent() != Some(Path::new("/tmp"))
        || !directory
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("umux-"))
    {
        return Err(invalid());
    }
    let metadata = std::fs::symlink_metadata(directory)?;
    if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
        return Err(invalid());
    }
    Ok(directory.into())
}

struct SocketDirectory(PathBuf);

impl Drop for SocketDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0.join("socket"));
        let _ = std::fs::remove_file(self.0.join("controller.log"));
        let _ = std::fs::remove_dir(&self.0);
    }
}

async fn launch(args: &[OsString], quit: QuitPolicy) -> io::Result<()> {
    let directory = tempfile::Builder::new()
        .prefix("umux-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")?;
    let socket = directory.path().join("socket");
    let log_path = directory.path().join("controller.log");
    let mut log = std::fs::File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&log_path)?;
    let mut command = std::process::Command::new(std::env::current_exe()?);
    if let Some(executable) = args.first() {
        command.arg0(executable);
    }
    command
        .arg(CONTROLLER)
        .arg(&socket)
        .arg(match quit {
            QuitPolicy::HostShortcut => "host",
            QuitPolicy::Application => "application",
        })
        .args(args.iter().skip(1))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log.try_clone()?);

    // Rex can kill the pane's foreground process group when its block closes.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = tokio::process::Command::from(command).spawn()?;
    let stream = tokio::select! {
        result = child.wait() => {
            let status = result?;
            let mut detail = String::new();
            if log.rewind().is_ok() {
                let _ = log.read_to_string(&mut detail);
            }
            return Err(io::Error::other(format!("umux controller exited with {status}: {}", detail.trim())));
        }
        result = timeout(STARTUP, connect(&socket)) => {
            match result {
                Ok(Ok(stream)) => stream,
                failed => {
                    let _ = child.kill().await;
                    return Err(failed.err().map_or_else(
                        || io::Error::other("could not connect to the umux controller"),
                        |_| io::Error::new(io::ErrorKind::TimedOut, "umux controller did not start"),
                    ));
                }
            }
        }
    };

    let _ = directory.keep();
    client(stream, 0).await
}

async fn connect(socket: &Path) -> io::Result<UnixStream> {
    loop {
        match UnixStream::connect(socket).await {
            Ok(stream) => return Ok(stream),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                sleep(Duration::from_millis(30)).await;
            }
            Err(error) => return Err(error),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Hello {
    ticket: u64,
    block: String,
    dimensions: Size,
}

pub(crate) struct ClientLink {
    pub ticket: u64,
    pub block: String,
    dimensions: Size,
    reader: Lines<BufReader<OwnedReadHalf>>,
    writer: OwnedWriteHalf,
}

type Reader = Lines<BufReader<OwnedReadHalf>>;

async fn read<T: DeserializeOwned>(reader: &mut Reader) -> io::Result<Option<T>> {
    reader
        .next_line()
        .await?
        .map(|line| serde_json::from_str(&line).map_err(io::Error::from))
        .transpose()
}

async fn write(writer: &mut OwnedWriteHalf, value: impl Serialize) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(&value)?;
    bytes.push(b'\n');
    writer.write_all(&bytes).await
}

pub(crate) async fn listen(
    listener: UnixListener,
    messages: mpsc::UnboundedSender<Message>,
) -> io::Result<()> {
    let mut handshakes = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            _ = handshakes.join_next(), if !handshakes.is_empty() => {}
            result = listener.accept() => {
                let (stream, _) = result?;
                let messages = messages.clone();
                handshakes.spawn_local(async move {
                    let (reader, writer) = stream.into_split();
                    let mut reader = BufReader::new(reader).lines();
                    if let Ok(Ok(Some(Hello { ticket, block, dimensions }))) =
                        timeout(STARTUP, read(&mut reader)).await
                    {
                        let _ = messages.send(Message::Attach(ClientLink {
                            ticket, block, dimensions, reader, writer,
                        }));
                    }
                });
            }
        }
    }
}

pub(crate) async fn serve(
    link: ClientLink,
    surface: Surface,
    messages: mpsc::UnboundedSender<Message>,
    quit: QuitPolicy,
) {
    let ticket = link.ticket;
    if let Err(error) = serve_pane(link, surface, &messages, quit).await {
        eprintln!("umux pane connection: {error}");
    }
    let _ = messages.send(Message::Detach(ticket));
}

async fn serve_pane(
    mut link: ClientLink,
    mut surface: Surface,
    messages: &mpsc::UnboundedSender<Message>,
    quit: QuitPolicy,
) -> io::Result<()> {
    surface.resize(link.dimensions);
    send_frame(&mut link.writer, &mut surface).await?;
    loop {
        tokio::select! {
            result = read::<Event>(&mut link.reader) => match result? {
                None => return Ok(()),
                Some(Event::Resize(columns, rows)) => surface.resize((columns.max(1), rows.max(1))),
                Some(event) if terminal::host_quit(quit, &event) => {
                    let _ = messages.send(Message::Quit);
                }
                Some(event) => {
                    if let Some(event) = terminal::to_iocraft(event)? {
                        let _ = surface.input.send(event);
                    }
                }
            },
            result = surface.frame.changed() => {
                if result.is_err() {
                    return Ok(());
                }
                send_frame(&mut link.writer, &mut surface).await?;
            }
        }
    }
}

async fn send_frame(writer: &mut OwnedWriteHalf, surface: &mut Surface) -> io::Result<()> {
    let canvas = surface.frame.borrow_and_update().clone();
    let frame = canvas
        .as_deref()
        .map(terminal::encode)
        .transpose()?
        .unwrap_or_default();
    write(writer, frame).await
}

async fn client(stream: UnixStream, ticket: u64) -> io::Result<()> {
    let block = std::env::var("REX_BLOCK").map_err(|_| io::Error::other("missing REX_BLOCK"))?;
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader).lines();
    write(
        &mut writer,
        Hello {
            ticket,
            block,
            dimensions: terminal::dimensions(),
        },
    )
    .await?;
    let _terminal = Terminal::enter()?;
    let mut input = EventStream::new();
    let mut resized = signal(SignalKind::window_change())?;
    loop {
        tokio::select! {
            frame = read::<String>(&mut reader) => match frame? {
                Some(frame) => terminal::paint(&frame)?,
                None => return Ok(()),
            },
            _ = resized.recv() => {
                let (columns, rows) = terminal::dimensions();
                write(&mut writer, Event::Resize(columns, rows)).await?;
            }
            event = input.next() => match event {
                Some(event) => write(&mut writer, event?).await?,
                None => return Ok(()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn application_roles_preserve_original_arguments() -> io::Result<()> {
        for quit in [None, Some("host"), Some("application")] {
            let executable = OsString::from("markdown-editor");
            let app_args = [
                OsString::from("--config"),
                OsString::from_vec(b"profile-\xff.toml".to_vec()),
                OsString::from(CLIENT),
            ];
            let mut args = vec![executable.clone()];
            if let Some(quit) = quit {
                args.extend([CONTROLLER, "/tmp/umux-test/socket", quit].map(OsString::from));
            }
            args.extend(app_args.clone());

            let Invocation::App(launch) = invocation(args)? else {
                panic!("expected an application invocation");
            };
            assert_eq!(
                launch.args_os().collect::<Vec<_>>(),
                [&executable, &app_args[0], &app_args[1], &app_args[2]]
            );
            match (quit, launch.controller) {
                (None, None) => {}
                (
                    Some("host"),
                    Some(ControllerLaunch {
                        socket,
                        quit: QuitPolicy::HostShortcut,
                    }),
                )
                | (
                    Some("application"),
                    Some(ControllerLaunch {
                        socket,
                        quit: QuitPolicy::Application,
                    }),
                ) => {
                    assert_eq!(socket, Path::new("/tmp/umux-test/socket"));
                }
                _ => panic!("unexpected controller role or quit policy"),
            }
        }
        Ok(())
    }

    #[test]
    fn native_client_arguments_are_consumed_before_application_startup() -> io::Result<()> {
        let args = ["umux", CLIENT, "/tmp/umux-test/socket", "42"].map(OsString::from);
        let Invocation::Client { socket, ticket } = invocation(args)? else {
            panic!("expected a pane client invocation");
        };
        assert_eq!(socket, Path::new("/tmp/umux-test/socket"));
        assert_eq!(ticket, 42);
        Ok(())
    }

    #[test]
    fn malformed_internal_roles_fail_before_application_startup() {
        for (args, message) in [
            (&[CLIENT][..], "missing socket"),
            (&[CLIENT, "socket"], "missing ticket"),
            (&[CLIENT, "socket", "no-ticket"], "invalid pane ticket"),
            (
                &[CLIENT, "socket", "42", "extra"],
                "unexpected pane client argument",
            ),
            (&[CONTROLLER][..], "missing socket"),
            (&[CONTROLLER, "socket"], "missing quit policy"),
            (&[CONTROLLER, "socket", "unknown"], "invalid quit policy"),
        ] {
            let args = std::iter::once("umux").chain(args.iter().copied());
            let Err(error) = invocation(args.map(OsString::from)) else {
                panic!("expected {message}");
            };
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert_eq!(error.to_string(), message);
        }
    }
}
