//! Only the controls that differ for a monitor selected through a Wayland portal.
//! The actual view, window, titlebar, source panel, status, links, QR, settings/log tabs,
//! settings choice widgets and light/dark theme are the same as on Windows.
use super::*;
use crate::platform::LinuxPeer;
use gpui_kit::component::input::InputEvent;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pending {
    Picking,
    Stopping,
}

pub(super) struct LinuxState {
    pub(super) pending: Option<Pending>,
    pub(super) peers: Vec<LinuxPeer>,
    draft_lan: bool,
}

impl LinuxState {
    pub(super) fn new(cfg: &Config) -> Self {
        Self {
            pending: None,
            peers: vec![],
            draft_lan: cfg.lan_ip.is_some(),
        }
    }
}

pub(super) struct Inputs {
    port: Entity<InputState>,
    ip: Entity<InputState>,
    cert: Entity<InputState>,
    key: Entity<InputState>,
    ca: Entity<InputState>,
    subscriptions: Vec<Subscription>,
}

impl Inputs {
    pub(super) fn new(cfg: &Config, window: &mut Window, cx: &mut Context<AppView>) -> Self {
        let mut inputs = Self {
            port: input(window, cx, cfg.port.to_string(), "7800 · 0 for an available port"),
            ip: input(
                window,
                cx,
                cfg.lan_ip.map(|ip| ip.to_string()).unwrap_or_default(),
                "e.g. 192.168.1.10",
            ),
            cert: input(window, cx, path_str(&cfg.tls_cert), "/path/to/certificate-chain.pem"),
            key: input(window, cx, path_str(&cfg.tls_key), "/path/to/private-key.pem"),
            ca: input(window, cx, path_str(&cfg.tls_ca), "Optional issuing CA in PEM format"),
            subscriptions: vec![],
        };
        inputs.subscriptions = [&inputs.port, &inputs.ip, &inputs.cert, &inputs.key, &inputs.ca]
            .into_iter()
            .map(|field| {
                cx.subscribe(field, |_, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                })
            })
            .collect();
        inputs
    }

    fn config(&self, lan: bool, cursor: bool, cx: &App) -> Result<Config, String> {
        let text = |field: &Entity<InputState>| field.read(cx).value().trim().to_string();
        let path = |field| Some(text(field)).filter(|s| !s.is_empty()).map(PathBuf::from);
        let mut c = Config {
            port: text(&self.port)
                .parse()
                .map_err(|_| "Port must be a number from 0 to 65535.".to_string())?,
            cursor,
            ..Config::default()
        };
        if lan {
            c.lan_ip = Some(
                text(&self.ip)
                    .parse()
                    .map_err(|_| "Enter one private IPv4 interface address.".to_string())?,
            );
            c.tls_cert = path(&self.cert);
            c.tls_key = path(&self.key);
            c.tls_ca = path(&self.ca);
        }
        c.validate()?;
        Ok(c)
    }
}

impl AppView {
    pub(super) fn clear_linux_share(&mut self) {
        self.linux.pending = None;
        self.linux.peers.clear();
        self.sharing = None;
        self.sharing_target = None;
        self.qr_for = None;
        self.copied = None;
        if let Net::Running { urls, .. } = &mut self.net {
            urls.clear();
        }
    }

    pub(super) fn status_detail(&self) -> String {
        match &self.net {
            Net::Starting => "Checking settings…".into(),
            Net::Failed(error) => error.clone(),
            Net::Running { adapter, .. } => adapter.clone(),
        }
    }

    pub(super) fn source_choices(&self, cx: &mut Context<Self>) -> (AnyElement, Vec<AnyElement>) {
        let theme = cx.theme().clone();
        let monitor = self.selected == Some(CaptureTarget::PortalMonitor);
        let header = h_flex().p_2().gap_2().child(
            TabBar::new("source-tabs")
                .selected_index(usize::from(monitor))
                .child(Tab::new().label("Windows"))
                .child(Tab::new().label("Screens"))
                .on_click(cx.listener(|v, index: &usize, _, cx| {
                    if v.sharing.is_none() && v.linux.pending.is_none() {
                        v.selected = Some(if *index == 0 {
                            CaptureTarget::PortalWindow
                        } else {
                            CaptureTarget::PortalMonitor
                        });
                        v.share_error = None;
                        cx.notify();
                    }
                })),
        );
        let (title, note) = if monitor {
            (
                "Choose a screen",
                "Start sharing to choose a monitor in your system picker. No screen is captured until you approve.",
            )
        } else {
            (
                "Choose a window",
                "Start sharing to choose a single window in your system picker, if your desktop supports it. No other source will be substituted.",
            )
        };
        let row = v_flex()
            .p_3()
            .gap_1()
            .rounded_md()
            .border_1()
            .border_color(theme.ring)
            .bg(theme.accent)
            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(div().text_xs().text_color(theme.muted_foreground).child(note));
        (header.into_any_element(), vec![row.into_any_element()])
    }

