use std::collections::HashMap;
use std::future::Future;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use ashpd::WindowIdentifier;
use ashpd::desktop::screencast::{CursorMode, Screencast, SourceType};
use ashpd::desktop::{PersistMode, Response, ResponseError, Session};
use ashpd::zbus;
use futures_util::StreamExt;
use serde::{Serialize, de::DeserializeOwned};
use tokio::sync::{oneshot, watch};
use tokio::time::Instant;
use zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Type, Value};

use crate::{CaptureEnd, CaptureOptions, Frame, Source, worker};

const CALL_LIMIT: Duration = Duration::from_secs(5);
const PICKER_LIMIT: Duration = Duration::from_secs(180);
const CLOSE_LIMIT: Duration = Duration::from_secs(1);
const CANCEL_SIGNAL_GRACE: Duration = Duration::from_millis(250);
const DESKTOP: &str = "org.freedesktop.portal.Desktop";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    Serial(u64),
    Node(u32),
}

pub(crate) async fn run(
    options: CaptureOptions,
    mut cancel: oneshot::Receiver<()>,
    frames: &watch::Sender<Option<Arc<Frame>>>,
) -> Result<CaptureEnd> {
    // Dedicated bus owner: even cancellation during CreateSession (before we
    // know its handle) abandons only this request/lease, never GPUI's D-Bus client.
    let connection = tokio::select! {
        biased;
        _ = &mut cancel => return Ok(CaptureEnd::Stopped),
        res = tokio::time::timeout(CALL_LIMIT, zbus::Connection::session()) =>
            res.context("session bus connection timed out")?.context("opening the session bus")?,
    };

    let outcome = prepare(&connection, &options, &mut cancel, frames).await;
    let _ = tokio::time::timeout(CLOSE_LIMIT, connection.close()).await;
    outcome
}

async fn prepare(
    connection: &zbus::Connection,
    options: &CaptureOptions,
    cancel: &mut oneshot::Receiver<()>,
    frames: &watch::Sender<Option<Arc<Frame>>>,
) -> Result<CaptureEnd> {
    let (portal, session) = tokio::select! {
        biased;
        _ = &mut *cancel => return Ok(CaptureEnd::Stopped),
        res = tokio::time::timeout(CALL_LIMIT, async {
            let portal = Screencast::with_connection(connection.clone()).await
                .context("opening the XDG ScreenCast portal")?;
            let session = portal.create_session(Default::default()).await
                .context("creating the ScreenCast session")?;
            Ok::<_, anyhow::Error>((portal, session))
        }) => res.context("ScreenCast portal session creation timed out")??,
    };

    let outcome = use_session(connection, &portal, &session, options, cancel, frames).await;
    frames.send_replace(None);
    // Session.Close is harmless after external revocation; closing the dedicated
    // connection is the final backstop if the portal cannot answer.
    let _ = tokio::time::timeout(CLOSE_LIMIT, session.close()).await;
    outcome
}

