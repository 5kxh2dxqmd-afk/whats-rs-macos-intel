//! The call screen: answering, placing, joining, controlling and minimizing
//! WhatsApp calls. Also keeps Windows' call platform in step with the call.
use super::theme::Palette;
use super::widgets::*;
use super::*;
use crate::platform::CallSnapshot;
use crate::protocol::{CallDirection, CallInfo, CallPhase, Link};
use iced::widget::{button, column, container, image, row, stack, text, Space};
use iced::{Center, Color, Fill, Task, color};

const CALL_GROUND: Color = color!(0x0b141a);
const CALL_INK: Color = color!(0xf7f9f9);
const CALL_SOFT: Color = Color::from_rgba(0.97, 0.98, 0.98, 0.72);
const CALL_GLASS: Color = Color::from_rgba(1.0, 1.0, 1.0, 0.14);
const CALL_GLASS_HOVER: Color = Color::from_rgba(1.0, 1.0, 1.0, 0.26);
const CALL_ACCENT: Color = color!(0x21c063);
const CALL_ACCENT_HOVER: Color = color!(0x36d276);
const CALL_RED: Color = color!(0xe5484d);
const CALL_RED_HOVER: Color = color!(0xf25c60);

pub struct CallUi {
    pub info: CallInfo,
    /// Latest JPEG of the other side's video, while a video call is showing it.
    pub frame: Option<image::Handle>,
    frame_at: Option<std::time::Instant>,
    /// Latest JPEG from our own camera for the corner self-view.
    pub local_frame: Option<image::Handle>,
    local_at: Option<std::time::Instant>,
    /// An answer from the app has been sent and is waiting for the bridge.
    pub accepting: bool,
    /// Video calls enlarge to the full-window screen once answered; voice calls
    /// and ringing calls stay as the chip in the chat list.
    pub expanded: bool,
}

/// Whether this call should be on the full-window screen rather than the chip:
/// only an answered video call (camera on) does.
fn can_expand(info: &CallInfo) -> bool {
    info.video && info.video_on && matches!(info.phase, CallPhase::Connecting | CallPhase::Active)
}

impl CallUi {
    fn remote_frame(&self) -> Option<&image::Handle> {
        self.frame.as_ref().filter(|_| self.frame_at.is_some_and(|at| at.elapsed().as_secs_f32() < 5.0))
    }

    fn self_frame(&self) -> Option<&image::Handle> {
        if !self.info.video_on || self.info.phase == CallPhase::Ended {
            return None;
        }
        self.local_frame.as_ref().filter(|_| self.local_at.is_some_and(|at| at.elapsed().as_secs_f32() < 2.0))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallAction {
    Accept,
    AcceptVoice,
    Decline,
    Hangup,
    ToggleMute,
    ToggleVideo,
    Close,
    Minimize,
    Expand,
    Redial,
    /// Swallows presses on the call background so nothing underneath reacts.
    Noop,
}

fn dismiss_after(id: String) -> Task<Message> {
    Task::perform(async move { tokio::time::sleep(std::time::Duration::from_secs(3)).await; id }, Message::CallDismiss)
}

fn call_title(a: &App, info: &CallInfo) -> String {
    if let Some(chat) = &info.chat {
        if let Some(c) = a.chat(chat) {
            if !c.name.is_empty() {
                return c.name.clone();
            }
        }
        if let Some(name) = info.name.as_ref().filter(|n| !n.trim().is_empty()) {
            return name.clone();
        }
        if info.group {
            return "Group call".into();
        }
        return crate::store::number(chat);
    }
    info.name
        .clone()
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| if info.group { "Group call".into() } else { "Unknown".into() })
}

fn end_text(reason: Option<&str>) -> &'static str {
    match reason {
        Some("declined" | "remote_declined") => "Call declined",
        Some("missed") => "Missed call",
        Some("no_answer") => "No answer",
        Some("busy") => "Busy",
        Some("media" | "error") => "Call failed",
        Some("connection") => "Connection lost",
        Some("answered_elsewhere") => "Answered on another device",
        Some("declined_elsewhere") => "Declined on another device",
        _ => "Call ended",
    }
}

fn status_text(a: &App, c: &CallUi) -> String {
    let info = &c.info;
    if info.phase == CallPhase::Ended {
        return end_text(info.reason.as_deref()).into();
    }
    if c.accepting && info.phase == CallPhase::Ringing && info.direction == CallDirection::Incoming {
        return "Answering…".into();
    }
    match info.phase {
        CallPhase::Offering => "Calling…".into(),
        CallPhase::Ringing if info.direction == CallDirection::Outgoing => "Ringing…".into(),
        CallPhase::Ringing => {
            if a.side.locked {
                "Incoming call".into()
            } else if info.group {
                if info.video { "Incoming group video call".into() } else { "Incoming group call".into() }
            } else if info.video {
                "Incoming video call".into()
            } else {
                "Incoming voice call".into()
            }
        }
        CallPhase::Waiting => "Waiting to be let in…".into(),
        CallPhase::Connecting => "Connecting…".into(),
        CallPhase::Active => {
            if info.group {
                "Group call".into()
            } else if info.video {
                "Video call".into()
            } else {
                "Voice call".into()
            }
        }
        CallPhase::Ended => "Call ended".into(),
    }
}

fn clock(seconds: i64) -> String {
    let seconds = seconds.max(0);
    if seconds >= 3600 {
        format!("{}:{:02}:{:02}", seconds / 3600, (seconds % 3600) / 60, seconds % 60)
    } else {
        format!("{:02}:{:02}", seconds / 60, seconds % 60)
    }
}

fn duration_text(c: &CallUi) -> Option<String> {
    if c.info.phase != CallPhase::Active {
        return None;
    }
    let since = c.info.since?;
    Some(clock(chrono::Utc::now().timestamp() - since))
}

