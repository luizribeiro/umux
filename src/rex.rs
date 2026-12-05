use std::ffi::OsString;
use std::io;
use std::process::Stdio;

use serde::Deserialize;
use tokio::process::Command;

#[derive(Clone)]
pub(crate) struct Rex {
    server: Option<OsString>,
    session: String,
    initial_block: String,
    initial_window: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NativePane {
    pub id: String,
    pub title: String,
    pub focused: bool,
}

#[derive(Deserialize)]
struct Location {
    session_id: String,
    window_id: String,
    block_id: String,
}

impl Rex {
    pub(crate) async fn discover() -> io::Result<Self> {
        let initial_block = std::env::var("REX_BLOCK")
            .ok()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "REX_BLOCK is missing"))?;
        let server = std::env::var_os("REX_SERVER").filter(|server| !server.is_empty());
        let mut whoami = command(server.as_ref());
        whoami.args(["whoami", "--json"]);
        Self::from_whoami(server, &initial_block, &output(whoami).await?)
    }

    fn from_whoami(server: Option<OsString>, initial_block: &str, json: &[u8]) -> io::Result<Self> {
        let location: Location = decode(json)?;
        if location.block_id != initial_block {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Rex reported a different block than REX_BLOCK",
            ));
        }
        Ok(Self {
            server,
            session: location.session_id,
            initial_block: location.block_id,
            initial_window: location.window_id,
        })
    }

    pub(crate) fn initial_block(&self) -> &str {
        &self.initial_block
    }

    fn command(&self) -> Command {
        command(self.server.as_ref())
    }
}

fn command(server: Option<&OsString>) -> Command {
    let mut command = Command::new("rex");
    command.args(["--autostart=false", "--color=never", "--timeout=3s"]);
    command.stdin(Stdio::null()).kill_on_drop(true);
    if let Some(server) = server {
        command.arg("--server").arg(server);
    }
    command
}

async fn output(mut command: Command) -> io::Result<Vec<u8>> {
    let result = command.output().await?;
    if result.status.success() {
        return Ok(result.stdout);
    }
    let error = String::from_utf8_lossy(&result.stderr);
    Err(io::Error::other(format!(
        "Rex command failed ({}): {}",
        result.status,
        error.trim()
    )))
}

fn decode<T: serde::de::DeserializeOwned>(json: &[u8]) -> io::Result<T> {
    serde_json::from_slice(json).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reports_rex_command_failure_with_diagnostic() {
        let mut failed = Command::new("sh");
        failed.args(["-c", "printf 'block vanished\\n' >&2; exit 4"]);
        let error = output(failed).await.unwrap_err();
        assert!(error.to_string().contains("exit status: 4"));
        assert!(error.to_string().ends_with("block vanished"));
    }

    #[test]
    fn resolves_the_launching_block_from_rex_identity() {
        let identity = br#"{
            "principal":{"kind":"peer"},
            "session_id":"session:workspace",
            "window_id":"window:original",
            "block_id":"block:main"
        }"#;
        let rex = Rex::from_whoami(None, "block:main", identity).unwrap();
        assert_eq!(rex.session, "session:workspace");
        assert_eq!(rex.initial_window, "window:original");
        assert_eq!(rex.initial_block(), "block:main");
        assert!(Rex::from_whoami(None, "block:stale", identity).is_err());
    }
}