async fn use_session(
    connection: &zbus::Connection,
    portal: &Screencast,
    session: &Session<Screencast>,
    options: &CaptureOptions,
    cancel: &mut oneshot::Receiver<()>,
    frames: &watch::Sender<Option<Arc<Frame>>>,
) -> Result<CaptureEnd> {
    let (closed, owner) = tokio::select! {
        biased;
        _ = &mut *cancel => return Ok(CaptureEnd::Stopped),
        res = tokio::time::timeout(CALL_LIMIT, async {
            let closed = session.receive_closed().await?;
            let owner = portal.receive_owner_changed().await?;
            Ok::<_, anyhow::Error>((closed, owner))
        })=> res.context("subscribing to ScreenCast session closure timed out")??,
    };
    futures_util::pin_mut!(closed, owner);

    let (mut selection, select_request) = tokio::select! {
        biased;
        _ = &mut *cancel => return Ok(CaptureEnd::Stopped),
        _ = closed.next() => return Ok(CaptureEnd::PortalClosed),
        _ = owner.next() => return Ok(CaptureEnd::PortalClosed),
        res = tokio::time::timeout(CALL_LIMIT, async {
            Ok::<_, anyhow::Error>((selection_options(portal, options).await?,
                                    PendingRequest::new(connection).await?))
        }) => res.context("preparing ScreenCast SelectSources timed out")??,
    };
    // Older wlr portals choose the source in SelectSources. Other desktops
    // show the chooser in Start. Treat both as one cancellable human decision.
    let deadline = Instant::now() + PICKER_LIMIT;
    selection.insert("handle_token", Value::from(select_request.token.as_str()));
    let select_body = (session, selection);
    let select_reply = select_request.call::<HashMap<String, OwnedValue>, _>(
        portal,
        "SelectSources",
        &select_body,
    );
    tokio::pin!(select_reply);
    let selected = tokio::select! {
        biased;
        _ = &mut *cancel => Ok(Err(CaptureEnd::Stopped)),
        _ = closed.next() => Ok(Err(closed_picker(select_request.awaiting_reply(), &mut select_reply).await)),
        _ = owner.next() => Ok(Err(CaptureEnd::PortalClosed)),
        res = tokio::time::timeout_at(deadline, &mut select_reply) =>
            res.context("ScreenCast source picker timed out").and_then(|r| r),
    };
    match select_request.close_on_end(selected).await? {
        Ok(_) => {}
        Err(end) => return Ok(end),
    }

    let start_request = tokio::select! {
        biased;
        _ = &mut *cancel => return Ok(CaptureEnd::Stopped),
        _ = closed.next() => return Ok(CaptureEnd::PortalClosed),
        _ = owner.next() => return Ok(CaptureEnd::PortalClosed),
        res = tokio::time::timeout(CALL_LIMIT, PendingRequest::new(connection)) =>
            res.context("preparing ScreenCast Start timed out")??,
    };
    let parent = options
        .parent_window
        .as_ref()
        .map(WindowIdentifier::to_string)
        .unwrap_or_default();
    let start_options =
        HashMap::from([("handle_token", Value::from(start_request.token.as_str()))]);
    let start_body = (session, parent, start_options);
    let start_reply = start_request.call::<StartResult, _>(portal, "Start", &start_body);
    tokio::pin!(start_reply);
    let started = tokio::select! {
        biased;
        _ = &mut *cancel => Ok(Err(CaptureEnd::Stopped)),
        _ = closed.next() => Ok(Err(closed_picker(start_request.awaiting_reply(), &mut start_reply).await)),
        _ = owner.next() => Ok(Err(CaptureEnd::PortalClosed)),
        res = tokio::time::timeout_at(deadline, &mut start_reply) =>
            res.context("ScreenCast start picker timed out").and_then(|r| r),
    };
    let target = match start_request.close_on_end(started).await? {
        Ok(approved) => approved_target(approved, options.source)?,
        Err(end) => return Ok(end),
    };

    let fd = tokio::select! {
        biased;
        _ = &mut *cancel => return Ok(CaptureEnd::Stopped),
        _ = closed.next() => return Ok(CaptureEnd::PortalClosed),
        _ = owner.next() => return Ok(CaptureEnd::PortalClosed),
        res = tokio::time::timeout(CALL_LIMIT, portal.open_pipe_wire_remote(session, Default::default())) =>
            res.context("opening the portal PipeWire FD timed out")?.context("opening the portal PipeWire FD")?,
    };
    let mut worker = worker::Worker::start(fd, target, frames.clone());
    let end = tokio::select! {
        biased;
        _ = &mut *cancel => CaptureEnd::Stopped,
        _ = closed.next() => CaptureEnd::PortalClosed,
        _ = owner.next() => CaptureEnd::PortalClosed,
        result = &mut worker.task => {
            result.context("PipeWire capture worker failed")??;
            bail!("PipeWire capture worker exited before Stop");
        }
    };
    worker.request_stop();
    frames.send_replace(None);
    worker.stop().await?;
    Ok(end)
}

async fn selection_options(
    portal: &Screencast,
    options: &CaptureOptions,
) -> Result<HashMap<&'static str, Value<'static>>> {
    let source = match options.source {
        Source::Monitor => SourceType::Monitor,
        Source::Window => SourceType::Window,
    };
    ensure!(
        portal.available_source_types().await?.contains(source),
        "the current portal does not support the requested capture source"
    );
    let cursor = if options.cursor {
        CursorMode::Embedded
    } else {
        CursorMode::Hidden
    };
    let mut selection = HashMap::from([
        ("types", Value::from(source as u32)),
        ("multiple", Value::from(false)),
    ]);
    if portal.version() >= 2 {
        ensure!(
            portal.available_cursor_modes().await?.contains(cursor),
            "the current portal does not support the requested cursor mode"
        );
        selection.insert("cursor_mode", Value::from(cursor as u32));
    } else {
        ensure!(
            !options.cursor,
            "the current portal cannot guarantee an embedded cursor"
        );
    }
    if portal.version() >= 4 {
        selection.insert("persist_mode", Value::from(PersistMode::DoNot as u32));
    }
    Ok(selection)
}