/// Splits a WhatsApp call link into its host-style and media/token check.
fn call_link_parts(lower: &str) -> Option<(&str, &str)> {
    let rest = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://"))?;
    let rest = rest.strip_prefix("www.").unwrap_or(rest);
    let (host, path) = rest.split_once('/')?;
    let path = path.split(['?', '#']).next().unwrap_or(path);
    let (media, token) = if host == "call.whatsapp.com" || (host.starts_with("call.") && host.ends_with(".whatsapp.com")) {
        let mut parts = path.split('/');
        (parts.next()?, parts.next()?)
    } else if host == "web.whatsapp.com" {
        let mut parts = path.strip_prefix("call/")?.split('/');
        (parts.next()?, parts.next()?)
    } else {
        return None;
    };
    if token.is_empty() || !matches!(media, "video" | "voice" | "audio") {
        return None;
    }
    Some((media, token))
}

/// The first WhatsApp call link in a message, if it has one.
pub fn call_link_in(text: &str) -> Option<String> {
    super::view::web_links(text).into_iter().find_map(|(part, is_link)| {
        if !is_link {
            return None;
        }
        let lower = part.to_ascii_lowercase();
        call_link_parts(&lower).map(|_| part.to_owned())
    })
}

/// Whether a call link is for a video call.
pub fn link_is_video(link: &str) -> bool {
    let lower = link.trim().to_ascii_lowercase();
    call_link_parts(&lower).is_some_and(|(media, _)| media == "video")
}

impl App {
    fn announce_call(&self) {
        // Windows gets its own incoming-call notification with actions from WindowsCall.
        if cfg!(test) || cfg!(windows) {
            return;
        }
        let Some(call) = &self.call else { return };
        let locked = self.side.locked;
        let (title, words) = if locked {
            ("whats-rs".to_owned(), if call.info.video { "Incoming video call" } else { "Incoming call" }.to_owned())
        } else {
            let title = call_title(self, &call.info);
            let words = if call.info.group {
                if call.info.video { "Incoming group video call" } else { "Incoming group call" }
            } else if call.info.video {
                "Incoming video call"
            } else {
                "Incoming voice call"
            };
            (title, words.to_owned())
        };
        let photo = if locked {
            None
        } else {
            call.info.chat.as_deref().and_then(|chat| self.avatars.known.get(chat)).map(PathBuf::from)
        };
        crate::platform::notify(title, words, self.side.on("notify_sound"), photo);
    }

    /// Keeps Windows' call notification and system call state in step with the screen.
    pub(crate) fn sync_platform_call(&mut self) {
        let snapshot = self.call.as_ref().map(|c| {
            let info = &c.info;
            let locked = self.side.locked;
            let name = if locked {
                match info.phase {
                    CallPhase::Ringing if info.direction == CallDirection::Incoming => {
                        if info.video { "Incoming video call".into() } else { "Incoming call".into() }
                    }
                    CallPhase::Ended => "Call ended".into(),
                    _ => "Call".into(),
                }
            } else {
                call_title(self, info)
            };
            let number = if locked {
                String::new()
            } else {
                info.chat.as_deref().filter(|c| c.ends_with("@s.whatsapp.net")).map(crate::store::number).unwrap_or_default()
            };
            let image = if locked {
                None
            } else {
                info.chat.as_deref().and_then(|chat| self.avatars.known.get(chat)).map(PathBuf::from)
            };
            CallSnapshot {
                id: info.id.clone(),
                direction: info.direction,
                phase: info.phase,
                video: info.video,
                video_on: info.video_on,
                muted: info.muted,
                since: info.since,
                name,
                number,
                image,
                group: info.group,
            }
        });
        self.windows_call.update(snapshot);
    }

    /// Applies a live call state event from the bridge.
    pub(crate) fn call_update(&mut self, info: CallInfo) -> Task<Message> {
        let id = info.id.clone();
        if info.phase == CallPhase::Ended {
            if let Some(call) = self.call.as_mut().filter(|c| c.info.id == id) {
                let was_ended = call.info.phase == CallPhase::Ended;
                call.info = info;
                call.frame = None;
                call.local_frame = None;
                call.frame_at = None;
                call.local_at = None;
                call.accepting = false;
                if was_ended {
                    return Task::none();
                }
                return Task::batch([dismiss_after(id), self.pump_avatars()]);
            }
            // A call missed while this device was offline has no ringing screen to update.
            if matches!(info.reason.as_deref(), Some("missed" | "no_answer")) {
                if self.side.locked {
                    self.problem = Some("Missed call".into());
                    if !cfg!(test) && (!self.focused || self.side.locked) {
                        crate::platform::notify("whats-rs".into(), "Missed call".into(), self.side.on("notify_sound"), None);
                    }
                } else {
                    let title = call_title(self, &info);
                    self.problem = Some(format!("Missed call from {title}"));
                    if !cfg!(test) && !self.focused {
                        crate::platform::notify(title, "Missed call".into(), self.side.on("notify_sound"), None);
                    }
                }
            }
            return Task::none();
        }

        if self.call.as_ref().is_some_and(|c| c.info.id == id) {
            let mut ring = false;
            let mut revived = false;
            let mut enlarge = false;
            if let Some(call) = self.call.as_mut() {
                revived = call.info.phase == CallPhase::Ended;
                ring = revived && info.phase == CallPhase::Ringing && info.direction == CallDirection::Incoming;
                // Enlarge only when a video call becomes answered, or video is
                // turned on later. Once minimized by the user, later updates do
                // not pop it back to full screen.
                enlarge = !can_expand(&call.info) && can_expand(&info);
                call.info = info;
                call.accepting = false;
                if revived {
                    call.expanded = false;
                } else if enlarge {
                    call.expanded = true;
                }
                if !call.info.video_on || call.info.phase == CallPhase::Ended {
                    call.local_frame = None;
                    call.local_at = None;
                }
            }
            if revived || enlarge {
                self.call_minimized = false;
            }
            if ring {
                self.announce_call();
            }
            return self.pump_avatars();
        }
        // The bridge keeps one call at a time; never replace a call in progress with a stray update.
        if self.call.as_ref().is_some_and(|c| c.info.phase != CallPhase::Ended) {
            return Task::none();
        }
        let incoming = info.phase == CallPhase::Ringing && info.direction == CallDirection::Incoming;
        let expanded = can_expand(&info);
        self.call = Some(CallUi { info, expanded, frame: None, frame_at: None, local_frame: None, local_at: None, accepting: false });
        self.call_minimized = false;
        if incoming {
            self.announce_call();
        }
        self.pump_avatars()
    }

