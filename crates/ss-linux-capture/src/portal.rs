use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use ashpd::WindowIdentifier;
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::{PersistMode, Response, ResponseError, Session};
use ashpd::zbus;
use futures_util::StreamExt;
use tokio::sync::{oneshot, watch};
use zvariant::{OwnedObjectPath, OwnedValue, Value};

use crate::{CaptureEnd, CaptureOptions, Frame, Source, worker};

const CALL_LIMIT: Duration = Duration::from_secs(5);
const PICKER_LIMIT: Duration = Duration::from_secs(180);
const CLOSE_LIMIT: Duration = Duration::from_secs(1);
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

    let selected = tokio::select! {
        biased;
        _ = &mut *cancel => return Ok(CaptureEnd::Stopped),
        _ = closed.next() => return Ok(CaptureEnd::PortalClosed),
        _ = owner.next() => return Ok(CaptureEnd::PortalClosed),
        res = tokio::time::timeout(CALL_LIMIT, select(portal, session, options)) =>
            res.context("ScreenCast SelectSources timed out")?,
    };
    selected?;

    let (proxy, handle, token) = tokio::select! {
        biased;
        _ = &mut *cancel => return Ok(CaptureEnd::Stopped),
        _ = closed.next() => return Ok(CaptureEnd::PortalClosed),
        _ = owner.next() => return Ok(CaptureEnd::PortalClosed),
        res = tokio::time::timeout(CALL_LIMIT, start_request(connection)) =>
            res.context("preparing the screen picker timed out")??,
    };
    let selected = tokio::select! {
        biased;
        _ = &mut *cancel => Ok(Err(CaptureEnd::Stopped)),
        _ = closed.next() => Ok(Err(CaptureEnd::PortalClosed)),
        _ = owner.next() => Ok(Err(CaptureEnd::PortalClosed)),
        res = tokio::time::timeout(PICKER_LIMIT, start(portal, session, &proxy, &handle, &token, options)) =>
            res.context("screen picker timed out").and_then(|r| r),
    };

    // On Stop, timeout or portal failure, explicitly dismiss a potentially open
    // Request. Never retry Start or substitute a different source.
    if !matches!(selected, Ok(Ok(_))) {
        let _ = tokio::time::timeout(CLOSE_LIMIT, proxy.call::<_, _, ()>("Close", &())).await;
    }
    let target = match selected? {
        Ok(target) => target,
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

async fn select(
    portal: &Screencast,
    session: &Session<Screencast>,
    options: &CaptureOptions,
) -> Result<()> {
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
    let mut selection = SelectSourcesOptions::default()
        .set_sources(Some(source.into()))
        .set_multiple(false);
    if portal.version() >= 2 {
        ensure!(
            portal.available_cursor_modes().await?.contains(cursor),
            "the current portal does not support the requested cursor mode"
        );
        selection = selection.set_cursor_mode(cursor);
    } else {
        ensure!(
            !options.cursor,
            "the current portal cannot guarantee an embedded cursor"
        );
    }
    if portal.version() >= 4 {
        selection = selection.set_persist_mode(PersistMode::DoNot);
    }
    portal
        .select_sources(session, selection)
        .await?
        .response()
        .context("the portal refused the requested source")
}

async fn start_request(
    connection: &zbus::Connection,
) -> Result<(zbus::Proxy<'static>, OwnedObjectPath, String)> {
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
    Ok((proxy, handle, token))
}

// ashpd 0.13's typed Stream drops the newly added pipewire-serial field. Use
// the exact same public ScreenCast Start method for this one request, so we can
// pin the approved node by serial and cancel its handle while the picker is open.
#[derive(Debug, zvariant::DeserializeDict, zvariant::Type)]
#[zvariant(signature = "dict")]
struct StartResult {
    streams: Vec<(u32, HashMap<String, OwnedValue>)>,
}

async fn start(
    portal: &Screencast,
    session: &Session<Screencast>,
    request: &zbus::Proxy<'_>,
    handle: &OwnedObjectPath,
    token: &str,
    options: &CaptureOptions,
) -> Result<Result<Target, CaptureEnd>> {
    let mut reply = request.receive_signal("Response").await?;
    let parent = options
        .parent_window
        .as_ref()
        .map(WindowIdentifier::to_string)
        .unwrap_or_default();
    let options_map = HashMap::from([("handle_token", Value::from(token))]);
    let returned: OwnedObjectPath = portal
        .call("Start", &(session, parent, options_map))
        .await
        .context("opening the system screen picker")?;
    ensure!(
        &returned == handle,
        "portal did not honor the scoped screen picker handle"
    );
    let message = reply
        .next()
        .await
        .context("screen picker closed before sending a response")?;
    match message.body().deserialize::<Response<StartResult>>()? {
        Response::Ok(value) => Ok(Ok(approved_target(value, options.source)?)),
        Response::Err(ResponseError::Cancelled) => Ok(Err(CaptureEnd::PickerCancelled)),
        Response::Err(ResponseError::Other) => {
            bail!("the system screen picker declined or failed this request")
        }
    }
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

        for (code, expected) in [(1, ResponseError::Cancelled), (2, ResponseError::Other)] {
            let blank: HashMap<&str, Value<'_>> = HashMap::new();
            let error = zvariant::to_bytes(ctx, &(code as u32, blank)).unwrap();
            let (out, _): (Response<StartResult>, _) = error.deserialize().unwrap();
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
