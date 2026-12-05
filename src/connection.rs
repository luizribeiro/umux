use std::ffi::OsString;
use std::io::{self, Read, Seek};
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
use crate::runtime::{Host, Message, run_controller};
use crate::surface::{Size, Surface};
use crate::terminal::{self, Terminal};

const CLIENT: &str = "--umux-client";
const CONTROLLER: &str = "--umux-controller";
const STARTUP: Duration = Duration::from_secs(10);

pub(crate) async fn dispatch(
    host: Host,
    app: impl FnOnce() -> AnyElement<'static>,
) -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    match args.next().as_deref().and_then(|arg| arg.to_str()) {
        Some(CLIENT) => {
            let socket = argument(args.next(), "socket")?;
            let ticket = argument(args.next(), "ticket")?
                .to_string_lossy()
                .parse()
                .map_err(|_| io::Error::other("invalid pane ticket"))?;
            client(UnixStream::connect(socket).await?, ticket).await
        }
        Some(CONTROLLER) => {
            let socket = PathBuf::from(argument(args.next(), "socket")?);
            let directory = socket_directory(&socket)?;
            let rex = Rex::discover().await?;
            let listener = UnixListener::bind(&socket)?;
            let dir = SocketDirectory(directory);
            let result = run_controller(app(), Some((rex, socket, listener))).await;
            drop(dir);
            result
        }
        _ if host == Host::Rex
            || (host == Host::Auto && std::env::var_os("REX_BLOCK").is_some()) =>
        {
            launch().await
        }
        _ => run_controller(app(), None).await,
    }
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
