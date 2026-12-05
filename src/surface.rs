use std::io;
use std::sync::Arc;

use futures::{StreamExt, stream::BoxStream};
use iocraft::{
    Canvas, TerminalEvent,
    backend::{Passthrough, TerminalBackend},
};
use tokio::sync::{mpsc, watch};
use tokio_stream::wrappers::UnboundedReceiverStream;

pub(crate) type Size = (u16, u16);

#[derive(Clone)]
pub(crate) struct Surface {
    pub input: mpsc::UnboundedSender<TerminalEvent>,
    pub frame: watch::Receiver<Option<Arc<Canvas>>>,
    pub size: watch::Sender<Size>,
}

impl Surface {
    pub fn new() -> (Self, Backend) {
        let (input, events) = mpsc::unbounded_channel();
        let (output, frame) = watch::channel(None);
        let (size, dimensions) = watch::channel((80, 24));
        (
            Self { input, frame, size },
            Backend {
                events: Some(events),
                output,
                dimensions,
            },
        )
    }

    pub fn resize(&self, size: Size) {
        if self.size.send_if_modified(|current| {
            if *current == size {
                return false;
            }
            *current = size;
            true
        }) {
            let _ = self.input.send(TerminalEvent::Resize(size.0, size.1));
        }
    }
}

pub(crate) struct Backend {
    events: Option<mpsc::UnboundedReceiver<TerminalEvent>>,
    output: watch::Sender<Option<Arc<Canvas>>>,
    dimensions: watch::Receiver<Size>,
}

impl TerminalBackend for Backend {
    fn size(&self) -> Option<Size> {
        Some(*self.dimensions.borrow())
    }

    fn clear_canvas(&mut self) -> io::Result<()> {
        self.output.send_replace(None);
        Ok(())
    }

    fn write_canvas(&mut self, _: Option<&Canvas>, canvas: &Canvas) -> io::Result<()> {
        self.output.send_replace(Some(Arc::new(canvas.clone())));
        Ok(())
    }

    fn print_above(&mut self, messages: &[Passthrough<'_>]) -> io::Result<()> {
        for message in messages {
            eprint!(
                "{}{}",
                message.content,
                if message.newline { "\n" } else { "" }
            );
        }
        Ok(())
    }

    fn event_stream(&mut self) -> io::Result<BoxStream<'static, io::Result<TerminalEvent>>> {
        let events = self
            .events
            .take()
            .ok_or_else(|| io::Error::other("pane input already attached"))?;
        Ok(UnboundedReceiverStream::new(events).map(Ok).boxed())
    }
}
