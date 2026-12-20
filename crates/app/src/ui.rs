use crate::layout::ClampLayout;
use crate::layout::ResponsiveRow;
use gtk::glib;
use gtk::prelude::*;
use std::cell::Cell;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;
use tokio::sync::mpsc;
use viewhop_core::APP_NAME;
use viewhop_core::AppCommand;
use viewhop_core::AppEvent;
use viewhop_core::AppState;
use viewhop_core::CaptureKind;
use viewhop_core::CaptureRegion;
use viewhop_core::CaptureRequest;
use viewhop_core::CaptureState;
use viewhop_core::DeviceId;
use viewhop_core::MediaEvent;
use viewhop_core::PeerType;
use viewhop_core::SessionState;
use viewhop_core::SessionType;
use viewhop_core::SystemCapabilities;
use viewhop_core::X11Target;
use viewhop_core::protocol::wfd::video::StreamingInfo;
use viewhop_core::protocol::wfd::video::VideoMode;
use viewhop_platform::environment::DesktopEnvironment;

const CONTENT_MAX_WIDTH: i32 = 660;
const DEVICE_ROW_MIN_LEAD: i32 = 210;
const SETTING_ROW_MIN_LEAD: i32 = 190;
const SESSION_ROW_MIN_LEAD: i32 = 210;

struct DeviceRow {
    row: gtk::ListBoxRow,
    icon: gtk::Image,
    name: gtk::Label,
    kind: gtk::Label,
    connect: gtk::Button,
    eligible: bool,
}

fn accessible_button(visible_label: &str, accessible_label: &str) -> gtk::Button {
    let escaped = glib::markup_escape_text(accessible_label);
    let xml = format!(
        r#"<interface>
            <object class="GtkButton" id="button">
                <accessibility>
                    <property name="label">{escaped}</property>
                </accessibility>
            </object>
        </interface>"#
    );
    let builder = gtk::Builder::from_string(&xml);
    let button: gtk::Button = builder
        .object("button")
        .expect("accessible button in builder template");
    button.set_label(visible_label);
    button
}

fn accessible_icon_button(icon_name: &str, accessible_label: &str) -> gtk::Button {
    let escaped = glib::markup_escape_text(accessible_label);
    let xml = format!(
        r#"<interface>
            <object class="GtkButton" id="button">
                <accessibility>
                    <property name="label">{escaped}</property>
                </accessibility>
            </object>
        </interface>"#
    );
    let builder = gtk::Builder::from_string(&xml);
    let button: gtk::Button = builder
        .object("button")
        .expect("accessible icon button in builder template");
    button.set_icon_name(icon_name);
    button
}

fn build_session_header_widgets() -> (gtk::Label, gtk::Button) {
    let builder = gtk::Builder::from_string(
        r#"<interface>
            <object class="GtkLabel" id="status"/>
            <object class="GtkButton" id="disconnect">
                <accessibility>
                    <relation name="described-by">status</relation>
                </accessibility>
            </object>
        </interface>"#,
    );
    let status: gtk::Label = builder.object("status").expect("session status label");
    status.set_xalign(0.0);
    status.set_wrap(true);
    status.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    status.add_css_class("wd-section-title");
    let disconnect: gtk::Button = builder.object("disconnect").expect("session action button");
    disconnect.set_label("Stop sharing");
    (status, disconnect)
}

fn build_device_row_widgets() -> (gtk::Label, gtk::Label, gtk::Button) {
    let builder = gtk::Builder::from_string(
        r#"<interface>
            <object class="GtkLabel" id="name"/>
            <object class="GtkLabel" id="kind"/>
            <object class="GtkButton" id="connect">
                <accessibility>
                    <relation name="described-by">name</relation>
                </accessibility>
            </object>
        </interface>"#,
    );
    let name: gtk::Label = builder.object("name").expect("device name label");
    let kind: gtk::Label = builder.object("kind").expect("device kind label");
    let connect: gtk::Button = builder.object("connect").expect("device action button");
    for text_label in [&name, &kind] {
        text_label.set_xalign(0.0);
        text_label.set_wrap(true);
        text_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    }
    (name, kind, connect)
}

fn build_labelled_list(title_text: &str) -> (gtk::Label, gtk::ListBox) {
    let builder = gtk::Builder::from_string(
        r#"<interface>
            <object class="GtkLabel" id="title"/>
            <object class="GtkListBox" id="list">
                <accessibility>
                    <relation name="labelled-by">title</relation>
                </accessibility>
            </object>
        </interface>"#,
    );
    let title: gtk::Label = builder.object("title").expect("list title label");
    title.set_text(title_text);
    title.set_xalign(0.0);
    title.set_wrap(true);
    title.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    title.add_css_class("wd-section-title");
    let list: gtk::ListBox = builder.object("list").expect("labelled list box");
    (title, list)
}