    pub(crate) fn call_frame(&mut self, id: String, jpeg: Vec<u8>, local: bool) {
        if self.side.locked {
            return;
        }
        if let Some(call) = self.call.as_mut().filter(|c| c.info.id == id && c.info.phase != CallPhase::Ended) {
            if local {
                if call.info.video_on {
                    call.local_frame = Some(image::Handle::from_bytes(jpeg));
                    call.local_at = Some(std::time::Instant::now());
                }
            } else {
                call.frame = Some(image::Handle::from_bytes(jpeg));
                call.frame_at = Some(std::time::Instant::now());
            }
        }
    }

    /// Ends the call screen locally, with a reason, and schedules its dismissal.
    pub(crate) fn call_end(&mut self, reason: &str) -> Task<Message> {
        let Some(call) = self.call.as_mut() else { return Task::none() };
        if call.info.phase == CallPhase::Ended {
            return Task::none();
        }
        call.info.phase = CallPhase::Ended;
        call.info.reason = Some(reason.to_owned());
        call.info.detail = None;
        call.info.video_on = false;
        call.info.upgrade = false;
        call.accepting = false;
        call.frame = None;
        call.local_frame = None;
        call.frame_at = None;
        call.local_at = None;
        dismiss_after(call.info.id.clone())
    }

    pub(crate) fn call_lost(&mut self) -> Task<Message> {
        self.call_end("connection")
    }

    pub(crate) fn start_call(&mut self, chat: String, video: bool) -> Task<Message> {
        if self.call.as_ref().is_some_and(|c| c.info.phase != CallPhase::Ended) {
            self.problem = Some("You are already in a call.".into());
            return Task::none();
        }
        if self.link != Link::Open {
            self.problem = Some("Connect to WhatsApp to make calls.".into());
            return Task::none();
        }
        self.call = None;
        self.call_minimized = false;
        self.menu = None;
        self.tell(Command::Call { chat, video });
        Task::none()
    }

    pub(crate) fn start_join_call(&mut self, link: String, video: bool) -> Task<Message> {
        if self.call.as_ref().is_some_and(|c| c.info.phase != CallPhase::Ended) {
            self.problem = Some("You are already in a call.".into());
            return Task::none();
        }
        if self.link != Link::Open {
            self.problem = Some("Connect to WhatsApp to join a call.".into());
            return Task::none();
        }
        self.call = None;
        self.call_minimized = false;
        self.menu = None;
        self.tell(Command::JoinCall { link, video });
        Task::none()
    }

    pub(crate) fn call_action(&mut self, action: CallAction) -> Task<Message> {
        let Some(call) = self.call.as_ref() else { return Task::none() };
        let id = call.info.id.clone();
        let phase = call.info.phase;
        let direction = call.info.direction;
        let video_call = call.info.video;
        let muted = call.info.muted;
        let video_on = call.info.video_on;
        let chat = call.info.chat.clone();

        match action {
            CallAction::Noop => {}
            CallAction::Close => {
                if phase == CallPhase::Ended {
                    self.call = None;
                    self.call_minimized = false;
                }
            }
            CallAction::Minimize => {
                if self.call.as_ref().is_some_and(|c| c.expanded) {
                    // A full-window video call folds back into the list chip.
                    if let Some(c) = self.call.as_mut() { c.expanded = false; }
                    self.call_minimized = false;
                } else if phase != CallPhase::Ended {
                    // A chip collapses to the small floating bar.
                    self.call_minimized = true;
                }
            }
            CallAction::Expand => {
                self.call_minimized = false;
                if self.call.as_ref().is_some_and(|c| can_expand(&c.info))
                    && let Some(c) = self.call.as_mut()
                {
                    c.expanded = true;
                }
            }
            CallAction::Redial => {
                if phase == CallPhase::Ended && let Some(chat) = chat {
                    return self.start_call(chat, video_call);
                }
            }
            CallAction::Accept | CallAction::AcceptVoice => {
                if phase == CallPhase::Ringing && direction == CallDirection::Incoming && !call.accepting {
                    let video = matches!(action, CallAction::Accept) && video_call;
                    if let Some(c) = self.call.as_mut() {
                        c.accepting = true;
                        c.info.upgrade = false;
                    }
                    self.tell(Command::Answer { id, video });
                }
            }
            CallAction::Decline => {
                if phase == CallPhase::Ringing && direction == CallDirection::Incoming && !call.accepting {
                    self.tell(Command::Decline { id });
                    return self.call_end("declined");
                }
            }
            CallAction::Hangup => {
                if phase != CallPhase::Ended {
                    self.tell(Command::Hangup { id });
                    return self.call_end("local");
                }
            }
            CallAction::ToggleMute => {
                if matches!(phase, CallPhase::Waiting | CallPhase::Connecting | CallPhase::Active) {
                    let muted = !muted;
                    if let Some(call) = self.call.as_mut() {
                        call.info.muted = muted;
                    }
                    self.tell(Command::MuteCall { id, muted });
                }
            }
            CallAction::ToggleVideo => {
                if matches!(phase, CallPhase::Waiting | CallPhase::Connecting | CallPhase::Active) {
                    // If the other side asked for video and ours is off, this accepts the upgrade.
                    let on = !video_on;
                    self.tell(Command::VideoCall { id, on });
                }
            }
        }
        Task::none()
    }
}

