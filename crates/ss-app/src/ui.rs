//! Main window: source picker, share controls, viewer links/QR, viewer stats, settings and log.

#[cfg(windows)]
use std::{collections::HashMap, io::{Read, Write}, net::IpAddr, sync::Arc};
use std::{collections::VecDeque, path::PathBuf, time::Duration};
#[cfg(windows)]
use ss_protocol::exchange::{self, Action as ExchangeAction, Delivery, Kind, Offer};

#[cfg(target_os = "linux")]
#[path = "platform/linux_view.rs"]
mod linux_view;
#[cfg(target_os = "linux")]
use linux_view::{Inputs, LinuxState, Pending};

use gpui_kit::base::Selectable;
use gpui_kit::component::button::*;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, Theme, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
#[cfg(windows)]
use ss_core::{
    SharerEvent, capture::{MonitorInfo, WindowInfo, list_monitors, list_windows},
    config::{AudioMode, HttpsMode, SignalingMode}, media::SourceState,
    rtc::{engine::{ControlCmd, EngineEvent, PeerInfo}, link::LinkStatus}, video::EncoderKind,
};
use crate::platform::{CaptureTarget, Config};
#[cfg(windows)]
use ss_protocol::ControlRole;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::controller::{Cmd, UiEvent};
use crate::logbuf::LogBuffer;
use crate::prefs::{ThemeChoice, UiPrefs};
#[cfg(windows)]
use crate::tray::{self, Tray, TrayEvent};

#[derive(Clone, PartialEq)]
enum Net {
    Starting,
    Running { urls: Vec<String>, adapter: String },
    Failed(String),
}

#[cfg(windows)]
struct Inputs {
    port: Entity<InputState>,
    host_ips: Entity<InputState>,
    signaling_url: Entity<InputState>,
    token: Entity<InputState>,
    viewer_url: Entity<InputState>,
    tls_cert: Entity<InputState>,
    tls_key: Entity<InputState>,
    fps: Entity<InputState>,
    bitrate: Entity<InputState>,
    max_w: Entity<InputState>,
    max_h: Entity<InputState>,
    max_viewers: Entity<InputState>,
}

pub struct AppView {
    cmd: UnboundedSender<Cmd>,
    cfg: Config,
    cfg_path: PathBuf,
    /// Settings being edited (applied with "Apply").
    draft: Config,
    inputs: Inputs,
    settings_error: Option<String>,
    #[cfg(target_os = "linux")]
    linux: LinuxState,

    #[cfg(windows)]
    source_tab: usize,
    panel_tab: usize,
    #[cfg(windows)]
    windows: Vec<WindowInfo>,
    #[cfg(windows)]
    monitors: Vec<MonitorInfo>,
    selected: Option<CaptureTarget>,

    net: Net,
    #[cfg(windows)]
    link: Option<LinkStatus>,
    sharing: Option<String>,
    sharing_target: Option<CaptureTarget>,
    share_error: Option<String>,
    source: Option<String>,
    paused: Option<String>,
    #[cfg(windows)]
    peers: Vec<PeerInfo>,
    #[cfg(windows)]
    received:HashMap<String,(u64,Delivery)>,
    qr_for: Option<String>,
    /// The control-key QR is on screen (hidden by default: it must not end up in the share).
    #[cfg(windows)]
    key_qr: bool,
    copied: Option<String>,

    logs: LogBuffer,
    log_lines: Vec<String>,
    log_gen: u64,
    events: VecDeque<String>,

    prefs: UiPrefs,
    prefs_path: PathBuf,
    /// Native handle of the main window (taskbar flash on control requests, hide/show).
    #[cfg(windows)]
    hwnd: Option<isize>,
    /// Notification-area icon (`None` if it could not be created: then nothing hides to the tray).
    #[cfg(windows)]
    tray: Option<Tray>,
}

/// Everything the main view needs at startup.
pub struct AppInit {
    pub cfg: Config,
    pub cfg_path: PathBuf,
    pub cmd: UnboundedSender<Cmd>,
    pub ui_rx: UnboundedReceiver<UiEvent>,
    pub logs: LogBuffer,
    pub prefs: UiPrefs,
    pub prefs_path: PathBuf,
}

fn input(window: &mut Window, cx: &mut Context<AppView>, value: String, placeholder: &str) -> Entity<InputState> {
    let placeholder = placeholder.to_string();
    cx.new(|cx| InputState::new(window, cx).default_value(value).placeholder(placeholder))
}

impl AppView {
    pub fn new(init: AppInit, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let AppInit { cfg, cfg_path, cmd, mut ui_rx, logs, prefs, prefs_path } = init;
        #[cfg(windows)]
        let ips = cfg.host_ips.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(", ");
        #[cfg(windows)]
        let inputs = Inputs {
            port: input(window, cx, cfg.port.to_string(), "7800"),
            host_ips: input(window, cx, ips, "auto (e.g. 192.168.1.10)"),
            signaling_url: input(window, cx, cfg.signaling_url.clone(), "ws://signal.example.com:7800/ws"),
            token: input(window, cx, cfg.publisher_token.clone().unwrap_or_default(), "optional"),
            viewer_url: input(window, cx, cfg.viewer_url.clone().unwrap_or_default(), "derived from signaling URL"),
            tls_cert: input(window, cx, path_str(&cfg.tls_cert), "cert.pem"),
            tls_key: input(window, cx, path_str(&cfg.tls_key), "key.pem"),
            fps: input(window, cx, cfg.fps.to_string(), "60"),
            bitrate: input(window, cx, cfg.bitrate_kbps.to_string(), "10000"),
            max_w: input(window, cx, cfg.max_width.to_string(), "1920"),
            max_h: input(window, cx, cfg.max_height.to_string(), "1080"),
            max_viewers: input(window, cx, cfg.max_viewers.to_string(), "5"),
        };

        #[cfg(target_os = "linux")]
        let inputs = Inputs::new(&cfg, window, cx);
        #[cfg(target_os = "linux")]
        let linux = LinuxState::new(&cfg);

        // UI events from the controller.
        cx.spawn(async move |this, cx| {
            while let Some(ev) = ui_rx.recv().await {
                if this.update(cx, |v, cx| v.on_event(ev, cx)).is_err() {
                    break;
                }
            }
            #[cfg(target_os = "linux")]
            let _ = this.update(cx, |v, cx| {
                v.clear_linux_share();
                v.net = Net::Failed("Desktop host is unavailable. Close and reopen Screen Share.".into());
                cx.notify();
            });
        })
        .detach();
        // Periodic refresh of the window list and log panel.
        cx.spawn(async move |this, cx| {
            #[cfg(windows)]
            let mut n = 0u32;
            loop {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                #[cfg(windows)]
                { n += 1; }
                let ok = this.update(cx, |v, cx| {
                    #[cfg(windows)]
                    if n.is_multiple_of(6) {
                        v.refresh_sources();
                    }
                    if v.logs.generation() != v.log_gen {
                        (v.log_lines, v.log_gen) = v.logs.snapshot();
                        #[cfg(target_os = "linux")]
                        cx.notify();
                    }
                    #[cfg(windows)]
                    cx.notify();
                });
                if ok.is_err() {
                    break;
                }
            }
        })
        .detach();

        #[cfg(windows)]
        let hwnd = {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            window.window_handle().ok().and_then(|h| match h.as_raw() {
                RawWindowHandle::Win32(w) => Some(w.hwnd.get()),
                _ => None,
            })
        };
        let _ = cmd.send(Cmd::Start(Box::new(cfg.clone())));
        let v = Self {
            cmd,
            draft: cfg.clone(),
            cfg,
            cfg_path,
            inputs,
            settings_error: None,
            #[cfg(target_os = "linux")]
            linux,
            #[cfg(target_os = "linux")]
            selected: Some(CaptureTarget::PortalMonitor),
            #[cfg(windows)]
            source_tab: 0,
            panel_tab: 0,
            #[cfg(windows)]
            windows: vec![],
            #[cfg(windows)]
            monitors: vec![],
            #[cfg(windows)]
            selected: None,
            net: Net::Starting,
            #[cfg(windows)]
            link: None,
            sharing: None,
            sharing_target: None,
            share_error: None,
            source: None,
            paused: None,
            #[cfg(windows)]
            peers: vec![],
            #[cfg(windows)]
            received:HashMap::new(),
            qr_for: None,
            #[cfg(windows)]
            key_qr: false,
            copied: None,
            logs,
            log_lines: vec![],
            log_gen: 0,
            events: VecDeque::new(),
            prefs,
            prefs_path,
            #[cfg(windows)]
            hwnd,
            #[cfg(windows)]
            tray: None,
        };
        #[cfg(windows)]
        let v = {
            let mut view = v;
            view.refresh_sources();
            view.init_tray(window, cx);
            view
        };
        v
    }
}