/// The portal may deliver the denial Response and Session::Closed together.
/// Closure wins authority decisions; the matching request's explicit denial
/// can refine the user-visible end reason, but success can never reopen a lease.
async fn closed_picker<T>(
    awaiting_reply: bool,
    reply: impl Future<Output = Result<Result<T, CaptureEnd>>>,
) -> CaptureEnd {
    // Do not poll a future that might still be issuing an unconfirmed method.
    if awaiting_reply
        && matches!(
            tokio::time::timeout(CANCEL_SIGNAL_GRACE, reply).await,
            Ok(Ok(Err(CaptureEnd::PickerCancelled)))
        )
    {
        CaptureEnd::PickerCancelled
    } else {
        CaptureEnd::PortalClosed
    }
}

struct PendingRequest {
    proxy: zbus::Proxy<'static>,
    handle: OwnedObjectPath,
    token: String,
    awaiting_reply: AtomicBool,
}

impl PendingRequest {
    async fn new(connection: &zbus::Connection) -> Result<Self> {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes)
            .map_err(|error| anyhow::anyhow!("portal request randomness unavailable: {error}"))?;
        use std::fmt::Write;
        let mut token = String::from("ss_");
        for b in bytes {
            let _ = write!(token, "{b:02x}");
        }
        let sender = connection
            .unique_name()
            .context("portal bus has no unique name")?
            .as_str()
            .strip_prefix(':')
            .context("invalid unique portal bus name")?
            .replace('.', "_");
        let handle = OwnedObjectPath::try_from(format!(
            "/org/freedesktop/portal/desktop/request/{sender}/{token}"
        ))?;
        let proxy = zbus::Proxy::new_owned(
            connection.clone(),
            DESKTOP,
            handle.clone(),
            "org.freedesktop.portal.Request",
        )
        .await?;
        Ok(Self {
            proxy,
            handle,
            token,
            awaiting_reply: AtomicBool::new(false),
        })
    }

    fn awaiting_reply(&self) -> bool {
        self.awaiting_reply.load(Ordering::Relaxed)
    }

    async fn call<T, B>(
        &self,
        portal: &Screencast,
        method: &'static str,
        body: &B,
    ) -> Result<Result<T, CaptureEnd>>
    where
        T: DeserializeOwned + Type,
        B: Serialize + DynamicType,
    {
        // Subscribe before calling the portal, including immediate replies.
        let mut response = self.proxy.receive_signal("Response").await?;
        let returned: OwnedObjectPath = portal
            .call(method, body)
            .await
            .with_context(|| format!("ScreenCast {method} request"))?;
        ensure!(
            returned == self.handle,
            "portal did not honor the scoped {method} handle"
        );
        self.awaiting_reply.store(true, Ordering::Relaxed);
        let message = response
            .next()
            .await
            .with_context(|| format!("ScreenCast {method} ended without a response"))?;
        match message.body().deserialize::<Response<T>>()? {
            Response::Ok(value) => Ok(Ok(value)),
            Response::Err(ResponseError::Cancelled) => Ok(Err(CaptureEnd::PickerCancelled)),
            Response::Err(ResponseError::Other) => {
                bail!("the system declined or failed ScreenCast {method}")
            }
        }
    }

    async fn close_on_end<T>(
        &self,
        result: Result<Result<T, CaptureEnd>>,
    ) -> Result<Result<T, CaptureEnd>> {
        if !matches!(result, Ok(Ok(_))) {
            // No retry, alternate source or FD after Stop, timeout, or portal failure.
            let _ =
                tokio::time::timeout(CLOSE_LIMIT, self.proxy.call::<_, _, ()>("Close", &())).await;
        }
        result
    }
}

// ashpd 0.13's typed Stream drops the newly added pipewire-serial field. Use
// the same public ScreenCast Start method with a typed result to keep the
// approved serial. Both interactive methods own their cancellable handles.
#[derive(Debug, zvariant::DeserializeDict, zvariant::Type)]
#[zvariant(signature = "dict")]
struct StartResult {
    streams: Vec<(u32, HashMap<String, OwnedValue>)>,
}