/// A round icon above its label, with the whole thing as one click target.
fn control<'a>(icon: &'static Icon, idle: Color, ink: Color, size: f32, text: &'a str, message: Option<Message>) -> button::Button<'a, Message> {
    let circle = container(draw(icon, size * 0.45, ink)).center(size).style(move |_| fill(idle, size / 2.0));
    let body = column![circle, preview(text, CALL_INK).size(13.0)].spacing(7).align_x(Center).width(100.0);
    button(body)
        .padding([4, 2])
        .on_press_maybe(message)
        .style(|_, status| button::Style {
            background: match status {
                button::Status::Hovered | button::Status::Pressed => Some(iced::Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.08))),
                _ => None,
            },
            text_color: CALL_INK,
            border: iced::Border { radius: 16.0.into(), ..iced::Border::default() },
            ..button::Style::default()
        })
}

fn glass_button<'a>(icon: &'static Icon, ink: Color, size: f32, message: Message) -> Element<'a> {
    button(container(draw(icon, size * 0.45, ink)).center(size))
        .padding(0)
        .on_press(message)
        .style(flat(Some(CALL_GLASS), CALL_GLASS_HOVER, ink, size / 2.0))
        .into()
}

fn face<'a>(a: &'a App, call: &CallUi, size: f32) -> Element<'a> {
    if a.side.locked {
        return container(boxed(draw(&icon::lock, size * 0.34, CALL_INK), CALL_GLASS, size / 2.0).center(size))
            .width(size)
            .height(size)
            .into();
    }
    let name = call_title(a, &call.info);
    let id = call.info.chat.as_deref().unwrap_or(&call.info.id);
    avatar(a.p, id, &name, size, a.avatar(id))
}

fn local_pip<'a>(handle: image::Handle, width: f32, bottom: f32) -> Element<'a> {
    let height = (width * 9.0 / 16.0).round();
    let card = container(image(handle).width(Fill).height(Fill).content_fit(iced::ContentFit::Cover))
        .width(width)
        .height(height)
        .clip(true)
        .style(|_| container::Style {
            border: iced::Border { color: Color::from_rgba(1.0, 1.0, 1.0, 0.42), width: 1.5, radius: 14.0.into() },
            shadow: iced::Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.45), offset: iced::Vector::new(0.0, 4.0), blur_radius: 16.0 },
            ..container::Style::default()
        });
    container(card)
        .width(Fill)
        .height(Fill)
        .align_x(iced::alignment::Horizontal::Right)
        .align_y(iced::alignment::Vertical::Bottom)
        .padding(pad(0.0, 26.0, bottom, 0.0))
        .into()
}

fn compact_button<'a>(p: &'static Palette, icon: &'static Icon, message: Message, active: bool) -> Element<'a> {
    button(container(draw(icon, 18.0, if active { p.accent } else { p.ink })).center(34))
        .padding(0)
        .on_press(message)
        .style(flat(active.then_some(p.accent_soft), p.surface_raised, p.ink, 17.0))
        .into()
}

fn compact_end<'a>() -> Element<'a> {
    button(container(draw(&icon::call_end, 18.0, Color::WHITE)).center(34))
        .padding(0)
        .on_press(Message::Call(CallAction::Hangup))
        .style(flat(Some(CALL_RED), CALL_RED_HOVER, Color::WHITE, 17.0))
        .into()
}

/// The small bar left at the top of the app when a call is minimized.
fn compact<'a>(a: &'a App, call: &'a CallUi) -> Element<'a> {
    let p = a.p;
    let info = &call.info;
    let phase = info.phase;
    let ended = phase == CallPhase::Ended;
    let hidden = a.side.locked;
    let name = if hidden {
        if ended { "Call ended".to_owned() } else { "Ongoing call".to_owned() }
    } else {
        call_title(a, info)
    };
    let mut status = status_text(a, call);
    if let Some(timer) = duration_text(call) {
        status = format!("{status} · {timer}");
    }
    let live = !matches!(phase, CallPhase::Offering | CallPhase::Ringing | CallPhase::Ended);
    let left = button(
        row![
            face(a, call, 32.0),
            column![strong(name, p.ink).size(14.0), preview(status, p.ink_muted).size(12.0)].spacing(1),
        ]
        .spacing(10)
        .align_y(Center),
    )
    .padding([4, 6])
    .on_press(Message::Call(CallAction::Expand))
    .style(flat(None, p.surface_raised, p.ink, 18.0));
    let mut bar = row![left].spacing(4).align_y(Center);
    if ended {
        bar = bar.push(compact_button(p, &icon::x, Message::Call(CallAction::Close), false));
    } else {
        if live {
            let mute = if info.muted { &icon::mic_off } else { &icon::mic };
            bar = bar.push(compact_button(p, mute, Message::Call(CallAction::ToggleMute), info.muted));
            if (!info.group || info.video) && !hidden {
                let camera = if info.video_on { &icon::video } else { &icon::video_off };
                bar = bar.push(compact_button(p, camera, Message::Call(CallAction::ToggleVideo), info.video_on));
            }
        }
        bar = bar.push(compact_button(p, &icon::maximize, Message::Call(CallAction::Expand), false));
        bar = bar.push(compact_end());
    }
    let pill = container(bar)
        .padding([6, 8])
        .style(move |_| container::Style {
            border: iced::Border { color: p.line, width: 1.0, radius: 24.0.into() },
            shadow: iced::Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, if p.dark { 0.45 } else { 0.16 }), offset: iced::Vector::new(0.0, 4.0), blur_radius: 16.0 },
            ..fill(p.surface_rail, 24.0)
        });
    container(pill)
        .width(Fill)
        .height(Fill)
        .align_x(Center)
        .align_y(iced::alignment::Vertical::Top)
        .padding(pad(10.0, 12.0, 0.0, 12.0))
        .into()
}