#[cfg(windows)]
impl AppView {
    // ------------------------------------------------------------------------- tray

    fn init_tray(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hwnd.is_none() {
            return;
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        match Tray::new(tx) {
            Ok(t) => self.tray = Some(t),
            Err(e) => {
                tracing::warn!("no tray icon: {e}");
                return;
            }
        }
        cx.spawn(async move |this, cx| {
            while let Some(ev) = rx.recv().await {
                if this.update(cx, |v, cx| v.on_tray(ev, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        // The close button hides to the tray (unless turned off in the tray menu).
        let this = cx.entity().downgrade();
        window.on_window_should_close(cx, move |_, cx| this.update(cx, |v, cx| v.on_close_requested(cx)).unwrap_or(true));
        self.sync_tray();
    }

    fn on_tray(&mut self, ev: TrayEvent, cx: &mut Context<Self>) {
        match ev {
            TrayEvent::Show => {
                if let Some(h) = self.hwnd {
                    tray::show_window(h);
                }
            }
            TrayEvent::StopSharing => self.stop_share(cx),
            TrayEvent::ToggleCloseToTray => {
                self.prefs.close_to_tray = !self.prefs.close_to_tray;
                self.prefs.save(&self.prefs_path);
            }
            TrayEvent::Quit => {
                // Remove the icon now: entities are not dropped when the app quits.
                self.tray = None;
                cx.quit();
            }
        }
        self.sync_tray();
        cx.notify();
    }

    /// `false` keeps the window open (it was hidden to the tray instead).
    fn on_close_requested(&mut self, cx: &mut Context<Self>) -> bool {
        if self.prefs.close_to_tray && self.tray.is_some() {
            self.hide_to_tray(cx);
            return false;
        }
        self.tray = None;
        true
    }

    fn hide_to_tray(&mut self, cx: &mut Context<Self>) {
        let (Some(h), Some(tray)) = (self.hwnd, &self.tray) else { return };
        tray::hide_window(h);
        if !self.prefs.tray_hint_shown {
            tray.notify(
                "Screen Share is still running",
                "Sharing goes on in the background. Click the tray icon to open the window, right-click for more.",
            );
            self.prefs.tray_hint_shown = true;
            self.prefs.save(&self.prefs_path);
        }
        cx.notify();
    }

    fn window_hidden(&self) -> bool {
        self.hwnd.is_some_and(|h| !tray::is_window_visible(h))
    }

    /// Tells the tray (or, while the window is hidden, the user) about something that needs them.
    fn notify_hidden(&self, title: &str, text: &str) {
        if let Some(tray) = &self.tray
            && self.window_hidden()
        {
            tray.notify(title, text);
        }
    }

    /// Tooltip, idle/live icon and menu state of the tray icon.
    fn sync_tray(&self) {
        let Some(tray) = &self.tray else { return };
        let tip = match &self.sharing {
            None => "Screen Share — not sharing".to_string(),
            Some(title) => {
                let n = ss_core::sharer::connected_count(&self.peers);
                let viewers = if n == 1 { "1 viewer".to_string() } else { format!("{n} viewers") };
                let control = self
                    .peers
                    .iter()
                    .find(|p| p.control == ControlRole::Controller)
                    .map(|p| format!(" · controlled by {}", peer_name(p)))
                    .unwrap_or_default();
                format!("Screen Share — sharing {title} · {viewers}{control}")
            }
        };
        tray.set_status(&tip, self.sharing.is_some());
        tray.set_menu_state(self.sharing.is_some(), self.prefs.close_to_tray);
    }
}

impl AppView {
    fn push_event(&mut self, s: impl Into<String>) {
        self.events.push_front(s.into());
        self.events.truncate(8);
    }

    #[cfg(windows)]
    fn refresh_sources(&mut self) {
        self.windows = list_windows();
        self.monitors = list_monitors();
        // Drop a selection whose window disappeared.
        if let Some(CaptureTarget::Window { hwnd }) = &self.selected
            && !self.windows.iter().any(|w| w.hwnd == *hwnd) && self.sharing.is_none() {
                self.selected = None;
            }
    }

    fn on_event(&mut self, ev: UiEvent, cx: &mut Context<Self>) {
        match ev {
            UiEvent::Started { urls, adapter } => {
                #[cfg(windows)]
                {
                    self.received.clear();
                    self.push_event(format!("network ready on {adapter}"));
                }
                #[cfg(target_os = "linux")]
                if urls.is_empty() {
                    self.qr_for = None;
                    self.copied = None;
                }
                self.net = Net::Running { urls, adapter };
                // Every (re)start begins with a fresh engine: hand it the control key again.
                #[cfg(windows)]
                let _ = self.cmd.send(Cmd::Control(ControlCmd::SetKey(self.prefs.control_key.clone())));
            }
            UiEvent::StartFailed(e) => {
                #[cfg(target_os = "linux")]
                self.clear_linux_share();
                self.push_event(format!("start failed: {e}"));
                self.net = Net::Failed(e);
            }
            UiEvent::Sharing { title, target } => {
                #[cfg(target_os = "linux")]
                {
                    // A queued live event must not reverse an explicit cancellation.
                    if self.linux.pending == Some(Pending::Stopping) { return; }
                    self.linux.pending = None;
                }
                self.sharing_target = Some(target);
                self.share_error = None;
                self.paused = None;
                self.push_event(format!("sharing \"{title}\""));
                self.sharing = Some(title);
            }
            UiEvent::ShareFailed(e) => {
                #[cfg(target_os = "linux")]
                self.clear_linux_share();
                #[cfg(windows)]
                self.push_event(format!("share failed: {e}"));
                #[cfg(target_os = "linux")]
                if self.share_error.as_ref() != Some(&e) {
                    self.push_event(format!("share failed: {e}"));
                }
                self.share_error = Some(e);
            }
            UiEvent::Unshared { reason } => {
                #[cfg(target_os = "linux")]
                let (was_sharing, stopping) = (self.sharing.is_some(), self.linux.pending == Some(Pending::Stopping));
                #[cfg(windows)]
                self.received.clear();
                #[cfg(target_os = "linux")]
                self.clear_linux_share();
                self.sharing = None;
                self.sharing_target = None;
                self.source = None;
                self.paused = None;
                if let Some(r) = reason {
                    #[cfg(windows)]
                    self.notify_hidden("Sharing ended", &r);
                    #[cfg(windows)]
                    self.push_event(format!("sharing ended: {r}"));
                    #[cfg(target_os = "linux")]
                    self.push_event(format!("{}: {r}", if was_sharing { "sharing ended" } else { "share failed" }));
                    self.share_error = Some(r);
                } else {
                    #[cfg(target_os = "linux")]
                    if was_sharing { self.push_event("Sharing stopped."); } else if stopping { self.push_event("Share canceled."); }
                }
            }
            #[cfg(target_os = "linux")]
            UiEvent::Peers(peers) => {
                if self.sharing.is_some() && self.linux.pending.is_none() {
                    self.linux.peers = peers;
                }
            }
            #[cfg(windows)]
            UiEvent::Sharer(SharerEvent::Link(s)) => {
                if let LinkStatus::Disconnected(r) = &s {
                    self.push_event(format!("signaling: {r}"));
                }
                self.link = Some(s);
            }
            #[cfg(windows)]
            UiEvent::Sharer(SharerEvent::Engine(e)) => match e {
                EngineEvent::Peers(p) => {
                    self.received.retain(|id,(lease,_)|p.iter().any(|v|&v.viewer_id==id && v.exchange_lease==*lease && v.exchange.is_some()));
                    self.peers=p;
                }
                EngineEvent::ReceivedExchange {viewer_id,lease,data} => {self.received.insert(viewer_id.clone(),(lease,data));self.push_event(format!("Received an item from {viewer_id}; choose Save or Copy in Viewers."));}
                EngineEvent::Source(s) => match s {
                    SourceState::Started { encoder, width, height, fps } => {
                        self.source = Some(format!("{encoder} · {width}×{height} @ {fps} fps"));
                    }
                    SourceState::Resized { width, height } => {
                        self.push_event(format!("resolution → {width}×{height}"));
                    }
                    SourceState::Paused { reason } => self.paused = Some(reason),
                    SourceState::Resumed => self.paused = None,
                    SourceState::Stopped { .. } => {}
                },
                EngineEvent::ControlRequest { viewer_id, name } => {
                    let who = name.unwrap_or_else(|| format!("Viewer {viewer_id}"));
                    self.push_event(format!("{who} requests remote control"));
                    // The app is usually behind the shared content (or in the tray): make the
                    // request noticeable.
                    if let Some(h) = self.hwnd {
                        ss_core::control::flash_window(h);
                    }
                    self.notify_hidden("Remote control request", &format!("{who} asks for remote control. Click to answer."));
                }
                EngineEvent::Log(l) => self.push_event(l),
            },
        }
        #[cfg(windows)]
        self.sync_tray();
        cx.notify();
    }

    fn start_share(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "linux")]
        if self.sharing.is_some() || self.linux.pending.is_some() || !matches!(self.net, Net::Running { .. }) {
            return;
        }
        #[cfg(target_os = "linux")]
        if !self.settings_applied(cx) {
            // Never bind a saved LAN scope when the visible draft was switched to Local only.
            self.share_error = Some("Apply the settings shown below before starting a share.".into());
            self.panel_tab = 0;
            cx.notify();
            return;
        }
        if let Some(t) = self.selected.clone() {
            self.share_error = None;
            #[cfg(windows)]
            let _ = self.cmd.send(Cmd::Share(t));
            #[cfg(target_os = "linux")]
            match self.cmd.send(Cmd::Share(t)) {
                Ok(()) => self.linux.pending = Some(Pending::Picking),
                Err(_) => self.share_error = Some("Desktop host is unavailable.".into()),
            }
        }
        cx.notify();
    }

    fn stop_share(&mut self, cx: &mut Context<Self>) {
        #[cfg(windows)]
        let _ = self.cmd.send(Cmd::Unshare);
        #[cfg(target_os = "linux")]
        match self.cmd.send(Cmd::Unshare) {
            Ok(()) => {
                self.linux.pending = Some(Pending::Stopping);
                self.qr_for = None;
                self.copied = None;
                self.linux.peers.clear();
            }
            Err(_) => {
                self.clear_linux_share();
                self.net = Net::Failed("Desktop host is unavailable.".into());
            }
        }
        cx.notify();
    }

    #[cfg(windows)]
    fn apply_settings(&mut self, cx: &mut Context<Self>) {
        let v = |e: &Entity<InputState>, cx: &App| e.read(cx).value().trim().to_string();
        let parse_u32 = |s: String, name: &str| s.parse::<u32>().map_err(|_| format!("{name}: not a number"));
        let result = (|| -> Result<Config, String> {
            let mut c = self.draft.clone();
            c.port = v(&self.inputs.port, cx).parse::<u16>().map_err(|_| "port: invalid".to_string())?;
            let ips = v(&self.inputs.host_ips, cx);
            c.host_ips = ips
                .split([',', ' '])
                .filter(|s| !s.is_empty())
                .map(|s| s.parse::<IpAddr>().map_err(|_| format!("bad IP address {s:?}")))
                .collect::<Result<_, _>>()?;
            c.signaling_url = v(&self.inputs.signaling_url, cx);
            c.publisher_token = Some(v(&self.inputs.token, cx)).filter(|s| !s.is_empty());
            c.viewer_url = Some(v(&self.inputs.viewer_url, cx)).filter(|s| !s.is_empty());
            c.tls_cert = Some(v(&self.inputs.tls_cert, cx)).filter(|s| !s.is_empty()).map(PathBuf::from);
            c.tls_key = Some(v(&self.inputs.tls_key, cx)).filter(|s| !s.is_empty()).map(PathBuf::from);
            c.fps = parse_u32(v(&self.inputs.fps, cx), "fps")?.clamp(1, 240);
            c.bitrate_kbps = parse_u32(v(&self.inputs.bitrate, cx), "bitrate")?.clamp(300, 200_000);
            c.max_width = parse_u32(v(&self.inputs.max_w, cx), "max width")?.clamp(320, 7680);
            c.max_height = parse_u32(v(&self.inputs.max_h, cx), "max height")?.clamp(240, 4320);
            c.max_viewers = parse_u32(v(&self.inputs.max_viewers, cx), "max viewers")?.clamp(1, 50) as usize;
            if c.signaling == SignalingMode::External && c.signaling_url.is_empty() {
                return Err("external signaling needs a signaling URL".into());
            }
            if c.https == HttpsMode::Pem && (c.tls_cert.is_none() || c.tls_key.is_none()) {
                return Err("HTTPS (PEM) needs certificate and key paths".into());
            }
            Ok(c)
        })();
        match result {
            Ok(c) => {
                self.settings_error = None;
                if let Err(e) = c.save(&self.cfg_path) {
                    self.settings_error = Some(format!("could not save config: {e}"));
                }
                self.cfg = c.clone();
                self.draft = c.clone();
                self.net = Net::Starting;
                self.peers.clear();
                let _ = self.cmd.send(Cmd::Start(Box::new(c)));
                self.push_event("settings applied, restarting network");
            }
            Err(e) => self.settings_error = Some(e),
        }
        cx.notify();
    }

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prefs.theme = self.prefs.theme.toggled();
        Theme::change(self.prefs.theme.mode(), Some(window), cx);
        self.prefs.save(&self.prefs_path);
        cx.notify();
    }

    // ------------------------------------------------------------------------------- rendering

    fn render_title_bar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let dark = self.prefs.theme == ThemeChoice::Dark;
        let controls = h_flex()
                    .w_full()
                    .pr_2()
                    .gap_2()
                    .items_center()
                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("Screen Share"))
                    .child(div().flex_1());
        #[cfg(windows)]
        let controls = controls.when(self.tray.is_some(), |d| {
                        d.child(
                            div().id("hide-area").occlude().child(
                                Button::new("hide-to-tray")
                                    .ghost()
                                    .icon(IconName::ArrowDownToLine)
                                    .label("Hide")
                                    .tooltip("Hide to the notification area; sharing goes on")
                                    .text_color(theme.muted_foreground)
                                    .on_click(cx.listener(|v, _, _, cx| v.hide_to_tray(cx))),
                            ),
                        )
                    });
        let controls = controls.child(
                        // The whole title bar is a window-drag area. `occlude` takes the button out
                        // of it, otherwise Windows reports HTCAPTION here and a real mouse click
                        // starts a window move instead of reaching the button.
                        div().id("theme-toggle-area").occlude().child(
                            // Shows the current theme; clicking switches to the other one.
                            Button::new("theme-toggle")
                                .ghost()
                                .icon(if dark { IconName::Moon } else { IconName::Sun })
                                .label(if dark { "Dark" } else { "Light" })
                                .tooltip(if dark { "Switch to light theme" } else { "Switch to dark theme" })
                                .text_color(theme.muted_foreground)
                                .on_click(cx.listener(|v, _, window, cx| v.toggle_theme(window, cx))),
                        ),
                    );
        TitleBar::new()
            .bg(theme.title_bar)
            .border_color(theme.title_bar_border)
            .child(controls)
    }

    #[cfg(windows)]
    fn source_choices(&self, cx: &mut Context<Self>) -> (AnyElement, Vec<AnyElement>) {
        let theme = cx.theme().clone();
        let rows: Vec<AnyElement> = if self.source_tab == 0 {
            self.windows
                .iter()
                .map(|w| {
                    let target = CaptureTarget::Window { hwnd: w.hwnd };
                    let selected = self.selected.as_ref() == Some(&target);
                    let subtitle = format!(
                        "{} · {}×{}{}",
                        if w.process_name.is_empty() { "?" } else { &w.process_name },
                        w.width,
                        w.height,
                        if w.minimized { " · minimized" } else { "" }
                    );
                    source_row(SharedString::from(format!("w{}", w.hwnd)), w.title.clone(), subtitle, selected, &theme)
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.selected = Some(target.clone());
                            cx.notify();
                        }))
                        .into_any_element()
                })
                .collect()
        } else {
            self.monitors
                .iter()
                .map(|m| {
                    let target = CaptureTarget::Monitor { hmonitor: m.hmonitor };
                    let selected = self.selected.as_ref() == Some(&target);
                    source_row(
                        SharedString::from(format!("m{}", m.hmonitor)),
                        m.label(),
                        format!("{} · at {},{}", m.device_name, m.x, m.y),
                        selected,
                        &theme,
                    )
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.selected = Some(target.clone());
                        cx.notify();
                    }))
                    .into_any_element()
                })
                .collect()
        };
        let header = h_flex()
                    .p_2()
                    .gap_2()
                    .items_center()
                    .child(
                        TabBar::new("source-tabs")
                            .selected_index(self.source_tab)
                            .child(Tab::new().label(format!("Windows ({})", self.windows.len())))
                            .child(Tab::new().label(format!("Screens ({})", self.monitors.len())))
                            .on_click(cx.listener(|v, ix: &usize, _, cx| {
                                v.source_tab = *ix;
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1())
                    // Icon only: a text label did not fit next to the tabs in a narrow window.
                    .child(
                        Button::new("refresh")
                            .ghost()
                            .icon(IconName::RefreshCw)
                            .tooltip("Refresh the list")
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.refresh_sources();
                                cx.notify();
                            })),
                    );
        (header.into_any_element(), rows)
    }

    fn render_sources(&mut self, window_w: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (header, rows) = self.source_choices(cx);
        let empty = rows.is_empty();

        v_flex()
            .w(px(sources_width(window_w)))
            .h_full()
            .flex_shrink_0()
            .rounded_xl()
            .overflow_hidden()
            .bg(crate::theme::well(cx))
            .border_1()
            .border_color(theme.border)
            .child(header)
            .child(
                div()
                    .id("source-list")
                    .flex_1()
                    .px_2()
                    .overflow_y_scrollbar()
                    .children(rows)
                    .when(empty, |d| d.child(div().p_4().text_color(theme.muted_foreground).child("Nothing to share."))),
            )
            .child(
                v_flex()
                    .p_3()
                    .gap_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(self.source_actions(cx)),
            )
    }

    #[cfg(windows)]
    fn source_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let sharing = self.sharing.is_some();
        v_flex().gap_2().child(if sharing {
                        Button::new("stop").danger().label("Stop sharing").on_click(cx.listener(|v, _, _, cx| v.stop_share(cx)))
                    } else {
                        Button::new("start")
                            .primary()
                            .label(if self.selected.is_some() { "Start sharing" } else { "Select a window or screen" })
                            .disabled(self.selected.is_none() || !matches!(self.net, Net::Running { .. }))
                            .on_click(cx.listener(|v, _, _, cx| v.start_share(cx)))
                    })
                    .when(sharing && self.selected.is_some() && self.selected != self.sharing_target, |d| {
                        d.child(
                            Button::new("switch").outline().label("Switch to selected source").on_click(
                                cx.listener(|v, _, _, cx| v.start_share(cx)),
                            ),
                        )
                    })
    }

    fn render_status(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (dot, text) = match (&self.net, &self.sharing, &self.paused) {
            (Net::Failed(_), _, _) => (theme.danger, "Network error".to_string()),
            (Net::Starting, _, _) => (theme.warning, "Starting…".to_string()),
            (_, Some(_), Some(p)) => (theme.warning, format!("Paused — {p}")),
            (_, Some(t), None) => (theme.success, format!("Sharing: {t}")),
            (_, None, _) => (theme.muted_foreground, "Not sharing".to_string()),
        };
        #[cfg(target_os = "linux")]
        let (dot, text) = match self.linux.pending {
            Some(Pending::Picking) => (theme.warning, "Waiting for the system picker…".into()),
            Some(Pending::Stopping) => (theme.warning, "Stopping…".into()),
            None => (dot, text),
        };
        #[cfg(windows)]
        let viewer_count = format!("{}/{} viewers", self.peers.iter().filter(|p| p.state == "connected").count(), self.cfg.max_viewers);
        #[cfg(target_os = "linux")]
        let viewer_count = format!("{} admitted", self.linux.peers.iter().filter(|p| p.admitted).count());
        #[cfg(windows)]
        let link = match (&self.cfg.signaling, &self.link) {
            (SignalingMode::Embedded, _) => "built-in signaling".to_string(),
            (_, Some(LinkStatus::Connected)) => "external signaling: connected".to_string(),
            (_, Some(LinkStatus::Connecting)) => "external signaling: connecting…".to_string(),
            (_, Some(LinkStatus::Disconnected(r))) => format!("external signaling: {r}"),
            (_, None) => "external signaling".to_string(),
        };
        #[cfg(windows)]
        let detail = self.source.clone().unwrap_or_else(|| match &self.net {
            Net::Running { adapter, .. } => format!("GPU: {adapter} · {link}"),
            Net::Failed(e) => e.clone(),
            Net::Starting => "starting network…".into(),
        });
        #[cfg(target_os = "linux")]
        let detail = self.status_detail();
        v_flex()
            .gap_1()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().size(px(10.)).rounded_full().bg(dot))
                    .child(div().flex_1().min_w_0().truncate().text_lg().font_weight(FontWeight::SEMIBOLD).child(text))
                    .child(div().flex_shrink_0().text_sm().child(viewer_count)),
            )
            .child(div().text_sm().text_color(theme.muted_foreground).child(detail))
            .when_some(self.share_error.clone(), |d, e| d.child(div().text_sm().text_color(theme.danger).child(e)))
    }

    fn render_links(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let urls = match &self.net {
            Net::Running { urls, .. } => urls.clone(),
            _ => vec![],
        };
        #[cfg(target_os = "linux")]
        let urls = if self.sharing.is_some() && self.linux.pending.is_none() { urls } else { vec![] };
        #[cfg(windows)]
        let instructions = "Open the link in Chrome or Edge on any device in this network. Add ?stats for statistics.";
        #[cfg(target_os = "linux")]
        let instructions = if urls.is_empty() {
            "Start sharing and choose a source to get a viewer link."
        } else if self.cfg.lan_ip.is_none() {
            "This link works only on this machine. To invite another device, use Private LAN in Settings."
        } else {
            "Open this link on the same private network. The viewer must trust the certificate for this IP."
        };
        let mut col = v_flex().gap_2().child(div().font_weight(FontWeight::SEMIBOLD).child("Viewer link"));
        if urls.is_empty() {
            col = col.child(div().text_sm().text_color(theme.muted_foreground).child("—"));
        }
        for (i, url) in urls.iter().enumerate() {
            let u1 = url.clone();
            let u2 = url.clone();
            let copied = self.copied.as_deref() == Some(url.as_str());
            col = col.child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().min_w_0().truncate().font_family("Cascadia Mono").text_sm().child(url.clone()))
                    .child(Button::new(("copy", i)).outline().label(if copied { "Copied" } else { "Copy" }).on_click(
                        cx.listener(move |v, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(u1.clone()));
                            v.copied = Some(u1.clone());
                            cx.notify();
                        }),
                    ))
                    .child(Button::new(("qr", i)).ghost().label("QR").on_click(cx.listener(move |v, _, _, cx| {
                        v.qr_for = if v.qr_for.as_deref() == Some(u2.as_str()) { None } else { Some(u2.clone()) };
                        cx.notify();
                    }))),
            );
        }
        if let Some(u) = self.qr_for.as_ref().filter(|u| urls.contains(u)) {
            col = col.child(h_flex().child(crate::qr::render(u, 4.0)));
        }
        col.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(instructions),
        )
    }
}

