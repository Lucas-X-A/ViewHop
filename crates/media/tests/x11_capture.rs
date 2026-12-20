use std::time::Duration;
use tokio_util::sync::CancellationToken;
use viewhop_core::{CaptureRegion, CaptureSource, MediaEvent, X11Target};
use viewhop_media::GstMediaPipeline;

#[tokio::test]
#[ignore = "requires X11 DISPLAY and ximagesrc; use a dedicated Xvfb display"]
async fn x11_source_delivers_frames() {
    let source = CaptureSource::X11 {
        display: std::env::var("DISPLAY").unwrap(),
        target: X11Target::EntireDesktop,
    };
    let token = CancellationToken::new();
    let format = viewhop_media::capture_format(source.clone(), &token).unwrap();
    let pixels = format.pixels;
    assert!(
        format.supports_60fps,
        "X11 can negotiate capture at 60 fps instead of duplicating 30 fps"
    );
    assert!(
        pixels.0 > 0 && pixels.1 > 0,
        "authorized source must provide pixel geometry"
    );
    let pipeline = GstMediaPipeline::try_new(source).unwrap();
    let cancel = token.clone();
    let (tx, rx) = async_channel::bounded(32);
    let task = tokio::spawn(async move { pipeline.run(tx, cancel).await });
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if matches!(rx.recv().await.unwrap(), MediaEvent::Frames(n) if n > 0) {
                break;
            }
        }
    })
    .await
    .unwrap();
    token.cancel();
    task.await.unwrap().unwrap();
}

#[test]
#[ignore = "requires a dedicated Xvfb display of at least 800 × 600 and ximagesrc"]
fn x11_monitor_reports_exact_pixels_and_rejects_stale_bounds() {
    let cancel = CancellationToken::new();
    let source = |region| CaptureSource::X11 {
        display: std::env::var("DISPLAY").unwrap(),
        target: X11Target::Monitor(region),
    };
    for (x, y, width, height) in [(0, 0, 640, 360), (119, 73, 641, 401)] {
        let region = CaptureRegion::try_new(x, y, width, height).unwrap();
        let format = viewhop_media::capture_format(source(region), &cancel).unwrap();
        assert_eq!(format.pixels, (width as u32, height as u32));
        assert!(format.supports_60fps);
    }
    let stale = CaptureRegion::try_new(30000, 30000, 640, 360).unwrap();
    assert!(viewhop_media::capture_format(source(stale), &cancel).is_err());
}
