//! Tokio-side controller: owns the [`Sharer`] and serialises commands from the UI.

use ss_core::capture::CaptureTarget;
use ss_core::media::SourceState;
use ss_core::rtc::engine::{ControlCmd, EngineEvent};
use ss_core::{Config, Sharer, SharerEvent};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

#[derive(Debug)]
pub enum Cmd {
    /// (Re)start networking with this configuration; re-shares the current target if any.
    Start(Box<Config>),
    Share(CaptureTarget),
    Unshare,
    /// Remote-control decision (approve/deny/give/revoke).
    Control(ControlCmd),
}

#[derive(Debug, Clone)]
pub enum UiEvent {
    Started { urls: Vec<String>, adapter: String },
    StartFailed(String),
    Sharing { title: String, target: CaptureTarget },
    ShareFailed(String),
    /// Sharing ended; `reason` is set when it ended on its own (e.g. window closed).
    Unshared { reason: Option<String> },
    Sharer(SharerEvent),
}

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

fn share(sharer: &mut Option<Sharer>, target: &mut Option<CaptureTarget>, t: CaptureTarget, ui: &UnboundedSender<UiEvent>) {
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
