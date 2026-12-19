//! The MCP server side: framing, routing, progress and cancellation on stdio.

pub(crate) mod cancel;
pub(crate) mod dispatch;
pub(crate) mod echoed_id;
pub(crate) mod framing;
pub(crate) mod negotiate;
pub(crate) mod progress;
pub(crate) mod schema;

use std::io::{self, BufReader, Write};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use serde_json::Value;
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

use crate::lifecycle::actor::LifecycleHandle;
use crate::platform::current::forward_console_close;
use dispatch::{Dispatcher, ToolHandler};
use framing::{
    classify, error_response, Frame, LineEvent, LineReader, INVALID_REQUEST, MAX_LINE_BYTES,
};
use schema::ToolCatalog;

/// Sender for everything written to stdout (responses and notifications).
pub(crate) type Outbox = UnboundedSender<Value>;

/// The longest the exit path waits for the lifecycle to stop the editor it owns.
const EXIT_SHUTDOWN_LIMIT: Duration = Duration::from_secs(5);

/// How long the runtime may take to drop its remaining tasks at exit.
const RUNTIME_SHUTDOWN_LIMIT: Duration = Duration::from_secs(2);

/// The message answered for a line over the size limit.
const OVERSIZED_LINE_MESSAGE: &str = "Invalid Request: line exceeds the size limit";

/// What the stdin thread hands to the async loop.
enum Input {
    /// A line that was read and classified.
    Frame(Frame),

    /// A line over the size limit, thrown away.
    Oversized,

    /// The input ended, or the console asked the process to end.
    End,
}

/// Sends [`Input::End`] when it is dropped.
struct EndOnDrop(UnboundedSender<Input>);

impl Drop for EndOnDrop {
    fn drop(&mut self) {
        // A closed receiver means the loop already ended; nobody needs the end mark.
        let _ = self.0.send(Input::End);
    }
}

/// Run the server on stdin/stdout until the input ends or the console asks the process to
/// end. Returns the process exit code.
///
/// Reading stdin and writing stdout each get a dedicated thread, so a blocking read never
/// stalls the runtime and a slow reader of stdout never stalls a tool call.
///
/// `build` runs inside the runtime (so it can start tasks that are not `Send`) and returns the
/// handler plus the lifecycle handle that is shut down once the input has ended.
pub(crate) fn serve<F>(build: F) -> i32
where
    F: FnOnce() -> (Arc<dyn ToolHandler>, LifecycleHandle),
{
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => return 1,
    };

    let (outbox, mut outgoing) = unbounded_channel::<Value>();
    let writer = thread::spawn(move || {
        let stdout = io::stdout();
        while let Some(message) = outgoing.blocking_recv() {
            let mut handle = stdout.lock();
            if writeln!(handle, "{message}")
                .and_then(|()| handle.flush())
                .is_err()
            {
                return;
            }
        }
    });

    let (input_sender, mut input) = unbounded_channel::<Input>();
    let close_sender = input_sender.clone();
    forward_console_close(move || {
        // A closed receiver means the loop already ended and the cleanup is under way.
        let _ = close_sender.send(Input::End);
    });
    thread::spawn(move || {
        // Sent however this thread ends, a panic included: the console handler above keeps its own
        // sender, so the loop cannot tell from a closed channel that nothing is read any more.
        let _end_mark = EndOnDrop(input_sender.clone());
        let mut line_reader = LineReader::new(BufReader::new(io::stdin().lock()), MAX_LINE_BYTES);
        loop {
            let event = match line_reader.next_event() {
                Ok(LineEvent::Line(line)) => Input::Frame(classify(&line)),
                Ok(LineEvent::Oversized) => Input::Oversized,
                Ok(LineEvent::Eof) | Err(_) => return,
            };
            if input_sender.send(event).is_err() {
                return;
            }
        }
    });

    let local = tokio::task::LocalSet::new();
    local.block_on(&runtime, async {
        let (handler, lifecycle) = build();
        let bridge_dispatcher = Dispatcher::new(ToolCatalog::embedded(), handler, outbox.clone());
        while let Some(event) = input.recv().await {
            match event {
                Input::Frame(incoming_frame) => bridge_dispatcher.handle(incoming_frame),
                Input::Oversized => {
                    // A closed writer means stdout is gone; there is nobody to tell.
                    let _ = outbox.send(error_response(
                        None,
                        INVALID_REQUEST,
                        OVERSIZED_LINE_MESSAGE,
                    ));
                }
                Input::End => break,
            }
        }
        bridge_dispatcher.cancel_table().cancel_all();
        // Leave no editor of this bridge's own behind, but never wait on it for long.
        // Timing out is the expected outcome for an editor that will not stop; exit anyway.
        let _ = tokio::time::timeout(EXIT_SHUTDOWN_LIMIT, lifecycle.shutdown_for_exit()).await;
    });
    // Dropping the runtime drops the remaining tasks and, with them, their outbox senders.
    runtime.shutdown_timeout(RUNTIME_SHUTDOWN_LIMIT);
    drop(outbox);
    // The writer thread ends on its own; a panic in it changes nothing at this point.
    let _ = writer.join();
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_of_the_reading_thread_ends_the_input() {
        let (input_sender, mut input_receiver) = unbounded_channel();
        // Stands for the sender the console handler keeps, which holds the channel open.
        let _console_sender = input_sender.clone();
        let reading_thread = thread::spawn(move || {
            let _end_mark = EndOnDrop(input_sender);
            panic!("the reading thread failed");
        });
        assert!(reading_thread.join().is_err());
        assert!(matches!(input_receiver.try_recv(), Ok(Input::End)));
    }
}
