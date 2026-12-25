//! The window: state and what each action does. Drawing is in `view`.
mod theme;
mod view;
mod widgets;

use crate::engine::{self, Command, Update};
use crate::platform;
use crate::protocol::Link;
use crate::store::{ChatRow, Flag, MessageRow, Store};
use iced::widget::{image, operation, text_editor};
use iced::{Subscription, Task, keyboard, window};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;
use theme::{DARK, LIGHT, Palette};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

pub type Element<'a> = iced::Element<'a, Message>;

pub const SEARCH: &str = "search";
pub const COMPOSER: &str = "composer";
pub const ROW: f32 = 76.0;
const PAGE: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen { Chats, Settings }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter { All, Unread, Groups, Archived }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look { System, Dark, Light }
#[derive(Debug, Clone, PartialEq)]
pub enum Menu { App, Chat { id: String, y: f32 }, Message(String), LogOut }

#[derive(Debug, Clone)]
pub enum Message {
    Engine(Update),
    Go(Screen),
    Open(String),
    Close,
    Search(String),
    Filter(Filter),
    ListScrolled(f32),
    ThreadScrolled { from_top: f32, overflow: f32 },
    Edit(text_editor::Action),
    Submit,
    Attach,
    Attached(Option<PathBuf>),
    Menu(Option<Menu>),
    ChatMenu(usize),
    Reply(String),
    Unreply,
    React(String, &'static str),
    Copy(String),
    Retry(String),
    File(String),
    Decoded(String, Option<image::Handle>),
    Flag(String, Flag),
    MarkAllRead,
    MarkRead(String),
    Phone(String),
    Pair,
    ByPhone(bool),
    Look(Look),
    System(iced::theme::Mode),
    Pattern(bool),
    LogOut,
    Reconnect,
    Dismiss,
    Focus(bool),
    Resized(f32, f32),
    Key(Shortcut),
    CloseWindow(window::Id),
}

#[derive(Debug, Clone, Copy)]
pub enum Shortcut { Search, Escape }

pub struct Reply { pub id: String, pub sender: String, pub name: String, pub text: String }

pub struct Thread {
    pub chat: String,
    pub messages: Vec<MessageRow>,
    pub limit: usize,
    pub reply: Option<Reply>,
    pub typing: bool,
    pub pictures: HashMap<String, image::Handle>,
}

pub struct App {
    store: Store,
    commands: UnboundedSender<Command>,
    pub p: &'static Palette,
    look: Look,
    system_dark: bool,
    pub pattern: bool,
    pub link: Link,
    pub linked: bool,
    pub qr: Option<image::Handle>,
    pub by_phone: bool,
    pub phone: String,
    pub code: Option<Result<String, String>>,
    pub history: Option<f64>,
    pub baileys: String,
    pub screen: Screen,
    pub chats: Vec<ChatRow>,
    pub shown: Vec<usize>,
    pub filter: Filter,
    pub search: String,
    pub list_y: f32,
    pub thread: Option<Thread>,
    pub draft: text_editor::Content,
    pub menu: Option<Menu>,
    pub problem: Option<String>,
    pub fetching: HashSet<String>,
    unavailable: HashSet<String>,
    focused: bool,
    composing: bool,
    pub size: (f32, f32),
}

static UPDATES: Mutex<Option<UnboundedReceiver<Update>>> = Mutex::new(None);

/// Two worker threads are plenty for file dialogs and picture decoding.
struct Small(tokio::runtime::Runtime);
impl iced::Executor for Small {
    fn new() -> Result<Self, std::io::Error> {
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).max_blocking_threads(4).thread_stack_size(1 << 20).enable_all().build().map(Self)
    }
    fn spawn(&self, f: impl Future<Output = ()> + Send + 'static) { drop(self.0.spawn(f)) }
    fn block_on<T>(&self, f: impl Future<Output = T>) -> T { self.0.block_on(f) }
    fn enter<R>(&self, f: impl FnOnce() -> R) -> R { let _g = self.0.enter(); f() }
}

pub fn run(store: Store, commands: UnboundedSender<Command>, updates: UnboundedReceiver<Update>) -> iced::Result {
    *UPDATES.lock().unwrap() = Some(updates);
    let boot = Mutex::new(Some((store, commands)));
    let icon = ::image::load_from_memory(include_bytes!("../../assets/icon-64.png")).ok().and_then(|i| window::icon::from_rgba(i.to_rgba8().into_raw(), 64, 64).ok());
    iced::application(
        move || {
            let (store, commands) = boot.lock().unwrap().take().expect("one window");
            (App::new(store, commands), iced::system::theme().map(Message::System))
        },
        App::update,
        view::view,
    )
    .title(App::title)
    .theme(App::theme)
    .subscription(App::subscription)
    .executor::<Small>()
    .font(include_bytes!("../../assets/fonts/Roboto-Regular.ttf").as_slice())
    .font(include_bytes!("../../assets/fonts/Roboto-Medium.ttf").as_slice())
    .default_font(widgets::REGULAR)
    .window(window::Settings { size: iced::Size::new(1180.0, 760.0), min_size: Some(iced::Size::new(420.0, 480.0)), icon, exit_on_close_request: false, ..Default::default() })
    .run()
}

fn updates() -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(64, async |mut out| {
        use iced::futures::SinkExt;
        let Some(mut rx) = UPDATES.lock().unwrap().take() else { return };
        while let Some(u) = rx.recv().await {
            if out.send(Message::Engine(u)).await.is_err() {
                return;
            }
        }
    })
}