/// The full-window call screen, used only for an answered video call.
fn screen<'a>(a: &'a App, call: &'a CallUi) -> Element<'a> {
    let info = &call.info;
    let phase = info.phase;
    let hidden = a.side.locked;
    let ended = phase == CallPhase::Ended;
    let incoming_ringing = phase == CallPhase::Ringing && info.direction == CallDirection::Incoming;
    let outgoing_ringing = info.direction == CallDirection::Outgoing && matches!(phase, CallPhase::Offering | CallPhase::Ringing);
    let remote = if hidden || ended { None } else { call.remote_frame() };
    let self_view = if hidden { None } else { call.self_frame() };
    let name = if hidden {
        if info.video { "Video call".to_owned() } else { "Call".to_owned() }
    } else {
        call_title(a, info)
    };
    let status = if hidden && matches!(phase, CallPhase::Active) { "In-progress call".to_owned() } else { status_text(a, call) };
    let timer = if hidden { None } else { duration_text(call) };

    let ground: Element = button(Space::new().width(Fill).height(Fill))
        .width(Fill)
        .height(Fill)
        .padding(0)
        .on_press(Message::Call(CallAction::Noop))
        .style(|_, _| button::Style {
            background: Some(iced::Background::Color(CALL_GROUND)),
            text_color: CALL_INK,
            ..button::Style::default()
        })
        .into();

    let video_layer: Element = match remote {
        // 1:1 remote video keeps its whole frame, portrait or landscape, like
        // WhatsApp Web's contain fit; the call ground shows beside it.
        Some(frame) => container(image(frame.clone()).width(Fill).height(Fill).content_fit(iced::ContentFit::Contain)).width(Fill).height(Fill).clip(true).into(),
        None => gap(0.0, 0.0),
    };

    let can_minimize = !ended && !incoming_ringing;
    let top: Element = if remote.is_some() {
        let mut words = column![strong(name.clone(), CALL_INK).size(16.0), preview(status.clone(), CALL_SOFT)].spacing(2);
        if let Some(timer) = timer.clone() {
            words = words.push(preview(timer, CALL_SOFT));
        }
        let mut bar = row![face(a, call, 40.0), words].spacing(12).align_y(Center);
        if can_minimize {
            bar = bar.push(glass_button(&icon::minimize, CALL_INK, 36.0, Message::Call(CallAction::Minimize)));
        }
        container(
            container(bar).padding([9, 16]).style(|_| container::Style {
                background: Some(iced::Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.42))),
                border: iced::Border { radius: 26.0.into(), ..iced::Border::default() },
                ..container::Style::default()
            }),
        )
        .width(Fill)
        .align_x(iced::alignment::Horizontal::Left)
        .padding(pad(20.0, 20.0, 0.0, 20.0))
        .into()
    } else if can_minimize {
        container(glass_button(&icon::minimize, CALL_INK, 40.0, Message::Call(CallAction::Minimize)))
            .width(Fill)
            .align_x(iced::alignment::Horizontal::Right)
            .padding(pad(20.0, 20.0, 0.0, 20.0))
            .into()
    } else {
        gap(0.0, 0.0)
    };

    let center: Element = if remote.is_none() {
        let side = if a.size.1 < 560.0 { 96.0 } else { 136.0 };
        let mut face_el = face(a, call, side);
        if incoming_ringing && !call.accepting {
            let halo = (side + 20.0).round();
            let ring = container(face_el)
                .center(halo)
                .style(move |_| container::Style {
                    border: iced::Border { color: Color::from_rgba(1.0, 1.0, 1.0, 0.22), width: 2.0, radius: (halo / 2.0).into() },
                    ..container::Style::default()
                });
            face_el = ring.into();
        }
        let mut column = column![
            face_el,
            text(name.clone()).size(28.0).font(MEDIUM).color(CALL_INK),
            preview(status.clone(), CALL_SOFT).size(16.0),
        ]
        .spacing(10)
        .align_x(Center);
        if let Some(timer) = timer.clone() {
            column = column.push(text(timer).size(18.0).font(MEDIUM).color(CALL_INK));
        }
        // Leave room for the upgrade banner and controls below on short windows.
        let bottom_pad = if info.upgrade && !info.video_on && !incoming_ringing { 196.0 } else { 124.0 };
        container(column).center(Fill).padding(pad(24.0, 24.0, bottom_pad, 24.0)).into()
    } else {
        gap(0.0, 0.0)
    };

    let mut bottom = column![].spacing(14).align_x(Center);
    if info.upgrade && !info.video_on && !ended && !incoming_ringing {
        let who = if hidden { "Someone".to_owned() } else { name.clone() };
        let banner = row![draw(&icon::video, 18.0, CALL_INK), preview(format!("{who} wants to turn on video"), CALL_INK)].spacing(8).align_y(Center);
        bottom = bottom.push(container(banner).padding([8, 16]).style(|_| fill(Color::from_rgba(1.0, 1.0, 1.0, 0.16), 20.0)));
    }

    if ended {
        let mut buttons = row![].spacing(10).align_y(Center);
        if !hidden && info.chat.is_some() {
            let again = button(strong("Call again", CALL_GROUND))
                .padding([10, 26])
                .on_press(Message::Call(CallAction::Redial))
                .style(flat(Some(CALL_ACCENT), CALL_ACCENT_HOVER, CALL_GROUND, 20.0));
            buttons = buttons.push(again);
        }
        let close = button(strong("Close", CALL_INK))
            .padding([9, 26])
            .on_press(Message::Call(CallAction::Close))
            .style(|_, st| button::Style {
                background: match st {
                    button::Status::Hovered | button::Status::Pressed => Some(iced::Background::Color(CALL_GLASS)),
                    _ => None,
                },
                border: iced::Border { color: Color::from_rgba(1.0, 1.0, 1.0, 0.5), width: 1.0, radius: 20.0.into() },
                text_color: CALL_INK,
                ..button::Style::default()
            });
        bottom = bottom.push(buttons.push(close));
    } else if incoming_ringing {
        if call.accepting {
            bottom = bottom.push(meta("Connecting your microphone and camera…", Color::from_rgba(1.0, 1.0, 1.0, 0.6)));
        } else {
            let decline: Element = control(&icon::call_end, CALL_RED, CALL_INK, 58.0, "Decline", Some(Message::Call(CallAction::Decline))).into();
            let choose: Element = if info.video {
                row![
                    decline,
                    control(&icon::phone, CALL_GLASS, CALL_INK, 58.0, "Voice only", Some(Message::Call(CallAction::AcceptVoice))),
                    control(&icon::video, CALL_ACCENT, CALL_GROUND, 58.0, "Accept", Some(Message::Call(CallAction::Accept))),
                ]
                .spacing(10)
                .align_y(Center)
                .into()
            } else {
                row![
                    decline,
                    control(&icon::phone, CALL_ACCENT, CALL_GROUND, 58.0, if info.group { "Join" } else { "Accept" }, Some(Message::Call(CallAction::Accept))),
                ]
                .spacing(28)
                .align_y(Center)
                .into()
            };
            bottom = bottom.push(choose);
            bottom = bottom.push(meta(if info.video { "whats-rs will use your microphone and camera" } else { "whats-rs will use your microphone" }, Color::from_rgba(1.0, 1.0, 1.0, 0.55)));
        }
    } else if outgoing_ringing || phase == CallPhase::Waiting {
        bottom = bottom.push(control(&icon::call_end, CALL_RED, CALL_INK, 64.0, "Cancel", Some(Message::Call(CallAction::Hangup))));
    } else {
        let (mute_icon, mute_idle, mute_ink, mute_label) = if info.muted {
            (&icon::mic_off, Color::WHITE, CALL_GROUND, "Unmute")
        } else {
            (&icon::mic, CALL_GLASS, CALL_INK, "Mute")
        };
        let mut controls = row![control(mute_icon, mute_idle, mute_ink, 56.0, mute_label, Some(Message::Call(CallAction::ToggleMute)))]
            .spacing(18)
            .align_y(Center);
        if (!info.group || info.video) && !hidden {
            let (icon, idle, ink, label) = if info.upgrade && !info.video_on {
                (&icon::video, CALL_ACCENT, CALL_GROUND, "Turn on")
            } else if info.video_on {
                (&icon::video, Color::WHITE, CALL_GROUND, "Camera off")
            } else {
                (&icon::video_off, CALL_GLASS, CALL_INK, "Video")
            };
            controls = controls.push(control(icon, idle, ink, 56.0, label, Some(Message::Call(CallAction::ToggleVideo))));
        }
        controls = controls.push(control(&icon::call_end, CALL_RED, CALL_INK, 64.0, "End", Some(Message::Call(CallAction::Hangup))));
        bottom = bottom.push(controls);
    }

    let layers: Element = if ended {
        bottom.into()
    } else {
        container(bottom)
            .padding([12, 16])
            .style(|_| fill(Color::from_rgba(0.0, 0.0, 0.0, 0.30), 28.0))
            .into()
    };
    let bottom_layer: Element = container(layers)
        .width(Fill)
        .height(Fill)
        .align_x(Center)
        .align_y(iced::alignment::Vertical::Bottom)
        .padding(pad(0.0, 16.0, 40.0, 16.0))
        .into();

    let pip: Element = match self_view {
        Some(handle) if !ended => {
            let width = if a.size.0 < 620.0 { 118.0 } else { 176.0 };
            let bottom = if info.upgrade && !info.video_on && !incoming_ringing { 236.0 } else { 172.0 };
            local_pip(handle.clone(), width, bottom)
        }
        _ => gap(0.0, 0.0),
    };

    stack![ground, video_layer, center, pip, top, bottom_layer].width(Fill).height(Fill).into()
}

