use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc::UnboundedSender;

use crate::runtime::{Direction, Message, Placement};

mod geometry;
mod layout;
#[cfg(test)]
mod native_tests;
mod placement;
use layout::Layout;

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

#[derive(Deserialize)]
struct SessionView {
    revision: Option<u64>,
    active_window_id: Option<String>,
    windows: Option<Vec<Window>>,
}

#[derive(Deserialize)]
struct Window {
    window_id: String,
    focused_block_id: Option<String>,
    zoomed_block_id: Option<String>,
    tiled_zoomed_block_id: Option<String>,
    layers: Option<Vec<Layer>>,
}

#[derive(Deserialize)]
struct Layer {
    kind: Option<String>,
    layout: Option<Layout>,
    blocks: Option<Vec<Block>>,
}

#[derive(Deserialize)]
struct Block {
    block_id: String,
    label: Option<String>,
}

impl Window {
    fn zoomed(&self) -> bool {
        self.zoomed_block_id.is_some() || self.tiled_zoomed_block_id.is_some()
    }

    fn blocks(&self) -> impl Iterator<Item = &Block> {
        self.layers
            .iter()
            .flatten()
            .flat_map(|layer| layer.blocks.iter().flatten())
    }
}

impl SessionView {
    fn windows(&self) -> impl Iterator<Item = &Window> {
        self.windows.iter().flatten()
    }

    fn inventory(&self, initial_window: &str) -> Vec<NativePane> {
        let active_window = self.active_window_id.as_deref().unwrap_or(initial_window);
        self.windows()
            .flat_map(|window| {
                window.blocks().map(move |block| NativePane {
                    id: block.block_id.clone(),
                    title: block.label.clone().unwrap_or_default(),
                    focused: window.window_id == active_window
                        && window.focused_block_id.as_deref() == Some(block.block_id.as_str()),
                })
            })
            .collect()
    }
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

    async fn view(&self) -> io::Result<Option<SessionView>> {
        let mut command = self.command();
        command.args(["api", "call", "-s", &self.session, "session.view"]);
        let json = match output(command).await {
            Err(error) if missing_target(&error, "session", &self.session) => return Ok(None),
            result => result?,
        };
        decode(&json).map(Some)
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
    Err(io::Error::other(CommandFailure {
        status: result.status,
        diagnostic: String::from_utf8_lossy(&result.stderr).trim().into(),
    }))
}

#[derive(Debug)]
struct CommandFailure {
    status: ExitStatus,
    diagnostic: String,
}

impl fmt::Display for CommandFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Rex command failed ({}): {}",
            self.status, self.diagnostic
        )
    }
}

impl std::error::Error for CommandFailure {}

fn missing_target(error: &io::Error, kind: &str, target: &str) -> bool {
    error
        .get_ref()
        .and_then(|error| error.downcast_ref::<CommandFailure>())
        .is_some_and(|failure| {
            failure.status.code() == Some(3)
                && failure.diagnostic == format!("Error: {kind} target {target:?} not found")
        })
}