impl App {
    fn new(store: Store, commands: UnboundedSender<Command>) -> Self {
        let meta = |k| store.meta(k).ok().flatten();
        let look = match meta("look").as_deref() { Some("dark") => Look::Dark, Some("light") => Look::Light, _ => Look::System };
        let (pattern, linked) = (meta("pattern").as_deref() != Some("off"), meta("me").is_some());
        let mut app = Self {
            store, commands, p: &DARK, look, system_dark: true, pattern, link: Link::Connecting, linked, qr: None, by_phone: false, phone: String::new(), code: None, history: None,
            baileys: String::new(), screen: Screen::Chats, chats: vec![], shown: vec![], filter: Filter::All, search: String::new(), list_y: 0.0, thread: None,
            draft: text_editor::Content::new(), menu: None, problem: None, fetching: HashSet::new(), unavailable: HashSet::new(), focused: true, composing: false, size: (1180.0, 760.0),
        };
        app.repaint();
        app.load_chats();
        app
    }

    fn title(&self) -> String {
        match self.chats.iter().filter(|c| c.unread > 0 && !c.archived).count() { 0 => "Dak".into(), n => format!("({n}) Dak") }
    }

    fn theme(&self) -> iced::Theme {
        let p = self.p;
        iced::Theme::custom("Dak", iced::theme::Palette { background: p.surface, text: p.ink, primary: p.accent, success: p.accent, warning: p.danger, danger: p.danger })
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            Subscription::run(updates),
            iced::system::theme_changes().map(Message::System),
            iced::event::listen_with(|event, _, id| match event {
                iced::Event::Window(window::Event::Focused) => Some(Message::Focus(true)),
                iced::Event::Window(window::Event::Unfocused) => Some(Message::Focus(false)),
                iced::Event::Window(window::Event::Resized(s)) => Some(Message::Resized(s.width, s.height)),
                iced::Event::Window(window::Event::CloseRequested) => Some(Message::CloseWindow(id)),
                iced::Event::Window(window::Event::FileDropped(path)) => Some(Message::Attached(Some(path))),
                iced::Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => match key.as_ref() {
                    keyboard::Key::Named(keyboard::key::Named::Escape) => Some(Message::Key(Shortcut::Escape)),
                    keyboard::Key::Character("k" | "n") if modifiers.command() => Some(Message::Key(Shortcut::Search)),
                    _ => None,
                },
                _ => None,
            }),
        ])
    }

    fn tell(&self, c: Command) { let _ = self.commands.send(c); }

    fn repaint(&mut self) {
        self.p = match self.look { Look::Dark => &DARK, Look::Light => &LIGHT, Look::System if self.system_dark => &DARK, Look::System => &LIGHT };
    }

    pub fn look(&self) -> Look { self.look }

    fn load_chats(&mut self) {
        match self.store.chats(engine::now()) {
            Ok(c) => self.chats = c,
            Err(e) => self.problem = Some(format!("Dak could not read its files: {e}")),
        }
        self.sift();
    }

    fn sift(&mut self) {
        let q = self.search.trim().to_lowercase();
        let digits: String = q.chars().filter(char::is_ascii_digit).collect();
        let fits = |c: &ChatRow| {
            let kind = match self.filter {
                Filter::All => !c.archived,
                Filter::Unread => c.unread > 0 && !c.archived,
                Filter::Groups => c.is_group() && !c.archived,
                Filter::Archived => c.archived,
            };
            if q.is_empty() { kind } else { c.name.to_lowercase().contains(&q) || (digits.len() > 3 && c.id.contains(&digits)) }
        };
        self.shown = self.chats.iter().enumerate().filter(|(_, c)| fits(c)).map(|(i, _)| i).collect();
    }

    /// A phone number typed into search that is not a chat yet.
    pub fn new_number(&self) -> Option<String> {
        let q = self.search.trim();
        let digits: String = q.chars().filter(char::is_ascii_digit).collect();
        let phone = q.chars().all(|c| c.is_ascii_digit() || " +-()".contains(c)) && (8..=15).contains(&digits.len());
        (phone && self.shown.is_empty()).then_some(digits)
    }

    pub fn chat(&self, id: &str) -> Option<&ChatRow> { self.chats.iter().find(|c| c.id == id) }

    fn load_thread(&mut self) -> Task<Message> {
        let Some(t) = &mut self.thread else { return Task::none() };
        match self.store.messages(&t.chat, t.limit) {
            Ok(m) => t.messages = m,
            Err(e) => self.problem = Some(format!("Dak could not read its files: {e}")),
        }
        let chat = t.chat.clone();
        let mut jobs = Vec::new();
        // Pictures near the bottom load by themselves; older ones when asked.
        let recent: Vec<_> = t.messages.iter().rev().take(PAGE).filter(|m| m.kind == "image").take(12).map(|m| (m.id.clone(), m.path.clone())).collect();
        for (id, path) in recent {
            if t.pictures.contains_key(&id) || self.unavailable.contains(&id) {
                continue;
            }
            match path {
                Some(path) => jobs.push(decode(id, path)),
                None if self.link == Link::Open && self.fetching.insert(id.clone()) => { let _ = self.commands.send(Command::Download { chat: chat.clone(), id }); }
                None => {}
            }
        }
        if self.focused {
            self.tell(Command::Read { chat });
        }
        Task::batch(jobs)
    }

    fn save_draft(&mut self) {
        if let Some(t) = &self.thread {
            let text = self.draft.text();
            let text = text.trim_end();
            let _ = self.store.set_draft(&t.chat, text);
            if let Some(c) = self.chats.iter_mut().find(|c| c.id == t.chat) {
                c.draft = text.to_owned();
            }
            if self.composing {
                self.composing = false;
                self.tell(Command::Typing { chat: t.chat.clone(), active: false });
            }
        }
    }

    fn open(&mut self, id: String) -> Task<Message> {
        self.save_draft();
        let draft = self.chat(&id).map(|c| c.draft.clone()).unwrap_or_default();
        self.draft = text_editor::Content::with_text(&draft);
        self.thread = Some(Thread { chat: id, messages: vec![], limit: PAGE, reply: None, typing: false, pictures: HashMap::new() });
        self.fetching.clear();
        self.unavailable.clear();
        self.menu = None;
        self.screen = Screen::Chats;
        Task::batch([self.load_thread(), operation::snap_to_end(view::THREAD), operation::focus(COMPOSER)])
    }

    fn message(&self, id: &str) -> Option<&MessageRow> { self.thread.as_ref()?.messages.iter().find(|m| m.id == id) }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Engine(u) => return self.engine(u),
            Message::Go(s) => { self.screen = s; self.menu = None; }
            Message::Open(id) => return self.open(id),
            Message::Close => { self.save_draft(); self.thread = None; self.draft = text_editor::Content::new(); }
            Message::Search(q) => { self.search = q; self.sift(); }
            Message::Filter(f) => { self.filter = f; self.menu = None; self.search.clear(); self.sift(); }
            Message::ListScrolled(y) => { self.list_y = y; self.menu = None; }
            Message::ThreadScrolled { from_top, overflow } => {
                if let Some(t) = &mut self.thread && from_top < 200.0 && overflow > 0.0 && t.messages.len() == t.limit {
                    t.limit += PAGE;
                    return self.load_thread();
                }
            }
            Message::Edit(a) => {
                let edits = a.is_edit();
                self.draft.perform(a);
                if edits && let Some(t) = &self.thread {
                    let active = !self.draft.text().trim().is_empty();
                    if active != self.composing {
                        self.composing = active;
                        self.tell(Command::Typing { chat: t.chat.clone(), active });
                    }
                }
            }
            Message::Submit => {
                let text = self.draft.text().trim().to_owned();
                if let Some(t) = &mut self.thread && !text.is_empty() {
                    let quote = t.reply.take().map(|r| r.id);
                    let chat = t.chat.clone();
                    self.draft = text_editor::Content::new();
                    self.composing = false;
                    self.tell(Command::Send { chat, text, quote });
                    return Task::batch([operation::snap_to_end(view::THREAD), operation::focus(COMPOSER)]);
                }
            }
            Message::Attach => return Task::perform(async { rfd::AsyncFileDialog::new().set_title("Send a file").pick_file().await.map(|f| f.path().to_owned()) }, Message::Attached),
            Message::Attached(Some(path)) => {
                if let Some(t) = &self.thread && path.is_file() {
                    self.tell(Command::SendFile { chat: t.chat.clone(), path });
                    return operation::snap_to_end(view::THREAD);
                }
            }
            Message::Attached(None) => {}
            Message::Menu(m) => self.menu = if self.menu == m { None } else { m },
            Message::ChatMenu(i) => {
                if let Some(&c) = self.shown.get(i) {
                    let top = view::LIST_TOP + i as f32 * ROW - self.list_y + ROW * 0.6;
                    self.menu = Some(Menu::Chat { id: self.chats[c].id.clone(), y: top.min(self.size.1 - 200.0).max(0.0) });
                }
            }
            Message::Reply(id) => {
                let reply = self.message(&id).map(|m| Reply {
                    id: m.id.clone(),
                    sender: m.sender.clone().unwrap_or_default(),
                    name: if m.from_me { "You".into() } else { m.sender_name.clone() },
                    text: if m.text.is_empty() { crate::store::label(&m.kind).into() } else { m.text.clone() },
                });
                if let Some(t) = &mut self.thread { t.reply = reply; }
                self.menu = None;
                return operation::focus(COMPOSER);
            }
            Message::Unreply => if let Some(t) = &mut self.thread { t.reply = None },
            Message::React(id, emoji) => {
                self.menu = None;
                if let Some(t) = &self.thread { self.tell(Command::React { chat: t.chat.clone(), id, emoji: emoji.into() }); }
            }
            Message::Copy(id) => {
                self.menu = None;
                if let Some(m) = self.message(&id) { return iced::clipboard::write(m.text.clone()); }
            }
            Message::Retry(id) => if let Some(t) = &self.thread { self.tell(Command::Retry { chat: t.chat.clone(), id }) },
            Message::File(id) => {
                self.menu = None;
                let (Some(t), Some(m)) = (&self.thread, self.message(&id)) else { return Task::none() };
                match &m.path {
                    Some(path) if std::path::Path::new(path).exists() => {
                        if let Err(e) = platform::open(path) { self.problem = Some(format!("Could not open the file: {e}")); }
                    }
                    _ => {
                        self.tell(Command::Download { chat: t.chat.clone(), id: id.clone() });
                        self.unavailable.remove(&id);
                        self.fetching.insert(id);
                    }
                }
            }
            Message::Decoded(id, handle) => if let Some(t) = &mut self.thread {
                match handle { Some(h) => { t.pictures.insert(id, h); } None => { self.unavailable.insert(id); } }
            },
            Message::Flag(chat, flag) => { self.menu = None; self.tell(Command::Flag { chat, flag }); }
            Message::MarkAllRead => {
                self.menu = None;
                for c in self.chats.iter().filter(|c| c.unread > 0) { self.tell(Command::Read { chat: c.id.clone() }); }
            }
            Message::MarkRead(chat) => { self.menu = None; self.tell(Command::Read { chat }); }
            Message::ByPhone(on) => { self.by_phone = on; self.code = None; }
            Message::Phone(s) => { self.phone = s.chars().filter(|c| c.is_ascii_digit() || " +".contains(*c)).collect(); self.code = None; }
            Message::Pair => { self.code = Some(Ok(String::new())); self.tell(Command::Pair { phone: self.phone.clone() }); }
            Message::Look(l) => {
                self.look = l;
                let _ = self.store.set_meta("look", match l { Look::System => "system", Look::Dark => "dark", Look::Light => "light" });
                self.repaint();
            }
            Message::System(m) => { self.system_dark = m != iced::theme::Mode::Light; self.repaint(); }
            Message::Pattern(on) => { self.pattern = on; let _ = self.store.set_meta("pattern", if on { "on" } else { "off" }); }
            Message::LogOut => { self.menu = None; self.tell(Command::Logout); }
            Message::Reconnect => self.tell(Command::Connect),
            Message::Dismiss => self.problem = None,
            Message::Focus(on) => {
                self.focused = on;
                if on { return self.load_thread(); }
                self.save_draft();
            }
            Message::Resized(w, h) => { self.size = (w, h); self.menu = None; }
            Message::Key(Shortcut::Search) => { self.screen = Screen::Chats; return Task::batch([operation::focus(SEARCH), operation::select_all(SEARCH)]); }
            Message::Key(Shortcut::Escape) => {
                if self.menu.take().is_some() {
                } else if self.thread.as_mut().is_some_and(|t| t.reply.take().is_some()) {
                } else if !self.search.is_empty() { self.search.clear(); self.sift(); }
                else if self.screen == Screen::Settings { self.screen = Screen::Chats; }
                else { return self.update(Message::Close); }
            }
            Message::CloseWindow(id) => { self.save_draft(); return window::close(id); }
        }
        Task::none()
    }

    fn engine(&mut self, u: Update) -> Task<Message> {
        match u {
            Update::Link { state, qr } => {
                self.link = state;
                self.qr = qr.and_then(|q| qr_image(&q));
                if state == Link::Open {
                    self.linked = true;
                    self.problem = None;
                    self.code = None;
                    return self.load_thread();
                }
                if state == Link::Pairing { self.linked = false; }
            }
            Update::Changed { chats, in_chats, merged } => {
                if let Some(t) = &mut self.thread {
                    for (from, to) in merged { if t.chat == from { t.chat = to; } }
                }
                if chats { self.load_chats(); }
                if self.thread.as_ref().is_some_and(|t| in_chats.contains(&t.chat)) { return self.load_thread(); }
            }
            Update::Notify { chat, id } => {
                let watching = self.focused && self.thread.as_ref().is_some_and(|t| t.chat == chat);
                if !watching && let Ok(Some((kind, text, name))) = self.store.message_text(&chat, &id) {
                    let name = if name.is_empty() { crate::store::number(&chat) } else { name };
                    platform::notify(name, if text.is_empty() { crate::store::label(&kind).into() } else { text });
                }
            }
            Update::History(p) => self.history = (p < 100.0).then_some(p),
            Update::Typing { chat, active } => if let Some(t) = &mut self.thread && t.chat == chat { t.typing = active },
            Update::PairCode(c) => self.code = Some(c),
            Update::DownloadFailed { id } => { self.fetching.remove(&id); self.unavailable.insert(id); }
            Update::Problem(s) => self.problem = Some(s),
            Update::Versions { baileys } => self.baileys = baileys,
            Update::Wiped => {
                self.linked = false;
                self.thread = None;
                self.draft = text_editor::Content::new();
                self.screen = Screen::Chats;
                self.filter = Filter::All;
                self.search.clear();
                self.load_chats();
            }
        }
        Task::none()
    }

    pub fn failed_to_load(&self, id: &str) -> bool { self.unavailable.contains(id) }
}

/// Decodes at display size, so a 12-megapixel photo costs what it shows.
fn decode(id: String, path: String) -> Task<Message> {
    Task::perform(
        async move {
            let h = tokio::task::spawn_blocking(move || {
                let i = ::image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.decode().ok()?;
                let i = i.thumbnail(600, 720).into_rgba8();
                Some(image::Handle::from_rgba(i.width(), i.height(), i.into_raw()))
            });
            (id, h.await.ok().flatten())
        },
        |(id, h)| Message::Decoded(id, h),
    )
}

fn qr_image(data: &str) -> Option<image::Handle> {
    let code = qrcode::QrCode::with_error_correction_level(data, qrcode::EcLevel::L).ok()?;
    let (w, dark) = (code.width(), code.to_colors());
    let k = 5;
    let mut px = Vec::with_capacity(w * w * k * k * 4);
    for y in 0..w * k {
        for x in 0..w * k {
            let v = if dark[y / k * w + x / k] == qrcode::Color::Dark { 0x0f } else { 0xff };
            px.extend([v, v, v, 255]);
        }
    }
    Some(image::Handle::from_rgba((w * k) as u32, (w * k) as u32, px))
}