// --- list chip -----------------------------------------------------------------

const CARD_TOP_H: f32 = 58.0;
const CARD_BTN_H: f32 = 40.0;
const CARD_EXTRA_H: f32 = 28.0;
const CARD_GAP: f32 = 10.0;
const CARD_PAD_V: f32 = 14.0;
const CARD_OUTER_TOP: f32 = 2.0;
const CARD_OUTER_BOTTOM: f32 = 10.0;
const CARD_OUTER_X: f32 = 20.0;

fn card_raised(p: &'static Palette) -> Color {
    if p.dark { color!(0x2e3030) } else { p.surface_raised }
}

fn card_hover(p: &'static Palette) -> Color {
    if p.dark { color!(0x3c3e3e) } else { p.line }
}

/// Whether the chat list is on screen (and the inline call chip is therefore visible).
pub fn list_visible(a: &App) -> bool {
    a.linked && !a.side.locked && a.screen == Screen::Chats && (a.size.0 >= 800.0 || a.thread.is_none())
}

/// Whether the card needs an extra row (video upgrade request or voice-only answer).
fn card_extra(a: &App, call: &CallUi) -> bool {
    let info = &call.info;
    if a.side.locked {
        return false;
    }
    let incoming_ringing = info.phase == CallPhase::Ringing && info.direction == CallDirection::Incoming;
    let upgrade = info.upgrade && !info.video_on && !matches!(info.phase, CallPhase::Ended | CallPhase::Ringing);
    upgrade || (incoming_ringing && info.video && !call.accepting)
}

