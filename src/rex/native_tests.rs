use std::process::Command as StdCommand;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::*;
use crate::runtime::{TerminalSize, WorkspaceExtent};

struct Session(Rex);

impl Session {
    async fn start() -> Self {
        let unique = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let label = format!(
            "umux-placement-test-{}-{}",
            std::process::id(),
            unique.as_nanos()
        );
        let mut command = command(None);
        command.args([
            "new",
            &label,
            "--keep-open",
            "--shell=none",
            "--json",
            "--",
            "sleep",
            "120",
        ]);
        let started: Value = call(command).await;
        let window = &started["initial_windows"][0];
        Self(Rex {
            server: None,
            session: started["session_id"].as_str().unwrap().into(),
            initial_window: window["window_id"].as_str().unwrap().into(),
            initial_block: window["block_ids"][0].as_str().unwrap().into(),
        })
    }

    async fn split(&self, direction: &str) -> String {
        let mut command = self.0.command();
        command.args([
            "split",
            "-s",
            &self.0.session,
            "-b",
            self.0.initial_block(),
            direction,
            "--focus=false",
            "--shell=none",
            "--json",
            "--",
            "sleep",
            "120",
        ]);
        call(command).await["block_ids"][0].as_str().unwrap().into()
    }

    async fn resize(&self, pane: &str, columns: u16, rows: u16) {
        let mut command = self.0.command();
        command.args([
            "block",
            "call",
            "-s",
            &self.0.session,
            "-b",
            pane,
            "resize",
            &json!({"columns":columns, "rows":rows}).to_string(),
        ]);
        call(command).await;
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = StdCommand::new("rex")
            .args([
                "--autostart=false",
                "--timeout=3s",
                "session",
                "kill",
                &self.0.session,
            ])
            .output();
    }
}

async fn call(command: Command) -> Value {
    decode(&output(command).await.unwrap()).unwrap()
}

#[tokio::test]
#[ignore = "requires a running Rex server"]
async fn observes_and_places_a_workspace_inside_a_native_tab() {
    let session = Session::start().await;
    let rex = &session.0;
    let editor = rex.initial_block();
    let foreign = session.split("--split=right").await;
    let preview = session.split("--split=right").await;
    let managed = [editor, preview.as_str()];
    session.resize(editor, 62, 30).await;
    session.resize(&preview, 59, 30).await;
    assert_eq!(
        rex.observe(&[]).await.unwrap().1,
        Some(WorkspaceExtent::Measured(TerminalSize {
            columns: 62,
            rows: 30
        }))
    );
    assert_eq!(
        rex.observe(&managed).await.unwrap().1,
        Some(WorkspaceExtent::Estimated(TerminalSize {
            columns: 121,
            rows: 30
        }))
    );
    rex.focus(&preview).await.unwrap();
    for (ratio, repeat) in [(58, false), (63, false), (63, true)] {
        let before = rex.view().await.unwrap().unwrap().revision;
        rex.place(
            &preview,
            editor,
            &Placement::new("editor", Direction::Below, ratio),
            &managed,
        )
        .await
        .unwrap();
        let view = rex.view().await.unwrap().unwrap();
        let (_, region) = view.managed_region(&managed).unwrap();
        let Layout::Branch { split } = region else {
            panic!("expected a managed split")
        };
        assert!(split.direction == layout::Axis::Vertical);
        assert!((split.ratio - f64::from(100 - ratio) / 100.0).abs() < 1e-6);
        assert_eq!(split.before.pane(), Some(editor));
        assert_eq!(split.after.pane(), Some(preview.as_str()));
        assert!(
            view.inventory(&rex.initial_window)
                .iter()
                .any(|pane| pane.id == preview && pane.focused)
        );
        assert!(
            view.inventory(&rex.initial_window)
                .iter()
                .any(|pane| pane.id == foreign)
        );
        assert_eq!(view.revision == before, repeat);
    }
    session.resize(editor, 59, 14).await;
    session.resize(&preview, 59, 17).await;
    assert_eq!(
        rex.observe(&managed).await.unwrap().1,
        Some(WorkspaceExtent::Estimated(TerminalSize {
            columns: 59,
            rows: 31
        }))
    );
    let crossed = [editor, foreign.as_str()];
    assert_eq!(
        rex.place(
            &foreign,
            editor,
            &Placement::new("editor", Direction::Left, 35),
            &crossed
        )
        .await
        .unwrap_err()
        .kind(),
        io::ErrorKind::Unsupported
    );
}