#[cfg(windows)]
impl AppView {
    // ------------------------------------------------------------------------- control key

    /// QR text for the control key: the viewer link with the key in the fragment, so the same image
    /// works picked from a photo album (the page decodes it) and scanned with a camera (opens the page).
    fn control_key_url(&self) -> Option<String> {
        let key = self.prefs.control_key.as_ref()?;
        let base = match &self.net {
            Net::Running { urls, .. } => urls.first()?.clone(),
            _ => return None,
        };
        Some(format!("{}#ck={key}", base.split('#').next().unwrap_or_default()))
    }

    fn set_control_key(&mut self, key: Option<String>) {
        if key.is_none() {
            self.key_qr = false;
        }
        self.prefs.control_key = key.clone();
        self.prefs.save(&self.prefs_path);
        let _ = self.cmd.send(Cmd::Control(ControlCmd::SetKey(key)));
    }

    fn new_control_key(&mut self) {
        match crate::prefs::new_control_key() {
            Ok(k) => {
                self.set_control_key(Some(k));
                self.push_event("new control key created; earlier QR images no longer work");
            }
            Err(e) => self.push_event(format!("could not create a control key: {e:#}")),
        }
    }

    /// Asks before an action that makes every saved key image useless.
    fn confirm_key_change(&mut self, title: &str, apply: fn(&mut Self), window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            PromptLevel::Warning,
            title,
            Some("Every QR image handed out so far stops working."),
            &["Continue", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |v, cx| {
                    apply(v);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn save_key_image(&mut self, cx: &mut Context<Self>) {
        let Some(bytes) = self.control_key_url().and_then(|u| crate::qr::png(&u, 12)) else { return };
        let dir = std::env::var_os("USERPROFILE")
            .map(|p| PathBuf::from(p).join("Pictures"))
            .filter(|p| p.is_dir())
            .or_else(|| self.cfg_path.parent().map(PathBuf::from))
            .unwrap_or_default();
        let path = cx.prompt_for_new_path(&dir, Some("screen-share-control-key.png"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else { return };
            let msg = match std::fs::write(&path, &bytes) {
                Ok(()) => format!("control key image saved to {}", path.display()),
                Err(e) => format!("could not save {}: {e}", path.display()),
            };
            let _ = this.update(cx, |v, cx| {
                v.push_event(msg);
                cx.notify();
            });
        })
        .detach();
    }

    fn copy_key_image(&mut self, cx: &mut Context<Self>) {
        let Some(bytes) = self.control_key_url().and_then(|u| crate::qr::png(&u, 12)) else { return };
        cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, bytes)));
        self.push_event("control key image copied");
        cx.notify();
    }