fn decode<T: serde::de::DeserializeOwned>(json: &[u8]) -> io::Result<T> {
    serde_json::from_slice(json).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

#[derive(Deserialize)]
struct SplitResult {
    block_ids: Vec<String>,
}

impl Rex {
    pub(crate) async fn split(
        &self,
        anchor: &str,
        placement: &Placement,
        title: &str,
        executable: &Path,
        socket: &Path,
        ticket: u64,
    ) -> io::Result<String> {
        let mut command = self.command();
        command.args(["split", "-s", &self.session, "-b", anchor]);
        command.args(split_options(placement.direction, placement.percent)?);
        command.arg(format!("--label={title}"));
        command.args(["--focus=false", "--shell=none", "--json", "--"]);
        command
            .arg(executable)
            .arg("--umux-client")
            .arg(socket)
            .arg(ticket.to_string());
        let result: SplitResult = decode(&output(command).await?)?;
        result.block_ids.into_iter().next().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "Rex split returned no new block ID",
            )
        })
    }

    pub(crate) async fn open_floating_terminal(
        &self,
        anchor: &str,
        title: &str,
        bounds: [f64; 4],
        invocation: &std::process::Command,
    ) -> io::Result<String> {
        let view = self
            .view()
            .await?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "workspace session closed"))?;
        let window = view
            .windows()
            .find(|window| window.blocks().any(|block| block.block_id == anchor))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "workspace pane closed"))?;
        let cwd = std::path::absolute(
            invocation
                .get_current_dir()
                .unwrap_or_else(|| Path::new(".")),
        )?;
        let program = resolve_program(invocation.get_program(), &cwd)?;
        let argv = std::iter::once(program.as_os_str())
            .chain(invocation.get_args())
            .map(terminal_text)
            .collect::<io::Result<Vec<_>>>()?;
        let request = json!({
            "window_id": window.window_id,
            "bounds": bounds,
            "focus": true,
            "layout": {"block": {
                "flavor": "com.superlogical.terminal.shell",
                "label": title,
                "options": {
                    "shell": "none",
                    "command": argv,
                    "cwd": terminal_text(cwd.as_os_str())?,
                    "exit": {"on_completion": false}
                }
            }}
        });
        let mut command = self.command();
        command
            .args(["api", "call", "-s", &self.session, "session.new_layer"])
            .arg(request.to_string());
        let result: SplitResult = decode(&output(command).await?)?;
        result.block_ids.into_iter().next().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "Rex floating layer returned no terminal block ID",
            )
        })
    }

    pub(crate) async fn wait_for_terminal(&self, block: &str) -> io::Result<()> {
        let mut command = self.command();
        command.args(["wait", "-s", &self.session, "--", block]);
        output(command).await.map(|_| ())
    }

    pub(crate) async fn close(&self, block: &str) -> io::Result<()> {
        match self.block_action("close", block).await {
            Err(error)
                if missing_target(&error, "block", block)
                    || missing_target(&error, "session", &self.session) =>
            {
                Ok(())
            }
            result => result,
        }
    }

    pub(crate) async fn focus(&self, block: &str) -> io::Result<()> {
        self.block_action("focus", block).await
    }

    async fn block_action(&self, action: &str, block: &str) -> io::Result<()> {
        let mut command = self.command();
        command.args(["block", action, "-s", &self.session, "--", block]);
        output(command).await.map(|_| ())
    }
}

fn terminal_text(value: &OsStr) -> io::Result<&str> {
    value.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Rex terminal commands require UTF-8 paths and arguments",
        )
    })
}

fn resolve_program(program: &OsStr, cwd: &Path) -> io::Result<PathBuf> {
    let path = Path::new(program);
    if path.file_name() != Some(program) {
        return Ok(cwd.join(path));
    }
    let Some(search_path) = std::env::var_os("PATH") else {
        return Ok(path.into());
    };
    std::env::split_paths(&search_path)
        .map(|directory| cwd.join(directory).join(path))
        .find(|candidate| {
            candidate
                .metadata()
                .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("could not find {} on PATH", path.display()),
            )
        })
}

fn split_options(direction: Direction, percent: u8) -> io::Result<[String; 2]> {
    let direction = match direction {
        Direction::Left => "left",
        Direction::Right => "right",
        Direction::Above => "above",
        Direction::Below => "below",
    };
    if !(1..100).contains(&percent) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Rex split percentage must be between 1 and 99",
        ));
    }
    Ok([format!("--split={direction}"), format!("--ratio={percent}")])
}

#[derive(Deserialize)]
struct Event {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    payload: serde_json::Value,
}

#[derive(Deserialize)]
struct SessionEvent {
    session_id: String,
    event: Event,
}

impl Event {
    fn changes_workspace(line: &str, session: &str) -> bool {
        let Ok(mut event) = serde_json::from_str::<Self>(line) else {
            return false;
        };
        if event.kind == "session_event" {
            let Ok(payload) = serde_json::from_value::<SessionEvent>(event.payload) else {
                return false;
            };
            if payload.session_id != session {
                return false;
            }
            event = payload.event;
        }
        match event.kind.as_str() {
            "session_view_changed"
            | "window_created"
            | "window_closed"
            | "block_created"
            | "block_closed"
            | "block_owner_changed" => true,
            "block_event" => {
                event.payload["creator_name"] == "com.superlogical.terminal"
                    && event.payload["name"] == "size_changed"
            }
            _ => false,
        }
    }
}