    pub(super) fn settings_applied(&self, cx: &App) -> bool {
        self.inputs.config(self.linux.draft_lan, self.draft.cursor, cx).as_ref() == Ok(&self.cfg)
    }

    pub(super) fn source_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        match self.linux.pending {
            Some(Pending::Picking) => Button::new("cancel")
                .outline()
                .label("Cancel")
                .on_click(cx.listener(|v, _, _, cx| v.stop_share(cx))),
            Some(Pending::Stopping) => Button::new("stopping").outline().disabled(true).label("Stopping…"),
            None if self.sharing.is_some() => Button::new("stop")
                .danger()
                .label("Stop sharing")
                .on_click(cx.listener(|v, _, _, cx| v.stop_share(cx))),
            None => Button::new("start")
                .primary()
                .label(if self.settings_applied(cx) {
                    "Start sharing"
                } else {
                    "Apply settings to start"
                })
                .disabled(!matches!(self.net, Net::Running { .. }) || !self.settings_applied(cx))
                .on_click(cx.listener(|v, _, _, cx| v.start_share(cx))),
        }
    }

    pub(super) fn render_peers(&mut self, _wide: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mut col = v_flex().gap_1().p_3().rounded_xl().bg(crate::theme::well(cx))
            .border_1().border_color(theme.border)
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Viewers"))
            .child(div().text_xs().text_color(theme.muted_foreground).child(
                "Compare the viewer ID with the other device before admitting it. Access is view-only and ends with this share."
            ));
        if self.linux.peers.is_empty() {
            col = col.child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("No viewers yet."),
            );
        }
        for peer in &self.linux.peers {
            let session = peer.session;
            let admit = peer.id.clone();
            let remove = peer.id.clone();
            col = col.child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .flex_wrap()
                    .py_1()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .child(format!("Viewer ID: {}", peer.id)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(if peer.admitted { theme.success } else { theme.warning })
                            .child(if peer.admitted {
                                "Admitted"
                            } else {
                                "Waiting for admission"
                            }),
                    )
                    .when(!peer.admitted, |d| {
                        d.child(
                            Button::new(SharedString::from(format!("admit-{session}-{}", peer.id)))
                                .small()
                                .primary()
                                .label("Admit")
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    v.peer_decision(Cmd::Admit(session, admit.clone()), cx)
                                })),
                        )
                    })
                    .child(
                        Button::new(SharedString::from(format!("remove-{session}-{}", peer.id)))
                            .small()
                            .outline()
                            .label("Remove")
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.peer_decision(Cmd::Remove(session, remove.clone()), cx)
                            })),
                    ),
            );
        }
        col
    }

    fn peer_decision(&mut self, decision: Cmd, cx: &mut Context<Self>) {
        // No optimistic permission or session update: use only the publisher's next snapshot.
        if self.sharing.is_some() && self.linux.pending.is_none() && self.cmd.send(decision).is_err() {
            self.clear_linux_share();
            self.net = Net::Failed("Desktop host is unavailable.".into());
            cx.notify();
        }
    }

    fn apply_settings(&mut self, cx: &mut Context<Self>) {
        if self.sharing.is_some() || self.linux.pending.is_some() {
            return;
        }
        match self.inputs.config(self.linux.draft_lan, self.draft.cursor, cx) {
            Ok(config) => {
                // A read-only profile should not prevent an explicitly requested, local session.
                self.settings_error = config
                    .save(&self.cfg_path)
                    .err()
                    .map(|e| format!("In use for this run; could not save settings: {e}"));
                self.cfg = config.clone();
                self.draft = config.clone();
                self.net = Net::Starting;
                self.share_error = None;
                if self.cmd.send(Cmd::Start(Box::new(config))).is_err() {
                    self.net = Net::Failed("Desktop host is unavailable.".into());
                }
                self.push_event("Settings applied. Start sharing to choose a screen.");
            }
            Err(error) => self.settings_error = Some(error),
        }
        cx.notify();
    }

    /// A path (not the contents) returned by the desktop's native picker populates this
    /// field. Selecting a file does not bind a listener, change grants or even apply settings.
    fn file_input(
        &self,
        id: &'static str,
        prompt: &'static str,
        input: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let dest = input.clone();
        h_flex()
            .items_center()
            .gap_2()
            .child(div().flex_1().min_w_0().child(Input::new(input)))
            .child(
                Button::new(id)
                    .small()
                    .outline()
                    .label("Browse…")
                    .on_click(cx.listener(move |_, _, window, cx| {
                        let response = cx.prompt_for_paths(PathPromptOptions {
                            files: true,
                            directories: false,
                            multiple: false,
                            prompt: Some(prompt.into()),
                        });
                        let dest = dest.clone();
                        cx.spawn_in(window, async move |this, cx| {
                            let error = match response.await {
                                Ok(Ok(Some(paths))) => {
                                    let Some(path) = paths.first() else { return };
                                    match path.to_str() {
                                        Some(path) => {
                                            let _ = dest.update_in(cx, |field, window, cx| {
                                                field.set_value(path.to_owned(), window, cx)
                                            });
                                            return;
                                        }
                                        None => {
                                            "The selected path is not valid UTF-8. Choose a different path.".to_string()
                                        }
                                    }
                                }
                                Ok(Ok(None)) => return,
                                Ok(Err(e)) => {
                                    format!("Could not open the file picker: {e}. You can type the full path instead.")
                                }
                                Err(_) => "File picker is unavailable. You can type the full path instead.".to_string(),
                            };
                            let _ = this.update(cx, |v, cx| {
                                v.settings_error = Some(error);
                                cx.notify();
                            });
                        })
                        .detach();
                    })),
            )
            .into_any_element()
    }

    pub(super) fn render_settings(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let busy = self.sharing.is_some() || self.linux.pending.is_some();
        let field = |label: &'static str, el: AnyElement| {
            h_flex()
                .gap_3()
                .items_center()
                .child(
                    div()
                        .w(px(130.))
                        .flex_shrink_0()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(div().flex_1().min_w_0().child(el))
        };
        let mut modes = h_flex().gap_1().flex_wrap();
        for (lan, label) in [(false, "Local only"), (true, "Private LAN")] {
            modes = modes.child(
                Button::new(label)
                    .outline()
                    .selected(lan == self.linux.draft_lan)
                    .label(label)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.linux.draft_lan = lan;
                        cx.notify();
                    })),
            );
        }
        v_flex().gap_2()
            .child(field("Viewer access", modes.into_any_element()))
            .child(field("Port (TCP)", Input::new(&self.inputs.port).into_any_element()))
            .when(self.linux.draft_lan, |d| d
                .child(field("Private IPv4", Input::new(&self.inputs.ip).into_any_element()))
                .child(field("TLS certificate", self.file_input("browse-cert", "Choose a certificate chain", &self.inputs.cert, cx)))
                .child(field("Private key", self.file_input("browse-key", "Choose a private key", &self.inputs.key, cx)))
                .child(field("Issuing CA", self.file_input("browse-ca", "Choose an issuing CA", &self.inputs.ca, cx)))
                .child(div().text_xs().text_color(theme.muted_foreground).child(
                    "Use this machine’s exact private IPv4 address and a certificate trusted for that IP. The viewer device must also trust its issuer."
                )))
            .child(field("Cursor", self.choice("cursor", &[(false, "Hide"), (true, "Show if supported")],
                self.draft.cursor, |c, v| c.cursor = v, cx).into_any_element()))
            .child(h_flex().gap_3().flex_wrap().items_center().pt_2()
                .child(Button::new("apply").primary().label("Apply settings").disabled(busy)
                    .on_click(cx.listener(|v, _, _, cx| v.apply_settings(cx))))
                .when(busy, |d| d.child(div().text_xs().text_color(theme.muted_foreground)
                    .child("Stop sharing before applying changes.")))
                .when_some(self.settings_error.clone(), |d, e| d.child(div().text_sm().text_color(theme.danger).child(e))))
    }
}
