//! Wayland implementation of the GPUI controller. Only the picker/capture worker lives in
//! a child. The actual Viewer and authenticated signaling service run *inside* the desktop app.
use crate::controller::{Cmd, UiEvent};
use crate::platform::{CaptureTarget, Config, LinuxPeer};
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use ss_signal::{Hub, HubConfig, ServeOptions, ServerHandle, TlsMode};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

type Sender = mpsc::UnboundedSender<UiEvent>;
type Shutdown = (oneshot::Sender<()>, oneshot::Receiver<()>);
static SHUTDOWN: Mutex<Option<Shutdown>> = Mutex::new(None);

#[derive(Clone, Debug)]
enum Input {
    Stop,
    Admit(String),
    Remove(String),
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum Event {
    Live,
    Viewers { peers: Vec<Peer> },
    Error { message: String },
    PortalEnded,
}
#[derive(Debug, Deserialize)]
struct Peer {
    id: String,
    admitted: bool,
}

#[derive(Serialize)]
struct Start<'a> {
    version: u8,
    url: &'a str,
    bearer: &'a str,
    ca: Option<&'a std::path::Path>,
    cursor: bool,
    source: &'a str,
}

fn check_config(cfg: &Config) -> Result<Ipv4Addr> {
    cfg.validate().map_err(anyhow::Error::msg)?;
    Ok(cfg.lan_ip.unwrap_or(Ipv4Addr::LOCALHOST))
}

fn bridge_path() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("locating the installed desktop application")?;
    let path = exe
        .parent()
        .context("invalid installation path")?
        .join("linux_host/desktop_bridge.py");
    if !path.is_file() {
        bail!(
            "The native capture component is missing. Reinstall the complete Screen Share desktop package."
        );
    }
    Ok(path)
}

