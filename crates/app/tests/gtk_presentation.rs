use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;
use viewhop_app::ui;
use viewhop_core::AppCommand;
use viewhop_core::AppEvent;
use viewhop_core::AppState;
use viewhop_core::CaptureState;
use viewhop_core::DeviceId;
use viewhop_core::MediaEvent;
use viewhop_core::PeerType;
use viewhop_core::SessionState;
use viewhop_core::SessionType;
use viewhop_core::SystemCapabilities;
use viewhop_core::WfdCapability;
use viewhop_core::WirelessDisplayDevice;
use viewhop_core::protocol::wfd::video::H264Profile;
use viewhop_core::protocol::wfd::video::StreamingInfo;
use viewhop_core::protocol::wfd::video::VideoFormat;
use viewhop_core::protocol::wfd::video::VideoMode;

fn find_opt<T: IsA<gtk::Widget> + Clone>(
    widget: &gtk::Widget,
    matches: &impl Fn(&T) -> bool,
) -> Option<T> {
    if let Some(value) = widget.downcast_ref::<T>()
        && matches(value)
    {
        return Some(value.clone());
    }
    if let Some(expander) = widget.downcast_ref::<gtk::Expander>()
        && let Some(content) = expander.child()
        && let Some(found) = find_opt(&content, matches)
    {
        return Some(found);
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(found) = find_opt(&widget, matches) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

fn find<T: IsA<gtk::Widget> + Clone>(widget: &gtk::Widget, matches: &impl Fn(&T) -> bool) -> T {
    find_opt(widget, matches).expect("expected UI element")
}

fn collect_all<T: IsA<gtk::Widget> + Clone>(
    widget: &gtk::Widget,
    matches: &impl Fn(&T) -> bool,
    out: &mut Vec<T>,
) {
    if let Some(value) = widget.downcast_ref::<T>()
        && matches(value)
    {
        out.push(value.clone());
    }
    if let Some(expander) = widget.downcast_ref::<gtk::Expander>()
        && let Some(content) = expander.child()
    {
        collect_all(&content, matches, out);
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        collect_all(&widget, matches, out);
        child = widget.next_sibling();
    }
}

fn button(window: &gtk::ApplicationWindow, name: &str) -> gtk::Button {
    find(window.upcast_ref(), &|button: &gtk::Button| {
        button.label().as_deref() == Some(name)
    })
}

fn text(window: &gtk::ApplicationWindow, value: &str) -> gtk::Label {
    find(window.upcast_ref(), &|label: &gtk::Label| {
        label.text() == value
    })
}

fn text_containing(window: &gtk::ApplicationWindow, needle: &str) -> gtk::Label {
    find(window.upcast_ref(), &|label: &gtk::Label| {
        label.text().contains(needle)
    })
}

fn count_visible_suggested_actions(window: &gtk::ApplicationWindow) -> usize {
    let mut buttons = Vec::new();
    collect_all(
        window.upcast_ref(),
        &|b: &gtk::Button| b.is_mapped() && b.has_css_class("suggested-action"),
        &mut buttons,
    );
    buttons.len()
}

async fn settle() {
    glib::timeout_future(Duration::from_millis(60)).await;
}

async fn state(
    events: &async_channel::Sender<AppEvent>,
    session: SessionState,
    capture: CaptureState,
) {
    let discovering = session == SessionState::Discovering;
    events
        .send(AppEvent::StateChanged(AppState {
            session,
            capture,
            discovering,
        }))
        .await
        .unwrap();
    settle().await;
}

/// Exercises real-session presentation without accessing a portal or Wi-Fi.
#[test]
#[ignore = "requires a display; run with Xvfb or Broadway and --test-threads=1"]
fn gtk_session_actions_and_disclosure() {
    let application = gtk::Application::builder()
        .application_id("org.example.ViewHop.PresentationTest")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let completed = Rc::new(Cell::new(false));
    let passed = completed.clone();
    application.connect_activate(move |application| {
        let (commands, mut received) = tokio::sync::mpsc::channel(32);
        let (events, receiver) = async_channel::bounded(64);
        let window = ui::build(application, commands, receiver, false);
        let application = application.clone();
        let timeout_application = application.clone();
        let passed = passed.clone();
        glib::MainContext::default().spawn_local(async move {
            settle().await;
            let tools: gtk::Expander = find(window.upcast_ref(), &|_: &gtk::Expander| true);
            assert!(!tools.is_expanded());
            assert!(!text(&window, "Frames consumed").is_mapped());
            assert!(!button(&window, "Stop capture").is_mapped());
            assert!(
                text_containing(&window, "Only video will be shared.").is_mapped(),
                "must disclose video-only sharing before start"
            );
            assert!(
                find_opt(window.upcast_ref(), &|label: &gtk::Label| {
                    label.text() == "No displays found" && label.is_mapped()
                })
                .is_none(),
                "must not show No displays found before a completed search"
            );
            assert!(
                count_visible_suggested_actions(&window) <= 1,
                "at most one emphasized affirmative action at a time"
            );

            // Copy diagnostics stays disabled until initial capabilities arrive.
            assert!(!button(&window, "Copy").is_sensitive());

            // Simulate initial host diagnostics reporting a Monitor portal so normal
            // portal-backed flows run deterministically on both Xvfb and Broadway.
            events
                .send(AppEvent::DiagnosticResult(Box::new(SystemCapabilities {
                    session_type: SessionType::Wayland,
                    portal_available: true,
                    source_types: vec!["Monitor".into()],
                    p2p_interfaces: vec!["p2p0".into()],
                    ..Default::default()
                })))
                .await
                .unwrap();
            settle().await;
            assert!(button(&window, "Copy").is_sensitive());

            // Header title must be single-line so ViewHop never hyphen-wraps.
            let header_title = text(&window, "ViewHop");
            assert!(header_title.is_single_line_mode());

            button(&window, "Search for devices").emit_clicked();
            assert!(matches!(
                received.try_recv(),
                Ok(AppCommand::RefreshDevices)
            ));
            state(&events, SessionState::Discovering, CaptureState::Stopped).await;
            events.send(AppEvent::DiscoveryStarted).await.unwrap();
            settle().await;
            assert!(!button(&window, "Search for devices").is_mapped());
            assert!(button(&window, "Stop search").is_mapped());

            // Completed search with zero results reports "No displays found".
            state(&events, SessionState::Idle, CaptureState::Stopped).await;
            events.send(AppEvent::DiscoveryStopped).await.unwrap();
            settle().await;
            assert!(text(&window, "No displays found").is_mapped());

            // User-initiated stop search reports "Search stopped" rather than "No displays found".
            button(&window, "Search for devices").emit_clicked();
            assert!(matches!(
                received.try_recv(),
                Ok(AppCommand::RefreshDevices)
            ));
            state(&events, SessionState::Discovering, CaptureState::Stopped).await;
            events.send(AppEvent::DiscoveryStarted).await.unwrap();
            settle().await;
            button(&window, "Stop search").emit_clicked();
            assert!(matches!(received.try_recv(), Ok(AppCommand::StopDiscovery)));
            state(&events, SessionState::Idle, CaptureState::Stopped).await;
            events.send(AppEvent::DiscoveryStopped).await.unwrap();
            settle().await;
            assert!(text(&window, "Search stopped").is_mapped());

            // Discover devices, including two long nearly identical names.
            state(&events, SessionState::Discovering, CaptureState::Stopped).await;
            events.send(AppEvent::DiscoveryStarted).await.unwrap();
            let id = DeviceId::try_new("presentation-tv").unwrap();
            let mut peer = WirelessDisplayDevice::try_new(
                id.clone(),
                "<b>Living room TV</b>",
                "02:00:00:00:00:01".parse().unwrap(),
                Some(WfdCapability {
                    device_type: 1,
                    session_available: true,
                    rtsp_port: 7236,
                    max_throughput_mbps: 50,
                }),
                "test-adapter".into(),
            )
            .unwrap();
            let long_peer_id = DeviceId::try_new("long-tv").unwrap();
            let long_peer = WirelessDisplayDevice::try_new(
                long_peer_id.clone(),
                "Samsung QLED 4K Smart TV Conference Room North",
                "02:00:00:00:00:02".parse().unwrap(),
                Some(WfdCapability {
                    device_type: 1,
                    session_available: true,
                    rtsp_port: 7236,
                    max_throughput_mbps: 50,
                }),
                "test-adapter".into(),
            )
            .unwrap();
            events
                .send(AppEvent::DeviceAdded(peer.clone()))
                .await
                .unwrap();
            events
                .send(AppEvent::DeviceAdded(long_peer.clone()))
                .await
                .unwrap();
            settle().await;

            // Multiple devices must not create competing suggested-action buttons.
            assert!(
                count_visible_suggested_actions(&window) <= 1,
                "device rows must not stack multiple suggested-action buttons"
            );
            let long_name_label = text(&window, &long_peer.name);
            assert!(
                long_name_label.wraps()
                    && long_name_label.ellipsize() == gtk::pango::EllipsizeMode::None,
                "long device names must wrap cleanly instead of truncating suffixes"
            );

            events
                .send(AppEvent::DeviceRemoved(long_peer_id))
                .await
                .unwrap();
            settle().await;

            let connect = button(&window, "Share screen");
            assert!(connect.is_sensitive());
            assert!(!text(&window, &peer.name).uses_markup());
            peer.wfd.as_mut().unwrap().session_available = false;
            events
                .send(AppEvent::DeviceUpdated(peer.clone()))
                .await
                .unwrap();
            settle().await;
            assert_eq!(connect, button(&window, "Share screen"));
            assert!(!connect.is_sensitive());
            assert!(
                text(
                    &window,
                    "Miracast display · Not available for a new session"
                )
                .is_mapped()
            );
            let mut unconfirmed = peer.clone();
            unconfirmed.peer_type = PeerType::UnknownP2P;
            unconfirmed.wfd = None;
            events
                .send(AppEvent::DeviceUpdated(unconfirmed))
                .await
                .unwrap();
            settle().await;
            assert!(!connect.is_sensitive());
            assert!(
                text(
                    &window,
                    "Wi-Fi Direct device · Miracast support unconfirmed"
                )
                .is_mapped()
            );
            peer.wfd.as_mut().unwrap().session_available = true;
            events
                .send(AppEvent::DeviceUpdated(peer.clone()))
                .await
                .unwrap();
            settle().await;
            connect.emit_clicked();
            assert!(matches!(
                received.try_recv(),
                Ok(AppCommand::Connect(device, VideoMode::Hd)) if device == id
            ));
            events
                .send(AppEvent::DeviceRemoved(id.clone()))
                .await
                .unwrap();
            state(
                &events,
                SessionState::Connecting(id.clone()),
                CaptureState::Selecting,
            )
            .await;
            assert!(button(&window, "Cancel connection").is_mapped());
            assert!(!text(&window, "Nearby displays").is_mapped());
            assert!(!button(&window, "Test local capture").is_sensitive());
            let preparing_headline = text_containing(&window, &peer.name);
            assert!(
                preparing_headline.is_mapped() && !preparing_headline.uses_markup(),
                "retain the plain-text receiver name in the session headline"
            );
            button(&window, "Cancel connection").emit_clicked();
            assert!(matches!(received.try_recv(), Ok(AppCommand::Disconnect)));

            state(
                &events,
                SessionState::Streaming {
                    device: id.clone(),
                    simulated: false,
                },
                CaptureState::Running,
            )
            .await;
            assert!(
                text(&window, &format!("Sharing with {}", peer.name)).is_mapped(),
                "streaming must lead with the receiver name"
            );
            assert!(
                find_opt(window.upcast_ref(), &|label: &gtk::Label| {
                    label.text().to_lowercase().contains("visible on the tv")
                })
                .is_none(),
                "streaming must not claim the TV is displaying frames"
            );
            events
                .send(AppEvent::StreamNegotiated(StreamingInfo {
                    video: VideoFormat {
                        mode: VideoMode::FullHd,
                        profile: H264Profile::High,
                        level: 4,
                        r2: false,
                    },
                    encoder: "test-encoder".into(),
                    bitrate_kbps: 8000,
                    peer: "192.0.2.2".parse().unwrap(),
                }))
                .await
                .unwrap();
            settle().await;
            assert!(
                text(
                    &window,
                    "Streaming at 1920 × 1080 · 30 fps · 8.0 Mbit/s target"
                )
                .is_mapped()
            );
            assert!(button(&window, "Stop sharing").is_mapped());
            assert!(!button(&window, "Stop capture").is_mapped());
            state(
                &events,
                SessionState::Paused(id.clone()),
                CaptureState::Ready,
            )
            .await;
            assert!(text(&window, &format!("Paused by {}", peer.name)).is_mapped());
            assert!(
                text(
                    &window,
                    "Paused at 1920 × 1080 · 30 fps · 8.0 Mbit/s target"
                )
                .is_mapped()
            );
            button(&window, "Stop sharing").emit_clicked();
            assert!(matches!(received.try_recv(), Ok(AppCommand::Disconnect)));
            state(&events, SessionState::Disconnecting, CaptureState::Stopped).await;
            assert!(!button(&window, "Stopping…").is_sensitive());
            assert!(
                !button(&window, "Test local capture").is_sensitive(),
                "local capture must remain disabled while disconnecting"
            );
            state(&events, SessionState::Idle, CaptureState::Stopped).await;
            assert!(text(&window, "Nearby displays").is_mapped());
            assert!(button(&window, "Search for devices").is_sensitive());
            assert!(button(&window, "Test local capture").is_sensitive());

            // Session error shows in the unified session error surface without duplicating
            // an identical inline notice or disabling preferred resolution.
            events
                .send(AppEvent::Error("Receiver unavailable".into()))
                .await
                .unwrap();
            settle().await;
            state(
                &events,
                SessionState::Error("Receiver unavailable".into()),
                CaptureState::Stopped,
            )
            .await;
            let mut mapped_error_labels = Vec::new();
            collect_all(
                window.upcast_ref(),
                &|label: &gtk::Label| label.text() == "Receiver unavailable" && label.is_mapped(),
                &mut mapped_error_labels,
            );
            assert_eq!(
                mapped_error_labels.len(),
                1,
                "session error must clear duplicate inline error notice"
            );
            assert!(button(&window, "Reset connection").is_mapped());
            let dropdown: gtk::DropDown = find(window.upcast_ref(), &|_: &gtk::DropDown| true);
            assert!(
                dropdown.is_sensitive(),
                "preferred resolution stays adjustable before retrying from Error"
            );
            button(&window, "Reset connection").emit_clicked();
            assert!(matches!(received.try_recv(), Ok(AppCommand::Disconnect)));
            state(&events, SessionState::Idle, CaptureState::Stopped).await;

            // Missing Wayland ScreenCast Portal shows distinct prerequisite notice.
            events
                .send(AppEvent::DiagnosticResult(Box::new(SystemCapabilities {
                    session_type: SessionType::Wayland,
                    portal_available: false,
                    p2p_interfaces: vec!["p2p0".into()],
                    ..Default::default()
                })))
                .await
                .unwrap();
            settle().await;
            assert!(text(&window, "ScreenCast Portal unavailable").is_mapped());

            // X11 without ScreenCast Portal AND without Wi-Fi P2P must surface missing P2P first.
            events
                .send(AppEvent::DiagnosticResult(Box::new(SystemCapabilities {
                    session_type: SessionType::X11,
                    portal_available: false,
                    p2p_interfaces: Vec::new(),
                    ..Default::default()
                })))
                .await
                .unwrap();
            settle().await;
            assert!(text(&window, "No Wi-Fi Direct adapter detected").is_mapped());

            // X11 fallback requires explicit user confirmation before Connect.
            events
                .send(AppEvent::DiagnosticResult(Box::new(SystemCapabilities {
                    session_type: SessionType::X11,
                    portal_available: false,
                    p2p_interfaces: vec!["p2p0".into()],
                    ..Default::default()
                })))
                .await
                .unwrap();
            settle().await;
            assert!(text(&window, "Full-desktop capture on X11").is_mapped());

            events
                .send(AppEvent::DeviceAdded(peer.clone()))
                .await
                .unwrap();
            settle().await;
            button(&window, "Share screen").emit_clicked();
            settle().await;
            assert!(
                received.try_recv().is_err(),
                "X11 fallback must require confirmation before sending Connect"
            );
            let modal = application
                .windows()
                .into_iter()
                .find(|w| w.upcast_ref::<gtk::Widget>() != window.upcast_ref::<gtk::Widget>())
                .expect("X11 disclosure confirmation window");
            find::<gtk::Button>(modal.upcast_ref(), &|b: &gtk::Button| {
                b.label().as_deref() == Some("Cancel")
            })
            .emit_clicked();
            settle().await;
            assert!(received.try_recv().is_err());

            // Removing the target device while the X11 modal is open must auto-close the stale modal.
            button(&window, "Share screen").emit_clicked();
            settle().await;
            assert_eq!(application.windows().len(), 2);
            events
                .send(AppEvent::DeviceRemoved(id.clone()))
                .await
                .unwrap();
            settle().await;
            assert_eq!(
                application.windows().len(),
                1,
                "stale X11 confirmation modal must close when target device disappears"
            );

            events
                .send(AppEvent::DeviceAdded(peer.clone()))
                .await
                .unwrap();
            settle().await;
            button(&window, "Share screen").emit_clicked();
            settle().await;
            let modal = application
                .windows()
                .into_iter()
                .find(|w| w.upcast_ref::<gtk::Widget>() != window.upcast_ref::<gtk::Widget>())
                .expect("X11 disclosure confirmation window");
            find::<gtk::Button>(modal.upcast_ref(), &|b: &gtk::Button| {
                b.label().as_deref() == Some("Share entire desktop")
            })
            .emit_clicked();
            settle().await;
            assert!(matches!(received.try_recv(), Ok(AppCommand::Connect(_, _))));

            // Clear X11 fallback before testing local capture disclosure.
            events
                .send(AppEvent::DiagnosticResult(Box::new(SystemCapabilities {
                    session_type: SessionType::Wayland,
                    portal_available: true,
                    source_types: vec!["Monitor".into()],
                    p2p_interfaces: vec!["p2p0".into()],
                    ..Default::default()
                })))
                .await
                .unwrap();
            settle().await;

            tools.set_expanded(true);
            settle().await;
            assert!(text(&window, "Frames consumed").is_mapped());
            events
                .send(AppEvent::Media(MediaEvent::Frames(42)))
                .await
                .unwrap();
            settle().await;
            assert!(text(&window, "42").is_mapped());
            let capture_btn = button(&window, "Test local capture");
            capture_btn.grab_focus();
            capture_btn.emit_clicked();
            assert!(matches!(
                received.try_recv(),
                Ok(AppCommand::StartCapture(_))
            ));
            state(&events, SessionState::Idle, CaptureState::Selecting).await;
            assert!(!capture_btn.is_sensitive());
            assert_eq!(
                gtk::prelude::GtkWindowExt::focus(&window),
                Some(button(&window, "Stop capture").upcast::<gtk::Widget>()),
                "focus must move to Stop capture instead of jumping to Search for devices"
            );
            tools.set_expanded(false);
            settle().await;
            assert!(
                button(&window, "Stop capture").is_mapped(),
                "stopping local capture must remain available with tools collapsed"
            );
            button(&window, "Stop capture").emit_clicked();
            assert!(matches!(received.try_recv(), Ok(AppCommand::StopCapture)));
            tools.set_expanded(true);
            settle().await;
            button(&window, "Refresh diagnostics").emit_clicked();
            assert!(matches!(
                received.try_recv(),
                Ok(AppCommand::RunDiagnostics)
            ));
            window.close();
            assert!(matches!(received.recv().await, Some(AppCommand::Shutdown)));
            passed.set(true);
            events.send(AppEvent::ShutdownComplete).await.unwrap();
            application.quit();
        });
        glib::timeout_add_local_once(Duration::from_secs(15), move || timeout_application.quit());
    });
    application.run_with_args(&["viewhop-presentation"]);
    assert!(completed.get(), "GTK presentation checks timed out");
}