fn build_labelled_text_view(title_text: &str) -> (gtk::Label, gtk::TextView) {
    let builder = gtk::Builder::from_string(
        r#"<interface>
            <object class="GtkLabel" id="title"/>
            <object class="GtkTextView" id="view">
                <accessibility>
                    <relation name="labelled-by">title</relation>
                </accessibility>
            </object>
        </interface>"#,
    );
    let title: gtk::Label = builder.object("title").expect("text view title label");
    title.set_text(title_text);
    title.set_xalign(0.0);
    title.set_wrap(true);
    title.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    title.add_css_class("wd-heading");
    let view: gtk::TextView = builder.object("view").expect("labelled text view");
    view.set_editable(false);
    view.set_cursor_visible(false);
    view.set_monospace(true);
    view.set_wrap_mode(gtk::WrapMode::WordChar);
    view.set_top_margin(10);
    view.set_bottom_margin(10);
    view.set_left_margin(12);
    view.set_right_margin(12);
    (title, view)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NoticeSeverity {
    Info,
    Warning,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PlatformNotice {
    severity: NoticeSeverity,
    title: &'static str,
    body: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EmptyReason {
    Initial,
    Searching,
    CompletedEmpty,
    UserStopped,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum X11Confirmation {
    #[default]
    None,
    Unconfirmed,
    Fallback,
}

enum ConfirmTarget {
    Device(DeviceId),
    LocalCapture,
}

struct ActiveConfirmDialog {
    dialog: gtk::Window,
    target: ConfirmTarget,
}

#[derive(Default)]
struct UiState {
    app: AppState,
    device_names: HashMap<DeviceId, String>,
    requested_mode: Option<VideoMode>,
    negotiated: Option<StreamingInfo>,
    found_during_search: bool,
    user_stopped_search: bool,
    empty_reason: Option<EmptyReason>,
    x11_confirmation: X11Confirmation,
    capture_backend: Option<CaptureKind>,
    stopping_changed_monitor: bool,
}

impl UiState {
    #[must_use]
    fn current_empty_reason(&self) -> EmptyReason {
        if self.app.discovering {
            EmptyReason::Searching
        } else {
            self.empty_reason.unwrap_or(EmptyReason::Initial)
        }
    }
}

fn send_command(commands: &mpsc::Sender<AppCommand>, command: AppCommand, notice: &NoticeWidgets) {
    if commands.try_send(command).is_err() {
        notice.show(
            NoticeSeverity::Error,
            "Backend busy or stopped. Please try again.",
        );
    }
}

fn wrapped_label(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .build()
}

fn single_line_label(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .single_line_mode(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build()
}

fn heading(text: &str) -> gtk::Label {
    let title = wrapped_label(text);
    title.add_css_class("wd-heading");
    title
}

#[must_use]
fn device_description(peer_type: PeerType, eligible: bool) -> (&'static str, &'static str, bool) {
    match (peer_type, eligible) {
        (PeerType::WirelessDisplayReceiver, true) => (
            "Miracast display · Available",
            "video-display-symbolic",
            false,
        ),
        (PeerType::WirelessDisplayReceiver, false) => (
            "Miracast display · Not available for a new session",
            "video-display-symbolic",
            true,
        ),
        (PeerType::UnknownP2P, _) => (
            "Wi-Fi Direct device · Miracast support unconfirmed",
            "network-wireless-symbolic",
            true,
        ),
    }
}

#[must_use]
fn device_action_tooltip(name: &str, peer_type: PeerType, eligible: bool, dummy: bool) -> String {
    match (peer_type, eligible, dummy) {
        (PeerType::WirelessDisplayReceiver, true, true) => {
            format!("Start a simulated connection to {name}. No video is sent.")
        }
        (PeerType::WirelessDisplayReceiver, true, false) => {
            format!("Choose a screen to share with {name}. Only video will be shared.")
        }
        (PeerType::WirelessDisplayReceiver, false, _) => {
            format!("{name} is not available for a new session.")
        }
        (PeerType::UnknownP2P, _, _) => {
            format!("{name} does not advertise Miracast support.")
        }
    }
}

#[must_use]
fn has_monitor_portal(caps: &SystemCapabilities) -> bool {
    caps.portal_available && caps.source_types.iter().any(|kind| kind == "Monitor")
}

#[must_use]
fn is_x11_fallback(caps: &SystemCapabilities, dummy: bool) -> bool {
    !dummy
        && caps.session_type == SessionType::X11
        && !caps.portal_probe_failed
        && !has_monitor_portal(caps)
}

#[must_use]
fn initial_x11_confirmation(session_type: SessionType, dummy: bool) -> X11Confirmation {
    if !dummy && session_type == SessionType::X11 {
        X11Confirmation::Unconfirmed
    } else {
        X11Confirmation::None
    }
}

#[must_use]
fn confirmation_from_capabilities(caps: &SystemCapabilities, dummy: bool) -> X11Confirmation {
    if is_x11_fallback(caps, dummy) {
        X11Confirmation::Fallback
    } else {
        X11Confirmation::None
    }
}

fn display_session_hint(display: &gtk::gdk::Display) -> SessionType {
    let name = display.type_().name();
    if name.contains("Wayland") {
        SessionType::Wayland
    } else if name.contains("X11") {
        SessionType::X11
    } else {
        SessionType::Unknown
    }
}

#[must_use]
fn platform_notice(caps: &SystemCapabilities, dummy: bool) -> Option<PlatformNotice> {
    if dummy {
        return None;
    }
    if caps.portal_probe_failed {
        return Some(PlatformNotice {
            severity: NoticeSeverity::Warning,
            title: "Could not check ScreenCast Portal",
            body: if caps.session_type == SessionType::X11 {
                "Refresh diagnostics to try again. A portal error cannot authorize X11 capture."
            } else {
                "Refresh diagnostics to try again before sharing or testing local capture."
            },
        });
    }
    if caps.session_type == SessionType::Wayland && !has_monitor_portal(caps) {
        return Some(PlatformNotice {
            severity: NoticeSeverity::Warning,
            title: "ScreenCast Portal unavailable",
            body: "Wayland requires an XDG Desktop Portal ScreenCast backend. Install or configure one for your desktop before sharing.",
        });
    }
    if caps.p2p_interfaces.is_empty() {
        return Some(PlatformNotice {
            severity: NoticeSeverity::Warning,
            title: "No Wi-Fi Direct adapter detected",
            body: "Miracast discovery requires a NetworkManager Wi-Fi P2P interface. Open Tools & diagnostics for details.",
        });
    }
    if is_x11_fallback(caps, dummy) {
        return Some(PlatformNotice {
            severity: NoticeSeverity::Info,
            title: "Monitor selection on X11",
            body: "ScreenCast Portal is unavailable. Choose a monitor in ViewHop before sharing or testing local capture.",
        });
    }
    None
}

#[must_use]
fn format_device_summary(total: usize, available: usize, discovering: bool, dummy: bool) -> String {
    if total == 0 {
        if discovering {
            "Searching nearby for up to two minutes…".to_owned()
        } else if dummy {
            "Demo mode · Simulated devices and test video. No video is sent to a TV.".to_owned()
        } else {
            "Open Screen Share or Miracast on your TV before searching.".to_owned()
        }
    } else {
        let devices_word = if total == 1 { "device" } else { "devices" };
        let prefix = if discovering { "Searching · " } else { "" };
        format!("{prefix}{total} {devices_word} found · {available} available")
    }
}

#[must_use]
fn format_stream_summary(info: &StreamingInfo, paused: bool) -> String {
    let verb = if paused { "Paused at" } else { "Streaming at" };
    let (width, height) = info.video.mode.size();
    format!(
        "{verb} {width} × {height} · {} fps · {:.1} Mbit/s target",
        info.video.mode.fps(),
        f64::from(info.bitrate_kbps) / 1000.0
    )
}

#[must_use]
fn format_preference_difference(
    requested: Option<VideoMode>,
    negotiated: VideoMode,
) -> Option<String> {
    let requested = requested?;
    if requested == negotiated {
        None
    } else {
        Some(format!(
            "Preferred mode ({}) remains unchanged for the next session.",
            requested.label()
        ))
    }
}

#[must_use]
fn session_headline(session: &SessionState, device_name: &str) -> String {
    match session {
        SessionState::Idle | SessionState::Discovering => String::new(),
        SessionState::DeviceSelected(_) | SessionState::Connecting(_) => {
            format!("Preparing to share with {device_name}…")
        }
        SessionState::Negotiating(_) => format!("Connecting to {device_name}…"),
        SessionState::Streaming {
            simulated: true, ..
        } => format!("Simulated session with {device_name}"),
        SessionState::Streaming {
            simulated: false, ..
        } => format!("Sharing with {device_name}"),
        SessionState::Paused(_) => format!("Paused by {device_name}"),
        SessionState::Disconnecting => "Stopping screen sharing…".to_owned(),
        SessionState::Error(_) => "Sharing stopped".to_owned(),
    }
}

#[must_use]
fn session_description(session: &SessionState, dummy: bool) -> String {
    match session {
        SessionState::Idle | SessionState::Discovering => String::new(),
        SessionState::DeviceSelected(_) | SessionState::Connecting(_) => {
            if dummy {
                "Starting simulated connection… You can cancel at any time.".to_owned()
            } else {
                "Select a monitor if prompted by the system. Only video will be shared.".to_owned()
            }
        }
        SessionState::Negotiating(_) => {
            "Waiting for the receiver to accept the video settings.".to_owned()
        }
        SessionState::Streaming {
            simulated: true, ..
        } => "This connection is simulated. No video is sent to a TV.".to_owned(),
        SessionState::Streaming {
            simulated: false, ..
        } => "Sending video to the receiver. Audio is not shared.".to_owned(),
        SessionState::Paused(_) => {
            "The receiver paused playback. Stop sharing to end the connection.".to_owned()
        }
        SessionState::Disconnecting => {
            "Closing capture and releasing the Wi-Fi Direct connection.".to_owned()
        }
        SessionState::Error(error) => error.clone(),
    }
}

#[must_use]
fn empty_state_copy(
    reason: EmptyReason,
    dummy: bool,
) -> (&'static str, &'static str, &'static str) {
    match reason {
        EmptyReason::Initial => (
            "video-display-symbolic",
            "Ready to search",
            if dummy {
                "Choose Search for devices to discover the simulated display."
            } else {
                "Open Screen Share on your TV, then choose Search for devices."
            },
        ),
        EmptyReason::Searching => (
            "network-wireless-symbolic",
            "Looking for displays…",
            "Keep Screen Share or Miracast open on your TV. Available receivers appear here.",
        ),
        EmptyReason::CompletedEmpty => (
            "network-wireless-offline-symbolic",
            "No displays found",
            "Check that Screen Share or Miracast is open on your TV, then search again.",
        ),
        EmptyReason::UserStopped => (
            "video-display-symbolic",
            "Search stopped",
            "Choose Search for devices to look for nearby displays again.",
        ),
    }
}

#[must_use]
fn capture_status_text(
    state: &CaptureState,
    backend: Option<CaptureKind>,
    live_session: bool,
    dummy: bool,
) -> &'static str {
    if live_session {
        return "Screen capture is in use by the sharing session.";
    }
    match state {
        CaptureState::Stopped => "No local capture test running.",
        CaptureState::Selecting | CaptureState::Ready => {
            if dummy {
                "Preparing simulated test video…"
            } else if matches!(backend, Some(CaptureKind::X11(_))) {
                "Preparing the selected X11 capture…"
            } else {
                "Preparing capture. Choose a monitor if prompted…"
            }
        }
        CaptureState::Running => match backend {
            Some(CaptureKind::Portal) => {
                "Capturing monitor through the system portal (no preview or file)."
            }
            Some(CaptureKind::X11(X11Target::Monitor(_))) => {
                "Capturing the selected X11 monitor (no preview or file)."
            }
            Some(CaptureKind::X11(X11Target::EntireDesktop)) => {
                "Capturing the entire X11 desktop (no preview or file)."
            }
            Some(CaptureKind::Dummy) => "Capturing simulated test video (no preview or file).",
            None => "Local capture test running (no preview or file).",
        },
    }
}

fn monitor_modes(display: &gtk::gdk::Display) -> Vec<VideoMode> {
    let monitors = display.monitors();
    VideoMode::USER_MODES
        .into_iter()
        .filter(|mode| {
            *mode == VideoMode::Hd
                || (0..monitors.n_items())
                    .filter_map(|i| monitors.item(i)?.downcast::<gtk::gdk::Monitor>().ok())
                    .any(|monitor| {
                        let geometry = monitor.geometry();
                        let scale = monitor.scale_factor().max(1) as u32;
                        (*mode != VideoMode::Hd60
                            || monitor.refresh_rate() == 0
                            || monitor.refresh_rate() >= 59000)
                            && mode.fits((
                                (geometry.width().max(0) as u32).saturating_mul(scale),
                                (geometry.height().max(0) as u32).saturating_mul(scale),
                            ))
                    })
        })
        .collect()
}

fn preferred_mode_index(available: &[VideoMode], current: Option<VideoMode>) -> usize {
    current
        .and_then(|mode| available.iter().position(|candidate| *candidate == mode))
        .or_else(|| {
            available
                .iter()
                .position(|candidate| *candidate == VideoMode::default())
        })
        .unwrap_or(0)
}

fn refresh_modes(
    display: &gtk::gdk::Display,
    dropdown: &gtk::DropDown,
    modes: &RefCell<Vec<VideoMode>>,
) {
    let selected = modes.borrow().get(dropdown.selected() as usize).copied();
    let available = monitor_modes(display);
    let labels: Vec<_> = available.iter().map(|mode| mode.label()).collect();
    dropdown.set_model(Some(&gtk::StringList::new(&labels)));
    dropdown.set_selected(preferred_mode_index(&available, selected) as u32);
    *modes.borrow_mut() = available;
}

#[derive(Clone)]
struct NoticeWidgets {
    container: gtk::Box,
    icon: gtk::Image,
    label: gtk::Label,
    severity: Rc<Cell<Option<NoticeSeverity>>>,
}

impl NoticeWidgets {
    fn show(&self, severity: NoticeSeverity, message: &str) {
        self.container.remove_css_class("wd-notice-info");
        self.container.remove_css_class("wd-notice-warning");
        self.container.remove_css_class("wd-notice-error");
        let (class, icon_name) = match severity {
            NoticeSeverity::Info => ("wd-notice-info", "dialog-information-symbolic"),
            NoticeSeverity::Warning => ("wd-notice-warning", "dialog-warning-symbolic"),
            NoticeSeverity::Error => ("wd-notice-error", "dialog-error-symbolic"),
        };
        self.container.add_css_class(class);
        self.icon.set_icon_name(Some(icon_name));
        self.label.set_text(message);
        let visible = !message.is_empty();
        self.severity.set(visible.then_some(severity));
        self.container.set_visible(visible);
    }

    fn clear(&self) {
        self.label.set_text("");
        self.severity.set(None);
        self.container.set_visible(false);
    }

    fn clear_for_session_error(&self, message: &str) {
        if self.container.is_visible()
            && (self.severity.get() == Some(NoticeSeverity::Error) || self.label.text() == message)
        {
            self.clear();
        }
    }

    #[must_use]
    fn is_visible(&self) -> bool {
        self.container.is_visible()
    }
}

/// GDK X11 divides RandR origins and extents by the screen scale. Do not
/// rebase the layout or infer the origin by adding preceding monitor widths.
fn x11_region(x: i32, y: i32, width: i32, height: i32, scale: i32) -> Option<CaptureRegion> {
    if scale <= 0 {
        return None;
    }
    CaptureRegion::try_new(
        x.checked_mul(scale)?,
        y.checked_mul(scale)?,
        width.checked_mul(scale)?,
        height.checked_mul(scale)?,
    )
    .ok()
}

#[derive(Debug, PartialEq, Eq)]
struct MonitorChoice {
    name: String,
    details: String,
    target: X11Target,
}

fn monitor_choice(
    index: u32,
    connector: Option<&str>,
    model: Option<&str>,
    region: CaptureRegion,
) -> MonitorChoice {
    let mut name = format!("Monitor {}", index + 1);
    let connector = connector.map(str::trim).filter(|s| !s.is_empty());
    let model = model
        .map(str::trim)
        .filter(|s| !s.is_empty() && Some(*s) != connector);
    for part in [connector, model].into_iter().flatten() {
        name.push_str(" · ");
        name.push_str(part);
    }
    let (x, y, _, _) = region.inclusive_bounds();
    let (width, height) = region.pixels();
    MonitorChoice {
        name,
        details: format!("{width} × {height} px · Position ({x}, {y})"),
        target: X11Target::Monitor(region),
    }
}

fn monitor_choices(display: &gtk::gdk::Display) -> Vec<MonitorChoice> {
    let monitors = display.monitors();
    let mut choices = Vec::new();
    for index in 0..monitors.n_items() {
        let Some(monitor) = monitors.item(index).and_downcast::<gtk::gdk::Monitor>() else {
            continue;
        };
        let rect = monitor.geometry();
        if monitor.is_valid()
            && let Some(region) = x11_region(
                rect.x(),
                rect.y(),
                rect.width(),
                rect.height(),
                monitor.scale_factor(),
            )
        {
            choices.push(monitor_choice(
                index,
                monitor.connector().as_deref(),
                monitor.model().as_deref(),
                region,
            ));
        }
    }
    include_desktop_option(choices)
}

fn include_desktop_option(mut choices: Vec<MonitorChoice>) -> Vec<MonitorChoice> {
    if choices.len() > 1 {
        choices.push(MonitorChoice {
            name: "Entire desktop (all monitors)".into(),
            details: "Includes everything visible on every monitor.".into(),
            target: X11Target::EntireDesktop,
        });
    }
    choices
}

const LAYOUT_CHANGED: &str = "The monitor layout changed. Choose a monitor again.";

fn invalidate_picker(active: &RefCell<Option<ActiveConfirmDialog>>, notice: &NoticeWidgets) {
    let dialog = active.borrow().as_ref().map(|entry| entry.dialog.clone());
    if let Some(dialog) = dialog {
        dialog.close();
        notice.show(NoticeSeverity::Warning, LAYOUT_CHANGED);
    }
}

struct ConfirmDialogSpec {
    body: String,
    confirm_label: &'static str,
    target: ConfirmTarget,
    return_focus: gtk::Button,
}

fn monitor_button(choice: &MonitorChoice) -> gtk::CheckButton {
    // gtk-rs gates AccessibleExtManual behind GTK 4.10. GtkBuilder can
    // set these properties on our minimum GTK 4.8, like the device rows.
    let xml = format!(
        r#"<interface>
            <object class="GtkCheckButton" id="option">
                <accessibility>
                    <property name="label">{}</property>
                    <property name="description">{}</property>
                </accessibility>
            </object>
        </interface>"#,
        glib::markup_escape_text(&choice.name),
        glib::markup_escape_text(&choice.details),
    );
    let row: gtk::CheckButton = gtk::Builder::from_string(&xml)
        .object("option")
        .expect("monitor radio button in builder template");
    let labels = gtk::Box::new(gtk::Orientation::Vertical, 2);
    labels.append(&heading(&choice.name));
    let details = wrapped_label(&choice.details);
    details.add_css_class("wd-secondary");
    details.add_css_class("wd-caption");
    details.add_css_class("wd-numeric");
    labels.append(&details);
    row.set_child(Some(&labels));
    row.add_css_class("wd-monitor");
    row
}

fn choose_x11_monitor(
    parent: &gtk::ApplicationWindow,
    active_confirm: &Rc<RefCell<Option<ActiveConfirmDialog>>>,
    restore_focus: Rc<dyn Fn()>,
    notice: &NoticeWidgets,
    spec: ConfirmDialogSpec,
    on_confirm: impl Fn(CaptureRequest) + 'static,
) {
    if active_confirm.borrow().is_some() {
        return;
    }
    let display = WidgetExt::display(parent);
    let choices = monitor_choices(&display);
    if choices.is_empty() {
        notice.show(
            NoticeSeverity::Warning,
            "No usable X11 monitor found. Check your display settings and try again.",
        );
        return;
    }

    let dialog = gtk::Window::builder()
        .transient_for(parent)
        .modal(true)
        .destroy_with_parent(true)
        .title("Choose a monitor")
        .accessible_role(gtk::AccessibleRole::Dialog)
        .default_width(440)
        .build();
    dialog.set_application(parent.application().as_ref());
    dialog.add_css_class("viewhop");

    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.set_margin_top(18);
    content.set_margin_bottom(18);
    content.set_margin_start(18);
    content.set_margin_end(18);

    let body = wrapped_label(&spec.body);
    content.append(&body);
    let cancel = gtk::Button::with_label("Cancel");
    let proceed = gtk::Button::with_label(spec.confirm_label);
    proceed.add_css_class("suggested-action");
    proceed.set_sensitive(false);

    let options = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let mut buttons = Vec::new();
    for choice in &choices {
        let row = monitor_button(choice);
        if choices.len() > 1 {
            row.set_property("accessible-role", gtk::AccessibleRole::Radio);
        }
        if let Some(first) = buttons.first() {
            row.set_group(Some(first));
        }
        options.append(&row);
        buttons.push(row);
    }
    let group: Vec<_> = buttons
        .iter()
        .map(glib::object::ObjectExt::downgrade)
        .collect();
    for row in &buttons {
        let action = proceed.downgrade();
        let group = group.clone();
        row.connect_toggled(move |_| {
            if let Some(action) = action.upgrade() {
                let any_active = group
                    .iter()
                    .filter_map(glib::WeakRef::upgrade)
                    .any(|button| button.is_active());
                action.set_sensitive(any_active);
            }
        });
    }
    if buttons.len() == 1 {
        buttons[0].set_active(true);
    }
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .min_content_height(84)
        .max_content_height(300)
        .propagate_natural_height(true)
        .vexpand(true)
        .child(&options)
        .build();
    content.append(&scroll);
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_halign(gtk::Align::End);
    actions.append(&cancel);
    actions.append(&proceed);
    content.append(&actions);
    dialog.set_child(Some(&content));

    *active_confirm.borrow_mut() = Some(ActiveConfirmDialog {
        dialog: dialog.clone(),
        target: spec.target,
    });
    let first = buttons[0].clone();
    {
        let dialog = dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        });
    }
    {
        let dialog = dialog.downgrade();
        let active = Rc::downgrade(active_confirm);
        let notice = notice.clone();
        proceed.connect_clicked(move |_| {
            let (Some(dialog), Some(active)) = (dialog.upgrade(), active.upgrade()) else {
                return;
            };
            if !active
                .borrow()
                .as_ref()
                .is_some_and(|entry| entry.dialog == dialog)
            {
                return;
            }
            let Some(index) = buttons.iter().position(gtk::CheckButton::is_active) else {
                return;
            };
            if monitor_choices(&display) != choices {
                invalidate_picker(&active, &notice);
                return;
            }
            dialog.close();
            on_confirm(CaptureRequest::AllowX11(choices[index].target));
        });
    }
    {
        let active = Rc::downgrade(active_confirm);
        let return_focus = spec.return_focus.downgrade();
        dialog.connect_close_request(move |closing| {
            if let Some(active) = active.upgrade()
                && active
                    .borrow()
                    .as_ref()
                    .is_some_and(|entry| entry.dialog == *closing)
            {
                active.borrow_mut().take();
                let return_focus = return_focus.clone();
                let restore_focus = restore_focus.clone();
                glib::idle_add_local_once(move || {
                    if let Some(button) = return_focus.upgrade()
                        && button.is_mapped()
                        && button.is_sensitive()
                        && button.grab_focus()
                    {
                        return;
                    }
                    restore_focus();
                });
            }
            glib::Propagation::Proceed
        });
    }
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(move |controller, key, _, _| {
        if key == gtk::gdk::Key::Escape
            && let Some(dialog) = controller.widget().and_downcast::<gtk::Window>()
        {
            dialog.close();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    dialog.add_controller(keys);
    dialog.present();
    first.grab_focus();
    dialog.set_focus_visible(true);
}

fn focus_needs_restore(window: &gtk::ApplicationWindow) -> bool {
    match gtk::prelude::GtkWindowExt::focus(window) {
        None => true,
        Some(widget) => !widget.is_mapped() || !widget.is_sensitive(),
    }
}

pub fn build(
    application: &gtk::Application,
    commands: mpsc::Sender<AppCommand>,
    events: async_channel::Receiver<AppEvent>,
    dummy: bool,
) -> gtk::ApplicationWindow {
    let window = gtk::ApplicationWindow::builder()
        .application(application)
        .title(APP_NAME)
        .default_width(620)
        .default_height(540)
        .width_request(400)
        .height_request(380)
        .build();
    window.add_css_class("viewhop");

    let display = gtk::prelude::WidgetExt::display(&window);
    let stylesheet = gtk::CssProvider::new();
    stylesheet.load_from_data(include_str!("ui.css"));
    gtk::style_context_add_provider_for_display(
        &display,
        &stylesheet,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    {
        let display = display.clone();
        window.connect_destroy(move |_| {
            gtk::style_context_remove_provider_for_display(&display, &stylesheet);
        });
    }

    let header = gtk::HeaderBar::new();
    let header_title = single_line_label(APP_NAME);
    header_title.add_css_class("title");
    header.set_title_widget(Some(&header_title));
    if dummy {
        let badge = single_line_label("Demo mode");
        badge.add_css_class("wd-badge");
        badge.set_valign(gtk::Align::Center);
        badge.set_tooltip_text(Some(
            "Devices and connections are simulated. Local capture uses test video.",
        ));
        header.pack_start(&badge);
    }
    window.set_titlebar(Some(&header));

    let root = gtk::Box::new(gtk::Orientation::Vertical, 16);
    root.set_margin_top(16);
    root.set_margin_bottom(20);
    root.set_margin_start(16);
    root.set_margin_end(16);

    let clamp = gtk::Box::new(gtk::Orientation::Vertical, 0);
    clamp.set_layout_manager(Some(ClampLayout::new(CONTENT_MAX_WIDTH)));
    clamp.append(&root);

    let page = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&clamp)
        .build();
    window.set_child(Some(&page));

    // Platform prerequisite notice (e.g. missing Wayland ScreenCast Portal or X11 monitor selection).
    let prereq_box = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    prereq_box.add_css_class("wd-notice");
    prereq_box.set_visible(false);
    let prereq_icon = gtk::Image::from_icon_name("dialog-information-symbolic");
    prereq_icon.set_pixel_size(16);
    prereq_icon.set_valign(gtk::Align::Start);
    prereq_icon.set_margin_top(2);
    prereq_box.append(&prereq_icon);
    let prereq_text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    prereq_text.set_hexpand(true);
    let prereq_title = heading("");
    let prereq_body = wrapped_label("");
    prereq_body.add_css_class("wd-secondary");
    prereq_body.add_css_class("wd-caption");
    prereq_text.append(&prereq_title);
    prereq_text.append(&prereq_body);
    prereq_box.append(&prereq_text);
    root.append(&prereq_box);

    // Inline dismissible warning / error notice.
    let notice_box = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    notice_box.add_css_class("wd-notice");
    notice_box.set_visible(false);
    let notice_icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
    notice_icon.set_pixel_size(16);
    notice_icon.set_valign(gtk::Align::Start);
    notice_icon.set_margin_top(2);
    notice_box.append(&notice_icon);
    let notice_label = wrapped_label("");
    notice_label.set_hexpand(true);
    notice_label.set_selectable(true);
    notice_label.set_valign(gtk::Align::Center);
    notice_box.append(&notice_label);
    let dismiss = accessible_icon_button("window-close-symbolic", "Dismiss message");
    dismiss.set_tooltip_text(Some("Dismiss message"));
    dismiss.set_valign(gtk::Align::Start);
    dismiss.add_css_class("flat");
    dismiss.add_css_class("wd-dismiss");
    notice_box.append(&dismiss);
    let notice = NoticeWidgets {
        container: notice_box.clone(),
        icon: notice_icon,
        label: notice_label,
        severity: Rc::new(Cell::new(None)),
    };
    root.append(&notice_box);

    // Active session / error surface (one stable area at the top).
    let session = gtk::Box::new(gtk::Orientation::Vertical, 8);
    session.add_css_class("wd-surface");
    session.add_css_class("wd-session-active");
    session.set_visible(false);

    let session_header = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    session_header.set_layout_manager(Some(ResponsiveRow::new(SESSION_ROW_MIN_LEAD)));

    let session_lead = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let session_spinner = gtk::Spinner::new();
    session_spinner.set_valign(gtk::Align::Center);
    session_spinner.set_visible(false);
    session_lead.append(&session_spinner);
    let session_icon = gtk::Image::from_icon_name("video-display-symbolic");
    session_icon.set_pixel_size(20);
    session_icon.set_valign(gtk::Align::Center);
    session_lead.append(&session_icon);
    let (status, disconnect) = build_session_header_widgets();
    status.set_hexpand(true);
    status.set_valign(gtk::Align::Center);
    session_lead.append(&status);

    disconnect.set_valign(gtk::Align::Center);
    session_header.append(&session_lead);
    session_header.append(&disconnect);
    session.append(&session_header);

    let session_help = wrapped_label("");
    session_help.set_selectable(true);
    session.append(&session_help);

    let session_recovery_hint =
        wrapped_label("Search for devices below to try again, or reset the connection.");
    session_recovery_hint.add_css_class("wd-secondary");
    session_recovery_hint.add_css_class("wd-caption");
    session_recovery_hint.set_visible(false);
    session.append(&session_recovery_hint);

    let stream_details = wrapped_label("");
    stream_details.add_css_class("wd-numeric");
    stream_details.add_css_class("wd-heading");
    stream_details.set_selectable(true);
    stream_details.set_visible(false);
    session.append(&stream_details);

    let stream_pref_note = wrapped_label("");
    stream_pref_note.add_css_class("wd-secondary");
    stream_pref_note.add_css_class("wd-caption");
    stream_pref_note.set_visible(false);
    session.append(&stream_pref_note);

    root.append(&session);

    // Local capture test summary (distinct from broadcasting; stays reachable when tools collapsed).
    let capture_summary = gtk::Box::new(gtk::Orientation::Vertical, 6);
    capture_summary.add_css_class("wd-surface-compact");
    capture_summary.set_visible(false);
    let capture_header = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    capture_header.set_layout_manager(Some(ResponsiveRow::new(SETTING_ROW_MIN_LEAD)));
    let capture_lead = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let capture_icon = gtk::Image::from_icon_name("camera-video-symbolic");
    capture_icon.set_pixel_size(18);
    capture_icon.set_valign(gtk::Align::Center);
    capture_lead.append(&capture_icon);
    let capture_title = heading("Local capture test · Not broadcasting");
    capture_title.set_valign(gtk::Align::Center);
    capture_lead.append(&capture_title);
    let stop_capture = gtk::Button::with_label("Stop capture");
    stop_capture.set_valign(gtk::Align::Center);
    capture_header.append(&capture_lead);
    capture_header.append(&stop_capture);
    capture_summary.append(&capture_header);
    let capture_status = wrapped_label("No local capture test running.");
    capture_status.add_css_class("wd-secondary");
    capture_status.add_css_class("wd-caption");
    capture_summary.append(&capture_status);
    root.append(&capture_summary);

    // Primary discovery section (no nested outer card).
    let devices_section = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let device_header = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    device_header.set_layout_manager(Some(ResponsiveRow::new(SETTING_ROW_MIN_LEAD)));

    let (devices_title, list) = build_labelled_list("Nearby displays");
    let device_header_text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let device_summary = wrapped_label(&format_device_summary(0, 0, false, dummy));
    device_summary.add_css_class("wd-secondary");
    device_summary.add_css_class("wd-caption");
    device_header_text.append(&devices_title);
    device_header_text.append(&device_summary);

    let search_controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    search_controls.set_valign(gtk::Align::Center);
    let search_spinner = gtk::Spinner::new();
    search_spinner.set_valign(gtk::Align::Center);
    search_spinner.set_visible(false);
    let scan = gtk::Button::with_label("Search for devices");
    scan.add_css_class("suggested-action");
    scan.set_tooltip_text(Some(
        "Search for nearby Wi-Fi Direct displays for up to two minutes (Ctrl+R).",
    ));
    let stop_scan = gtk::Button::with_label("Stop search");
    stop_scan.set_tooltip_text(Some("Stop searching for nearby displays (Escape)."));
    stop_scan.set_visible(false);
    search_controls.append(&search_spinner);
    search_controls.append(&scan);
    search_controls.append(&stop_scan);

    device_header.append(&device_header_text);
    device_header.append(&search_controls);
    devices_section.append(&device_header);

    list.set_selection_mode(gtk::SelectionMode::None);
    list.add_css_class("wd-list");

    let empty = gtk::Box::new(gtk::Orientation::Vertical, 6);
    empty.add_css_class("wd-empty");
    let (init_icon, init_title, init_help) = empty_state_copy(EmptyReason::Initial, dummy);
    let empty_icon = gtk::Image::from_icon_name(init_icon);
    empty_icon.set_pixel_size(28);
    empty_icon.add_css_class("wd-secondary");
    empty.append(&empty_icon);
    let empty_title = heading(init_title);
    empty_title.set_xalign(0.5);
    empty.append(&empty_title);
    let empty_help = wrapped_label(init_help);
    empty_help.set_xalign(0.5);
    empty_help.set_justify(gtk::Justification::Center);
    empty_help.add_css_class("wd-secondary");
    empty_help.add_css_class("wd-caption");
    empty.append(&empty_help);
    list.set_placeholder(Some(&empty));
    devices_section.append(&list);
    root.append(&devices_section);

    // Preferred resolution row (compact framed control, responsive on narrow screens).
    let quality = gtk::Box::new(gtk::Orientation::Vertical, 0);
    quality.add_css_class("wd-surface-compact");
    let resolution_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    resolution_row.set_layout_manager(Some(ResponsiveRow::new(SETTING_ROW_MIN_LEAD)));

    let resolution_text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let resolution_label = heading("_Preferred resolution");
    resolution_label.set_use_underline(true);
    let resolution_help = wrapped_label(
        "Only video will be shared. Actual quality adapts to your screen, encoder, and TV.",
    );
    resolution_help.add_css_class("wd-secondary");
    resolution_help.add_css_class("wd-caption");
    resolution_text.append(&resolution_label);
    resolution_text.append(&resolution_help);

    let resolution = gtk::DropDown::from_strings(&[]);
    resolution_label.set_mnemonic_widget(Some(&resolution));
    resolution.set_valign(gtk::Align::Center);
    resolution.set_tooltip_text(Some(
        "Choose before connecting. The selected screen, encoder, and TV may require a lower mode. 60 fps requires support from all three.",
    ));
    let resolution_modes = Rc::new(RefCell::new(Vec::new()));
    refresh_modes(&display, &resolution, &resolution_modes);
    // GDK objects stay on the GTK thread. Pixel geometry is verified again using
    // the authorized capture stream before any mode is offered to the TV.
    let initial_session =
        DesktopEnvironment::detect(Some(display_session_hint(&display))).session_type;
    let ui_state = Rc::new(RefCell::new(UiState {
        x11_confirmation: initial_x11_confirmation(initial_session, dummy),
        ..UiState::default()
    }));
    let active_confirm: Rc<RefCell<Option<ActiveConfirmDialog>>> = Rc::new(RefCell::new(None));
    let monitors = display.monitors();
    let layout_changed = {
        let active = Rc::downgrade(&active_confirm);
        let notice = notice.clone();
        let state = Rc::downgrade(&ui_state);
        let commands = commands.downgrade();
        move || {
            if let Some(active) = active.upgrade() {
                invalidate_picker(&active, &notice);
            }
            // A rearrangement can reuse the same coordinates for another
            // monitor even when ximagesrc still reports the requested size.
            if let (Some(state), Some(commands)) = (state.upgrade(), commands.upgrade()) {
                let mut state = state.borrow_mut();
                if matches!(
                    state.capture_backend,
                    Some(CaptureKind::X11(X11Target::Monitor(_)))
                ) && !state.stopping_changed_monitor
                {
                    state.stopping_changed_monitor = true;
                    notice.show(NoticeSeverity::Warning, LAYOUT_CHANGED);
                    glib::MainContext::default().spawn_local(async move {
                        let _ = commands.send(AppCommand::StopCapture).await;
                    });
                }
            }
        }
    };
    let watch_monitor = {
        let layout_changed = layout_changed.clone();
        let display = display.clone();
        let dropdown = resolution.clone();
        let modes = resolution_modes.clone();
        move |monitor: gtk::gdk::Monitor| {
            let display = display.clone();
            let dropdown = dropdown.clone();
            let modes = modes.clone();
            let layout_changed = layout_changed.clone();
            monitor.connect_notify_local(None, move |_, property| {
                if matches!(
                    property.name(),
                    "geometry" | "scale-factor" | "valid" | "connector" | "model"
                ) {
                    layout_changed();
                }
                refresh_modes(&display, &dropdown, &modes);
            });
        }
    };
    for i in 0..monitors.n_items() {
        if let Some(monitor) = monitors
            .item(i)
            .and_then(|m| m.downcast::<gtk::gdk::Monitor>().ok())
        {
            watch_monitor(monitor);
        }
    }
    {
        let display = display.clone();
        let dropdown = resolution.clone();
        let modes = resolution_modes.clone();
        monitors.connect_items_changed(move |monitors, position, _, added| {
            layout_changed();
            for i in position..position + added {
                if let Some(monitor) = monitors
                    .item(i)
                    .and_then(|m| m.downcast::<gtk::gdk::Monitor>().ok())
                {
                    watch_monitor(monitor);
                }
            }
            refresh_modes(&display, &dropdown, &modes);
        });
    }
    resolution_row.append(&resolution_text);
    resolution_row.append(&resolution);
    quality.append(&resolution_row);
    root.append(&quality);

    // Progressive disclosure: Tools & diagnostics (collapsed by default).
    let tools = gtk::Box::new(gtk::Orientation::Vertical, 14);
    tools.add_css_class("wd-tools-body");

    let capture_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    capture_row.set_layout_manager(Some(ResponsiveRow::new(SETTING_ROW_MIN_LEAD)));
    let capture_row_text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    capture_row_text.append(&heading("Local capture test"));
    let capture_help =
        wrapped_label("Check screen capture without a TV. No preview or recording is created.");
    capture_help.add_css_class("wd-secondary");
    capture_help.add_css_class("wd-caption");
    capture_row_text.append(&capture_help);
    let capture = gtk::Button::with_label("Test local capture");
    capture.set_valign(gtk::Align::Center);
    capture_row.append(&capture_row_text);
    capture_row.append(&capture);
    tools.append(&capture_row);

    tools.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

    let stats_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
    stats_box.append(&heading("Session statistics"));
    let stats_grid = gtk::Grid::new();
    stats_grid.set_column_spacing(16);
    stats_grid.set_row_spacing(4);

    let add_stat_row = |row: i32, key: &str, initial: &str| -> (gtk::Label, gtk::Label) {
        let key_label = wrapped_label(key);
        key_label.add_css_class("wd-secondary");
        key_label.add_css_class("wd-caption");
        let value_label = wrapped_label(initial);
        value_label.add_css_class("wd-caption");
        value_label.add_css_class("wd-numeric");
        value_label.set_selectable(true);
        value_label.set_hexpand(true);
        stats_grid.attach(&key_label, 0, row, 1, 1);
        stats_grid.attach(&value_label, 1, row, 1, 1);
        (key_label, value_label)
    };
    let (_, frames_value) = add_stat_row(0, "Frames consumed", "0");
    let (_, packets_value) = add_stat_row(1, "RTP packets sent", "0");
    let (_, encoding_value) = add_stat_row(2, "Video stream", "No negotiated video stream.");
    let (video_stats_key, video_stats_value) = add_stat_row(3, "Encoding", "");
    video_stats_key.set_visible(false);
    video_stats_value.set_visible(false);
    stats_box.append(&stats_grid);
    tools.append(&stats_box);

    tools.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

    let (diagnostic_title, text) = build_labelled_text_view("System diagnostics");
    let diagnostic_header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    diagnostic_title.set_hexpand(true);
    diagnostic_title.set_valign(gtk::Align::Center);
    diagnostic_header.append(&diagnostic_title);
    let copy_diagnostics = accessible_button("Copy", "Copy system diagnostics");
    copy_diagnostics.set_tooltip_text(Some("Copy system diagnostics to the clipboard."));
    copy_diagnostics.set_sensitive(false);
    let diagnostic_button = gtk::Button::with_label("Refresh diagnostics");
    diagnostic_header.append(&copy_diagnostics);
    diagnostic_header.append(&diagnostic_button);
    tools.append(&diagnostic_header);

    text.buffer().set_text("Collecting capabilities…");
    let diagnostic_scroll = gtk::ScrolledWindow::builder()
        .child(&text)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .min_content_height(160)
        .has_frame(true)
        .build();
    diagnostic_scroll.add_css_class("wd-diagnostics-view");
    tools.append(&diagnostic_scroll);

    if dummy {
        tools.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let demo_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        demo_row.set_layout_manager(Some(ResponsiveRow::new(SETTING_ROW_MIN_LEAD)));
        let demo_text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        demo_text.append(&heading("Demo error state"));
        let demo_help = wrapped_label("Trigger a simulated error to inspect recovery controls.");
        demo_help.add_css_class("wd-secondary");
        demo_help.add_css_class("wd-caption");
        demo_text.append(&demo_help);
        let error = gtk::Button::with_label("Simulate error");
        error.set_valign(gtk::Align::Center);
        demo_row.append(&demo_text);
        demo_row.append(&error);
        tools.append(&demo_row);

        let commands = commands.clone();
        let notice = notice.clone();
        error.connect_clicked(move |_| send_command(&commands, AppCommand::SimulateError, &notice));
    }

    let diagnostics = gtk::Expander::builder()
        .label("Tools & diagnostics")
        .child(&tools)
        .build();
    diagnostics.add_css_class("wd-tools");
    root.append(&diagnostics);

    // Copy diagnostics button handler with brief confirmation.
    {
        let text = text.clone();
        let display = display.clone();
        let copy_button = copy_diagnostics.clone();
        let copy_generation = Rc::new(Cell::new(0u64));
        copy_diagnostics.connect_clicked(move |_| {
            let buffer = text.buffer();
            let content = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
            display.clipboard().set_text(content.as_str());
            let next = copy_generation.get().wrapping_add(1);
            copy_generation.set(next);
            copy_button.set_label("Copied");
            let copy_button = copy_button.clone();
            let copy_generation = copy_generation.clone();
            glib::timeout_add_local_once(Duration::from_millis(1800), move || {
                if copy_generation.get() == next {
                    copy_button.set_label("Copy");
                }
            });
        });
    }

    let rows: Rc<RefCell<HashMap<DeviceId, DeviceRow>>> = Rc::new(RefCell::new(HashMap::new()));

    if ui_state.borrow().x11_confirmation == X11Confirmation::Unconfirmed {
        prereq_title.set_text("Checking ScreenCast Portal…");
        prereq_body.set_text("Sharing and local capture will be available after this check.");
        prereq_box.add_css_class("wd-notice-info");
        prereq_box.set_visible(true);
        capture.set_sensitive(false);
    }

    let restore_focus: Rc<dyn Fn()> = {
        let session = session.clone();
        let disconnect = disconnect.clone();
        let capture_summary = capture_summary.clone();
        let stop_capture = stop_capture.clone();
        let stop_scan = stop_scan.clone();
        let scan = scan.clone();
        let diagnostics = diagnostics.clone();
        let capture = capture.clone();
        Rc::new(move || {
            if session.is_visible() && disconnect.is_mapped() && disconnect.is_sensitive() {
                disconnect.grab_focus();
            } else if capture_summary.is_visible()
                && stop_capture.is_mapped()
                && stop_capture.is_sensitive()
            {
                stop_capture.grab_focus();
            } else if stop_scan.is_mapped() && stop_scan.is_sensitive() {
                stop_scan.grab_focus();
            } else if scan.is_mapped() && scan.is_sensitive() {
                scan.grab_focus();
            } else if diagnostics.is_expanded() && capture.is_mapped() && capture.is_sensitive() {
                capture.grab_focus();
            }
        })
    };

    {
        let notice = notice.clone();
        let restore_focus = restore_focus.clone();
        let window = window.downgrade();
        dismiss.connect_clicked(move |_| {
            notice.clear();
            if window.upgrade().as_ref().is_some_and(focus_needs_restore) {
                restore_focus();
            }
        });
    }

    // Search / Stop search / Disconnect / Capture button handlers.
    {
        let commands = commands.clone();
        let notice = notice.clone();
        let ui_state = ui_state.clone();
        scan.connect_clicked(move |_| {
            notice.clear();
            {
                let mut state = ui_state.borrow_mut();
                state.user_stopped_search = false;
                state.found_during_search = false;
                state.empty_reason = Some(EmptyReason::Searching);
            }
            send_command(&commands, AppCommand::RefreshDevices, &notice);
        });
    }
    {
        let commands = commands.clone();
        let notice = notice.clone();
        let ui_state = ui_state.clone();
        stop_scan.connect_clicked(move |_| {
            notice.clear();
            ui_state.borrow_mut().user_stopped_search = true;
            send_command(&commands, AppCommand::StopDiscovery, &notice);
        });
    }
    {
        let commands = commands.clone();
        let notice = notice.clone();
        disconnect.connect_clicked(move |_| {
            notice.clear();
            send_command(&commands, AppCommand::Disconnect, &notice);
        });
    }
    {
        let commands = commands.clone();
        let notice = notice.clone();
        let ui_state = ui_state.clone();
        let active_confirm = active_confirm.clone();
        let restore_focus = restore_focus.clone();
        let window = window.clone();
        capture.connect_clicked(move |button| {
            if !button.is_sensitive() {
                return;
            }
            notice.clear();
            let commands = commands.clone();
            let feedback = notice.clone();
            let start = move |request| {
                send_command(&commands, AppCommand::StartCapture(request), &feedback)
            };
            let confirmation = ui_state.borrow().x11_confirmation;
            match confirmation {
                X11Confirmation::Unconfirmed => {}
                X11Confirmation::None => start(CaptureRequest::PortalOnly),
                X11Confirmation::Fallback => choose_x11_monitor(
                    &window,
                    &active_confirm,
                    restore_focus.clone(),
                    &notice,
                    ConfirmDialogSpec {
                        body: "This local test won’t send video to a TV or save a recording."
                            .into(),
                        confirm_label: "Start capture",
                        target: ConfirmTarget::LocalCapture,
                        return_focus: button.clone(),
                    },
                    start,
                ),
            }
        });
    }
    {
        let commands = commands.clone();
        let notice = notice.clone();
        stop_capture.connect_clicked(move |_| {
            notice.clear();
            send_command(&commands, AppCommand::StopCapture, &notice);
        });
    }
    {
        let commands = commands.clone();
        let notice = notice.clone();
        diagnostic_button.connect_clicked(move |_| {
            send_command(&commands, AppCommand::RunDiagnostics, &notice);
        });
    }

    // Window-level keyboard shortcuts (Ctrl+R/F5 to search, Escape to stop search or dismiss notice, Ctrl+W/Ctrl+Q to close).
    let shortcuts = gtk::ShortcutController::new();
    shortcuts.set_scope(gtk::ShortcutScope::Local);
    {
        let scan = scan.clone();
        shortcuts.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("<Control>r|F5"),
            Some(gtk::CallbackAction::new(move |_, _| {
                if scan.is_mapped() && scan.is_sensitive() {
                    scan.emit_clicked();
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            })),
        ));
    }
    {
        let stop_scan = stop_scan.clone();
        let notice = notice.clone();
        let restore_focus = restore_focus.clone();
        shortcuts.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("Escape"),
            Some(gtk::CallbackAction::new(move |_, _| {
                if stop_scan.is_mapped() && stop_scan.is_sensitive() {
                    stop_scan.emit_clicked();
                    glib::Propagation::Stop
                } else if notice.is_visible() {
                    notice.clear();
                    restore_focus();
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            })),
        ));
    }
    {
        let window_ref = window.clone();
        shortcuts.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("<Control>w|<Control>q"),
            Some(gtk::CallbackAction::new(move |_, _| {
                window_ref.close();
                glib::Propagation::Stop
            })),
        ));
    }
    window.add_controller(shortcuts);

    let closing = Rc::new(Cell::new(false));
    {
        let commands = commands.clone();
        let closing = closing.clone();
        let application = application.clone();
        let active = active_confirm.clone();
        window.connect_close_request(move |window| {
            if !closing.replace(true) {
                window.set_sensitive(false);
                let picker = active.borrow_mut().take();
                if let Some(entry) = picker {
                    entry.dialog.close();
                }
                let commands = commands.clone();
                let application = application.clone();
                glib::MainContext::default().spawn_local(async move {
                    if commands.send(AppCommand::Shutdown).await.is_err() {
                        application.quit();
                    }
                });
            }
            glib::Propagation::Stop
        });
    }

    // Unified UI projection from UiState + rows so every state derives consistently.
    let sync = {
        let window = window.clone();
        let ui_state = ui_state.clone();
        let rows = rows.clone();
        let active_confirm = active_confirm.clone();
        let devices_section = devices_section.clone();
        let quality = quality.clone();
        let session = session.clone();
        let session_spinner = session_spinner.clone();
        let session_icon = session_icon.clone();
        let status = status.clone();
        let session_help = session_help.clone();
        let session_recovery_hint = session_recovery_hint.clone();
        let stream_details = stream_details.clone();
        let stream_pref_note = stream_pref_note.clone();
        let disconnect = disconnect.clone();
        let resolution = resolution.clone();
        let scan = scan.clone();
        let stop_scan = stop_scan.clone();
        let search_spinner = search_spinner.clone();
        let device_summary = device_summary.clone();
        let empty_icon = empty_icon.clone();
        let empty_title = empty_title.clone();
        let empty_help = empty_help.clone();
        let capture = capture.clone();
        let capture_summary = capture_summary.clone();
        let capture_status = capture_status.clone();
        let restore_focus = restore_focus.clone();
        move || {
            let state = ui_state.borrow();
            let app = &state.app;
            let capture_checked = state.x11_confirmation != X11Confirmation::Unconfirmed;
            let connect_allowed =
                matches!(app.session, SessionState::Idle | SessionState::Discovering);
            let can_change_preference =
                connect_allowed || matches!(app.session, SessionState::Error(_));
            let live_session = !dummy
                && matches!(
                    app.session,
                    SessionState::DeviceSelected(_)
                        | SessionState::Connecting(_)
                        | SessionState::Negotiating(_)
                        | SessionState::Streaming { .. }
                        | SessionState::Paused(_)
                        | SessionState::Disconnecting
                );
            let session_active = !matches!(
                app.session,
                SessionState::Idle | SessionState::Discovering | SessionState::Error(_)
            );
            let session_visible =
                !matches!(app.session, SessionState::Idle | SessionState::Discovering);

            devices_section.set_visible(!session_active);
            quality.set_visible(!session_active);
            session.set_visible(session_visible);

            let is_error = matches!(app.session, SessionState::Error(_));
            if is_error {
                session.remove_css_class("wd-session-active");
                session.add_css_class("wd-session-error");
            } else {
                session.remove_css_class("wd-session-error");
                session.add_css_class("wd-session-active");
            }

            let device_id = match &app.session {
                SessionState::DeviceSelected(id)
                | SessionState::Connecting(id)
                | SessionState::Negotiating(id)
                | SessionState::Paused(id)
                | SessionState::Streaming { device: id, .. } => Some(id),
                _ => None,
            };
            let device_name = device_id
                .and_then(|id| state.device_names.get(id))
                .map(String::as_str)
                .unwrap_or("Wireless display");

            status.set_text(&session_headline(&app.session, device_name));
            let mut description = session_description(&app.session, dummy);
            if live_session
                && matches!(
                    app.session,
                    SessionState::Streaming { .. } | SessionState::Paused(_)
                )
                && let Some(CaptureKind::X11(target)) = state.capture_backend
            {
                match target {
                    X11Target::EntireDesktop => {
                        description.push_str(" All X11 monitors are included.")
                    }
                    X11Target::Monitor(region) => {
                        use std::fmt::Write;
                        let (width, height) = region.pixels();
                        let (x, y, _, _) = region.inclusive_bounds();
                        let _ = write!(
                            description,
                            " X11 monitor {width} × {height} px at ({x}, {y})."
                        );
                    }
                }
            }
            session_help.set_text(&description);
            session_recovery_hint.set_visible(is_error);

            let pending = matches!(
                app.session,
                SessionState::DeviceSelected(_)
                    | SessionState::Connecting(_)
                    | SessionState::Negotiating(_)
                    | SessionState::Disconnecting
            );
            session_spinner.set_spinning(pending);
            session_spinner.set_visible(pending);
            session_icon.set_visible(!pending && session_visible);
            session_icon.set_icon_name(Some(match &app.session {
                SessionState::Error(_) => "dialog-error-symbolic",
                SessionState::Paused(_) => "media-playback-pause-symbolic",
                _ => "video-display-symbolic",
            }));

            disconnect.set_sensitive(!matches!(app.session, SessionState::Disconnecting));
            let action_label = match &app.session {
                SessionState::DeviceSelected(_)
                | SessionState::Connecting(_)
                | SessionState::Negotiating(_) => "Cancel connection",
                SessionState::Streaming {
                    simulated: true, ..
                } => "Disconnect",
                SessionState::Error(_) => "Reset connection",
                SessionState::Disconnecting => "Stopping…",
                _ => "Stop sharing",
            };
            disconnect.set_label(action_label);

            if matches!(
                app.session,
                SessionState::Streaming {
                    simulated: false,
                    ..
                } | SessionState::Paused(_)
            ) {
                disconnect.add_css_class("destructive-action");
            } else {
                disconnect.remove_css_class("destructive-action");
            }

            let show_stream = matches!(
                app.session,
                SessionState::Streaming { .. } | SessionState::Paused(_)
            );
            if show_stream && let Some(info) = state.negotiated.as_ref() {
                let paused = matches!(app.session, SessionState::Paused(_));
                stream_details.set_text(&format_stream_summary(info, paused));
                stream_details.set_visible(true);
                if let Some(diff) =
                    format_preference_difference(state.requested_mode, info.video.mode)
                {
                    stream_pref_note.set_text(&diff);
                    stream_pref_note.set_visible(true);
                } else {
                    stream_pref_note.set_visible(false);
                }
            } else {
                stream_details.set_visible(false);
                stream_pref_note.set_visible(false);
            }

            resolution.set_sensitive(can_change_preference);

            let row_map = rows.borrow();
            let total_rows = row_map.len();
            let available_rows = row_map.values().filter(|row| row.eligible).count();

            scan.set_sensitive(can_change_preference);
            scan.set_visible(!app.discovering);
            // Keep at most one emphasized affirmative action visible at any time.
            if total_rows == 0 && !app.discovering && !is_error {
                scan.add_css_class("suggested-action");
            } else {
                scan.remove_css_class("suggested-action");
            }
            stop_scan.set_visible(app.discovering);
            search_spinner.set_spinning(app.discovering);
            search_spinner.set_visible(app.discovering);

            device_summary.set_text(&format_device_summary(
                total_rows,
                available_rows,
                app.discovering,
                dummy,
            ));

            let (icon_name, title_text, help_text) =
                empty_state_copy(state.current_empty_reason(), dummy);
            empty_icon.set_icon_name(Some(icon_name));
            empty_title.set_text(title_text);
            empty_help.set_text(help_text);

            capture.set_sensitive(
                capture_checked && app.capture == CaptureState::Stopped && !live_session,
            );
            capture_summary.set_visible(app.capture != CaptureState::Stopped && !live_session);
            capture_status.set_text(capture_status_text(
                &app.capture,
                state.capture_backend,
                live_session,
                dummy,
            ));

            for row in row_map.values() {
                row.connect
                    .set_sensitive(capture_checked && connect_allowed && row.eligible);
            }
            let stale_confirm = active_confirm.borrow().as_ref().and_then(|entry| {
                let stale = state.x11_confirmation != X11Confirmation::Fallback
                    || match &entry.target {
                        ConfirmTarget::Device(id) => {
                            !connect_allowed || !row_map.get(id).is_some_and(|row| row.eligible)
                        }
                        ConfirmTarget::LocalCapture => {
                            app.capture != CaptureState::Stopped || live_session
                        }
                    };
                stale.then(|| entry.dialog.clone())
            });
            drop(row_map);
            drop(state);
            if let Some(dialog) = stale_confirm {
                dialog.close();
            }
            if focus_needs_restore(&window) {
                restore_focus();
            }
        }
    };

    let application = application.clone();
    let window_for_events = window.clone();
    glib::MainContext::default().spawn_local(async move {
        while let Ok(event) = events.recv().await {
            match event {
                AppEvent::StateChanged(next_state) => {
                    {
                        let mut state = ui_state.borrow_mut();
                        let was_active_or_error = !matches!(
                            state.app.session,
                            SessionState::Idle | SessionState::Discovering
                        );
                        if matches!(next_state.session, SessionState::Idle)
                            && was_active_or_error
                            && !next_state.discovering
                        {
                            state.empty_reason = Some(EmptyReason::Initial);
                            state.negotiated = None;
                            state.requested_mode = None;
                        }
                        if let SessionState::Error(ref message) = next_state.session {
                            state.negotiated = None;
                            notice.clear_for_session_error(message);
                        }
                        if next_state.capture == CaptureState::Stopped {
                            state.capture_backend = None;
                        }
                        state.app = next_state;
                    }
                    sync();
                }
                AppEvent::DiscoveryStarted => {
                    {
                        let mut state = ui_state.borrow_mut();
                        state.device_names.clear();
                        state.found_during_search = false;
                        state.user_stopped_search = false;
                        state.empty_reason = Some(EmptyReason::Searching);
                    }
                    sync();
                }
                AppEvent::DiscoveryStopped => {
                    {
                        let mut state = ui_state.borrow_mut();
                        state.empty_reason = Some(if state.user_stopped_search {
                            EmptyReason::UserStopped
                        } else if !state.found_during_search {
                            EmptyReason::CompletedEmpty
                        } else {
                            EmptyReason::Initial
                        });
                        state.user_stopped_search = false;
                    }
                    sync();
                }
                AppEvent::DeviceAdded(device) | AppEvent::DeviceUpdated(device) => {
                    let eligible = device.peer_type == PeerType::WirelessDisplayReceiver
                        && device.wfd.as_ref().is_some_and(|wfd| wfd.session_available);
                    let (kind_text, icon_name, muted_icon) =
                        device_description(device.peer_type, eligible);
                    let tooltip =
                        device_action_tooltip(&device.name, device.peer_type, eligible, dummy);
                    {
                        let mut state = ui_state.borrow_mut();
                        state
                            .device_names
                            .insert(device.id.clone(), device.name.clone());
                        state.found_during_search = true;
                        state.empty_reason = None;
                    }
                    let existing = rows.borrow().contains_key(&device.id);
                    if existing {
                        if let Some(row) = rows.borrow_mut().get_mut(&device.id) {
                            row.name.set_text(&device.name);
                            row.name.set_tooltip_text(Some(&device.name));
                            row.kind.set_text(kind_text);
                            row.icon.set_icon_name(Some(icon_name));
                            if muted_icon {
                                row.icon.add_css_class("wd-secondary");
                            } else {
                                row.icon.remove_css_class("wd-secondary");
                            }
                            row.eligible = eligible;
                            row.connect.set_tooltip_text(Some(&tooltip));
                        }
                        sync();
                        continue;
                    }

                    let (name, kind, connect) = build_device_row_widgets();
                    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                    content.set_layout_manager(Some(ResponsiveRow::new(DEVICE_ROW_MIN_LEAD)));
                    content.add_css_class("wd-device");

                    let lead = gtk::Box::new(gtk::Orientation::Horizontal, 12);
                    let icon = gtk::Image::from_icon_name(icon_name);
                    icon.set_pixel_size(22);
                    icon.set_valign(gtk::Align::Center);
                    if muted_icon {
                        icon.add_css_class("wd-secondary");
                    }
                    lead.append(&icon);

                    let description = gtk::Box::new(gtk::Orientation::Vertical, 2);
                    description.set_hexpand(true);
                    description.set_valign(gtk::Align::Center);
                    name.set_text(&device.name);
                    name.add_css_class("wd-row-title");
                    name.set_tooltip_text(Some(&device.name));
                    description.append(&name);
                    kind.set_text(kind_text);
                    kind.add_css_class("wd-secondary");
                    kind.add_css_class("wd-caption");
                    description.append(&kind);
                    lead.append(&description);
                    content.append(&lead);

                    connect.set_label(if dummy {
                        "Simulate connection"
                    } else {
                        "Share screen"
                    });
                    connect.set_valign(gtk::Align::Center);
                    connect.set_tooltip_text(Some(&tooltip));

                    let id = device.id.clone();
                    let commands = commands.clone();
                    let notice = notice.clone();
                    let resolution = resolution.clone();
                    let resolution_modes = resolution_modes.clone();
                    let ui_state_click = ui_state.clone();
                    let active_confirm_click = active_confirm.clone();
                    let restore_focus_click = restore_focus.clone();
                    let window_click = window_for_events.clone();
                    connect.connect_clicked(move |button| {
                        if !button.is_sensitive() {
                            return;
                        }
                        let mode = resolution_modes
                            .borrow()
                            .get(resolution.selected() as usize)
                            .copied()
                            .unwrap_or_default();
                        let confirmation = ui_state_click.borrow().x11_confirmation;
                        notice.clear();
                        let start = {
                            let commands = commands.clone();
                            let notice = notice.clone();
                            let state = ui_state_click.clone();
                            let id = id.clone();
                            move |request| {
                                state.borrow_mut().requested_mode = Some(mode);
                                tracing::info!(target: "viewhop::ui", requested_mode = ?mode,
                                    "Starting sharing with the selected video preference");
                                send_command(
                                    &commands,
                                    AppCommand::Connect(id.clone(), mode, request),
                                    &notice,
                                );
                            }
                        };
                        match confirmation {
                            X11Confirmation::Unconfirmed => {}
                            X11Confirmation::None => start(CaptureRequest::PortalOnly),
                            X11Confirmation::Fallback => {
                                let name = ui_state_click.borrow().device_names.get(&id).cloned();
                                let Some(name) = name else {
                                    return;
                                };
                                choose_x11_monitor(
                                    &window_click,
                                    &active_confirm_click,
                                    restore_focus_click.clone(),
                                    &notice,
                                    ConfirmDialogSpec {
                                        body: format!(
                                            "Share with {name}. Only video will be shared."
                                        ),
                                        confirm_label: "Share screen",
                                        target: ConfirmTarget::Device(id.clone()),
                                        return_focus: button.clone(),
                                    },
                                    start,
                                );
                            }
                        }
                    });
                    content.append(&connect);

                    let row = gtk::ListBoxRow::builder()
                        .child(&content)
                        .activatable(false)
                        .build();
                    list.append(&row);
                    rows.borrow_mut().insert(
                        device.id,
                        DeviceRow {
                            row,
                            icon,
                            name,
                            kind,
                            connect,
                            eligible,
                        },
                    );
                    sync();
                }
                AppEvent::DeviceRemoved(id) => {
                    if let Some(row) = rows.borrow_mut().remove(&id) {
                        list.remove(&row.row);
                    }
                    sync();
                }
                AppEvent::CaptureStarted(info) => {
                    ui_state.borrow_mut().capture_backend = Some(info.backend);
                    sync();
                }
                AppEvent::CaptureSourceSelected(info) => {
                    {
                        let mut state = ui_state.borrow_mut();
                        state.capture_backend = Some(info.backend);
                        state.stopping_changed_monitor = false;
                        state.negotiated = None;
                    }
                    frames_value.set_text("0");
                    packets_value.set_text("0");
                    encoding_value.set_text("No negotiated video stream.");
                    video_stats_key.set_visible(false);
                    video_stats_value.set_visible(false);
                    video_stats_value.set_text("");
                    sync();
                }
                AppEvent::StreamNegotiated(info) => {
                    encoding_value.set_text(&format!(
                        "H.264 {:?} · Encoder: {}",
                        info.video.profile, info.encoder
                    ));
                    ui_state.borrow_mut().negotiated = Some(info);
                    sync();
                }
                AppEvent::CaptureStopped => {
                    {
                        let mut state = ui_state.borrow_mut();
                        state.capture_backend = None;
                        state.negotiated = None;
                    }
                    video_stats_key.set_visible(false);
                    video_stats_value.set_visible(false);
                    video_stats_value.set_text("");
                    sync();
                }
                AppEvent::Media(MediaEvent::Frames(count)) => {
                    frames_value.set_text(&count.to_string());
                }
                AppEvent::Media(MediaEvent::VideoStatistics(statistics)) => {
                    let live_session = !dummy
                        && matches!(
                            ui_state.borrow().app.session,
                            SessionState::DeviceSelected(_)
                                | SessionState::Connecting(_)
                                | SessionState::Negotiating(_)
                                | SessionState::Streaming { .. }
                                | SessionState::Paused(_)
                        );
                    if live_session {
                        video_stats_value.set_text(&format!(
                            "{:.1} fps · {} local frames dropped",
                            statistics.encoded_fps, statistics.dropped_frames
                        ));
                        video_stats_key.set_visible(true);
                        video_stats_value.set_visible(true);
                    }
                }
                AppEvent::Media(MediaEvent::Packets(count)) => {
                    packets_value.set_text(&count.to_string());
                }
                AppEvent::Media(MediaEvent::Warning(message)) | AppEvent::Warning(message) => {
                    notice.show(NoticeSeverity::Warning, &message);
                }
                AppEvent::Media(MediaEvent::Error(message)) | AppEvent::Error(message) => {
                    let shown_in_session = matches!(
                        &ui_state.borrow().app.session,
                        SessionState::Error(current) if current == &message
                    );
                    if !shown_in_session {
                        notice.show(NoticeSeverity::Error, &message);
                    }
                }
                AppEvent::DiagnosticResult(caps) => {
                    text.buffer().set_text(&caps.to_string());
                    copy_diagnostics.set_sensitive(true);
                    ui_state.borrow_mut().x11_confirmation =
                        confirmation_from_capabilities(&caps, dummy);
                    if let Some(platform) = platform_notice(&caps, dummy) {
                        prereq_box.remove_css_class("wd-notice-info");
                        prereq_box.remove_css_class("wd-notice-warning");
                        prereq_box.remove_css_class("wd-notice-error");
                        let (class, icon_name) = match platform.severity {
                            NoticeSeverity::Info => {
                                ("wd-notice-info", "dialog-information-symbolic")
                            }
                            NoticeSeverity::Warning => {
                                ("wd-notice-warning", "dialog-warning-symbolic")
                            }
                            NoticeSeverity::Error => ("wd-notice-error", "dialog-error-symbolic"),
                        };
                        prereq_box.add_css_class(class);
                        prereq_icon.set_icon_name(Some(icon_name));
                        prereq_title.set_text(platform.title);
                        prereq_body.set_text(platform.body);
                        prereq_box.set_visible(true);
                    } else {
                        prereq_box.set_visible(false);
                    }
                    sync();
                }
                AppEvent::ShutdownComplete => {
                    tracing::info!(target: "viewhop::ui", "Cooperative shutdown complete");
                    application.quit();
                    return;
                }
                _ => {}
            }
        }
        tracing::error!(target: "viewhop::ui", "Backend event channel closed");
        application.quit();
    });

    window.present();
    window
}

#[cfg(test)]
mod tests {
    use super::*;
    use viewhop_core::protocol::wfd::video::H264Profile;
    use viewhop_core::protocol::wfd::video::VideoFormat;

    #[test]
    fn x11_scales_both_origins_and_extents_without_rebasing() {
        let region = x11_region(960, 150, 1280, 720, 2).unwrap();
        assert_eq!(region.inclusive_bounds(), (1920, 300, 4479, 1739));
        assert_eq!(region.pixels(), (2560, 1440));
        assert_eq!(
            x11_region(300, 1080, 1080, 1920, 1)
                .unwrap()
                .inclusive_bounds(),
            (300, 1080, 1379, 2999)
        );
        for (x, y, w, h, scale) in [
            (-2, 0, 800, 600, 1),
            (0, 0, 800, 600, 0),
            (0, 0, 800, 600, -1),
            (i32::MAX, 0, 100, 100, 2),
            (0, 0, 100, i32::MAX, 2),
            (0, 0, 1, 100, 1),
            (0, 0, 100, 0, 2),
        ] {
            assert_eq!(x11_region(x, y, w, h, scale), None);
        }
    }

    #[test]
    fn x11_options_identify_real_regions_and_only_offer_everything_explicitly() {
        assert!(include_desktop_option(vec![]).is_empty());
        let region = CaptureRegion::try_new(0, 0, 1920, 1080).unwrap();
        let first = monitor_choice(0, Some("DP-1"), Some("DP-1"), region);
        assert_eq!(first.name, "Monitor 1 · DP-1");
        assert_eq!(monitor_choice(0, None, Some(" "), region).name, "Monitor 1");
        let mut choices = include_desktop_option(vec![first]);
        assert_eq!(choices.len(), 1);
        let offset = CaptureRegion::try_new(1920, 32, 1280, 720).unwrap();
        choices.push(monitor_choice(1, Some("HDMI-1"), Some("Panel"), offset));
        let choices = include_desktop_option(choices);
        assert_eq!(choices[1].name, "Monitor 2 · HDMI-1 · Panel");
        assert_eq!(choices[1].details, "1280 × 720 px · Position (1920, 32)");
        assert_eq!(choices[1].target, X11Target::Monitor(offset));
        assert_eq!(choices[2].target, X11Target::EntireDesktop);
        assert_eq!(choices.len(), 3);
        let status = |target| {
            capture_status_text(
                &CaptureState::Running,
                Some(CaptureKind::X11(target)),
                false,
                false,
            )
        };
        assert!(status(choices[1].target).contains("selected X11 monitor"));
        assert!(status(choices[2].target).contains("entire X11 desktop"));
    }

    #[test]
    fn failed_portal_checks_never_offer_the_x11_picker() {
        let failed = SystemCapabilities {
            session_type: SessionType::X11,
            portal_probe_failed: true,
            ..Default::default()
        };
        assert_eq!(
            confirmation_from_capabilities(&failed, false),
            X11Confirmation::None
        );
        assert!(!is_x11_fallback(&failed, false));
        let x11_notice = platform_notice(&failed, false).unwrap();
        assert!(x11_notice.title.contains("Could not check"));
        assert!(x11_notice.body.contains("X11"));

        let wayland_failed = SystemCapabilities {
            session_type: SessionType::Wayland,
            portal_probe_failed: true,
            ..Default::default()
        };
        let wayland_notice = platform_notice(&wayland_failed, false).unwrap();
        assert!(wayland_notice.title.contains("Could not check"));
        assert!(!wayland_notice.body.contains("X11"));
    }

    #[test]
    fn streaming_copy_leads_with_receiver_and_never_claims_tv_visibility() {
        let id = DeviceId::try_new("tv").unwrap();
        let streaming = SessionState::Streaming {
            device: id,
            simulated: false,
        };
        assert_eq!(
            session_headline(&streaming, "Living Room TV"),
            "Sharing with Living Room TV"
        );
        let desc = session_description(&streaming, false);
        assert!(desc.contains("Audio is not shared"));
        assert!(!desc.to_lowercase().contains("visible on the tv"));
    }

    #[test]
    fn stream_summary_distinguishes_negotiated_from_preference() {
        let info = StreamingInfo {
            video: VideoFormat {
                mode: VideoMode::Hd,
                profile: H264Profile::High,
                level: 1,
                r2: false,
            },
            encoder: "x264enc".into(),
            bitrate_kbps: 4000,
            peer: "192.0.2.2".parse().unwrap(),
        };
        assert_eq!(
            format_stream_summary(&info, false),
            "Streaming at 1280 × 720 · 30 fps · 4.0 Mbit/s target"
        );
        assert_eq!(
            format_stream_summary(&info, true),
            "Paused at 1280 × 720 · 30 fps · 4.0 Mbit/s target"
        );
        assert!(
            format_preference_difference(Some(VideoMode::FullHd), VideoMode::Hd)
                .unwrap()
                .contains("1080p")
        );
        assert!(format_preference_difference(Some(VideoMode::Hd), VideoMode::Hd).is_none());
    }

    #[test]
    fn empty_state_only_reports_no_displays_after_completed_empty_search() {
        assert_ne!(
            empty_state_copy(EmptyReason::Initial, false).1,
            "No displays found"
        );
        assert_ne!(
            empty_state_copy(EmptyReason::Searching, false).1,
            "No displays found"
        );
        assert_ne!(
            empty_state_copy(EmptyReason::UserStopped, false).1,
            "No displays found"
        );
        assert_eq!(
            empty_state_copy(EmptyReason::CompletedEmpty, false).1,
            "No displays found"
        );
    }

    #[test]
    fn platform_notices_separate_wayland_missing_portal_and_x11_fallback() {
        let wayland_no_portal = SystemCapabilities {
            session_type: SessionType::Wayland,
            portal_available: false,
            p2p_interfaces: vec!["p2p0".into()],
            ..Default::default()
        };
        let notice = platform_notice(&wayland_no_portal, false).unwrap();
        assert_eq!(notice.severity, NoticeSeverity::Warning);
        assert!(notice.title.contains("ScreenCast Portal"));

        let x11_no_portal = SystemCapabilities {
            session_type: SessionType::X11,
            portal_available: false,
            p2p_interfaces: vec!["p2p0".into()],
            ..Default::default()
        };
        assert!(is_x11_fallback(&x11_no_portal, false));
        assert!(!is_x11_fallback(&x11_no_portal, true));
        assert!(platform_notice(&x11_no_portal, true).is_none());
        let x11_notice = platform_notice(&x11_no_portal, false).unwrap();
        assert!(x11_notice.title.contains("X11"));

        let x11_no_p2p = SystemCapabilities {
            session_type: SessionType::X11,
            portal_available: false,
            p2p_interfaces: Vec::new(),
            ..Default::default()
        };
        assert!(is_x11_fallback(&x11_no_p2p, false));
        let p2p_notice = platform_notice(&x11_no_p2p, false).unwrap();
        assert_eq!(p2p_notice.severity, NoticeSeverity::Warning);
        assert_eq!(p2p_notice.title, "No Wi-Fi Direct adapter detected");
    }

    #[test]
    fn initial_x11_confirmation_protects_before_diagnostics() {
        assert_eq!(
            initial_x11_confirmation(SessionType::X11, false),
            X11Confirmation::Unconfirmed
        );
        assert_eq!(
            initial_x11_confirmation(SessionType::Wayland, false),
            X11Confirmation::None
        );
        assert_eq!(
            initial_x11_confirmation(SessionType::X11, true),
            X11Confirmation::None
        );
        let x11_with_portal = SystemCapabilities {
            session_type: SessionType::X11,
            portal_available: true,
            source_types: vec!["Monitor".into()],
            ..Default::default()
        };
        assert_eq!(
            confirmation_from_capabilities(&x11_with_portal, false),
            X11Confirmation::None
        );
        let x11_without_portal = SystemCapabilities {
            session_type: SessionType::X11,
            portal_available: false,
            ..Default::default()
        };
        assert_eq!(
            confirmation_from_capabilities(&x11_without_portal, false),
            X11Confirmation::Fallback
        );
    }

    #[test]
    fn device_action_tooltips_include_receiver_name() {
        assert!(
            device_action_tooltip(
                "Living Room TV",
                PeerType::WirelessDisplayReceiver,
                true,
                false
            )
            .contains("Living Room TV")
        );
        assert!(
            device_action_tooltip("Test TV", PeerType::WirelessDisplayReceiver, true, true)
                .contains("Test TV")
        );
    }

    #[test]
    fn preferred_mode_defaults_to_full_hd_when_available_and_falls_back_to_hd() {
        let full_hd_capable = [VideoMode::Hd, VideoMode::Hd60, VideoMode::FullHd];
        assert_eq!(preferred_mode_index(&full_hd_capable, None), 2);
        assert_eq!(
            preferred_mode_index(&full_hd_capable, Some(VideoMode::Hd)),
            0
        );
        assert_eq!(
            preferred_mode_index(&full_hd_capable, Some(VideoMode::Qhd)),
            2
        );
        let hd_only = [VideoMode::Hd];
        assert_eq!(preferred_mode_index(&hd_only, None), 0);
        assert_eq!(preferred_mode_index(&hd_only, Some(VideoMode::FullHd)), 0);
    }
}
