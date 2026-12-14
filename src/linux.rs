use crate::{video::Feed, Source};
use anyhow::{bail, ensure, Context, Result};
use ashpd::desktop::{
    screencast::{CursorMode, Screencast, SourceType},
    PersistMode,
};
use gstreamer::{self as gst, prelude::*};
use std::{os::fd::AsRawFd, time::Instant};

// Source identity stays inside the desktop portal on Wayland.
pub fn sources(window: bool) -> Result<Vec<Source>> {
    Ok(vec![Source {
        window,
        id: 0,
        name: if window {
            "Selected window"
        } else {
            "Selected display"
        }
        .into(),
    }])
}
pub fn active() -> Option<Source> {
    None
}
pub fn start(s: Source, cursor: bool) -> Feed {
    Feed::run(move |feed| {
        futures_lite::future::block_on(async move {
            gst::init()?;
            let portal = Screencast::new()
                .await
                .context("Screen sharing portal is unavailable")?;
            let target = if s.window {
                SourceType::Window
            } else {
                SourceType::Monitor
            };
            ensure!(
                portal.available_source_types().await?.contains(target),
                "This desktop does not offer that source."
            );
            let mode = if cursor {
                CursorMode::Embedded
            } else {
                CursorMode::Hidden
            };
            ensure!(
                portal.available_cursor_modes().await?.contains(mode),
                "This desktop requires the other cursor setting."
            );
            let session = portal.create_session().await?;
            portal
                .select_sources(
                    &session,
                    mode,
                    target.into(),
                    false,
                    None,
                    PersistMode::DoNot,
                )
                .await?
                .response()?;
            let response = portal.start(&session, None).await?.response()?;
            if feed.stopped() {
                return Ok(());
            }
            let stream = response.streams().first().context("No source selected")?;
            ensure!(
                stream.source_type().is_none_or(|source| source == target),
                "Unexpected source type"
            );
            let fd = portal.open_pipe_wire_remote(&session).await?;
            let spec=format!("pipewiresrc fd={} path={} ! queue leaky=downstream max-size-buffers=1 ! videoconvert ! video/x-raw,format=RGBA ! appsink name=screen sync=false max-buffers=1 drop=true",fd.as_raw_fd(),stream.pipe_wire_node_id());
            let pipeline = gst::parse::launch(&spec)?
                .downcast::<gst::Pipeline>()
                .map_err(|_| anyhow::anyhow!("Invalid capture pipeline"))?;
            let sink = pipeline
                .by_name("screen")
                .and_then(|e| e.downcast::<gstreamer_app::AppSink>().ok())
                .context("Cannot open PipeWire video sink")?;
            let bus = pipeline.bus().context("No video bus")?;
            pipeline.set_state(gst::State::Playing)?;
            let result = (|| -> Result<()> {
                let mut last = None;
                while !feed.stopped() {
                    if let Some(message) =
                        bus.pop_filtered(&[gst::MessageType::Error, gst::MessageType::Eos])
                    {
                        if let gst::MessageView::Error(e) = message.view() {
                            bail!("PipeWire capture failed. {}", e.error())
                        }
                        break;
                    }
                    let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_mseconds(100))
                    else {
                        continue;
                    };
                    if last.is_some_and(|t: Instant| t.elapsed() < feed.interval()) {
                        continue;
                    }
                    last = Some(Instant::now());
                    let info = gstreamer_video::VideoInfo::from_caps(
                        sample.caps().context("No video format")?,
                    )?;
                    let map = sample.buffer().context("No frame")?.map_readable()?;
                    let (w, h) = (info.width(), info.height());
                    let stride = info.stride()[0] as usize;
                    let mut data = Vec::with_capacity(w as usize * h as usize * 4);
                    for row in map.as_slice().chunks_exact(stride).take(h as usize) {
                        data.extend_from_slice(&row[..w as usize * 4]);
                    }
                    feed.push((w, h), data);
                }
                Ok(())
            })();
            let _ = pipeline.set_state(gst::State::Null);
            let _ = session.close().await;
            result
        })
    })
}
