use futures_util::StreamExt;
use gst::prelude::*;
use std::os::fd::AsRawFd;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use viewhop_core::traits::MediaPipeline;
use viewhop_core::{CaptureRegion, CaptureSource, MediaEvent, X11Target};

#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("GStreamer could not start: {0}")]
    Init(#[from] gst::glib::Error),
    #[error("Missing or invalid GStreamer plugin: {0}")]
    Element(String),
    #[error("Failed to build pipeline: {0}")]
    Build(#[from] gst::glib::BoolError),
    #[error("Pipeline rejected state change: {0}")]
    State(#[from] gst::StateChangeError),
    #[error("GStreamer: {0}")]
    Pipeline(String),
    #[error("Capture did not deliver its first frame within 15 seconds")]
    NoFrames,
    #[error("Capture did not report its pixel size within five seconds")]
    NoGeometry,
    #[error("Could not prepare a frame for a resolution change within two seconds")]
    NoFormatFrame,
    #[error("Pipeline has no GstBus")]
    NoBus,
    #[error("No usable H.264 encoder found")]
    NoEncoder,
    #[error("Media preparation cancelled")]
    Cancelled,
    #[error("RTP socket: {0}")]
    Socket(#[from] std::io::Error),
}

pub struct GstMediaPipeline {
    pub(crate) pipeline: gst::Pipeline,
    pub(crate) sink: gst::Element,
    pub(crate) streaming: bool,
    pub(crate) encoder: Option<gst::Element>,
    pub(crate) control: Option<crate::quality::StreamingControl>,
    // Keep the restricted remote FD alive until after the pipeline reaches NULL.
    pub(crate) _source: CaptureSource,
}

pub(crate) fn element(name: &str) -> Result<gst::Element, MediaError> {
    gst::ElementFactory::make(name)
        .build()
        .map_err(|error| MediaError::Element(format!("{name}: {error}")))
}

pub(crate) fn capture_element(source: &CaptureSource) -> Result<gst::Element, MediaError> {
    let src = match source {
        CaptureSource::PipeWire {
            remote,
            node_id,
            serial,
        } => {
            let src = element("pipewiresrc")?;
            src.set_property("fd", remote.as_raw_fd());
            src.set_property("do-timestamp", true);
            if let Some(serial) = serial {
                if src.find_property("target-object").is_some() {
                    src.set_property("target-object", serial.to_string());
                } else {
                    return Err(MediaError::Element(
                        "pipewiresrc must support target-object for the portal serial".into(),
                    ));
                }
            } else {
                src.set_property("path", node_id.to_string());
            }
            src
        }
        CaptureSource::X11 { display, target } => {
            let src = element("ximagesrc")?;
            src.set_property("display-name", display);
            src.set_property("use-damage", false);
            src.set_property("do-timestamp", true);
            if let X11Target::Monitor(region) = target {
                configure_monitor(&src, *region)?;
            }
            src
        }
        CaptureSource::Test => {
            let src = element("videotestsrc")?;
            src.set_property("is-live", true);
            src
        }
    };
    Ok(src)
}

const X11_MONITOR_CHANGED: &str =
    "The selected X11 monitor layout changed. Choose a monitor again.";

fn post_monitor_mismatch(src: &gst::Element) {
    let _ = src.post_message(
        gst::message::Error::builder(gst::CoreError::Negotiation, X11_MONITOR_CHANGED)
            .src(src)
            .build(),
    );
}

fn configure_monitor(src: &gst::Element, region: CaptureRegion) -> Result<(), MediaError> {
    let (x, y, end_x, end_y) = region.inclusive_bounds();
    src.set_property("startx", x);
    src.set_property("starty", y);
    src.set_property("endx", end_x);
    src.set_property("endy", end_y);

    // ximagesrc can silently reset an out-of-range crop to the whole root.
    // Check metadata at the source, before any scaler, queue or encoder. A new
    // root could even have the requested size but a different capture origin.
    let pad = src.static_pad("src").ok_or(MediaError::NoGeometry)?;
    pad.add_probe(
        gst::PadProbeType::BUFFER | gst::PadProbeType::BUFFER_LIST,
        move |pad, info| {
            if let Some(src) = pad.parent_element() {
                if let Some(caps) = pad.current_caps()
                    && matches_monitor(&src, &caps, region)
                {
                    return gst::PadProbeReturn::Ok;
                }
                post_monitor_mismatch(&src);
            }
            info.flow_res = Err(gst::FlowError::Error);
            gst::PadProbeReturn::Handled
        },
    )
    .ok_or(MediaError::NoGeometry)?;
    Ok(())
}

fn matches_monitor(src: &gst::Element, caps: &gst::CapsRef, region: CaptureRegion) -> bool {
    let (width, height) = region.pixels();
    caps.structure(0).is_some_and(|video| {
        video.get::<i32>("width").ok() == Some(width as i32)
            && video.get::<i32>("height").ok() == Some(height as i32)
            && (
                src.property::<u32>("startx"),
                src.property::<u32>("starty"),
                src.property::<u32>("endx"),
                src.property::<u32>("endy"),
            ) == region.inclusive_bounds()
    })
}

impl GstMediaPipeline {
    /// Compatibility alias for [`Self::try_new`].
    pub fn new(source: CaptureSource) -> Result<Self, MediaError> {
        Self::try_new(source)
    }

    /// Builds a local capture test pipeline without starting capture.
    ///
    /// Fails if GStreamer or a required element is unavailable. The pipeline
    /// retains ownership of the source's restricted PipeWire FD, when present.
    pub fn try_new(source: CaptureSource) -> Result<Self, MediaError> {
        gst::init()?;
        let src = capture_element(&source)?;
        let queue = element("queue")?;
        queue.set_property("max-size-buffers", 2u32);
        queue.set_property("max-size-bytes", 0u32);
        queue.set_property("max-size-time", 0u64);
        let convert = element("videoconvert")?;
        let scale = element("videoscale")?;
        let caps = element("capsfilter")?;
        // Only the generated test source has a fixed size. Real sources retain
        // negotiated geometry and may renegotiate after monitor changes.
        if matches!(source, CaptureSource::Test) {
            caps.set_property(
                "caps",
                gst::Caps::builder("video/x-raw")
                    .field("width", 1280i32)
                    .field("height", 720i32)
                    .field("framerate", gst::Fraction::new(30, 1))
                    .build(),
            );
        }
        let sink = element("fakesink")?;
        sink.set_property("sync", false);
        let pipeline = gst::Pipeline::new();
        let elements = [&src, &queue, &convert, &scale, &caps, &sink];
        pipeline.add_many(elements)?;
        gst::Element::link_many(elements)?;
        Ok(Self {
            pipeline,
            sink,
            streaming: false,
            encoder: None,
            control: None,
            _source: source,
        })
    }

    #[must_use]
    pub fn frames(&self) -> u64 {
        self.sink
            .property::<gst::Structure>("stats")
            .get::<u64>("rendered")
            .unwrap_or(0)
    }

    pub async fn run(
        &self,
        events: async_channel::Sender<MediaEvent>,
        cancel: CancellationToken,
    ) -> Result<(), MediaError> {
        let bus = self.pipeline.bus().ok_or(MediaError::NoBus)?;
        let mut messages = bus.stream();
        self.start()?;
        if let Some(control) = self.control.as_ref() {
            let _ = control.telemetry.sample();
        }
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        let mut started = tokio::time::Instant::now();
        let mut quality_tick = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(2),
            Duration::from_secs(2),
        );
        quality_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let result = loop {
            tokio::select! {
                _ = cancel.cancelled() => break Ok(()),
                _ = tick.tick() => {
                    let frames = self.frames();
                    let event = if self.streaming { MediaEvent::Packets(frames) } else { MediaEvent::Frames(frames) };
                    if events.send(event).await.is_err() { break Ok(()); }
                    // Portal streams can be sparse on a static desktop. Only time out
                    // startup; after the first frame use EOS/Error/Portal Closed.
                    if frames == 0 && self.pipeline.current_state() == gst::State::Playing && started.elapsed() >= Duration::from_secs(15) { break Err(MediaError::NoFrames); }
                },
                _ = quality_tick.tick(), if self.control.is_some() => {
                    if let Some(control) = self.control.as_ref() {
                        let (quality,statistics) = control.telemetry.sample();
                        let _ = events.send(MediaEvent::VideoStatistics(statistics)).await;
                        let _ = events.send(MediaEvent::Quality(quality)).await;
                    }
                },
                message = messages.next() => {
                    let Some(message) = message else { break Err(MediaError::NoBus); };
                    match message.view() {
                        gst::MessageView::Error(error) => {
                            // Debug details can contain paths; opt-in log only.
                            tracing::debug!(target: "viewhop::media", detail = ?error.debug(), "GstBus error");
                            break Err(MediaError::Pipeline(error.error().to_string()));
                        },
                        gst::MessageView::Eos(_) => { let _ = events.send(MediaEvent::Eos).await; break Ok(()); },
                        gst::MessageView::Warning(warning) => { let _ = events.send(MediaEvent::Warning(warning.error().to_string())).await; },
                        gst::MessageView::StateChanged(state) if message.src().is_some_and(|src| src == self.pipeline.upcast_ref::<gst::Object>()) => {
                            if state.current() == gst::State::Playing { started = tokio::time::Instant::now(); }
                            let _ = events.send(MediaEvent::StateChanged { playing: state.current() == gst::State::Playing }).await;
                        },
                        _ => {}
                    }
                }
            }
        };
        let stopped = self.stop();
        result.and(stopped)
    }

    pub fn request_keyframe(&self) {
        if self.encoder.is_some() {
            // Standard upstream GstForceKeyUnit event; only fixed trusted fields.
            let event = gst::event::CustomUpstream::new(
                gst::Structure::builder("GstForceKeyUnit")
                    .field("running-time", u64::MAX)
                    .field("all-headers", true)
                    .field("count", 0u32)
                    .build(),
            );
            self.pipeline.send_event(event);
        }
    }
}

impl MediaPipeline for GstMediaPipeline {
    type Error = MediaError;
    fn start(&self) -> Result<(), MediaError> {
        self.pipeline.set_state(gst::State::Playing)?;
        Ok(())
    }
    fn pause(&self) -> Result<(), MediaError> {
        self.pipeline.set_state(gst::State::Paused)?;
        Ok(())
    }
    fn stop(&self) -> Result<(), MediaError> {
        if let Some(control) = self.control.as_ref() {
            control.release_frame();
        }
        self.pipeline.set_state(gst::State::Null)?;
        Ok(())
    }
}

impl Drop for GstMediaPipeline {
    fn drop(&mut self) {
        if let Err(error) = self.stop() {
            tracing::warn!(target: "viewhop::media", %error, "Failed to stop pipeline");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn x11_source_guards_bounds_and_caps_before_scaling() {
        gst::init().unwrap();
        let region = CaptureRegion::try_new(1920, 160, 1600, 900).unwrap();
        // Do not link or start this source. No connection to a display is needed.
        let src = capture_element(&CaptureSource::X11 {
            display: ":99".into(),
            target: X11Target::Monitor(region),
        })
        .unwrap();
        let caps = |width: i32, height: i32| {
            gst::Caps::builder("video/x-raw")
                .field("width", width)
                .field("height", height)
                .build()
        };
        assert_eq!(src.property::<u32>("endx"), 3519);
        assert_eq!(src.property::<u32>("endy"), 1059);
        assert!(matches_monitor(&src, &caps(1600, 900), region));
        assert!(!matches_monitor(&src, &caps(1601, 900), region));
        assert!(!matches_monitor(&src, &caps(3520, 1080), region));
        src.set_property("startx", 0u32);
        assert!(!matches_monitor(&src, &caps(1600, 900), region));

        let pipeline = gst::Pipeline::new();
        pipeline.add(&src).unwrap();
        let bus = pipeline.bus().unwrap();
        post_monitor_mismatch(&src);
        let message = bus
            .timed_pop_filtered(
                gst::ClockTime::from_mseconds(100),
                &[gst::MessageType::Error],
            )
            .expect("monitor mismatch must post an actionable bus error");
        let gst::MessageView::Error(error) = message.view() else {
            unreachable!()
        };
        assert_eq!(error.error().message(), X11_MONITOR_CHANGED);
    }

    #[tokio::test]
    async fn generated_video_reaches_sink_and_stops() {
        let pipeline = GstMediaPipeline::try_new(CaptureSource::Test).unwrap();
        let cancel = CancellationToken::new();
        let (tx, rx) = async_channel::bounded(32);
        let task = tokio::spawn({
            let cancel = cancel.clone();
            async move { pipeline.run(tx, cancel).await }
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Ok(event) = rx.recv().await {
                if matches!(event, MediaEvent::Frames(n) if n > 0) {
                    return;
                }
            }
            panic!("pipeline ended without frames");
        })
        .await
        .unwrap();
        cancel.cancel();
        task.await.unwrap().unwrap();
    }
}