fn card_inner_height(a: &App, call: &CallUi) -> f32 {
    let extra = if card_extra(a, call) { CARD_GAP + CARD_EXTRA_H } else { 0.0 };
    CARD_PAD_V * 2.0 + CARD_TOP_H + CARD_GAP + CARD_BTN_H + extra
}

/// Height the inline call chip takes from the chat list viewport.
pub fn list_reserved(a: &App) -> f32 {
    let Some(call) = a.call.as_ref() else { return 0.0 };
    if a.call_minimized || call.expanded {
        return 0.0;
    }
    CARD_OUTER_TOP + CARD_OUTER_BOTTOM + card_inner_height(a, call)
}

/// The call chip shown in the chat list, above the first chat and below the filter chips.
pub fn list_card<'a>(a: &'a App) -> Option<Element<'a>> {
    let call = a.call.as_ref()?;
    if a.call_minimized || call.expanded {
        return None;
    }
    Some(
        container(call_card(a, call, false))
            .width(Fill)
            .padding(pad(CARD_OUTER_TOP, CARD_OUTER_X, CARD_OUTER_BOTTOM, CARD_OUTER_X))
            .into(),
    )
}

fn card_pill<'a>(glyph: Option<&'static Icon>, label: impl Into<String>, idle: Color, hover: Color, ink: Color, act: Option<Message>) -> Element<'a> {
    let mut content = row![].spacing(8).align_y(Center);
    if let Some(g) = glyph {
        content = content.push(draw(g, 18.0, ink));
    }
    content = content.push(text(label.into()).size(14.0).line_height(iced::Pixels(20.0)).font(MEDIUM).color(ink));
    button(container(content).center(Fill).width(Fill).height(Fill))
        .width(Fill)
        .height(CARD_BTN_H)
        .padding(0)
        .on_press_maybe(act)
        .style(flat(Some(idle), hover, ink, CARD_BTN_H / 2.0))
        .into()
}

fn card_corner<'a>(a: &'a App, call: &'a CallUi) -> Element<'a> {
    let p = a.p;
    let info = &call.info;
    let (glyph, act) = if info.phase == CallPhase::Ended {
        (&icon::x, CallAction::Close)
    } else if can_expand(info) {
        (&icon::maximize, CallAction::Expand)
    } else {
        (&icon::minimize, CallAction::Minimize)
    };
    button(container(draw(glyph, 18.0, p.ink_muted)).center(30.0))
        .padding(0)
        .on_press(Message::Call(act))
        .style(flat(None, card_raised(p), p.ink_muted, 15.0))
        .into()
}

fn card_controls<'a>(a: &'a App, call: &'a CallUi) -> Element<'a> {
    let p = a.p;
    let info = &call.info;
    let phase = info.phase;
    let hidden = a.side.locked;
    let ended = phase == CallPhase::Ended;
    let incoming_ringing = phase == CallPhase::Ringing && info.direction == CallDirection::Incoming;
    let outgoing_ringing = info.direction == CallDirection::Outgoing && matches!(phase, CallPhase::Offering | CallPhase::Ringing);

    if incoming_ringing {
        if call.accepting {
            return Space::new().width(Fill).height(CARD_BTN_H).into();
        }
        let decline = card_pill(Some(&icon::call_end), "Decline", CALL_RED, CALL_RED_HOVER, CALL_INK, Some(Message::Call(CallAction::Decline)));
        if info.video {
            let accept = card_pill(Some(&icon::video), "Accept", CALL_ACCENT, CALL_ACCENT_HOVER, CALL_GROUND, Some(Message::Call(CallAction::Accept)));
            return row![decline, accept].spacing(8).align_y(Center).width(Fill).height(CARD_BTN_H).into();
        }
        let accept = card_pill(Some(&icon::phone), if info.group { "Join" } else { "Accept" }, CALL_ACCENT, CALL_ACCENT_HOVER, CALL_GROUND, Some(Message::Call(CallAction::Accept)));
        return row![decline, accept].spacing(8).align_y(Center).width(Fill).height(CARD_BTN_H).into();
    }
    if outgoing_ringing || phase == CallPhase::Waiting {
        return card_pill(Some(&icon::call_end), "Cancel", CALL_RED, CALL_RED_HOVER, CALL_INK, Some(Message::Call(CallAction::Hangup)));
    }
    if ended {
        let mut line = row![].spacing(8).align_y(Center).width(Fill).height(CARD_BTN_H);
        if !hidden && info.chat.is_some() {
            line = line.push(card_pill(Some(&icon::phone), "Call again", CALL_ACCENT, CALL_ACCENT_HOVER, CALL_GROUND, Some(Message::Call(CallAction::Redial))));
        }
        line = line.push(card_pill(None, "Close", card_raised(p), card_hover(p), p.ink, Some(Message::Call(CallAction::Close))));
        return line.into();
    }

    // Connecting or active.
    let (mute_icon, mute_label) = if info.muted { (&icon::mic_off, "Unmute") } else { (&icon::mic, "Mute") };
    let mute = card_pill(Some(mute_icon), mute_label, card_raised(p), card_hover(p), p.ink, Some(Message::Call(CallAction::ToggleMute)));
    let mut controls = row![mute].spacing(8).align_y(Center).width(Fill).height(CARD_BTN_H);
    if (!info.group || info.video) && !hidden {
        let (cam_icon, cam_label) = if info.video_on { (&icon::video, "Camera off") } else { (&icon::video_off, "Video") };
        controls = controls.push(card_pill(Some(cam_icon), cam_label, card_raised(p), card_hover(p), p.ink, Some(Message::Call(CallAction::ToggleVideo))));
    }
    controls = controls.push(card_pill(Some(&icon::call_end), "End", CALL_RED, CALL_RED_HOVER, CALL_INK, Some(Message::Call(CallAction::Hangup))));
    controls.into()
}

