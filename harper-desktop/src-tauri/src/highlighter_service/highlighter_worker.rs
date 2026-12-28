use super::highlighter_process::HighlighterProcess;
use crate::{
    ai_status::AiStatus,
    communication::{Request, Server},
    config::Config,
    windows::show_settings_window,
};
use std::{
    io,
    sync::Arc,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tokio::io::AsyncWrite;
use tokio::{
    io::AsyncRead,
    runtime::Builder,
    sync::{Mutex, oneshot},
};

/// The first wait before an ended highlighter is started again. Each further wait doubles.
const FIRST_RESTART_DELAY: Duration = Duration::from_secs(1);
const MAX_RESTARTS_IN_A_ROW: u32 = 5;
/// A highlighter that ran this long worked, so its end starts a new row.
const HEALTHY_RUN: Duration = Duration::from_secs(60);

#[derive(Debug, PartialEq)]
enum End {
    ShutDown,
    /// The highlighter ended although nobody asked for it.
    Unexpected,
}

/// Represents a thread that manages the communication and state for a highlighter process.
pub struct HighlighterWorker {
    shutdown_sender: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl HighlighterWorker {
    /// Spawns a new highlighter process and thread to manage it.
    pub fn spawn(config: Arc<Mutex<Config>>, app: tauri::AppHandle) -> io::Result<Self> {
        let (shutdown_sender, shutdown_receiver) = oneshot::channel();
        let (startup_sender, startup_receiver) = std::sync::mpsc::sync_channel(1);

        // Start a thread to manage communication with the new process.
        let thread = thread::Builder::new()
            .name("harper-highlighter-service".to_string())
            .spawn(move || {
                let runtime = match Builder::new_current_thread().enable_all().build() {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        let _ = startup_sender.send(Err(io::Error::other(error)));
                        return;
                    }
                };

                let mut startup_sender = Some(startup_sender);
                runtime.block_on(run_until_shutdown(
                    shutdown_receiver,
                    FIRST_RESTART_DELAY,
                    async |shutdown_receiver| {
                        let started = HighlighterProcess::spawn().and_then(|mut process| {
                            let server = process.create_server(config.clone())?;
                            Ok((process, server))
                        });
                        let (mut highlighter_process, mut server) = match started {
                            Ok(started) => started,
                            Err(error) => {
                                let Some(startup_sender) = startup_sender.take() else {
                                    eprintln!("failed to restart the highlighter: {error}");
                                    return End::Unexpected;
                                };
                                let _ = startup_sender.send(Err(error));
                                return End::ShutDown;
                            }
                        };
                        if let Some(startup_sender) = startup_sender.take() {
                            let _ = startup_sender.send(Ok(()));
                        }

                        let end =
                            run_server_until_shutdown(&mut server, shutdown_receiver, &app).await;
                        AiStatus::report(&app, None);
                        highlighter_process.terminate().await;
                        end
                    },
                ));
            })?;

        match startup_receiver.recv() {
            Ok(Ok(())) => Ok(Self {
                shutdown_sender: Some(shutdown_sender),
                thread: Some(thread),
            }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(_) => {
                let _ = thread.join();
                Err(io::Error::other(
                    "highlighter service exited before reporting startup status",
                ))
            }
        }
    }

    /// Reports whether the worker thread has exited.
    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_some_and(JoinHandle::is_finished)
    }

    /// Requests shutdown and joins the worker thread.
    pub fn stop(&mut self) {
        if let Some(shutdown_sender) = self.shutdown_sender.take() {
            let _ = shutdown_sender.send(());
        }

        if let Some(thread) = self.thread.take()
            && let Err(error) = thread.join()
        {
            eprintln!("highlighter service thread panicked: {error:?}");
        }
    }
}

impl Drop for HighlighterWorker {
    /// Ensures a worker cannot be dropped while its thread and child process are still running.
    fn drop(&mut self) {
        self.stop();
    }
}

/// Calls `run`, and again after a growing delay each time it ends unexpectedly. Gives up when it
/// keeps ending soon after it started. `run` returns only once its highlighter is gone, so there
/// are never two.
async fn run_until_shutdown(
    mut shutdown_receiver: oneshot::Receiver<()>,
    first_delay: Duration,
    mut run: impl AsyncFnMut(&mut oneshot::Receiver<()>) -> End,
) {
    let mut restarts = 0;
    loop {
        let started = Instant::now();
        if run(&mut shutdown_receiver).await == End::ShutDown {
            return;
        }
        if started.elapsed() >= HEALTHY_RUN {
            restarts = 0;
        }
        if restarts == MAX_RESTARTS_IN_A_ROW {
            eprintln!("the highlighter keeps ending, so it is not started again");
            return;
        }
        let delay = first_delay * 2u32.pow(restarts);
        restarts += 1;
        eprintln!("the highlighter ended unexpectedly; starting it again in {delay:?}");
        tokio::select! {
            _ = &mut shutdown_receiver => return,
            () = tokio::time::sleep(delay) => {}
        }
    }
}

/// Serves highlighter IPC requests until shutdown or child EOF.
/// This is the content of the thread the above struct represents.
async fn run_server_until_shutdown<R, W>(
    server: &mut Server<R, W>,
    shutdown_receiver: &mut oneshot::Receiver<()>,
    app: &tauri::AppHandle,
) -> End
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    loop {
        tokio::select! {
            _ = &mut *shutdown_receiver => return End::ShutDown,
            request = server.receive_request() => {
                match request {
                    Ok(Some(Request::OpenSettings)) => {
                        let settings_app = app.clone();
                        if let Err(error) = app.run_on_main_thread(move || {
                            if let Err(error) = show_settings_window(&settings_app) {
                                eprintln!("failed to open settings window: {error}");
                            }
                        }) {
                            eprintln!("failed to schedule settings window: {error}");
                        }
                    }
                    Ok(Some(Request::ReportAiServices { states })) => {
                        AiStatus::report(app, Some(states));
                    }
                    Ok(Some(_)) => {}
                    Ok(None) => return End::Unexpected,
                    Err(error) => eprintln!("failed to receive highlighter request: {error}"),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHORT: Duration = Duration::from_millis(1);
    const LONG: Duration = Duration::from_secs(600);

    #[tokio::test]
    async fn an_ended_highlighter_is_started_again_until_shutdown() {
        let (_sender, receiver) = oneshot::channel();
        let mut runs = 0;
        run_until_shutdown(receiver, SHORT, async |_| {
            runs += 1;
            if runs < 3 {
                End::Unexpected
            } else {
                End::ShutDown
            }
        })
        .await;
        assert_eq!(runs, 3);
    }

    #[tokio::test]
    async fn a_highlighter_that_keeps_ending_is_given_up() {
        let (_sender, receiver) = oneshot::channel();
        let mut runs = 0;
        run_until_shutdown(receiver, SHORT, async |_| {
            runs += 1;
            End::Unexpected
        })
        .await;
        assert_eq!(runs, 1 + MAX_RESTARTS_IN_A_ROW);
    }

    #[tokio::test]
    async fn turning_harper_off_during_the_delay_prevents_the_restart() {
        let (sender, receiver) = oneshot::channel();
        let mut sender = Some(sender);
        let mut runs = 0;
        run_until_shutdown(receiver, LONG, async |_| {
            runs += 1;
            sender.take().unwrap().send(()).unwrap();
            End::Unexpected
        })
        .await;
        assert_eq!(runs, 1);
    }
}