impl Rex {
    pub(crate) async fn watch(&self, changed: UnboundedSender<Message>) {
        loop {
            self.watch_connection(&changed).await;
            tokio::select! {
                () = changed.closed() => return,
                () = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
        }
    }

    async fn watch_connection(&self, changed: &UnboundedSender<Message>) {
        let mut command = self.command();
        command.args(["events", "-s", &self.session, "--json"]);
        command.stdout(Stdio::piped()).stderr(Stdio::null());
        let Ok(mut child) = command.spawn() else {
            return;
        };
        let Some(stdout) = child.stdout.take() else {
            return;
        };
        let mut lines = BufReader::new(stdout).lines();
        let mut poll = tokio::time::interval(Duration::from_secs(3));
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut deadline = None;
        loop {
            let refresh = tokio::select! {
                () = changed.closed() => return,
                () = tokio::time::sleep_until(deadline.unwrap_or_else(tokio::time::Instant::now)), if deadline.is_some() => {
                    deadline = None;
                    if changed.send(Message::HostChanged).is_err() {
                        return;
                    }
                    false
                }
                _ = poll.tick() => true,
                line = lines.next_line() => match line {
                    Ok(Some(line)) => Event::changes_workspace(&line, &self.session),
                    _ => return,
                }
            };
            if refresh {
                deadline = Some(tokio::time::Instant::now() + Duration::from_millis(75));
            }
        }
    }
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

    #[tokio::test]
    async fn recognizes_only_the_exact_missing_rex_target() {
        async fn failure(status: &str, diagnostic: &str) -> io::Error {
            let mut command = Command::new("sh");
            command.args([
                "-c",
                "printf '%s\\n' \"$1\" >&2; exit \"$2\"",
                "rex",
                diagnostic,
                status,
            ]);
            output(command).await.unwrap_err()
        }

        for (kind, id) in [("session", "session:closed"), ("block", "block:closed")] {
            let diagnostic = format!("Error: {kind} target {id:?} not found");
            let missing = failure("3", &diagnostic).await;
            assert!(missing_target(&missing, kind, id));
            assert!(!missing_target(&missing, kind, "different"));
            assert!(!missing_target(&failure("4", &diagnostic).await, kind, id));
        }
        let dial = failure("3", "Error: connecting to Rex server: connection refused").await;
        assert!(!missing_target(&dial, "session", "session:closed"));
        let missing_executable = io::Error::from(io::ErrorKind::NotFound);
        assert!(!missing_target(
            &missing_executable,
            "block",
            "block:closed"
        ));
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

    #[test]
    fn keeps_moved_blocks_visible() {
        let view: SessionView = decode(
            br#"{
          "session_id":"session:workspace",
          "active_window_id":"window:other",
          "windows":[
            {"window_id":"window:original","focused_block_id":"block:main",
             "layers":[{"blocks":[{"block_id":"block:main","label":"editor"}]}]},
            {"window_id":"window:other","focused_block_id":"block:preview",
             "layers":[{"blocks":[{"block_id":"block:shell","label":null}]},
                       {"blocks":[{"block_id":"block:preview","label":"preview"}]},
                       {"blocks":null}]}
          ]
        }"#,
        )
        .unwrap();
        assert_eq!(
            view.inventory("window:original"),
            [
                NativePane {
                    id: "block:main".into(),
                    title: "editor".into(),
                    focused: false
                },
                NativePane {
                    id: "block:shell".into(),
                    title: "".into(),
                    focused: false
                },
                NativePane {
                    id: "block:preview".into(),
                    title: "preview".into(),
                    focused: true
                },
            ]
        );
    }

    #[test]
    fn rejects_invalid_split_percentages() {
        for percent in [0, 100, 255] {
            assert_eq!(
                split_options(Direction::Below, percent).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        assert_eq!(
            split_options(Direction::Above, 30).unwrap(),
            ["--split=above", "--ratio=30"]
        );
    }

    #[test]
    fn refreshes_on_current_session_structure_and_terminal_size() {
        let event = |session, kind, payload| {
            format!(
                r#"{{"type":"session_event","payload":{{"session_id":"{session}","event":{{"type":"{kind}","payload":{payload}}}}}}}"#
            )
        };
        let changed = |line: &str| Event::changes_workspace(line, "session:workspace");
        let terminal_size = r#"{"creator_name":"com.superlogical.terminal","name":"size_changed"}"#;
        assert!(changed(&event("session:workspace", "block_closed", "{}")));
        assert!(changed(&event(
            "session:workspace",
            "session_view_changed",
            r#"{"revision":32}"#
        )));
        assert!(changed(&event(
            "session:workspace",
            "block_event",
            terminal_size
        )));
        assert!(!changed(&event(
            "session:other",
            "block_event",
            terminal_size
        )));
        assert!(!changed(&event(
            "session:workspace",
            "block_event",
            r#"{"creator_name":"com.superlogical.terminal","name":"bell"}"#
        )));
        assert!(!changed("partial json"));
    }
}