fn ready(ui: &Sender, cfg: &Config, url: Option<String>) {
    let adapter = match cfg.lan_ip {
        Some(ip) => format!("Private LAN · {ip} · trusted HTTPS"),
        None => "This computer only · loopback".into(),
    };
    let _ = ui.send(UiEvent::Started {
        urls: url.into_iter().collect(),
        adapter,
    });
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

/// Dropping the GUI's command pipe is also a stop request, even if the UI is killed while a
/// system picker is still open. Normally wait for portal/media cleanup before reaping the child.
async fn stop_worker(child: &mut Child) {
    drop(child.stdin.take());
    if tokio::time::timeout(Duration::from_secs(2), child.wait())
        .await
        .is_err()
    {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
}

async fn bridge(
    child: &mut Child,
    server: &ServerHandle,
    cfg: &Config,
    target: &CaptureTarget,
    secret: &str,
    n: u64,
    ui: &Sender,
    cmds: &mut mpsc::UnboundedReceiver<Input>,
) -> Result<Option<String>> {
    let scheme = if server.tls { "https" } else { "http" };
    let link = format!("{scheme}://{}/", server.local_addr);
    let ws = format!(
        "{}://{}/ws",
        if server.tls { "wss" } else { "ws" },
        server.local_addr
    );
    let stdin = child
        .stdin
        .as_mut()
        .context("native worker command pipe is unavailable")?;
    let mut first = serde_json::to_vec(&Start {
        version: 1,
        url: &ws,
        bearer: secret,
        ca: cfg.tls_ca.as_deref(),
        cursor: cfg.cursor,
        source: match target {
            CaptureTarget::PortalMonitor => "monitor",
            CaptureTarget::PortalWindow => "window",
        },
    })?;
    first.push(b'\n');
    stdin
        .write_all(&first)
        .await
        .context("starting the native publisher")?;
    drop(first);
    let output = child
        .stdout
        .take()
        .context("native worker status pipe is unavailable")?;
    let mut lines = BufReader::new(output).lines();
    let mut live = false;
    let mut check = tokio::time::interval(Duration::from_millis(250));
    loop {
        tokio::select! { biased;
            cmd = cmds.recv() => {
                let (action,id) = match cmd {
                    None | Some(Input::Stop) => return Ok(None),
                    Some(Input::Admit(id)) => ("admit",id), Some(Input::Remove(id)) => ("remove",id),
                };
                if !live || !valid_id(&id) { continue; }
                let mut msg = serde_json::to_vec(&serde_json::json!({"action":action,"id":id}))?;
                msg.push(b'\n');
                stdin.write_all(&msg).await.context("sending a local viewer decision")?;
            },
            line = lines.next_line() => {
                let Some(line) = line.context("reading native worker status")? else {
                    bail!("Native capture stopped unexpectedly. Check the portal and media dependencies.");
                };
                if line.len() > 4096 { bail!("Invalid native worker status."); }
                let ev: Event = serde_json::from_str(&line).context("invalid native worker status")?;
                match ev {
                    Event::Live if !live => {
                        live = true;
                        ready(ui,cfg,Some(link.clone()));
                        let title=match target { CaptureTarget::PortalMonitor=>"Wayland monitor", CaptureTarget::PortalWindow=>"Wayland window" };
                        let _ = ui.send(UiEvent::Sharing {title:title.into(),target:target.clone()});
                    }
                    Event::Viewers { peers } if live && peers.len() <= ss_protocol::DEFAULT_MAX_VIEWERS => {
                        if !peers.iter().all(|p|valid_id(&p.id)) { bail!("Invalid native viewer identifier."); }
                        let _ = ui.send(UiEvent::Peers(peers.into_iter().map(|p| LinuxPeer {
                            session:n, id:p.id, admitted:p.admitted,
                        }).collect()));
                    }
                    Event::PortalEnded => return Ok(Some("Screen sharing ended in the system portal.".into())),
                    Event::Error { message } => {
                        let safe: String = message.replace(secret, "[redacted]").chars().filter(|c| !c.is_control()).take(300).collect();
                        bail!("{safe}");
                    }
                    _ => bail!("Invalid native worker event order."),
                }
            }
            _ = check.tick() => if server.is_finished() { bail!("Built-in signaling stopped; the share was closed."); }
        }
    }
}

async fn session(
    cfg: Config,
    target: CaptureTarget,
    n: u64,
    ui: Sender,
    cmds: mpsc::UnboundedReceiver<Input>,
) -> Result<Option<String>> {
    let path = bridge_path()?;
    session_with(cfg, target, n, ui, cmds, path).await
}

async fn session_with(
    cfg: Config,
    target: CaptureTarget,
    n: u64,
    ui: Sender,
    mut cmds: mpsc::UnboundedReceiver<Input>,
    path: PathBuf,
) -> Result<Option<String>> {
    let ip = check_config(&cfg)?;
    check_pem_files(&cfg)?;
    let mut buf = [0u8; 32];
    getrandom::fill(&mut buf).map_err(|_| anyhow!("Secure session randomness is unavailable."))?;
    let token: String = buf.iter().map(|b| format!("{b:02x}")).collect();
    let tls = match (&cfg.tls_cert, &cfg.tls_key) {
        (Some(cert), Some(key)) => TlsMode::Pem {
            cert: cert.clone(),
            key: key.clone(),
        },
        _ => TlsMode::None,
    };
    let hub = Hub::new(HubConfig {
        max_viewers: ss_protocol::DEFAULT_MAX_VIEWERS,
        publisher_token: Some(token.clone()),
        ice_servers: vec![],
    });
    let server = ss_signal::serve(
        hub,
        ServeOptions {
            bind: SocketAddr::from((ip, cfg.port)),
            tls,
        },
    )
    .await?;
    let result = match Command::new("/usr/bin/python3")
        .arg("-E")
        .arg("-s")
        .arg("-u")
        .arg(path)
        .env_remove("SS_PUBLISHER_TOKEN")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
    {
        Err(e) => Err(anyhow!("Cannot launch the installed native publisher: {e}")),
        Ok(mut child) => {
            let outcome = bridge(
                &mut child, &server, &cfg, &target, &token, n, &ui, &mut cmds,
            )
            .await;
            stop_worker(&mut child).await;
            outcome
        }
    };
    server.shutdown().await;
    result
}

struct Active {
    id: u64,
    input: mpsc::UnboundedSender<Input>,
    task: JoinHandle<Result<Option<String>>>,
}

fn decide(active: &Option<Active>, lease: u64, cmd: Input) {
    if let Some(current) = active
        && current.id == lease
    {
        let _ = current.input.send(cmd);
    }
}

async fn stop(active: &mut Option<Active>) {
    if let Some(s) = active.take() {
        let _ = s.input.send(Input::Stop);
        let _ = s.task.await;
    }
}

async fn run(
    mut commands: mpsc::UnboundedReceiver<Cmd>,
    ui: Sender,
    mut closing: oneshot::Receiver<()>,
) {
    let mut config: Option<Config> = None;
    let mut active: Option<Active> = None;
    let mut serial = 0u64;
    loop {
        tokio::select! { biased;
            _ = &mut closing => break,
            cmd = commands.recv() => match cmd {
                None => break,
                Some(Cmd::Start(new)) => {
                    stop(&mut active).await;
                    let _=ui.send(UiEvent::Peers(vec![]));
                    let _=ui.send(UiEvent::Unshared{reason:None});
                    match check_config(&new) {
                        Ok(_) => { ready(&ui,&new,None); config=Some(*new); }
                        Err(e) => {config=None;let _=ui.send(UiEvent::StartFailed(e.to_string()));}
                    }
                }
                Some(Cmd::Share(target)) => if active.is_none() {
                    if let Some(cfg)=config.clone() {
                        serial=serial.saturating_add(1);
                        let (tx,rx)=mpsc::unbounded_channel();
                        active=Some(Active{id:serial,input:tx,task:tokio::spawn(session(cfg,target,serial,ui.clone(),rx))});
                    } else {let _=ui.send(UiEvent::ShareFailed("Apply valid network settings first.".into()));}
                }
                Some(Cmd::Unshare) => {
                    stop(&mut active).await;
                    if let Some(c)=&config { ready(&ui,c,None); }
                    let _=ui.send(UiEvent::Peers(vec![])); let _=ui.send(UiEvent::Unshared{reason:None});
                }
                Some(Cmd::Admit(lease,id)) => decide(&active,lease,Input::Admit(id)),
                Some(Cmd::Remove(lease,id)) => decide(&active,lease,Input::Remove(id)),
            },
            res = async { match active.as_mut() {
                Some(a)=> (&mut a.task).await,
                None=>std::future::pending().await,
            }} => {
                active.take();
                if let Some(c)=&config {ready(&ui,c,None);}
                let _=ui.send(UiEvent::Peers(vec![]));
                match res {
                    Ok(Ok(reason))=>{let _=ui.send(UiEvent::Unshared{reason});}
                    Ok(Err(e))=>{let reason=format!("{e:#}");let _=ui.send(UiEvent::Unshared{reason:Some(reason.clone())});let _=ui.send(UiEvent::ShareFailed(reason));}
                    Err(_)=>{let _=ui.send(UiEvent::Unshared{reason:Some("Native sharing stopped unexpectedly.".into())});}
                }
            }
        }
    }
    stop(&mut active).await;
}

pub fn spawn(
    rt: &tokio::runtime::Runtime,
) -> (mpsc::UnboundedSender<Cmd>, mpsc::UnboundedReceiver<UiEvent>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let (events, output) = mpsc::unbounded_channel();
    let (kill, closing) = oneshot::channel();
    let (exit, done) = oneshot::channel();
    *SHUTDOWN.lock().expect("shutdown state") = Some((kill, done));
    rt.spawn(async move {
        run(rx, events, closing).await;
        let _ = exit.send(());
    });
    (tx, output)
}

pub fn shutdown(rt: &tokio::runtime::Runtime) {
    let state = SHUTDOWN.lock().expect("shutdown state").take();
    if let Some((kill, done)) = state {
        let _ = kill.send(());
        rt.block_on(async {
            let _ = tokio::time::timeout(Duration::from_secs(5), done).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// UI controller ↔ child pipes + the real, in-process Rust HTTP server and packaged
    /// Viewer. Only the capture worker is replaced here; the Python suite covers its real
    /// admission logic and server authentication. No app flag can select this fixture.
    #[tokio::test]
    async fn embedded_lan_is_ephemeral_and_decisions_belong_to_the_share() {
        let tmp = std::env::temp_dir().join(format!("ss-gpui-controller-{}", std::process::id()));
        std::fs::create_dir(&tmp).unwrap();
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Scratch(tmp.clone());
        let worker = tmp.join("fixture.py");
        std::fs::write(&worker,r#"import json, os, sys
msg=json.loads(sys.stdin.readline())
assert len(msg['bearer'])==64 and msg['source']=='monitor'
assert msg['bearer'] not in repr(sys.argv) and not os.getenv("SS_PUBLISHER_TOKEN")
assert msg['url'].startswith('ws://127.0.0.1:') and msg['url'].endswith('/ws') and '?' not in msg['url']
def send(v): print(json.dumps(v),flush=True)
send({'type':'live'})
send({'type':'viewers','peers':[{'id':'v1','admitted':False}]})
for line in sys.stdin:
    cmd=json.loads(line)
    if cmd=={'action':'admit','id':'v1'}:
        send({'type':'viewers','peers':[{'id':'v1','admitted':True}]})
open(__file__+'.closed','x').close()
"#).unwrap();
        let (ui, mut events) = mpsc::unbounded_channel();
        let (commands, rx) = mpsc::unbounded_channel();
        let cfg = Config {
            port: 0,
            ..Config::default()
        };
        let task = tokio::spawn(session_with(
            cfg,
            CaptureTarget::PortalMonitor,
            42,
            ui,
            rx,
            worker.clone(),
        ));
        let limit = Duration::from_secs(8);
        tokio::time::timeout(limit, async {
            let Some(UiEvent::Started { urls, .. }) = events.recv().await else {
                panic!("missing confirmed listener");
            };
            assert_eq!(urls.len(), 1);
            let addr = urls[0]
                .strip_prefix("http://")
                .unwrap()
                .trim_end_matches('/');
            let mut conn = tokio::net::TcpStream::connect(addr).await.unwrap();
            conn.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            let mut response = String::new();
            conn.read_to_string(&mut response).await.unwrap();
            assert!(response.starts_with("HTTP/1.1 200"));
            assert!(
                response.contains("device-dialog"),
                "actual bundled Viewer HTML"
            );
            assert!(matches!(events.recv().await, Some(UiEvent::Sharing { .. })));
            let Some(UiEvent::Peers(peers)) = events.recv().await else {
                panic!("missing viewer");
            };
            assert_eq!(peers[0].session, 42);
            assert!(!peers[0].admitted);
            commands.send(Input::Admit("v1".into())).unwrap();
            let Some(UiEvent::Peers(peers)) = events.recv().await else {
                panic!("missing admission");
            };
            assert!(peers[0].admitted);
            commands.send(Input::Stop).unwrap();
            assert!(task.await.unwrap().unwrap().is_none());
            assert!(worker.with_extension("py.closed").is_file());
            assert!(tokio::net::TcpStream::connect(addr).await.is_err());
        })
        .await
        .unwrap();
    }
}

// A FIFO selected by mistake could block loading TLS forever while the window is closing.
// File size is a local resource bound, not a substitute for cryptographic validation.
fn check_pem_files(cfg: &Config) -> Result<()> {
    for (kind, path) in [
        ("certificate", &cfg.tls_cert),
        ("private key", &cfg.tls_key),
        ("issuing CA", &cfg.tls_ca),
    ] {
        if let Some(path) = path {
            let meta = std::fs::metadata(path)
                .with_context(|| format!("Cannot read the selected {kind} file."))?;
            if !path.is_absolute()
                || !meta.is_file()
                || meta.len() == 0
                || meta.len() > 4 * 1024 * 1024
            {
                bail!("Choose an existing, nonempty {kind} PEM file (up to 4 MiB).");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod bounds {
    use super::*;
    #[tokio::test]
    async fn reused_viewer_id_is_not_enough_to_grant_in_the_next_session() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let active = Some(Active {
            id: 2,
            input: tx,
            task: tokio::spawn(async { Ok(None) }),
        });
        decide(&active, 1, Input::Admit("v1".into()));
        decide(&active, 1, Input::Remove("v1".into()));
        assert!(rx.try_recv().is_err());
        decide(&active, 2, Input::Admit("v1".into()));
        assert!(matches!(rx.try_recv(),Ok(Input::Admit(ref id)) if id=="v1"));
    }

    #[test]
    fn rejects_non_file_and_empty_pem_before_starting_a_server() {
        let root = std::env::temp_dir().join(format!("ss-tls-files-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let cfg = Config {
            tls_cert: Some(root.clone()),
            tls_key: Some(root.join("leaf.key")),
            ..Config::default()
        };
        assert!(check_pem_files(&cfg).is_err());
        let file = root.join("empty.pem");
        std::fs::File::create(&file).unwrap();
        let cfg = Config {
            tls_cert: Some(file.clone()),
            tls_key: Some(file.clone()),
            ..Config::default()
        };
        assert!(check_pem_files(&cfg).is_err());
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