    fn render_control_key(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mut col = v_flex().gap_2().child(div().font_weight(FontWeight::SEMIBOLD).child("Viewer invitation"));
        if self.prefs.control_key.is_none() {
            return col
                .child(div().text_sm().text_color(theme.muted_foreground).child(
                    "Share an invitation QR with a viewer. You still approve each control request here.",
                ))
                .child(
                    h_flex().child(
                        Button::new("key-create")
                            .outline()
                            .label("Create control key")
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.new_control_key();
                                cx.notify();
                            })),
                    ),
                );
        }
        let url = self.control_key_url();
        let ready = url.is_some();
        col = col.child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    Button::new("key-show")
                        .outline()
                        .label(if self.key_qr { "Hide QR" } else { "Show QR" })
                        .disabled(!ready)
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.key_qr = !v.key_qr;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("key-save")
                        .outline()
                        .label("Save image…")
                        .disabled(!ready)
                        .on_click(cx.listener(|v, _, _, cx| v.save_key_image(cx))),
                )
                .child(
                    Button::new("key-copy")
                        .ghost()
                        .label("Copy image")
                        .disabled(!ready)
                        .on_click(cx.listener(|v, _, _, cx| v.copy_key_image(cx))),
                )
                .child(Button::new("key-refresh").ghost().label("Refresh key").on_click(cx.listener(|v, _, window, cx| {
                    v.confirm_key_change("Replace the control key?", Self::new_control_key, window, cx)
                })))
                .child(Button::new("key-disable").ghost().label("Disable").on_click(cx.listener(|v, _, window, cx| {
                    v.confirm_key_change(
                        "Disable the control key?",
                        |v| {
                            v.set_control_key(None);
                            v.push_event("control key disabled");
                        },
                        window,
                        cx,
                    )
                }))),
        );
        if self.key_qr
            && let Some(u) = &url
        {
            col = col.child(h_flex().child(crate::qr::render(u, 4.0)));
        }
        col.child(div().text_xs().text_color(theme.muted_foreground).child(
            "Anyone with this image gets control at once while nobody else controls (otherwise you are asked). \
             Don't show it on a shared screen. \"Refresh key\" makes all handed-out images useless.",
        ))
    }

    fn control(&mut self, c: ControlCmd, cx: &mut Context<Self>) {
        let _ = self.cmd.send(Cmd::Control(c));
        cx.notify();
    }

    /// `wide`: a table row per viewer; otherwise two lines (name, state, control / link stats).
    fn offer_bytes(&mut self, peer:String, lease:u64, kind:Kind, name:String, bytes:Vec<u8>, cx:&mut Context<Self>){
        let mut raw=[0u8;16];
        if getrandom::fill(&mut raw).is_err(){self.push_event("Could not generate a transfer ID");return;}
        let h=raw.iter().map(|b|format!("{b:02x}")).collect::<String>();
        let id=format!("{}-{}-{}-{}-{}",&h[..8],&h[8..12],&h[12..16],&h[16..20],&h[20..]);
        let o=Offer{id,kind,name,size:bytes.len()};
        if !o.valid(){self.push_event("File name or transfer size is unsupported");return;}
        self.control(ControlCmd::Exchange(peer,lease,ExchangeAction::Offer(o,Arc::from(bytes))),cx);
    }
    fn offer_native_file(&mut self,peer:String,lease:u64,cx:&mut Context<Self>){
        let prompt=cx.prompt_for_paths(PathPromptOptions{files:true,directories:false,multiple:false,prompt:Some("Choose one file to offer".into())});
        cx.spawn(async move |this,cx|{
            let Ok(Ok(Some(paths)))=prompt.await else{return};
            let Some(path)=paths.into_iter().next() else{return};
            let result=cx.background_executor().spawn(async move {
                let file=std::fs::File::open(&path)?;
                if !file.metadata()?.is_file(){return Err(std::io::Error::other("Choose a regular file"));}
                let mut bytes=Vec::new();file.take((exchange::FILE_LIMIT+1) as u64).read_to_end(&mut bytes)?;
                if bytes.len()>exchange::FILE_LIMIT{return Err(std::io::Error::other("32 MiB limit exceeded"));}
                Ok((path.file_name().and_then(|s|s.to_str()).unwrap_or("file.bin").to_owned(),bytes))
            }).await;
            let _=this.update(cx,|v,cx|{match result{Ok((n,b))=>v.offer_bytes(peer,lease,Kind::File,n,b,cx),Err(e)=>v.push_event(format!("Cannot offer file: {e}"))}cx.notify();});
        }).detach();
    }
    fn offer_native_text(&mut self,peer:String,lease:u64,cx:&mut Context<Self>){
        // Ignore non-text clipboard entries (in particular, do not stringify copied file paths).
        let Some(text)=cx.read_from_clipboard().and_then(|item|item.into_entries().find_map(|e|match e{ClipboardEntry::String(s)=>Some(s.into_text()),_=>None})) else{self.push_event("No plain text on clipboard");return};
        self.offer_bytes(peer,lease,Kind::Text,"Clipboard text".into(),text.into_bytes(),cx);
    }
    fn consume_received(&mut self,peer:&str,cx:&mut Context<Self>){
        let Some((_,item))=self.received.get(peer).cloned()else{return};
        if item.offer.kind==Kind::Text{
            if let Ok(s)=std::str::from_utf8(&item.bytes){cx.write_to_clipboard(ClipboardItem::new_string(s.to_owned()));self.received.remove(peer);self.push_event("Copied received text locally");}cx.notify();return;
        }
        let dir=std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default();
        // Receiver chooses the path; never use a remote name as a suggested path, and never overwrite.
        let prompt=cx.prompt_for_new_path(&dir,Some("received.bin"));let peer=peer.to_string();
        cx.spawn(async move |this,cx|{
            let Ok(Ok(Some(path)))=prompt.await else{return};let transfer_id=item.offer.id.clone();
            let result=cx.background_executor().spawn(async move{
                let mut f=std::fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
                f.write_all(&item.bytes).and_then(|()|f.flush())
            }).await;
            let _=this.update(cx,|v,cx|{match result{
                Ok(())=>{if v.received.get(&peer).is_some_and(|(_,d)|d.offer.id==transfer_id){v.received.remove(&peer);}v.push_event("Saved received file");},
                Err(e)=>v.push_event(format!("Could not save file (choose a new file name): {e}"))
            }cx.notify();});
        }).detach();
    }
    fn exchange_row(&self,p:&PeerInfo,cx:&mut Context<Self>)->impl IntoElement{
        let id=p.viewer_id.clone();let lease=p.exchange_lease;let active=p.exchange.is_some();
        let button=|label:&'static str|Button::new(SharedString::from(format!("exchange-{id}-{label}"))).xsmall().outline().label(label);
        let p0=id.clone();let mut row=h_flex().gap_1().items_center().flex_wrap()
            .child(div().text_xs().child(format!("{} · exchange",p.viewer_id)))
            .child(button(if active{"Disable exchange"}else{"Enable exchange"}).on_click(cx.listener(move|v,_,_,cx|v.control(ControlCmd::Exchange(p0.clone(),lease,if active{ExchangeAction::Disable}else{ExchangeAction::Enable}),cx))));
        if let Some(s)=&p.exchange{
            let (p1,p2,p3)=(id.clone(),id.clone(),id.clone());
            row=row.child(button("Offer file").on_click(cx.listener(move|v,_,_,cx|v.offer_native_file(p1.clone(),lease,cx))))
                .child(button("Offer clipboard text").on_click(cx.listener(move|v,_,_,cx|v.offer_native_text(p2.clone(),lease,cx))))
                .child(button("Cancel exchange").on_click(cx.listener(move|v,_,_,cx|v.control(ControlCmd::Exchange(p3.clone(),lease,ExchangeAction::Cancel),cx))));
            if let Some(o)=&s.pending{let (pid,oid)=(id.clone(),o.id.clone());row=row.child(div().text_xs().child(format!("{} ({} bytes)",o.name,o.size)))
                .child(button("Accept offer").on_click(cx.listener(move|v,_,_,cx|v.control(ControlCmd::Exchange(pid.clone(),lease,ExchangeAction::Accept(oid.clone())),cx))));}
            if let Some((_,d))=self.received.get(&id){let pid=id.clone();row=row.child(button(if d.offer.kind==Kind::File{"Save received file"}else{"Copy received text"}).on_click(cx.listener(move|v,_,_,cx|v.consume_received(&pid,cx))));}
            if !s.message.is_empty(){row=row.child(div().text_xs().child(format!("{} · {}/{} bytes",s.message,s.bytes,s.total)));}
        }
        row
    }
    fn render_peers(&mut self, wide: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let can_control = matches!(self.sharing_target, Some(CaptureTarget::Monitor { .. }));
        let controller = self.peers.iter().find(|p| p.control == ControlRole::Controller).map(peer_name);
        // Name and address take what is left; the rest have fixed widths.
        let header = h_flex()
            .gap_2()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(div().flex_1().min_w(px(90.)).child("viewer"))
            .child(div().w(px(90.)).child("state"))
            .child(div().flex_1().min_w(px(110.)).child("address"))
            .child(div().w(px(64.)).child("RTT"))
            .child(div().w(px(76.)).child("bitrate"))
            .child(div().w(px(70.)).child("NACK/PLI"))
            .child(div().w(px(CONTROL_COL)).child("control"));
        let mut col = v_flex()
            .gap_1()
            .p_3()
            .rounded_xl()
            .bg(crate::theme::well(cx))
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child("Viewers"))
                    .when_some(controller.clone(), |d, name| {
                        d.child(div().min_w_0().text_sm().child(format!("Controlled by {name}"))).child(
                            Button::new("revoke-all")
                                .danger()
                                .small()
                                .label("Take back control")
                                .on_click(cx.listener(|v, _, _, cx| v.control(ControlCmd::Revoke, cx))),
                        )
                    }),
            );

        // Pending requests, oldest first (the engine reports peers in join order).
        for p in self.peers.iter().filter(|p| p.control == ControlRole::Pending) {
            let (id_a, id_d) = (p.viewer_id.clone(), p.viewer_id.clone());
            let ip = p.remote.as_deref().and_then(|r| r.rsplit_once(':').map(|(ip, _)| ip.to_string()));
            let what = match &controller {
                Some(c) => format!(" (approving takes control away from {c})"),
                None => String::new(),
            };
            col = col.child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .p_2()
                    .my_1()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.warning)
                    .child(div().size(px(8.)).rounded_full().bg(theme.warning))
                    .child(
                        div().flex_1().min_w_0().text_sm().child(format!(
                            "{}{} asks for remote control{what}",
                            peer_name(p),
                            ip.map(|ip| format!(" ({ip})")).unwrap_or_default()
                        )),
                    )
                    .child(
                        Button::new(SharedString::from(format!("approve-{}", p.viewer_id)))
                            .primary()
                            .small()
                            .label("Approve")
                            .on_click(cx.listener(move |v, _, _, cx| v.control(ControlCmd::Approve(id_a.clone()), cx))),
                    )
                    .child(
                        Button::new(SharedString::from(format!("deny-{}", p.viewer_id)))
                            .outline()
                            .small()
                            .label("Deny")
                            .on_click(cx.listener(move |v, _, _, cx| v.control(ControlCmd::Deny(id_d.clone()), cx))),
                    ),
            );
        }

        if wide {
            col = col.child(header);
        }
        if self.peers.is_empty() {
            col = col.child(div().text_sm().text_color(theme.muted_foreground).child("No viewers yet."));
        }
        for p in &self.peers {
            let id = p.viewer_id.clone();
            let control_cell: AnyElement = match p.control {
                ControlRole::Controller => h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().text_color(theme.success).child(if p.control_paused {
                        "controlling (paused)"
                    } else {
                        "controlling"
                    }))
                    .child(
                        Button::new(SharedString::from(format!("revoke-{id}")))
                            .outline()
                            .xsmall()
                            .label("Revoke")
                            .on_click(cx.listener(|v, _, _, cx| v.control(ControlCmd::Revoke, cx))),
                    )
                    .into_any_element(),
                ControlRole::Pending => div().text_color(theme.warning).child("requesting").into_any_element(),
                ControlRole::None if can_control && p.state == "connected" => Button::new(SharedString::from(format!("give-{id}")))
                    .ghost()
                    .xsmall()
                    .label("Give control")
                    .on_click(cx.listener(move |v, _, _, cx| v.control(ControlCmd::Give(id.clone()), cx)))
                    .into_any_element(),
                ControlRole::None => div().text_color(theme.muted_foreground).child("—").into_any_element(),
            };
            let address = p.remote.clone().unwrap_or_else(|| "—".into());
            let rtt = p.rtt_ms.map(|r| format!("{r:.1} ms")).unwrap_or_else(|| "—".into());
            let bitrate = format!("{:.0} kb/s", p.tx_kbps);
            let nack = format!("{}/{}", p.nacks, p.plis + p.firs);
            col = col.child(if wide {
                h_flex()
                    .gap_2()
                    .text_sm()
                    .items_center()
                    .min_h(px(26.))
                    .child(div().flex_1().min_w(px(90.)).truncate().child(peer_name(p)))
                    .child(div().w(px(90.)).truncate().child(p.state.clone()))
                    .child(div().flex_1().min_w(px(110.)).truncate().child(address))
                    .child(div().w(px(64.)).child(rtt))
                    .child(div().w(px(76.)).child(bitrate))
                    .child(div().w(px(70.)).child(nack))
                    .child(div().w(px(CONTROL_COL)).child(control_cell))
                    .into_any_element()
            } else {
                v_flex()
                    .py_1()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .gap_2()
                            .text_sm()
                            .items_center()
                            .min_h(px(26.))
                            .child(div().flex_1().min_w_0().truncate().child(peer_name(p)))
                            .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(p.state.clone()))
                            .child(div().flex_shrink_0().child(control_cell)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("{address} · RTT {rtt} · {bitrate} · NACK/PLI {nack}")),
                    )
                    .into_any_element()
            });
            if p.state=="connected" {col=col.child(self.exchange_row(p,cx));}
        }
        col.child(div().pt_1().text_xs().text_color(theme.muted_foreground).child(if can_control {
            "Viewers can request control from the viewer page. Using your own mouse or keyboard pauses \
             remote input; Ctrl+Alt+Esc takes control back."
        } else {
            "Remote control is available while a whole screen is shared."
        }))
    }
}

