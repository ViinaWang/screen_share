//! UI-facing messages shared by the native backends. Capture and peer permissions remain
//! platform-specific: the Linux controller has no remote-input commands at all.

#[cfg(target_os = "linux")]
use crate::platform::LinuxPeer;
use crate::platform::{CaptureTarget, Config};
#[cfg(windows)]
use ss_core::{SharerEvent, rtc::engine::ControlCmd};

#[derive(Debug)]
pub enum Cmd {
    /// Apply the network configuration. Windows restarts its engine; Linux must
    /// remain offline until the user explicitly starts a portal share.
    Start(Box<Config>),
    Share(CaptureTarget),
    Unshare,
    /// Remote-control decision (approve/deny/give/revoke).
    #[cfg(windows)]
    Control(ControlCmd),
    /// Bound to the active share as well as the full, server-issued viewer ID.
    #[cfg(target_os = "linux")]
    Admit(u64, String),
    #[cfg(target_os = "linux")]
    Remove(u64, String),
}

#[derive(Debug, Clone)]
pub enum UiEvent {
    Started {
        urls: Vec<String>,
        adapter: String,
    },
    StartFailed(String),
    Sharing {
        title: String,
        target: CaptureTarget,
    },
    ShareFailed(String),
    /// Sharing ended; `reason` is set when it ended on its own (e.g. window closed).
    Unshared {
        reason: Option<String>,
    },
    #[cfg(windows)]
    Sharer(SharerEvent),
    #[cfg(target_os = "linux")]
    Peers(Vec<LinuxPeer>),
}

#[cfg(target_os = "linux")]
pub use crate::linux_controller::spawn;
#[cfg(windows)]
pub use windows::spawn;

#[cfg(windows)]
mod windows {
    use super::*;
    use ss_core::{Sharer, media::SourceState, rtc::engine::EngineEvent};
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

    pub fn spawn(rt: &tokio::runtime::Runtime) -> (UnboundedSender<Cmd>, UnboundedReceiver<UiEvent>) {
        let (cmd_tx, cmd_rx) = unbounded_channel();
        let (ev_tx, ev_rx) = unbounded_channel();
        rt.spawn(run(cmd_rx, ev_tx));
        (cmd_tx, ev_rx)
    }

    async fn run(mut cmds: UnboundedReceiver<Cmd>, ui: UnboundedSender<UiEvent>) {
        let mut sharer: Option<Sharer> = None;
        let mut events: Option<UnboundedReceiver<SharerEvent>> = None;
        let mut target: Option<CaptureTarget> = None;

        loop {
            tokio::select! {
                cmd = cmds.recv() => {
                    let Some(cmd) = cmd else { break };
                    match cmd {
                        Cmd::Start(cfg) => {
                            let cfg = *cfg;
                            if let Some(s) = sharer.take() {
                                s.shutdown().await;
                            }
                            events = None;
                            match Sharer::start(cfg).await {
                                Ok((s, ev)) => {
                                    let _ = ui.send(UiEvent::Started { urls: s.viewer_urls(), adapter: s.adapter_name().to_string() });
                                    sharer = Some(s);
                                    events = Some(ev);
                                    if let Some(t) = target.clone() {
                                        share(&mut sharer, &mut target, t, &ui);
                                    }
                                }
                                Err(e) => {
                                    let _ = ui.send(UiEvent::StartFailed(format!("{e:#}")));
                                }
                            }
                        }
                        Cmd::Share(t) => share(&mut sharer, &mut target, t, &ui),
                        Cmd::Control(c) => {
                            if let Some(s) = &sharer {
                                s.control(c);
                            }
                        }
                        Cmd::Unshare => {
                            target = None;
                            if let Some(s) = &mut sharer {
                                s.stop_share();
                            }
                            let _ = ui.send(UiEvent::Unshared { reason: None });
                        }
                    }
                }
                Some(ev) = async { match &mut events { Some(rx) => rx.recv().await, None => std::future::pending().await } } => {
                    if let SharerEvent::Engine(EngineEvent::Source(SourceState::Stopped { error: Some(reason) })) = &ev {
                        target = None;
                        if let Some(s) = &mut sharer {
                            s.stop_share();
                        }
                        let _ = ui.send(UiEvent::Unshared { reason: Some(reason.clone()) });
                    }
                    let _ = ui.send(UiEvent::Sharer(ev));
                }
            }
        }
        if let Some(s) = sharer.take() {
            s.shutdown().await;
        }
    }

    fn share(
        sharer: &mut Option<Sharer>,
        target: &mut Option<CaptureTarget>,
        t: CaptureTarget,
        ui: &UnboundedSender<UiEvent>,
    ) {
        let Some(s) = sharer else {
            let _ = ui.send(UiEvent::ShareFailed("networking is not running".into()));
            return;
        };
        let title = ss_core::capture::targets::target_title(&t);
        match s.start_share(t.clone()) {
            Ok(()) => {
                *target = Some(t.clone());
                let _ = ui.send(UiEvent::Sharing { title, target: t });
            }
            Err(e) => {
                let _ = ui.send(UiEvent::ShareFailed(format!("{e:#}")));
            }
        }
    }
}
