use std::time::Duration;
use tokio_util::sync::CancellationToken;
use viewhop_core::traits::CaptureLease;
use viewhop_core::{
    CaptureKind, CaptureRegion, CaptureRequest, MediaEvent, SessionType, X11Target,
};
use viewhop_media::GstMediaPipeline;
use viewhop_platform::capture::{self, PortalError};
use viewhop_platform::environment::DesktopEnvironment;

#[tokio::test]
#[ignore = "requires Xvfb and a private D-Bus session without ScreenCast Portal"]
async fn unavailable_portal_falls_back_only_on_x11() {
    let cancel = CancellationToken::new();
    let mut environment = DesktopEnvironment::detect(Some(SessionType::X11));
    let region = CaptureRegion::try_new(100, 50, 640, 360).unwrap();
    let target = X11Target::Monitor(region);
    let request = CaptureRequest::AllowX11(target);
    environment.session_type = SessionType::Wayland;
    assert!(matches!(
        capture::select_capture(&environment, request, cancel.clone()).await,
        Err(PortalError::WaylandUnavailable)
    ));
    environment.session_type = SessionType::X11;
    assert!(matches!(
        capture::select_capture(&environment, CaptureRequest::PortalOnly, cancel.clone()).await,
        Err(PortalError::X11SelectionRequired)
    ));
    let lease = capture::select_capture(&environment, request, cancel.clone())
        .await
        .unwrap();
    assert_eq!(lease.info().backend, CaptureKind::X11(target));
    assert_eq!(
        viewhop_media::capture_format(lease.source(), &cancel)
            .unwrap()
            .pixels,
        region.pixels()
    );
    let pipeline = GstMediaPipeline::try_new(lease.source()).unwrap();
    let (tx, rx) = async_channel::bounded(32);
    let child = cancel.clone();
    let task = tokio::spawn(async move { pipeline.run(tx, child).await });
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if matches!(rx.recv().await.unwrap(), MediaEvent::Frames(n) if n > 0) {
                break;
            }
        }
    })
    .await
    .unwrap();
    cancel.cancel();
    task.await.unwrap().unwrap();
    lease.close().await.unwrap();
}