impl AppView {
    fn choice<T: PartialEq + Copy + 'static>(
        &self,
        id: &'static str,
        options: &[(T, &'static str)],
        current: T,
        set: fn(&mut Config, T),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut row = h_flex().flex_wrap().gap_1();
        for (i, (value, label)) in options.iter().enumerate() {
            let value = *value;
            row = row.child(
                Button::new((id, i))
                    .outline()
                    .selected(current == value)
                    .label(*label)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        set(&mut v.draft, value);
                        cx.notify();
                    })),
            );
        }
        row
    }

    #[cfg(windows)]
    fn render_settings(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let d = self.draft.clone();
        let field = |label: &str, el: AnyElement| {
            h_flex()
                .gap_3()
                .items_center()
                .child(div().w(px(130.)).flex_shrink_0().text_sm().text_color(theme.muted_foreground).child(label.to_string()))
                .child(div().flex_1().min_w_0().child(el))
        };
        v_flex()
            .gap_2()
            .child(field(
                "Signaling",
                self.choice(
                    "sig",
                    &[(SignalingMode::Embedded, "Built-in (LAN)"), (SignalingMode::External, "External server")],
                    d.signaling,
                    |c, v| c.signaling = v,
                    cx,
                )
                .into_any_element(),
            ))
            .when(d.signaling == SignalingMode::External, |col| {
                col.child(field("Signaling URL", Input::new(&self.inputs.signaling_url).into_any_element()))
                    .child(field("Publisher token", Input::new(&self.inputs.token).into_any_element()))
                    .child(field("Public viewer URL", Input::new(&self.inputs.viewer_url).into_any_element()))
            })
            .child(field("Port (TCP+UDP)", Input::new(&self.inputs.port).into_any_element()))
            .child(field("Host IPs", Input::new(&self.inputs.host_ips).into_any_element()))
            .when(d.signaling == SignalingMode::Embedded, |col| {
                col.child(field(
                    "HTTPS",
                    self.choice(
                        "https",
                        &[(HttpsMode::Off, "Off"), (HttpsMode::SelfSigned, "Self-signed"), (HttpsMode::Pem, "PEM files")],
                        d.https,
                        |c, v| c.https = v,
                        cx,
                    )
                    .into_any_element(),
                ))
                .when(d.https == HttpsMode::Pem, |col| {
                    col.child(field("Certificate", Input::new(&self.inputs.tls_cert).into_any_element()))
                        .child(field("Private key", Input::new(&self.inputs.tls_key).into_any_element()))
                })
                .child(field("Max viewers", Input::new(&self.inputs.max_viewers).into_any_element()))
            })
            .child(field(
                "Encoder",
                self.choice(
                    "enc",
                    &[(EncoderKind::Auto, "Auto"), (EncoderKind::Hardware, "Hardware"), (EncoderKind::Software, "Software")],
                    d.encoder,
                    |c, v| c.encoder = v,
                    cx,
                )
                .into_any_element(),
            ))
            .child(field(
                "Audio",
                self.choice(
                    "audio",
                    &[(AudioMode::Off, "Off"), (AudioMode::Auto, "App / system"), (AudioMode::System, "Always system")],
                    d.audio,
                    |c, v| c.audio = v,
                    cx,
                )
                .into_any_element(),
            ))
            .child(field(
                "Cursor",
                self.choice("cursor", &[(true, "Show"), (false, "Hide")], d.cursor, |c, v| c.cursor = v, cx).into_any_element(),
            ))
            .child(field("Frame rate", Input::new(&self.inputs.fps).into_any_element()))
            .child(field("Bitrate (kbit/s)", Input::new(&self.inputs.bitrate).into_any_element()))
            .child(field(
                "Max resolution",
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().w(px(90.)).child(Input::new(&self.inputs.max_w)))
                    .child("×")
                    .child(div().w(px(90.)).child(Input::new(&self.inputs.max_h)))
                    .into_any_element(),
            ))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_3()
                    .items_center()
                    .pt_2()
                    .child(Button::new("apply").primary().label("Apply & restart network").on_click(
                        cx.listener(|v, _, _, cx| v.apply_settings(cx)),
                    ))
                    .when_some(self.settings_error.clone(), |d, e| d.child(div().text_sm().text_color(theme.danger).child(e)))
                    .child(div().min_w_0().text_xs().text_color(theme.muted_foreground).child(format!("Saved to {}", self.cfg_path.display()))),
            )
    }

    fn render_log(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        v_flex()
            .gap_1()
            .p_3()
            .rounded_xl()
            .bg(crate::theme::well(cx))
            .border_1()
            .border_color(theme.border)
            .children(self.events.iter().map(|e| div().text_sm().child(e.clone())))
            .child(div().h(px(8.)))
            .children(
                self.log_lines
                    .iter()
                    .rev()
                    .take(200)
                    .map(|l| div().font_family("Cascadia Mono").text_xs().text_color(theme.muted_foreground).child(l.clone())),
            )
    }
}