fn approved_target(value: StartResult, source: Source) -> Result<Target> {
    let [(node, props)] = value.streams.as_slice() else {
        bail!("the portal must return exactly one approved stream");
    };
    let returned = props
        .get("source_type")
        .map(u32::try_from)
        .transpose()
        .context("invalid portal source type")?;
    let expected = match source {
        Source::Monitor => 1,
        Source::Window => 2,
    };
    ensure!(
        returned == Some(expected) || (returned.is_none() && source == Source::Monitor),
        "the portal did not confirm the requested source type"
    );
    if let Some(serial) = props.get("pipewire-serial") {
        let serial = u64::try_from(serial).context("invalid PipeWire target serial")?;
        ensure!(
            serial != 0 && serial as u32 != u32::MAX,
            "invalid PipeWire target serial"
        );
        return Ok(Target::Serial(serial));
    }
    ensure!(
        *node != 0 && *node != u32::MAX,
        "invalid PipeWire target node"
    );
    Ok(Target::Node(*node))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(node: u32, source: Option<u32>, serial: Option<u64>) -> StartResult {
        let mut props = HashMap::new();
        if let Some(source) = source {
            props.insert("source_type".into(), source.into());
        }
        if let Some(serial) = serial {
            props.insert("pipewire-serial".into(), serial.into());
        }
        StartResult {
            streams: vec![(node, props)],
        }
    }

    #[tokio::test]
    async fn session_close_accepts_only_explicit_denial_as_a_terminal_reason() {
        assert_eq!(
            closed_picker::<()>(true, async {
                tokio::task::yield_now().await;
                Ok(Err(CaptureEnd::PickerCancelled))
            })
            .await,
            CaptureEnd::PickerCancelled
        );
        assert_eq!(
            closed_picker(true, async { Ok(Ok(Target::Node(5))) }).await,
            CaptureEnd::PortalClosed
        );
        assert_eq!(
            closed_picker::<()>(true, async { anyhow::bail!("bus no longer available") }).await,
            CaptureEnd::PortalClosed
        );
        assert_eq!(
            closed_picker::<()>(true, std::future::pending()).await,
            CaptureEnd::PortalClosed
        );
    }

    #[tokio::test]
    async fn session_close_does_not_poll_an_unissued_or_unconfirmed_picker() {
        assert_eq!(
            closed_picker::<()>(false, async {
                panic!("must not issue a picker after closure")
            })
            .await,
            CaptureEnd::PortalClosed
        );
    }

    #[test]
    fn serial_takes_precedence_and_legacy_monitor_is_supported() {
        assert_eq!(
            approved_target(stream(7, Some(1), Some(0x1_0000_000a)), Source::Monitor).unwrap(),
            Target::Serial(0x1_0000_000a)
        );
        assert_eq!(
            approved_target(stream(7, None, None), Source::Monitor).unwrap(),
            Target::Node(7)
        );
        assert_eq!(
            approved_target(stream(7, Some(2), None), Source::Window).unwrap(),
            Target::Node(7)
        );
    }

    #[test]
    fn parses_real_dbus_response_signature_including_uint64_serial() {
        let mut props = HashMap::new();
        props.insert("source_type", Value::from(1u32));
        props.insert("pipewire-serial", Value::from(0x1_0000_0011u64));
        let results = HashMap::from([("streams", Value::new(vec![(7u32, props)]))]);
        let ctx = zvariant::serialized::Context::new_dbus(zvariant::LE, 0);
        let success = zvariant::to_bytes(ctx, &(0u32, results)).unwrap();
        let (out, _): (Response<StartResult>, _) = success.deserialize().unwrap();
        let Response::Ok(out) = out else {
            panic!("successful ScreenCast response expected")
        };
        assert_eq!(
            approved_target(out, Source::Monitor).unwrap(),
            Target::Serial(0x1_0000_0011)
        );

        let blank: HashMap<&str, Value<'_>> = HashMap::new();
        let selected = zvariant::to_bytes(ctx, &(0u32, blank)).unwrap();
        let (out, _): (Response<HashMap<String, OwnedValue>>, _) = selected.deserialize().unwrap();
        assert!(matches!(out, Response::Ok(details) if details.is_empty()));

        for (code, expected) in [(1, ResponseError::Cancelled), (2, ResponseError::Other)] {
            let blank: HashMap<&str, Value<'_>> = HashMap::new();
            let error = zvariant::to_bytes(ctx, &(code as u32, blank)).unwrap();
            let (out, _): (Response<StartResult>, _) = error.deserialize().unwrap();
            assert!(matches!(out, Response::Err(error) if error == expected));
            let (out, _): (Response<HashMap<String, OwnedValue>>, _) = error.deserialize().unwrap();
            assert!(matches!(out, Response::Err(error) if error == expected));
        }
    }

    #[test]
    fn no_wrong_untyped_window_multi_or_default_source() {
        assert!(approved_target(stream(4, Some(1), None), Source::Window).is_err());
        assert!(approved_target(stream(4, None, None), Source::Window).is_err());
        assert!(approved_target(stream(4, Some(4), None), Source::Monitor).is_err());
        assert!(approved_target(stream(4, Some(1), Some(0)), Source::Monitor).is_err());
        assert!(approved_target(stream(u32::MAX, Some(1), None), Source::Monitor).is_err());
        let mut multiple = stream(4, Some(1), None);
        multiple.streams.push((5, HashMap::new()));
        assert!(approved_target(multiple, Source::Monitor).is_err());
    }
}
