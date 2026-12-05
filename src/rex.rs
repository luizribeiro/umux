use std::ffi::OsString;
use std::io;
use std::process::Stdio;

use tokio::process::Command;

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
}