/// Width of the "control" column (fits "controlling (paused)" + Revoke).
#[cfg(windows)]
const CONTROL_COL: f32 = 230.;

/// Source list width: a third of the window, within 260..380 px.
fn sources_width(window_w: f32) -> f32 {
    (window_w * 0.3).clamp(260., 380.)
}

#[cfg(windows)]
fn peer_name(p: &PeerInfo) -> String {
    p.name.clone().unwrap_or_else(|| format!("Viewer {}", p.viewer_id))
}

fn path_str(p: &Option<PathBuf>) -> String {
    p.as_ref().map(|p| p.display().to_string()).unwrap_or_default()
}

#[cfg(windows)]
fn source_row(
    id: SharedString,
    title: String,
    subtitle: String,
    selected: bool,
    theme: &gpui_kit::component::Theme,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::ListBoxOption)
        .aria_label(title.clone())
        .aria_description(subtitle.clone())
        .flex()
        .flex_col()
        .px_3()
        .py_2()
        .mb_1()
        .rounded_md()
        .cursor_pointer()
        .border_1()
        .when(selected, |d| d.bg(theme.accent).border_color(theme.ring))
        .when(!selected, |d| d.border_color(transparent_black()).hover(|s| s.bg(theme.secondary)))
        .child(div().text_sm().truncate().child(title))
        .child(div().text_xs().truncate().text_color(theme.muted_foreground).child(subtitle))
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let window_w = f32::from(window.viewport_size().width);
        // Room for the viewers table: window − source list − paddings/gaps − card padding.
        let main_w = window_w - sources_width(window_w) - 24. - 16. - 8.;
        let wide_peers = main_w - 24. >= 790.;
        let panel = match self.panel_tab {
            0 => self.render_settings(cx).into_any_element(),
            _ => self.render_log(cx).into_any_element(),
        };
        #[cfg(windows)]
        let invitation = Some(self.render_control_key(cx).into_any_element());
        #[cfg(target_os = "linux")]
        let invitation: Option<AnyElement> = None;
        let body = h_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .p_3()
            .gap_4()
            .child(self.render_sources(window_w, cx))
            .child(
                v_flex()
                    .id("main")
                    .flex_1()
                    // Without this the column cannot shrink below its widest content and is cut off.
                    .min_w_0()
                    .h_full()
                    .pr_2()
                    .gap_4()
                    .overflow_y_scrollbar()
                    .child(self.render_status(cx))
                    .child(self.render_links(cx))
                    .child(self.render_peers(wide_peers, cx))
                    .children(invitation)
                    .child(
                        v_flex()
                            .gap_3()
                            .child(
                                TabBar::new("panel-tabs")
                                    .selected_index(self.panel_tab)
                                    .child(Tab::new().label("Settings"))
                                    .child(Tab::new().label("Log"))
                                    .on_click(cx.listener(|v, ix: &usize, _, cx| {
                                        v.panel_tab = *ix;
                                        cx.notify();
                                    })),
                            )
                            .child(panel),
                    ),
            );
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(self.render_title_bar(cx))
            .child(body)
    }
}