fn call_card<'a>(a: &'a App, call: &'a CallUi, floating: bool) -> Element<'a> {
    let p = a.p;
    let info = &call.info;
    let phase = info.phase;
    let ended = phase == CallPhase::Ended;
    let hidden = a.side.locked;
    let incoming_ringing = phase == CallPhase::Ringing && info.direction == CallDirection::Incoming;

    let title = if hidden {
        match phase {
            CallPhase::Ringing if incoming_ringing => "Incoming call".to_owned(),
            CallPhase::Ended => "Call ended".to_owned(),
            _ => "Ongoing call".to_owned(),
        }
    } else {
        call_title(a, info)
    };
    let face_el: Element = if hidden {
        face(a, call, 48.0)
    } else {
        container(face(a, call, 48.0))
            .center(CARD_TOP_H)
            .style(move |_| container::Style {
                border: iced::Border { color: p.accent, width: 2.0, radius: (CARD_TOP_H / 2.0).into() },
                ..container::Style::default()
            })
            .into()
    };

    let status = if hidden { String::new() } else { status_text(a, call) };
    let timer = if hidden { None } else { duration_text(call) };
    let mut texts = column![super::bubble::line(title, 19.0, 24.0, MEDIUM, p.ink)].spacing(3).width(Fill);
    if !status.is_empty() || timer.is_some() {
        let mut line = row![].spacing(6).align_y(Center);
        if !status.is_empty() {
            let glyph: &'static Icon = if info.video { &icon::video } else { &icon::phone };
            let tint = if ended { p.ink_muted } else { p.accent };
            line = line.push(draw(glyph, 16.0, tint));
            line = line.push(text(status).size(15.0).line_height(iced::Pixels(20.0)).font(REGULAR).color(p.ink_muted));
        }
        if let Some(timer) = timer {
            line = line.push(meta(format!("· {timer}"), p.ink_muted));
        }
        texts = texts.push(line);
    }

    let top = row![face_el, texts, card_corner(a, call)]
        .spacing(12)
        .align_y(Center)
        .width(Fill)
        .height(CARD_TOP_H);
    let mut rows = column![top].spacing(CARD_GAP).width(Fill);

    if !hidden && info.upgrade && !info.video_on && !ended && !incoming_ringing {
        let who = call_title(a, info);
        let turn_on = button(strong("Turn on", p.on_accent))
            .padding([4, 12])
            .on_press(Message::Call(CallAction::ToggleVideo))
            .style(flat(Some(p.accent), CALL_ACCENT_HOVER, p.on_accent, 14.0));
        let banner = row![
            draw(&icon::video, 18.0, p.accent),
            super::bubble::line(format!("{who} wants to turn on video"), 13.0, 18.0, REGULAR, p.ink),
            turn_on,
        ]
        .spacing(8)
        .align_y(Center)
        .width(Fill)
        .height(CARD_EXTRA_H);
        rows = rows.push(banner);
    }

    rows = rows.push(card_controls(a, call));

    if !hidden && incoming_ringing && info.video && !call.accepting {
        let only = button(container(strong("Voice only", p.ink)).center(Fill).width(Fill).height(Fill))
            .width(Fill)
            .height(CARD_EXTRA_H)
            .padding(0)
            .on_press(Message::Call(CallAction::AcceptVoice))
            .style(flat(Some(card_raised(p)), card_hover(p), p.ink, 14.0));
        rows = rows.push(only);
    }

    container(rows)
        .width(Fill)
        .padding(pad(CARD_PAD_V, 14.0, CARD_PAD_V, 14.0))
        .style(move |_| container::Style {
            background: Some(iced::Background::Color(if p.dark { p.surface_rail } else { p.ground })),
            border: iced::Border { color: p.line, width: 1.0, radius: 18.0.into() },
            shadow: if floating {
                iced::Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, if p.dark { 0.5 } else { 0.18 }), offset: iced::Vector::new(0.0, 6.0), blur_radius: 20.0 }
            } else {
                iced::Shadow::default()
            },
            ..container::Style::default()
        })
        .into()
}

fn floating<'a>(a: &'a App, call: &'a CallUi) -> Element<'a> {
    let width = (a.size.0 - 32.0).clamp(260.0, 380.0);
    container(container(call_card(a, call, true)).width(iced::Length::Fixed(width)))
        .width(Fill)
        .height(Fill)
        .align_x(iced::alignment::Horizontal::Right)
        .align_y(iced::alignment::Vertical::Top)
        .padding(pad(14.0, 16.0, 0.0, 16.0))
        .into()
}

/// The call layer: full-window video screen, compact bar when minimized, or the
/// chip in the list. When the list is not visible the chip floats over the page.
pub fn view(a: &App) -> Element<'_> {
    let Some(call) = a.call.as_ref() else { return gap(0.0, 0.0) };
    if a.call_minimized {
        return compact(a, call);
    }
    if call.expanded {
        return screen(a, call);
    }
    if list_visible(a) {
        return gap(0.0, 0.0);
    }
    floating(a, call)
}
