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
use viewhop_core::CaptureRequest;
use viewhop_core::CaptureState;
use viewhop_core::DeviceId;
use viewhop_core::MediaEvent;
use viewhop_core::PeerType;
use viewhop_core::SessionState;
use viewhop_core::SessionType;
use viewhop_core::SystemCapabilities;
use viewhop_core::WfdCapability;
use viewhop_core::WirelessDisplayDevice;
use viewhop_core::X11Target;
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

fn expected_default_mode(window: &gtk::ApplicationWindow) -> VideoMode {
    let monitors = WidgetExt::display(window).monitors();
    let supports_full_hd = (0..monitors.n_items())
        .filter_map(|i| monitors.item(i)?.downcast::<gtk::gdk::Monitor>().ok())
        .any(|monitor| {
            let geometry = monitor.geometry();
            let scale = monitor.scale_factor().max(1) as u32;
            VideoMode::FullHd.fits((
                (geometry.width().max(0) as u32).saturating_mul(scale),
                (geometry.height().max(0) as u32).saturating_mul(scale),
            ))
        });
    if supports_full_hd {
        VideoMode::FullHd
    } else {
        VideoMode::Hd
    }
}

async fn exercise_x11_picker(
    window: &gtk::ApplicationWindow,
    events: &async_channel::Sender<AppEvent>,
    received: &mut tokio::sync::mpsc::Receiver<AppCommand>,
    mut peer: WirelessDisplayDevice,
) {
    let application = window.application().unwrap();
    let id = peer.id.clone();
    let tools: gtk::Expander = find(window.upcast_ref(), &|_: &gtk::Expander| true);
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
    assert!(text(window, "Monitor selection on X11").is_mapped());

    events
        .send(AppEvent::DeviceAdded(peer.clone()))
        .await
        .unwrap();
    settle().await;
    let picker = || {
        application
            .windows()
            .into_iter()
            .find(|w| w.title().as_deref() == Some("Choose a monitor"))
            .expect("X11 monitor picker")
    };
    let action = |dialog: &gtk::Window, name: &str| {
        find(dialog.upcast_ref(), &|b: &gtk::Button| {
            b.label().as_deref() == Some(name)
        })
    };
    let options = |dialog: &gtk::Window| {
        let mut buttons = Vec::new();
        collect_all(
            dialog.upcast_ref(),
            &|_: &gtk::CheckButton| true,
            &mut buttons,
        );
        buttons
    };
    let focused = |name: &str| {
        assert_eq!(
            GtkWindowExt::focus(window),
            Some(button(window, name).upcast())
        );
    };
    let monitors = WidgetExt::display(window).monitors();
    let count = monitors.n_items() as usize;
    assert!(count > 0);
    let share = button(window, "Share screen");
    share.grab_focus();
    share.emit_clicked();
    settle().await;
    assert!(received.try_recv().is_err());
    let modal = picker();
    assert!(modal.is_modal());
    assert_eq!(
        modal.property::<gtk::AccessibleRole>("accessible-role"),
        gtk::AccessibleRole::Dialog
    );
    assert_eq!(
        modal.transient_for(),
        Some(window.clone().upcast::<gtk::Window>())
    );
    assert!(find::<gtk::Label>(modal.upcast_ref(), &|l| l.text().contains(&peer.name)).wraps());
    let radios = options(&modal);
    assert_eq!(radios.len(), count + usize::from(count > 1));
    assert_eq!(
        GtkWindowExt::focus(&modal),
        Some(radios[0].clone().upcast())
    );
    for radio in &radios {
        assert_eq!(
            radio.property::<gtk::AccessibleRole>("accessible-role"),
            if count > 1 {
                gtk::AccessibleRole::Radio
            } else {
                gtk::AccessibleRole::Checkbox
            }
        );
        assert!(radio.is_focusable());
        assert_eq!(radio.is_active(), count == 1);
    }
    assert_eq!(action(&modal, "Share screen").is_sensitive(), count == 1);
    assert!(
        find::<gtk::Label>(radios[0].upcast_ref(), &|l| l
            .text()
            .contains("px · Position"))
        .wraps()
    );
    action(&modal, "Cancel").emit_clicked();
    settle().await;
    assert!(received.try_recv().is_err());
    focused("Share screen");

    // A change to the existing monitor object must invalidate the snapshot too.
    share.emit_clicked();
    settle().await;
    let stale_action = action(&picker(), "Share screen");
    monitors.item(0).unwrap().notify("geometry");
    settle().await;
    assert_eq!(application.windows().len(), 1);
    assert!(text_containing(window, "monitor layout changed").is_mapped());
    stale_action.emit_clicked();
    assert!(received.try_recv().is_err());
    focused("Share screen");

    // The target may stop accepting sessions while the picker is open.
    share.emit_clicked();
    settle().await;
    peer.wfd.as_mut().unwrap().session_available = false;
    events
        .send(AppEvent::DeviceUpdated(peer.clone()))
        .await
        .unwrap();
    settle().await;
    assert_eq!(application.windows().len(), 1);
    assert!(!share.is_sensitive());
    focused("Search for devices");
    peer.wfd.as_mut().unwrap().session_available = true;
    events
        .send(AppEvent::DeviceUpdated(peer.clone()))
        .await
        .unwrap();
    settle().await;

    // Removing the target device while the X11 modal is open must auto-close the stale modal.
    share.grab_focus();
    share.emit_clicked();
    settle().await;
    assert_eq!(application.windows().len(), 2);
    events
        .send(AppEvent::DeviceRemoved(id.clone()))
        .await
        .unwrap();
    settle().await;
    assert_eq!(application.windows().len(), 1);
    assert!(received.try_recv().is_err());
    focused("Search for devices");

    events
        .send(AppEvent::DeviceAdded(peer.clone()))
        .await
        .unwrap();
    settle().await;
    button(window, "Share screen").emit_clicked();
    settle().await;
    let modal = picker();
    let radios = options(&modal);
    let selected = count - 1;
    if count > 1 {
        radios[0].set_active(true);
        assert!(action(&modal, "Share screen").is_sensitive());
        radios[selected].set_active(true);
        assert!(
            action(&modal, "Share screen").is_sensitive(),
            "switching radio options must keep Share screen sensitive"
        );
    } else {
        radios[0].set_active(false);
        assert!(!action(&modal, "Share screen").is_sensitive());
        radios[0].set_active(true);
        assert!(action(&modal, "Share screen").is_sensitive());
    }
    action(&modal, "Share screen").emit_clicked();
    settle().await;
    let expected_mode = expected_default_mode(window);
    let Ok(AppCommand::Connect(device, mode, CaptureRequest::AllowX11(X11Target::Monitor(region)))) =
        received.try_recv()
    else {
        panic!("Share must send a monitor region and preserve the video mode")
    };
    assert_eq!(device, id);
    assert_eq!(mode, expected_mode);
    let monitor = monitors
        .item(selected as u32)
        .unwrap()
        .downcast::<gtk::gdk::Monitor>()
        .unwrap();
    let rect = monitor.geometry();
    let scale = monitor.scale_factor();
    assert_eq!(
        region,
        viewhop_core::CaptureRegion::try_new(
            rect.x() * scale,
            rect.y() * scale,
            rect.width() * scale,
            rect.height() * scale
        )
        .unwrap()
    );

    tools.set_expanded(true);
    settle().await;
    let local = button(window, "Test local capture");
    local.grab_focus();
    local.emit_clicked();
    settle().await;
    let modal = picker();
    assert!(!action(&modal, "Start capture").has_default());
    assert!(received.try_recv().is_err());
    let controllers = modal.observe_controllers();
    let keys = (0..controllers.n_items())
        .find_map(|i| {
            controllers
                .item(i)?
                .downcast::<gtk::EventControllerKey>()
                .ok()
                .filter(|keys| keys.propagation_phase() == gtk::PropagationPhase::Capture)
        })
        .expect("Escape controller");
    assert!(keys.emit_by_name::<bool>(
        "key-pressed",
        &[
            &gtk::gdk::Key::Escape,
            &0u32,
            &gtk::gdk::ModifierType::empty()
        ]
    ));
    settle().await;
    assert_eq!(application.windows().len(), 1);
    focused("Test local capture");
    local.emit_clicked();
    settle().await;
    picker().close();
    settle().await;
    focused("Test local capture");
    assert!(received.try_recv().is_err());
    local.emit_clicked();
    settle().await;
    let modal = picker();
    options(&modal)[selected].set_active(true);
    action(&modal, "Start capture").emit_clicked();
    settle().await;
    assert!(matches!(received.try_recv(), Ok(AppCommand::StartCapture(
                CaptureRequest::AllowX11(X11Target::Monitor(actual)))) if actual == region));
    let info = viewhop_core::CaptureInfo {
        backend: viewhop_core::CaptureKind::X11(X11Target::Monitor(region)),
        logical_size: None,
    };
    state(events, SessionState::Idle, CaptureState::Selecting).await;
    events
        .send(AppEvent::CaptureSourceSelected(info.clone()))
        .await
        .unwrap();
    state(events, SessionState::Idle, CaptureState::Running).await;
    events.send(AppEvent::CaptureStarted(info)).await.unwrap();
    settle().await;
    assert!(text_containing(window, "Capturing the selected X11 monitor").is_mapped());
    monitors.item(0).unwrap().notify("geometry");
    monitors.item(0).unwrap().notify("scale-factor");
    settle().await;
    assert!(matches!(received.try_recv(), Ok(AppCommand::StopCapture)));
    assert!(received.try_recv().is_err());
    state(events, SessionState::Idle, CaptureState::Stopped).await;
    events.send(AppEvent::CaptureStopped).await.unwrap();
    settle().await;
    if count > 1 {
        local.emit_clicked();
        settle().await;
        let modal = picker();
        let all = options(&modal).pop().unwrap();
        assert!(!all.is_active());
        all.set_active(true);
        action(&modal, "Start capture").emit_clicked();
        settle().await;
        assert!(matches!(
            received.try_recv(),
            Ok(AppCommand::StartCapture(CaptureRequest::AllowX11(
                X11Target::EntireDesktop
            )))
        ));
    }
    // A fresh portal result invalidates any pending fallback choice.
    local.emit_clicked();
    settle().await;
    assert_eq!(application.windows().len(), 2);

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

    assert_eq!(application.windows().len(), 1);
    assert!(received.try_recv().is_err());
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

            if WidgetExt::display(&window).type_().name().contains("X11")
                && std::env::var("XDG_SESSION_TYPE").as_deref() != Ok("wayland")
                && std::env::var_os("WAYLAND_DISPLAY").is_none()
            {
                let local = button(&window, "Test local capture");
                assert!(!local.is_sensitive());
                local.emit_clicked();
                assert!(received.try_recv().is_err());
                assert!(text(&window, "Checking ScreenCast Portal…").is_mapped());
            }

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
            let expected_mode = expected_default_mode(&window);
            connect.emit_clicked();
            assert!(matches!(
                received.try_recv(),
                Ok(AppCommand::Connect(device, mode, CaptureRequest::PortalOnly))
                    if device == id && mode == expected_mode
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

            exercise_x11_picker(&window, &events, &mut received, peer).await;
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
                Ok(AppCommand::StartCapture(CaptureRequest::PortalOnly))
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
