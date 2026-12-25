use super::theme::Palette;
use super::bubble::{self, Bubble, Piece, line};
use super::{Message as M, widgets::*, *};
use iced::{
    Center, Fill, Right,
    widget::{button, column, container, image, row, scrollable, stack, text_input},
};
pub const THREAD: &str = "thread";
pub const LIST_TOP: f32 = 156.;

fn time(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|d| {
            let d = d.with_timezone(&chrono::Local);
            d.format(if d.date_naive() == chrono::Local::now().date_naive() {
                "%-I:%M %P"
            } else {
                "%d %b %Y"
            })
            .to_string()
        })
        .unwrap_or_default()
}

pub fn view(a: &App) -> Element<'_> {
    let p = a.p;
    let rail = (iced::Length::Fixed(RAIL_W), p.surface_rail);
    let main = (Fill, if a.thread.is_some() { p.surface_rail } else { p.ground });
    let under = if !a.linked {
        vec![(Fill, link_ground(p))]
    } else if a.screen == Screen::Settings {
        vec![rail, (Fill, p.surface)]
    } else if a.size.0 >= 800.0 {
        vec![rail, (iced::Length::Fixed(a.list_width()), p.surface), main]
    } else {
        vec![rail, if a.thread.is_some() { main } else { (Fill, p.surface) }]
    };
    frame::framed(p, a.maximized, under, content(a))
}

/// A text link, underlined like the ones on the real sign-in page.
fn hyperlink<'a>(p: &'static Palette, s: &'a str, m: Message) -> Element<'a> {
    let line = iced::widget::rich_text![iced::widget::span::<(), _>(s).underline(true)]
        .size(15)
        .font(MEDIUM)
        .color(p.ink);
    button(line).padding([6, 0]).style(flat(None, iced::Color::TRANSPARENT, p.ink, 0.)).on_press(m).into()
}

fn link_ground(p: &'static Palette) -> iced::Color {
    if p.dark { p.ground } else { iced::color!(0xfcf5eb) }
}

/// The sign-in screen: steps on one side, the code on the other.
fn link(a: &App) -> Element<'_> {
    use Message as M;
    let p = a.p;
    let narrow = a.size.0 < 820.;
    let steps: [&str; 3] = if a.by_phone {
        ["Enter your phone number to get a code", "On your phone, go to Linked devices, Link a device", "Tap Link with phone number and type the code"]
    } else {
        ["Open WhatsApp on your phone", "Go to Linked devices, then tap Link a device", "Point your phone at this screen to scan the QR code"]
    };
    let mut list = column![];
    for (n, step) in steps.into_iter().enumerate() {
        if n > 0 {
            list = list.push(container(boxed(gap(1., 20.), p.ink, 0.)).center_x(28));
        }
        let ring = container(preview((n + 1).to_string(), p.ink)).center(28).style(move |_| container::Style {
            border: iced::Border { color: p.ink, width: 1., radius: 14.0.into() },
            ..container::Style::default()
        });
        list = list.push(row![ring, body(step, p.ink).width(Fill)].spacing(14).align_y(Center));
    }
    let guide = column![display(if a.by_phone { "Enter code on phone" } else { "Scan to log in" }, p.ink), list].spacing(28).width(Fill);
    let mut side = column![].spacing(16).align_x(Center);
    if a.by_phone {
        let digits = a.phone.chars().filter(char::is_ascii_digit).count();
        side = side
            .push(text_input("Phone number with country code", &a.phone).on_input(M::Phone).padding(12))
            .push(primary(p, "Get pairing code", (8..=15).contains(&digits).then_some(M::Pair)));
        side = match &a.code {
            Some(Ok(s)) if s.is_empty() => side.push(body("Requesting code…", p.ink_muted)),
            Some(Ok(s)) => side.push(display(s, p.ink)),
            Some(Err(e)) => side.push(body(e, p.danger)),
            None => side,
        };
    } else if let Some((code, side_len)) = &a.qr {
        side = side.push(image(code.clone()).width(*side_len).height(*side_len).filter_method(image::FilterMethod::Nearest));
    } else {
        side = side.push(
            container(column![body("Waiting for QR code…", p.ink_muted), outline(p, "Reconnect", p.ink, M::Reconnect)].spacing(16).align_x(Center))
                .center_x(276)
                .center_y(276),
        );
    }
    side = side.push(hyperlink(p, if a.by_phone { "Log in with QR code" } else { "Log in with phone number" }, M::ByPhone(!a.by_phone)));
    let side = side.width(if narrow { Fill } else { iced::Length::Fixed(300.) });
    let inside: Element = if narrow { column![guide, side].spacing(28).into() } else { row![guide, side].spacing(40).align_y(Center).into() };
    let card = container(inside).padding(if narrow { 24 } else { 44 }).max_width(840).style(move |_| container::Style {
        border: iced::Border { color: if p.dark { p.line } else { p.ink }, width: 1., radius: 28.0.into() },
        ..fill(p.surface, 28.)
    });
    let ground = link_ground(p);
    let page = column![
        card,
        row![draw(&icon::lock, 16., p.ink_muted), preview("Your personal messages are end-to-end encrypted", p.ink_muted)].spacing(6).align_y(Center),
        meta("Dak is an unofficial client. WhatsApp may restrict your account.", p.ink_muted),
    ]
    .spacing(18)
    .align_x(Center);
    // Centred while it fits, and scrolled from the top when it does not.
    let page = container(page).center_x(Fill).padding(24);
    boxed(container(scrollable(page).style(scroll(p))).center_y(Fill), ground, 0.).width(Fill).height(Fill).into()
}

fn content(a: &App) -> Element<'_> {
    let p = a.p;
    let mut root = column![];
    if let Some(err) = &a.problem {
        root = root.push(
            boxed(
                row![
                    body(err, p.danger).width(Fill),
                    tool(p, &icon::x, M::Dismiss)
                ]
                .align_y(Center),
                p.danger_ground,
                0.,
            )
            .padding(8),
        );
    }
    if !a.linked {
        return root.push(link(a)).into();
    }
    let rail = boxed(
        column![
            tool(p, &icon::chat, M::Go(Screen::Chats)),
            iced::widget::Space::new().height(Fill),
            tool(p, &icon::gear, M::Go(Screen::Settings))
        ]
        .padding(10),
        p.surface_rail,
        0.,
    );
    let content: Element = if a.screen == Screen::Settings {
        let mut choices = row![].spacing(8);
        for (label, l) in [
            ("System", Look::System),
            ("Light", Look::Light),
            ("Dark", Look::Dark),
        ] {
            choices = choices.push(chip(p, label.into(), a.look() == l, M::Look(l)));
        }
        boxed(
            column![
                title("Settings", p.ink),
                heading("Appearance", p.ink),
                choices,
                chip(
                    p,
                    format!("Chat pattern: {}", if a.pattern { "on" } else { "off" }),
                    a.pattern,
                    M::Pattern(!a.pattern)
                ),
                body(format!("Baileys {}", a.baileys), p.ink_muted),
                outline(p, "Log out", p.danger, M::Menu(Some(Menu::LogOut))),
                primary(p, "Back to chats", Some(M::Go(Screen::Chats)))
            ]
            .spacing(18)
            .padding(32),
            p.surface,
            0.,
        )
        .width(Fill)
        .height(Fill)
        .into()
    } else {
        if a.size.0 < 800. {
            if a.thread.is_some() {
                thread(a)
            } else {
                list(a)
            }
        } else {
            stack![row![list(a), thread(a)], frame::Divider { at: a.list_width(), color: p.accent }].into()
        }
    };
    let base = root.push(row![rail, content].height(Fill));
    let Some(menu) = &a.menu else {
        // Keep the same root and base child when adding a popup. Replacing the
        // root would discard the scrollables' state and reset their offsets.
        return stack![base].into();
    };
    // Dismissing sits on its own full-window layer, so a press outside the
    // popup closes the menu and never reaches the controls underneath it.
    let dismiss = button(iced::widget::Space::new().width(Fill).height(Fill))
        .width(Fill)
        .height(Fill)
        .padding(0)
        .style(flat(None, iced::Color::TRANSPARENT, p.ink, 0.))
        .on_press(M::Menu(None));
    let desktop = a.size.0 >= 800.0;
    // A menu that opens another one starts the movement again.
    let key = {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        std::mem::discriminant(menu).hash(&mut hasher);
        hasher.finish()
    };
    let show = Show(key);
    let list_right = if desktop { RAIL_W + a.list_width() } else { a.size.0 };
    let list_left = (list_right - BOX_W - 8.0).max(8.0);
    match menu {
        // Logging out stays a confirmation, centred over the window.
        Menu::LogOut => {
            let body = MenuBody::dialog()
                .push(heading("Log out of Dak?", p.ink), 22.0)
                .item(p, &icon::logout, "Confirm logout", M::LogOut)
                .item(p, &icon::x, "Cancel", M::Menu(None));
            stack![base, dismiss, show.on(container(body.panel(p)).center(Fill).into())].into()
        }
        // Opened from the down button in the chat list header.
        Menu::App => {
            let mut body = MenuBody::new();
            if a.chats.iter().any(|c| c.unread > 0) {
                body = body.item(p, &icon::delivered, "Mark all read", M::MarkAllRead);
            }
            body = body.item(p, &icon::gear, "Settings", M::Go(Screen::Settings));
            let top = clamp_top(60.0, body.h, a.size);
            stack![base, dismiss, show.on(anchored(top, list_left, body.panel(p)))].into()
        }
        // Opened from a chat row's down button, level with that row.
        Menu::Chat { id, y } => {
            let Some(c) = a.chat(id) else {
                return stack![base, dismiss].into();
            };
            let mut body = MenuBody::new()
                .item(
                    p,
                    &icon::pin,
                    if c.pinned { "Unpin" } else { "Pin" },
                    M::Flag(id.clone(), Flag::Pinned(!c.pinned)),
                )
                .item(
                    p,
                    &icon::archive,
                    if c.archived { "Unarchive" } else { "Archive" },
                    M::Flag(id.clone(), Flag::Archived(!c.archived)),
                )
                .item(
                    p,
                    &icon::belloff,
                    if c.muted { "Unmute" } else { "Mute for 8 hours" },
                    M::Flag(
                        id.clone(),
                        Flag::MutedUntil(if c.muted {
                            0
                        } else {
                            chrono::Utc::now().timestamp() + 28800
                        }),
                    ),
                );
            if c.unread > 0 {
                body = body.item(p, &icon::delivered, "Mark read", M::MarkRead(id.clone()));
            }
            if a.thread.as_ref().is_some_and(|t| &t.chat == id) {
                body = body.item(p, &icon::x, "Close chat", M::Close);
            }
            let top = clamp_top(*y, body.h, a.size);
            stack![base, dismiss, show.on(anchored(top, list_left, body.panel(p)))].into()
        }
        // Opened from a message's arrow or by right-click, at the pointer.
        Menu::Message(id) | Menu::React(id) => {
            let Some(m) = a.message(id).filter(|m| m.kind != "deleted") else {
                return stack![base, dismiss].into();
            };
            let at = a.menu_at;
            let cheer = a.react_to(id);
            let whole = a.together(id);
            let react = container(emoji_tray(p, a.menu_more, |e| M::React(cheer.clone(), e), a.message(&cheer).is_some_and(|m| !m.reactions.is_empty())))
                .padding(TRAY_PAD)
                .style(menu_box(p));
            let tray_h = if a.menu_more { MORE_H } else { EMOJI } + TRAY_PAD * 2.0;
            let tray_w = EMOJI * 7.0 + TRAY_PAD * 2.0;
            let across = |left: f32, w: f32| left.min(a.size.0 - w - 8.0).max(8.0);
            if a.menu_more || matches!(menu, Menu::React(_)) {
                let top = clamp_top(at.y - tray_h - 14.0, tray_h, a.size);
                return stack![base, dismiss, show.on(anchored(top, across(at.x - tray_w / 2.0, tray_w), react))].into();
            }
            let mut body = MenuBody::sized(176.0, 8.0, 0.0).item(p, &icon::reply, "Reply", M::Reply(id.clone()));
            if !m.text.trim().is_empty() {
                body = body.item(p, &icon::copy, "Copy", M::Copy(id.clone()));
            }
            let media = matches!(
                m.kind.as_str(),
                "image" | "video" | "audio" | "voice" | "document" | "sticker" | "file"
            );
            let local = m
                .path
                .as_deref()
                .is_some_and(|path| std::path::Path::new(path).exists());
            // An album's photos open one by one, from the bubble.
            if whole.len() > 1 {
            } else if local {
                let i = if matches!(m.kind.as_str(), "image" | "video" | "sticker") {
                    &icon::media
                } else {
                    &icon::file
                };
                body = body.item(p, i, "Open", M::File(id.clone()));
            } else if media && !a.fetching.contains(id) {
                body = body.item(p, &icon::download, "Download", M::File(id.clone()));
            }
            body = body.item(p, &icon::smile, "React", M::MoreReactions);
            // The rest needs a message WhatsApp already has.
            if m.status >= 2 {
                if m.kind != "viewOnce" {
                    body = body.item(p, &icon::forward, "Forward", M::Menu(Some(Menu::Forward(whole.clone()))));
                }
                body = body
                    .item(p, &icon::pin, if m.pinned { "Unpin" } else { "Pin" }, M::PinMessage(id.clone()))
                    .item(p, &icon::star, if m.starred { "Unstar" } else { "Star" }, M::Star(id.clone()))
                    .rule(p)
                    .item(p, &icon::trash, "Delete", M::Menu(Some(Menu::Delete(whole.clone()))));
            }
            let above = tray_h + 6.0;
            let top = clamp_top(at.y - 6.0, body.h, a.size).max(above + 8.0);
            let left = across(at.x + 8.0, body.width());
            stack![
                base,
                dismiss,
                show.on(stack![anchored(top - above, across(left - 48.0, tray_w), react), anchored(top, left, body.panel(p))].into())
            ]
            .into()
        }
        Menu::Delete(ids) => {
            let what = if ids.len() == 1 { "Delete message?".to_owned() } else { format!("Delete {} messages?", ids.len()) };
            let mut body = MenuBody::dialog().push(heading(what, p.ink), 22.0);
            if ids.iter().all(|id| a.message(id).is_some_and(|m| m.from_me)) {
                body = body.item(p, &icon::trash, "Delete for everyone", M::Remove { ids: ids.clone(), everyone: true });
            }
            let body = body
                .item(p, &icon::trash, "Delete for me", M::Remove { ids: ids.clone(), everyone: false })
                .item(p, &icon::x, "Cancel", M::Menu(None));
            stack![base, dismiss, show.on(container(body.panel(p)).center(Fill).into())].into()
        }
        Menu::Forward(_) => {
            let q = a.forward_query.trim().to_lowercase();
            let mut body = MenuBody::sized(320.0, 16.0, 0.0)
                .push(heading("Forward to", p.ink), 30.0)
                .push(
                    text_input("Search name", &a.forward_query).id(FORWARD).on_input(M::ForwardQuery).padding(10),
                    40.0,
                );
            for c in a.chats.iter().filter(|c| c.name.to_lowercase().contains(&q)).take(7) {
                let row = row![avatar(p, &c.id, &c.name, 32.0, a.avatar(&c.id)), line(c.name.as_str(), 15.0, 20.0, REGULAR, p.ink)]
                    .spacing(12)
                    .align_y(Center);
                body = body.push(
                    button(row).width(Fill).padding([5, 8]).on_press(M::ForwardTo(c.id.clone())).style(flat(None, p.surface_raised, p.ink, 8.0)),
                    42.0,
                );
            }
            stack![base, dismiss, show.on(container(body.panel(p)).center(Fill).into())].into()
        }
        Menu::Emoji => {
            let tray = container(emoji_tray(p, true, M::Emoji, false)).padding(TRAY_PAD).style(menu_box(p));
            let reply = if a.thread.as_ref().is_some_and(|t| t.reply.is_some()) { 60.0 } else { 0.0 };
            let top = clamp_top(a.size.1 - 74.0 - reply - MORE_H - TRAY_PAD * 2.0, MORE_H, a.size);
            let left = if desktop { RAIL_W + a.list_width() } else { RAIL_W } + 12.0;
            stack![base, dismiss, show.on(anchored(top, left, tray))].into()
        }
        Menu::Thread | Menu::Info | Menu::Find | Menu::Disappearing | Menu::CallLink | Menu::Sure(_) => {
            let Some(t) = &a.thread else {
                return stack![base, dismiss].into();
            };
            stack![base, dismiss, show.on(chat_popup(a, t, menu))].into()
        }
    }
}

struct Show(u64);
impl Show {
    fn on<'a>(&self, popup: Element<'a>) -> Element<'a> {
        bubble::reveal(popup, self.0)
    }
}

/// What the open chat's menu shows, and what its entries open.
fn chat_popup<'a>(a: &'a App, t: &'a Thread, menu: &'a Menu) -> Element<'a> {
    let p = a.p;
    let c = a.chat(&t.chat);
    let group = t.chat.ends_with("@g.us");
    let own = c.is_some_and(|c| c.name.ends_with(" (You)"));
    let name = c.map_or_else(|| crate::store::number(&t.chat), |c| c.name.clone());
    let muted = c.is_some_and(|c| c.muted);
    let vanish = c.map_or(0, |c| c.disappearing);
    let blocked = c.is_some_and(|c| c.blocked);
    // Under the three dots.
    let corner = |popup: Element<'a>| -> Element<'a> { container(popup).width(Fill).height(Fill).align_x(Right).padding(pad(54.0, 12.0, 0.0, 0.0)).into() };
    let centre = |body: MenuBody<'a>| -> Element<'a> { container(body.panel(p)).center(Fill).into() };
    let open = |menu| M::Menu(Some(menu));
    match menu {
        Menu::Thread => {
            let mut body = MenuBody::new()
                .item(p, &icon::info, if group { "Group info" } else { "Contact info" }, open(Menu::Info))
                .item(p, &icon::search, "Search", open(Menu::Find))
                .item(p, &icon::checkbox, "Select messages", M::Select(true));
            if muted {
                body = body.item(p, &icon::bell, "Unmute notifications", M::Flag(t.chat.clone(), Flag::MutedUntil(0)));
            } else if !own {
                let label = row![draw(&icon::belloff, 20.0, p.ink), preview("Mute notifications", p.ink).width(Fill), draw(&icon::arrow, 20.0, p.ink_muted)].spacing(12).align_y(Center);
                let idle = a.menu_more.then_some(p.surface_raised);
                let mute = button(label).width(Fill).padding(8).on_press(M::MoreReactions).style(flat(idle, p.surface_raised, p.ink, 12.0));
                body = body.push(iced::widget::mouse_area(mute).on_enter(M::MoreReactions), MENU_ROW);
            }
            body = body
                .item(p, &icon::timer, "Disappearing messages", open(Menu::Disappearing))
                .item(p, &icon::download, "Export chat", M::Export)
                .item(p, &icon::closec, "Close chat", M::Close)
                .rule(p)
                .item(p, &icon::link, "Send call link", open(Menu::CallLink))
                .rule(p);
            if group {
                body = body.item(p, &icon::clear, "Clear chat", open(Menu::Sure(Sure::Clear))).item(p, &icon::logout, "Exit group", open(Menu::Sure(Sure::Leave)));
            } else {
                if blocked {
                    body = body.item(p, &icon::block, "Unblock", M::Unblock);
                } else if !own {
                    body = body.item(p, &icon::block, "Block", open(Menu::Sure(Sure::Block)));
                }
                body = body.item(p, &icon::clear, "Clear chat", open(Menu::Sure(Sure::Clear))).item(p, &icon::trash, "Delete chat", open(Menu::Sure(Sure::Delete)));
            }
            let mut both = row![].spacing(4);
            if a.menu_more && !muted {
                let until = |s: i64| M::Flag(t.chat.clone(), Flag::MutedUntil(chrono::Utc::now().timestamp() + s));
                let times = MenuBody::sized(120.0, MENU_PAD, 0.0)
                    .item(p, &icon::clock, "8 hours", until(28_800))
                    .item(p, &icon::clock, "1 week", until(604_800))
                    .item(p, &icon::belloff, "Always", M::Flag(t.chat.clone(), Flag::MutedUntil(FOREVER)));
                both = both.push(container(times.panel(p)).padding(pad(MENU_ROW * 3.0, 0.0, 0.0, 0.0)));
            }
            corner(both.push(body.panel(p)).into())
        }
        Menu::Info => {
            let person = t.chat.ends_with("@s.whatsapp.net");
            let mut about = column![avatar(p, &t.chat, &name, 96.0, a.avatar(&t.chat)), gap(1.0, 6.0), title(name, p.ink).align_x(Center)].spacing(4).align_x(Center).width(Fill);
            if person {
                about = about.push(body(crate::store::number(&t.chat), p.ink_muted));
            }
            let line = |i, label, value: &'a str| row![draw(i, 20.0, p.ink_muted), preview(label, p.ink).width(Fill), preview(value, p.ink_muted)].spacing(12).align_y(Center).padding(8);
            let card = MenuBody::dialog()
                .push(about, 170.0)
                .rule(p)
                .push(line(&icon::timer, "Disappearing messages", lasting(vanish)), MENU_ROW)
                .push(line(&icon::belloff, "Notifications", if muted { "Muted" } else { "On" }), MENU_ROW)
                .rule(p)
                .item(p, &icon::x, "Close", M::Menu(None));
            centre(card)
        }
        Menu::Find => {
            let (q, found) = &a.find;
            let input = text_input("Search in this chat", q).id(FIND).on_input(M::Find).size(15.0).padding([9, 14]).style(move |_, _| iced::widget::text_input::Style {
                background: p.surface_raised.into(),
                border: iced::Border { radius: 20.0.into(), ..iced::Border::default() },
                icon: p.ink_muted,
                placeholder: p.ink_muted,
                value: p.ink,
                selection: p.selection,
            });
            let mut results = column![].width(Fill);
            for f in found {
                let entry = column![meta(format!("{}  {}", day_label(f.ts), clock_time(f.ts)), p.ink_muted), line(around(&f.text, q), 14.0, 20.0, REGULAR, p.ink)].spacing(2);
                results = results.push(button(entry).width(Fill).padding([7, 10]).on_press(M::Jump(f.id.clone())).style(flat(None, p.surface_raised, p.ink, 12.0)));
            }
            if found.is_empty() && !q.trim().is_empty() {
                results = results.push(container(preview("No messages found", p.ink_muted)).padding(12));
            }
            let list = scrollable(results).direction(thin()).style(scroll(p));
            corner(container(column![input, list].spacing(6)).width(340.0).max_height((a.size.1 - 90.0).clamp(120.0, 460.0)).padding(10).style(menu_box(p)).into())
        }
        Menu::Disappearing => {
            let mut card = MenuBody::dialog().push(heading("Disappearing messages", p.ink), 22.0).push(
                preview("New messages in this chat will disappear for everyone after this long.", p.ink_muted),
                40.0,
            );
            for seconds in [86_400, 604_800, 7_776_000, 0] {
                card = card.item(p, if vanish == seconds { &icon::check } else { &icon::timer }, lasting(seconds), M::Disappearing(seconds));
            }
            centre(card)
        }
        Menu::CallLink => centre(
            MenuBody::dialog()
                .push(heading("Send call link", p.ink), 22.0)
                .push(preview("Anyone with the link can join. It is put in the message bar for you to send.", p.ink_muted), 40.0)
                .item(p, &icon::link, "Video call link", M::CallLink(true))
                .item(p, &icon::link, "Voice call link", M::CallLink(false))
                .item(p, &icon::x, "Cancel", M::Menu(None)),
        ),
        Menu::Sure(what) => {
            let (ask, tell, i, yes): (_, _, &'static Icon, _) = match what {
                Sure::Block => (format!("Block {name}?"), "They will no longer be able to call you or send you messages.", &icon::block, "Block"),
                Sure::Clear => ("Clear this chat?".into(), "All its messages, also the starred ones, are deleted from your devices. This cannot be undone.", &icon::clear, "Clear chat"),
                Sure::Delete => ("Delete this chat?".into(), "The chat and its messages are deleted from your devices. This cannot be undone.", &icon::trash, "Delete chat"),
                Sure::Leave => (format!("Exit {name}?"), "Only the group's admins will be told.", &icon::logout, "Exit group"),
            };
            centre(
                MenuBody::dialog()
                    .push(heading(ask, p.ink), 22.0)
                    .push(preview(tell, p.ink_muted), 40.0)
                    .item(p, i, yes, M::Sure(*what))
                    .item(p, &icon::x, "Cancel", M::Menu(None)),
            )
        }
        _ => gap(0.0, 0.0),
    }
}

/// "Muted always", in the largest number the bridge can hold exactly.
const FOREVER: i64 = 9_007_199_254_740_991;

fn lasting(seconds: i64) -> &'static str {
    match seconds {
        0 => "Off",
        86_400 => "24 hours",
        604_800 => "7 days",
        7_776_000 => "90 days",
        _ => "On",
    }
}

/// The part of a message around what was searched for, on one line.
fn around(text: &str, q: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let at = text.to_lowercase().find(&q.trim().to_lowercase()).unwrap_or(0);
    let before = text.char_indices().map(|(i, _)| i).take_while(|i| *i <= at).count().saturating_sub(16);
    if before == 0 { text } else { format!("…{}", text.chars().skip(before).collect::<String>()) }
}

/// Finds how far above the newest message to scroll to show one message.
pub struct Locate {
    id: iced::widget::Id,
    view: Option<(iced::Rectangle, iced::Rectangle)>,
    offset: Option<f32>,
}

impl Locate {
    pub fn new(id: &str) -> Self {
        Self { id: id.to_owned().into(), view: None, offset: None }
    }
}

impl iced::advanced::widget::Operation<f32> for Locate {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn iced::advanced::widget::Operation<f32>)) {
        operate(self);
    }

    fn scrollable(&mut self, id: Option<&iced::widget::Id>, bounds: iced::Rectangle, content: iced::Rectangle, _: iced::Vector, _: &mut dyn iced::advanced::widget::operation::Scrollable) {
        if id == Some(&iced::widget::Id::new(THREAD)) {
            self.view = Some((bounds, content));
        }
    }

    fn container(&mut self, id: Option<&iced::widget::Id>, bounds: iced::Rectangle) {
        if id == Some(&self.id) && let Some((view, content)) = self.view {
            let top = (bounds.y - content.y - (view.height - bounds.height).max(0.0) / 2.0).max(0.0);
            self.offset = Some((content.height - view.height - top).max(0.0));
        }
    }

    fn finish(&self) -> iced::advanced::widget::operation::Outcome<f32> {
        self.offset.map_or(iced::advanced::widget::operation::Outcome::None, iced::advanced::widget::operation::Outcome::Some)
    }
}

// As measured in WhatsApp Web.
const MENU_W: f32 = 208.0;
const MENU_PAD: f32 = 6.0;
const BOX_W: f32 = MENU_W + MENU_PAD * 2.0;
const MENU_ROW: f32 = 36.0;
const MENU_GAP: f32 = 0.0;
pub const RAIL_W: f32 = 60.0;
pub const LIST_W: f32 = 380.0;
const EMOJI: f32 = 34.0;
const TRAY_PAD: f32 = 5.0;
const MORE_H: f32 = EMOJI * 6.0 + TRAY_GAP * 5.0;
const TRAY_GAP: f32 = 2.0;
const QUICK_REACTIONS: &[&str] = &["👍", "❤️", "😂", "😮", "😢", "🙏"];
const MORE_REACTIONS: &[&[&str]] = &[
    &["👍", "❤️", "😂", "😮", "😢", "🙏", "🎉"],
    &["😍", "🥰", "😘", "😁", "😆", "😊", "😅"],
    &["🤣", "😇", "🙂", "😉", "😔", "😭", "😎"],
    &["🤯", "😱", "🤔", "👏", "🔥", "💯", "✨"],
    &["😡", "🙄", "😴", "🤗", "🤝", "💪", "👀"],
    &["👋", "👌", "✅", "❌", "💔", "🎂", "🎄"],
];

/// Keeps a popup inside the window, with a little air around it.
fn clamp_top(top: f32, height: f32, size: (f32, f32)) -> f32 {
    top.max(8.0).min((size.1 - height - 8.0).max(8.0))
}

/// Which scroll reports the app still needs to see. The scrollable keeps
/// scrolling natively and redraws itself; only reports that change app-level
/// state are published, so the whole declarative tree is not rebuilt per pixel.
#[derive(Clone)]
pub(super) enum GatePolicy {
    /// Currently rendered row bucket (offset / ROW). A report in the same row
    /// needs no rebuild; the scrollable keeps scrolling and redraws itself, and
    /// overscan already covers it. Crossing a row forwards the exact offset so
    /// avatar visibility and row rendering catch up.
    List { row: usize },
    Thread {
        settling: bool,
        hold_top: bool,
        known: bool,
        /// Currently within `NEAR_BOTTOM` (so the jump button is hidden).
        near: bool,
        /// The loaded window equals the page limit, so the top may paginate.
        full: bool,
    },
}

impl GatePolicy {
    pub(super) fn allows(&self, message: &M) -> bool {
        match (self, message) {
            (GatePolicy::List { row }, M::ListScrolled(y)) => {
                y.is_finite() && (y.max(0.0) / ROW).floor() as usize != *row
            }
            (GatePolicy::Thread { settling, hold_top, known, near, full }, M::ThreadScrolled { from_top, overflow }) => {
                if *settling || *hold_top || !*known {
                    return true;
                }
                if !from_top.is_finite() || !overflow.is_finite() {
                    return true;
                }
                let overflow = overflow.max(0.0);
                let from_top = from_top.clamp(0.0, overflow);
                let near_now = overflow - from_top <= NEAR_BOTTOM;
                if near_now != *near {
                    return true;
                }
                *full && !near_now && overflow > 0.0 && from_top < LOAD_OLDER
            }
            _ => true,
        }
    }
}

/// Transparent pass-through wrapper for a scrollable: forwards events, drawing,
/// layout and all non-gated messages, dropping only redundant scroll reports.
/// The scrollable keeps its own state in the one child tree, which is replaced
/// when `key` changes.
struct ScrollGate<'a> {
    inner: Element<'a>,
    policy: GatePolicy,
    glide: Glide,
    /// Whose scroll state this is; another key starts afresh.
    key: u64,
}

/// Wheel distance still to travel. A notch is spread over a few frames, as
/// browsers do, instead of jumping 60 pixels at once.
#[derive(Debug, Clone, Default)]
pub(super) struct Glide(
    std::sync::Arc<std::sync::Mutex<(f32, Option<std::time::Instant>)>>,
    /// Where the mouse last went down, in the window. Widgets inside a
    /// scrollable only see positions within its content.
    std::sync::Arc<std::sync::Mutex<iced::Point>>,
    /// When a touchpad last scrolled.
    std::sync::Arc<std::sync::Mutex<Option<std::time::Instant>>>,
);

impl Glide {
    const NOTCH: f32 = 60.0;
    /// Seconds in which about two thirds of the distance is covered.
    const PACE: f32 = 0.04;
    /// Pixels per second below which it never slows. Without it the last few
    /// pixels trickle out one by one, long after the wheel has stopped.
    const SLOWEST: f32 = 700.0;

    pub(super) fn stop(&self) {
        *self.0.lock().unwrap() = (0.0, None);
    }

    pub(super) fn pressed(&self) -> iced::Point {
        *self.1.lock().unwrap()
    }

    #[cfg(test)]
    pub(super) fn press(&self, at: iced::Point) {
        *self.1.lock().unwrap() = at;
    }

    #[cfg(test)]
    pub(super) fn remaining(&self) -> f32 {
        self.0.lock().unwrap().0
    }

    /// Whether `lines` come from a touchpad. Windows already gives those
    /// momentum, so gliding too would carry on after the fingers stop. They
    /// arrive as parts of a notch; a fast swipe has whole ones in between.
    pub(super) fn is_touchpad(&self, lines: f32, now: std::time::Instant) -> bool {
        const SWIPE: std::time::Duration = std::time::Duration::from_millis(400);
        let mut last = self.2.lock().unwrap();
        let touchpad = lines.fract() != 0.0 || last.is_some_and(|t| now.saturating_duration_since(t) < SWIPE);
        if touchpad {
            *last = Some(now);
            self.stop();
        }
        touchpad
    }

    pub(super) fn push(&self, lines: f32) {
        let mut g = self.0.lock().unwrap();
        let more = lines * Self::NOTCH;
        // Turning the wheel back answers at once.
        g.0 = if g.0 * more < 0.0 { more } else { g.0 + more };
    }

    /// How far to move in the frame drawn at `now`, and whether more follows.
    /// Asking again for the same frame moves nothing.
    pub(super) fn step(&self, now: std::time::Instant) -> (f32, bool) {
        let mut g = self.0.lock().unwrap();
        if g.0 == 0.0 {
            g.1 = None;
            return (0.0, false);
        }
        let dt = g.1.map_or(1.0 / 60.0, |last| now.saturating_duration_since(last).as_secs_f32());
        g.1 = Some(now);
        let eased = g.0.abs() * (1.0 - (-dt / Self::PACE).exp());
        let by = eased.max(Self::SLOWEST * dt).min(g.0.abs()).copysign(g.0);
        g.0 -= by;
        (by, true)
    }
}

impl<'a> ScrollGate<'a> {
    fn new(inner: impl Into<Element<'a>>, policy: GatePolicy, glide: Glide, key: u64) -> Self {
        Self { inner: inner.into(), policy, glide, key }
    }
}

fn gated<'a>(inner: impl Into<Element<'a>>, policy: GatePolicy, glide: Glide, key: u64) -> Element<'a> {
    Element::new(ScrollGate::new(inner, policy, glide, key))
}

impl<'a> iced::advanced::Widget<M, iced::Theme, iced::Renderer> for ScrollGate<'a> {
    fn size(&self) -> iced::Size<iced::Length> {
        self.inner.as_widget().size()
    }

    fn size_hint(&self) -> iced::Size<iced::Length> {
        self.inner.as_widget().size_hint()
    }

    fn tag(&self) -> iced::advanced::widget::tree::Tag {
        iced::advanced::widget::tree::Tag::of::<u64>()
    }

    fn state(&self) -> iced::advanced::widget::tree::State {
        iced::advanced::widget::tree::State::new(self.key)
    }

    fn children(&self) -> Vec<iced::advanced::widget::Tree> {
        vec![iced::advanced::widget::Tree::new(&self.inner)]
    }

    fn diff(&self, tree: &mut iced::advanced::widget::Tree) {
        let key = tree.state.downcast_mut::<u64>();
        if *key == self.key {
            tree.diff_children(std::slice::from_ref(&self.inner));
        } else {
            *key = self.key;
            tree.children = self.children();
        }
    }

    fn layout(
        &mut self,
        tree: &mut iced::advanced::widget::Tree,
        renderer: &iced::Renderer,
        limits: &iced::advanced::layout::Limits,
    ) -> iced::advanced::layout::Node {
        self.inner.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut iced::advanced::widget::Tree,
        layout: iced::advanced::Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn iced::advanced::widget::Operation,
    ) {
        self.inner.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut iced::advanced::widget::Tree,
        event: &iced::Event,
        layout: iced::advanced::Layout<'_>,
        cursor: iced::mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn iced::advanced::Clipboard,
        shell: &mut iced::advanced::Shell<'_, M>,
        viewport: &iced::Rectangle,
    ) {
        if shell.is_event_captured() {
            return;
        }
        use iced::mouse::{Event as Mouse, ScrollDelta};
        if let iced::Event::Mouse(Mouse::WheelScrolled { delta: ScrollDelta::Lines { y, .. } }) = event
            && !shell.is_event_captured()
            && cursor.is_over(layout.bounds())
            && !self.glide.is_touchpad(*y, std::time::Instant::now())
        {
            self.glide.push(*y);
            shell.capture_event();
            shell.request_redraw();
            return;
        }

        if let (iced::Event::Mouse(Mouse::ButtonPressed(_)), Some(at)) = (event, cursor.position()) {
            *self.glide.1.lock().unwrap() = at;
        }

        let mut messages = Vec::new();
        let mut inner = iced::advanced::Shell::new(&mut messages);
        if let iced::Event::Window(window::Event::RedrawRequested(now)) = event {
            let (by, more) = self.glide.step(*now);
            if by != 0.0 {
                let wheel = iced::Event::Mouse(Mouse::WheelScrolled { delta: ScrollDelta::Pixels { x: 0.0, y: by } });
                let over = iced::mouse::Cursor::Available(layout.bounds().center());
                self.inner.as_widget_mut().update(&mut tree.children[0], &wheel, layout, over, renderer, clipboard, &mut inner, viewport);
            }
            if more {
                inner.request_redraw();
            }
        }
        self.inner.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, &mut inner, viewport);
        if inner.is_event_captured() {
            shell.capture_event();
        }
        if inner.is_layout_invalid() {
            shell.invalidate_layout();
        }
        if inner.are_widgets_invalid() {
            shell.invalidate_widgets();
        }
        // Keep native scrolling/redraws immediate even when its message is gated.
        shell.request_redraw_at(inner.redraw_request());
        for message in messages {
            if self.policy.allows(&message) {
                let message = match (event, message) {
                    (iced::Event::Mouse(_) | iced::Event::Touch(_),
                        M::ThreadScrolled { from_top, overflow }) if shell.is_event_captured() => {
                        M::ThreadScrollInput { from_top, overflow }
                    }
                    (_, message) => message,
                };
                shell.publish(message);
            }
        }
    }

    fn draw(
        &self,
        tree: &iced::advanced::widget::Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &iced::advanced::renderer::Style,
        layout: iced::advanced::Layout<'_>,
        cursor: iced::mouse::Cursor,
        viewport: &iced::Rectangle,
    ) {
        self.inner.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &iced::advanced::widget::Tree,
        layout: iced::advanced::Layout<'_>,
        cursor: iced::mouse::Cursor,
        viewport: &iced::Rectangle,
        renderer: &iced::Renderer,
    ) -> iced::mouse::Interaction {
        self.inner.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut iced::advanced::widget::Tree,
        layout: iced::advanced::Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &iced::Rectangle,
        translation: iced::Vector,
    ) -> Option<iced::advanced::overlay::Element<'b, M, iced::Theme, iced::Renderer>> {
        self.inner.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

/// Places a popup at (top, left) on a full-window layer that lets clicks pass
/// through to the dismiss layer everywhere else.
fn anchored<'a>(top: f32, left: f32, popup: impl Into<Element<'a>>) -> Element<'a> {
    container(popup)
        .padding(pad(top, 0.0, 0.0, left))
        .width(Fill)
        .height(Fill)
        .into()
}

/// A menu column that tracks its own height so the popup can be positioned to fit.
struct MenuBody<'a> {
    col: iced::widget::Column<'a, M>,
    w: f32,
    pad: f32,
    gap: f32,
    h: f32,
    n: usize,
}

impl<'a> MenuBody<'a> {
    fn new() -> Self {
        Self::sized(MENU_W, MENU_PAD, MENU_GAP)
    }

    /// Wider and roomier, for a question in the middle of the window.
    fn dialog() -> Self {
        Self::sized(320.0, 20.0, 4.0)
    }

    fn sized(w: f32, pad: f32, gap: f32) -> Self {
        Self { col: column![].spacing(gap).width(w), w, pad, gap, h: pad * 2.0, n: 0 }
    }

    fn width(&self) -> f32 {
        self.w + self.pad * 2.0
    }

    fn push(mut self, e: impl Into<Element<'a>>, h: f32) -> Self {
        if self.n > 0 {
            self.h += self.gap;
        }
        self.col = self.col.push(e);
        self.h += h;
        self.n += 1;
        self
    }

    fn item(self, p: &'static Palette, i: &'static Icon, s: &'a str, m: M) -> Self {
        self.push(item(p, i, s, m), MENU_ROW)
    }

    fn rule(self, p: &'static Palette) -> Self {
        let line = container(iced::widget::Space::new().width(Fill).height(1.0))
            .width(Fill)
            .style(move |_| fill(p.line, 0.0));
        self.push(container(line).padding([4, 8]), 9.0)
    }

    fn panel(self, p: &'static Palette) -> Element<'a> {
        container(self.col).padding(self.pad).style(menu_box(p)).into()
    }
}

/// The six usual emoji and a "+", or the whole grid. `clear` offers to take
/// our reaction back.
fn emoji_tray<'a>(p: &'static Palette, more: bool, pick: impl Fn(&'static str) -> M, clear: bool) -> Element<'a> {
    let cell = |e: &'static str| {
        button(container(iced::widget::text(e).size(22.0).line_height(iced::Pixels(28.0))).center(EMOJI))
            .padding(0)
            .on_press(pick(e))
            .style(flat(None, p.surface_raised, p.ink, EMOJI / 2.0))
    };
    let icon = |i, m| button(container(draw(i, 20.0, p.ink)).center(EMOJI)).padding(0).on_press(m).style(flat(None, p.surface_raised, p.ink, EMOJI / 2.0));
    if more {
        let mut grid = column![].spacing(TRAY_GAP);
        for emojis in MORE_REACTIONS {
            grid = grid.push(iced::widget::Row::with_children(emojis.iter().map(|&e| cell(e).into())));
        }
        return grid.into();
    }
    let mut line = iced::widget::Row::with_children(QUICK_REACTIONS.iter().map(|&e| cell(e).into())).align_y(Center);
    line = line.push(if clear { icon(&icon::x, pick("")) } else { icon(&icon::plus, M::MoreReactions) });
    line.into()
}

fn list(a: &App) -> Element<'_> {
    static MORE: std::sync::LazyLock<iced::widget::svg::Handle> = std::sync::LazyLock::new(|| {
        iced::widget::svg::Handle::from_memory(include_bytes!("../../assets/icons/more.svg"))
    });

    fn chat_row<'a>(
        p: &'static Palette,
        c: &'a crate::store::ChatRow,
        i: usize,
        active: bool,
        photo: Option<&image::Handle>,
    ) -> Element<'a> {
        let first = row![
            line(c.name.as_str(), 16.0, 22.0, REGULAR, p.ink),
            meta(
                time(c.ts),
                if c.unread > 0 { p.accent } else { p.ink_muted }
            ),
        ]
        .spacing(8)
        .align_y(Center)
        .width(Fill)
        .height(22.0);

        let quiet = |s: std::borrow::Cow<'a, str>, c| line(s, 14.0, 20.0, REGULAR, c);
        let mut lead = row![].spacing(4).align_y(Center).width(Fill);
        if !c.draft.is_empty() {
            let line = c.draft.trim().lines().next().unwrap_or_default();
            lead = lead.push(quiet(format!("Draft: {line}").into(), p.accent));
        } else if let Some(l) = &c.last {
            if l.from_me {
                lead = lead.push(ticks(p, l.status));
            }
            let line = l.text.trim().lines().next().unwrap_or_default();
            let body = if line.is_empty() {
                crate::store::label(&l.kind)
            } else {
                line
            };
            let prefix: Option<&'a str> = if c.is_group() {
                if l.from_me {
                    Some("You")
                } else {
                    l.sender.as_deref().map(str::trim).filter(|s| !s.is_empty())
                }
            } else {
                None
            };
            if let Some(sender) = prefix {
                lead = lead.push(quiet(format!("{sender}: {body}").into(), p.ink_muted));
            } else {
                lead = lead.push(quiet(body.into(), p.ink_muted));
            }
        }

        // The menu arrow appears while the row is hovered, moving the badges
        // over: a second lane, on the hover colour, is laid over the first.
        let badges = move || {
            let mut side = row![].spacing(4).align_y(Center).height(22.0);
            if c.muted {
                side = side.push(draw(&icon::belloff, 16.0, p.ink_muted));
            }
            if c.pinned {
                side = side.push(draw(&icon::pin, 16.0, p.ink_muted));
            }
            if c.unread > 0 {
                side = side.push(badge(p, c.unread));
            }
            side
        };
        let side = badges();
        let arrow = badges().push(
            button(container(draw(&icon::down, 20.0, p.ink_muted)).center(22))
                .padding(0)
                .on_press(M::ChatMenu(i))
                .style(flat(None, p.surface_input, p.ink, 11.0)),
        );
        let second = row![lead, side]
            .spacing(6)
            .align_y(Center)
            .width(Fill)
            .height(22.0);
        let main = row![
            avatar(p, &c.id, &c.name, 48.0, photo),
            column![first, second].spacing(4).width(Fill),
        ]
        .spacing(12)
        .align_y(Center)
        .width(Fill);

        // Idle/active background is the button's own `Status`; hovering the
        // row needs no second widget tree and no style rebuild.
        let whole = button(main)
            .width(Fill)
            .padding(pad(12.0, 15.0, 12.0, 12.0))
            .on_press(M::Open(c.id.clone()))
            .style(flat(active.then_some(p.surface_raised), p.surface_raised, p.ink, 12.0));
        let lane = container(boxed(arrow, p.surface_raised, 0.0).padding(pad(0.0, 0.0, 0.0, 6.0)))
            .width(Fill)
            .height(Fill)
            .padding(pad(0.0, 15.0, 13.0, 0.0))
            .align_x(Right)
            .align_y(iced::alignment::Vertical::Bottom);
        iced::widget::hover(whole, lane)
    }

    let p = a.p;
    let dim = |c: iced::Color, k: f32| iced::Color {
        r: c.r * k,
        g: c.g * k,
        b: c.b * k,
        a: c.a,
    };
    let new_chat = button(container(draw(&icon::newchat, 20.0, p.on_accent)).center(40))
        .padding(0)
        .on_press(M::Key(Shortcut::Search))
        .style(move |_, status| {
            let ground = match status {
                iced::widget::button::Status::Hovered => dim(p.accent, 0.88),
                iced::widget::button::Status::Pressed => dim(p.accent, 0.78),
                _ => p.accent,
            };
            iced::widget::button::Style {
                background: Some(iced::Background::Color(ground)),
                text_color: p.on_accent,
                border: iced::Border {
                    radius: 20.0.into(),
                    ..iced::Border::default()
                },
                ..iced::widget::button::Style::default()
            }
        });
    let header = row![
        title("Dak", p.accent),
        container(meta(if a.notice == Notice::Connecting { "Connecting…" } else { "" }, p.ink_muted)).width(Fill).padding(pad(5.0, 0.0, 0.0, 6.0)),
        tool(p, &MORE, M::Menu(Some(Menu::App))),
        new_chat,
    ]
    .spacing(6)
    .align_y(Center)
    .width(Fill);

    let search = stack![
        text_input("Search or enter a phone number", &a.search)
            .id(SEARCH)
            .on_input(M::Search)
            .size(15.0)
            .line_height(iced::Pixels(20.0))
            .padding(pad(10.0, 14.0, 10.0, 36.0))
            .style(move |_, status| {
                let edge = match status {
                    iced::widget::text_input::Status::Focused { .. } => p.accent,
                    _ => p.surface_raised,
                };
                iced::widget::text_input::Style {
                    background: iced::Background::Color(p.surface_raised),
                    border: iced::Border {
                        radius: 20.0.into(),
                        width: 1.0,
                        color: edge,
                    },
                    icon: p.ink_muted,
                    placeholder: p.ink_muted,
                    value: p.ink,
                    selection: p.selection,
                }
            }),
        container(draw(&icon::search, 18.0, p.ink_muted))
            .width(Fill)
            .height(Fill)
            .padding([0, 12])
            .align_y(Center),
    ]
    .width(Fill)
    .height(40.0);

    let unread = a
        .chats
        .iter()
        .filter(|c| c.unread > 0 && !c.archived)
        .count();
    let groups = a
        .chats
        .iter()
        .filter(|c| c.is_group() && !c.archived)
        .count();
    let current = a.filter;
    let filter_chip = move |label: String, f: Filter| {
        let on = current == f;
        let ink = if on { p.on_accent_soft } else { p.ink_muted };
        let idle = if on { p.accent_soft } else { p.surface };
        let edge = if on { p.accent_soft } else { p.line };
        button(
            iced::widget::text(label)
                .font(MEDIUM)
                .size(13.0)
                .line_height(iced::Pixels(18.0))
                .color(ink),
        )
        .padding([5, 10])
        .on_press(M::Filter(f))
        .style(move |_, status| {
            let ground = if on {
                p.accent_soft
            } else {
                match status {
                    iced::widget::button::Status::Hovered
                    | iced::widget::button::Status::Pressed => p.surface_raised,
                    _ => idle,
                }
            };
            iced::widget::button::Style {
                background: Some(iced::Background::Color(ground)),
                text_color: ink,
                border: iced::Border {
                    color: edge,
                    width: 1.0,
                    radius: 14.0.into(),
                },
                ..iced::widget::button::Style::default()
            }
        })
    };
    let filters = row![
        filter_chip("All".to_owned(), Filter::All),
        filter_chip(format!("Unread {unread}"), Filter::Unread),
        filter_chip(format!("Groups {groups}"), Filter::Groups),
        filter_chip("Archive".to_owned(), Filter::Archived),
    ]
    .spacing(6)
    .align_y(Center)
    .width(Fill)
    .clip(true);

    let mut rows = column![].width(Fill).padding(pad(0.0, 20.0, 0.0, 10.0));
    if let Some(n) = a.new_number() {
        rows = rows.push(item(
            p,
            &icon::newchat,
            &a.search,
            M::Open(format!("{n}@s.whatsapp.net")),
        ));
    } else if a.shown.is_empty() {
        rows = rows.push(container(body("No chats found", p.ink_muted)).padding(16));
    }
    let rendered = rendered_rows(a.list_y, a.size.1, a.shown.len());
    let (start, end) = (rendered.start, rendered.end);
    rows = rows.push(gap(1., start as f32 * ROW));
    for i in start..end {
        let c = &a.chats[a.shown[i]];
        let active = a.thread.as_ref().is_some_and(|t| t.chat == c.id);
        // One stable row tree per chat. The row button handles its own hover
        // highlight; rebuilding a second "hovered" row here was what made
        // sliding between chats lag.
        let row = iced::widget::mouse_area(
            container(chat_row(p, c, i, active, a.avatar(&c.id)))
                .width(Fill)
                .height(ROW)
                .align_y(Center),
        )
        .on_right_press(M::ChatMenu(i));
        rows = rows.push(row);
    }
    rows = rows.push(gap(1., (a.shown.len() - end) as f32 * ROW));

    let top = column![header, search, filters]
        .spacing(10)
        .padding(pad(14.0, 20.0, 14.0, 20.0))
        .height(LIST_TOP)
        .width(Fill);
    let mut panel = column![top];
    if a.notice == Notice::Offline {
        let notice = row![
            draw(&icon::alert, 20.0, p.ink_muted),
            column![strong("No connection", p.ink), meta("Dak keeps trying to reach WhatsApp", p.ink_muted)].spacing(1).width(Fill),
            button(strong("Retry", p.accent)).padding([6, 12]).on_press(M::Reconnect).style(flat(None, p.surface_raised, p.accent, 16.0)),
        ]
        .spacing(12)
        .align_y(Center);
        panel = panel.push(
            container(boxed(notice, p.surface_input, 12.0).width(Fill).height(Fill).align_y(Center).padding(pad(0.0, 6.0, 0.0, 14.0)))
                .height(NOTICE_H)
                .padding(pad(0.0, 20.0, 12.0, 20.0)),
        );
    }
    let live_y = a.list_y_live.clone();
    let scroller = scrollable(rows)
        .height(Fill)
        .direction(thin())
        .style(scroll(p))
        .on_scroll(move |v| {
            let y = v.absolute_offset().y;
            // Remembered even when the gate drops the app update, so a row
            // menu opened mid-scroll still anchors at the true offset.
            live_y.store(y.to_bits(), std::sync::atomic::Ordering::Relaxed);
            M::ListScrolled(y)
        });
    let gate = GatePolicy::List {
        row: (a.list_y.max(0.0) / ROW).floor() as usize,
    };
    boxed(
        panel.push(gated(scroller, gate, a.list_glide.clone(), 0)),
        p.surface,
        0.,
    )
    .width(if a.size.0 < 800. {
        iced::Length::Fill
    } else {
        iced::Length::Fixed(a.list_width())
    })
    .height(Fill)
    .into()
}

fn thread(a: &App) -> Element<'_> {
    let p = a.p;
    let Some(t) = &a.thread else {
        return boxed(
            column![
                display("Dak", p.ink),
                body("Select a chat to start messaging", p.ink_muted)
            ]
            .spacing(10)
            .align_x(Center),
            p.ground,
            0.,
        )
        .center(Fill)
        .into();
    };
    let who = a.chat(&t.chat).map_or(t.chat.as_str(), |c| &c.name);
    let mut label = column![line(who, 16.0, 22.0, REGULAR, p.ink)].spacing(1).width(Fill);
    if t.typing {
        label = label.push(preview("typing…", p.accent));
    }
    let mut head = row![].spacing(10).align_y(Center).width(Fill);
    if a.size.0 < 800.0 {
        head = head.push(tool(p, &icon::x, M::Close));
    }
    head = head
        .push(avatar(p, &t.chat, who, 34.0, a.avatar(&t.chat)))
        .push(label)
        .push(tool(
            p,
            &THREAD_MORE,
            M::Menu(Some(Menu::Thread)),
        ));
    let header = container(head)
        .width(Fill)
        .padding(pad(8.0, 12.0, 8.0, 12.0))
        .style(move |_| container::Style {
            background: Some(iced::Background::Color(p.surface_rail)),
            ..container::Style::default()
        });

    let pane_w = thread_width(a);
    let group = t.chat.ends_with("@g.us");
    let face = if group { FACE + 10.0 } else { 0.0 };
    let bubble_max = ((pane_w - 44.0 - face - bubble::LANE) * 0.78).clamp(220.0, 620.0);
    let photo_w = (bubble_max - 18.0).clamp(140.0, 210.0);

    let mut messages = column![]
        .spacing(2)
        // The tails need room beside the scrollbar.
        .padding(pad(12.0, 22.0, 12.0, 22.0))
        .width(Fill);
    let mut prev_day: Option<chrono::NaiveDate> = None;
    // Who wrote the message above: us, or in a group which person.
    let mut prev_from: Option<(bool, &str)> = None;
    let mut albums = std::collections::HashMap::<&str, Vec<&crate::store::MessageRow>>::new();
    for m in t.messages.iter().filter(|m| m.pictured()) {
        if let Some(album) = &m.album {
            albums.entry(album).or_default().push(m);
        }
    }
    for (i, m) in t.messages.iter().enumerate() {
        // An album is one bubble, in the place of its first photo.
        let album: &[&crate::store::MessageRow] = m.album.as_deref().filter(|_| m.pictured()).and_then(|id| albums.get(id)).map_or(&[], Vec::as_slice);
        if album.first().is_some_and(|first| first.id != m.id) || (m.kind == "album" && albums.contains_key(m.id.as_str())) {
            continue;
        }
        let newest = album.last().copied().unwrap_or(m);
        let out = m.from_me;
        let from = (out, if group && !out { m.sender.as_deref().unwrap_or(&m.sender_name) } else { "" });
        let day = day_key(m.ts);
        let new_day = day.is_some() && day != prev_day;
        if new_day {
            if i > 0 {
                messages = messages.push(gap(1.0, 8.0));
            }
            messages = messages.push(day_separator(p, m.ts));
            prev_from = None;
        } else if prev_from.is_some_and(|who| who != from) {
            messages = messages.push(gap(1.0, 5.0));
        }
        let first = prev_from != Some(from);
        prev_from = Some(from);
        prev_day = day;

        let inset = if out { p.bubble_inset } else { p.surface_raised };
        let mut b: Vec<(Piece, Element)> = Vec::with_capacity(4);
        let forwarded = (m.forwarded > 0 && m.kind != "deleted").then(|| {
            let many = if m.forwarded >= 5 { "Forwarded many times" } else { "Forwarded" };
            row![draw(&icon::forward, 16.0, p.ink_muted), meta(many, p.ink_muted).size(13.0).font(ITALIC)].spacing(4).align_y(Center)
        });
        if !out && first && group {
            let (tint, _) = person(p, m.sender.as_deref().unwrap_or(&m.sender_name));
            let mut who = row![strong(&m.sender_name, tint)].spacing(12).align_y(Center);
            // A name people chose themselves comes with their number.
            if m.sender_name.starts_with('~') && let Some(id) = &m.sender && id.ends_with("@s.whatsapp.net") {
                who = who.push(meta(crate::store::number(id), p.ink_muted));
            }
            b.push((Piece::Block, who.into()));
        }
        if let Some(forwarded) = forwarded {
            b.push((Piece::Block, forwarded.into()));
        }
        if let Some((_, sender, s, q)) = &m.quote {
            let (tint, _) = person(p, sender.as_deref().unwrap_or(s));
            let tint = if s == "You" { p.you } else { tint };
            b.push((Piece::Wide, quoted(tint, s, q, p.ink_muted, if out { inset } else { p.quote_in }, iced::Shrink)));
        }
        let caption = album.iter().map(|m| m.text.as_str()).find(|s| !s.trim().is_empty()).unwrap_or(&m.text);
        let captioned = !caption.trim().is_empty();
        if album.len() > 1 {
            let open = m.album.as_ref().is_some_and(|id| t.unfolded.contains(id));
            b.push((Piece::Media, album_grid(a, t, album, open, (bubble_max - 18.0).clamp(140.0, 330.0), inset)));
        } else if let Some(pic) = t.pictures.get(&m.id) {
            b.push((Piece::Media,
                button(image(pic.clone()).width(photo_w))
                    .padding(0)
                    .on_press(M::File(m.id.clone()))
                    .style(flat(None, p.surface_raised, p.ink, 8.0))
                    .into(),
            ));
        } else if matches!(
            m.kind.as_str(),
            "image" | "video" | "audio" | "voice" | "document" | "sticker" | "file"
        ) {
            let label = if a.fetching.contains(&m.id) {
                "Downloading…"
            } else if a.failed_to_load(&m.id) {
                "Retry download"
            } else {
                m.file_name
                    .as_deref()
                    .unwrap_or_else(|| crate::store::label(&m.kind))
            };
            b.push((Piece::Block,
                button(preview(label, p.ink).wrapping(iced::widget::text::Wrapping::WordOrGlyph))
                    .padding([5.0, 8.0])
                    .style(flat(Some(inset), p.surface_raised, p.ink, 8.0))
                    .on_press(M::File(m.id.clone()))
                    .into(),
            ));
        } else if m.kind == "viewOnce" {
            let tell = if out { "You sent a view once message. It can only be opened on a phone." } else { "You received a view once message. For added privacy, you can only open it on your phone." };
            let words = body(tell, p.ink_muted).font(ITALIC).wrapping(iced::widget::text::Wrapping::WordOrGlyph);
            b.push((Piece::Block, row![draw(&icon::once, 24.0, p.ink_muted), words].spacing(8).into()));
        } else if !captioned {
            b.push((Piece::Text, body(crate::store::label(&m.kind), p.ink_muted).into()));
        }
        if captioned {
            b.push((Piece::Text, body(caption, p.ink).wrapping(iced::widget::text::Wrapping::WordOrGlyph).into()));
        }
        let parent = m.album.as_deref().filter(|_| m.pictured()).and_then(|id| a.message(id));
        let mut reactions = parent.map_or_else(String::new, |m| m.reactions.clone());
        let alone = [m];
        for r in if album.is_empty() { &alone[..] } else { album }.iter().map(|m| &m.reactions).filter(|r| !r.is_empty()) {
            if !reactions.is_empty() { reactions.push(' '); }
            reactions.push_str(r);
        }
        if !reactions.is_empty() {
            b.push((Piece::Flow,
                button(preview(reactions, p.ink))
                    .padding([1.0, 6.0])
                    .style(flat(Some(inset), p.surface_raised, p.ink, 10.0))
                    .on_press(M::Menu(Some(Menu::React(m.id.clone()))))
                    .into(),
            ));
        }
        let mut foot = row![].spacing(4).align_y(Center).height(16.0);
        if m.pinned {
            foot = foot.push(draw(&icon::pin, 13.0, p.ink_muted));
        }
        if m.starred {
            foot = foot.push(draw(&icon::star, 13.0, p.ink_muted));
        }
        if m.edited {
            foot = foot.push(meta("Edited", p.ink_muted));
        }
        foot = foot.push(meta(clock_time(newest.ts), p.ink_muted));
        if out {
            foot = foot.push(ticks(p, newest.status));
            if m.status == 0 {
                foot = foot.push(
                    button(meta("Retry", p.danger))
                        .padding([0.0, 4.0])
                        .style(flat(None, p.surface_raised, p.danger, 6.0))
                        .on_press(M::Retry(m.id.clone())),
                );
            }
        }
        let fill = if out { p.bubble_out } else { p.bubble_in };
        let small = |i: &'static Icon, size: f32, icon: f32, idle, menu| -> Element {
            button(container(draw(i, icon, p.ink)).center(size))
                .padding(0)
                .on_press(M::Menu(Some(menu)))
                .style(flat(Some(idle), p.surface_raised, p.ink, size / 2.0))
                .into()
        };
        let held = matches!(&a.menu, Some(Menu::Message(id) | Menu::React(id)) if *id == m.id);
        let live = m.kind != "deleted" && t.ticked.is_none();
        let bubble = Bubble::new(
            b,
            foot.into(),
            small(&icon::smile, 28.0, 18.0, p.surface, Menu::React(m.id.clone())),
            small(&icon::down, 24.0, 20.0, fill, Menu::Message(m.id.clone())),
            out,
            bubble_max,
            fill,
            bubble_radius(out, first),
            live.then(|| M::Menu(Some(Menu::Message(m.id.clone())))),
            live.then(|| M::Reply(m.id.clone())),
            held,
        )
        .tail(first)
        .named(&m.id, (t.lit.as_ref() == Some(&m.id)).then(|| p.accent.scale_alpha(0.18)));
        let bubble: Element = if group && !out {
            let photo: Element = match m.sender.as_deref().filter(|_| first) {
                Some(id) => avatar(p, id, m.sender_name.trim_start_matches('~'), FACE, a.avatar(id)),
                None => gap(FACE, 1.0),
            };
            row![photo, bubble].spacing(10).into()
        } else {
            bubble.into()
        };
        messages = messages.push(match &t.ticked {
            None => bubble,
            Some(ticked) => {
                let on = ticked.contains(&m.id);
                let can = !matches!(m.kind.as_str(), "deleted" | "viewOnce") && m.status >= 2;
                let mark: Element = if can { draw(if on { &icon::checkbox } else { &icon::uncheck }, 22.0, if on { p.accent } else { p.ink_muted }).into() } else { gap(22.0, 22.0) };
                let mark = container(mark).width(34.0);
                let whole = button(iced::widget::Space::new()).width(Fill).height(Fill).padding(0).on_press_maybe(can.then(|| M::Tick(m.id.clone()))).style(flat(None, iced::Color::TRANSPARENT, p.ink, 0.0));
                stack![row![mark, bubble].align_y(Center), whole].into()
            }
        });
    }

    let meter = a.thread_scroll.clone();
    let history = scrollable(
        container(messages)
            .width(Fill)
            .height(Fill)
            .align_y(iced::alignment::Vertical::Bottom),
    )
    .id(THREAD)
    .width(Fill)
    .height(Fill)
    .direction(thin())
    .style(scroll(p))
    .anchor_bottom()
    .on_scroll(move |v| {
        // Under iced 0.14's anchor_bottom the offset is measured from the
        // newest message (0 = bottom); report the physical distance from the
        // oldest loaded message instead.
        let overflow = (v.content_bounds().height - v.bounds().height).max(0.0);
        let from_top = (overflow - v.absolute_offset().y).clamp(0.0, overflow);
        // Exact latest coordinates for anchoring when intermediate app
        // rebuilds are skipped; see `App::sync_thread_viewport`.
        meter.set(from_top, overflow);
        M::ThreadScrolled { from_top, overflow }
    });
    let history_gate = GatePolicy::Thread {
        settling: t.scroll.settling,
        hold_top: t.scroll.hold_top.is_some(),
        known: t.scroll.known,
        near: !t.show_jump,
        full: t.limit > 0 && t.messages.len() == t.limit,
    };
    // Scroll state belongs to one chat. Sharing it between chats left the next
    // one with a stale position, and its first scroll snapped back.
    let key = {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        t.chat.hash(&mut hasher);
        hasher.finish()
    };
    let history = gated(history, history_gate, a.thread_glide.clone(), key);

    let mut area = stack![];
    area = area.push(history);
    if t.show_jump {
        area = area.push(
            container(jump_latest(p))
                .width(Fill)
                .height(Fill)
                .align_x(Right)
                .align_y(iced::alignment::Vertical::Bottom)
                .padding(pad(0.0, 18.0, 16.0, 0.0)),
        );
    }
    area = area.width(Fill).height(Fill).clip(true);

    let editor = text_editor(&a.draft)
        .id(COMPOSER)
        .placeholder("Type a message")
        .padding([8.0, 10.0])
        .size(15.0)
        .min_height(24.0)
        .max_height(112.0)
        .style(editor_style(p))
        .on_action(M::Edit)
        .key_binding(|k| {
            if k.key == keyboard::Key::Named(keyboard::key::Named::Enter) && !k.modifiers.shift() {
                Some(text_editor::Binding::Custom(M::Submit))
            } else {
                text_editor::Binding::from_key_press(k)
            }
        });
    let mut entry = row![
        tool(p, &icon::clip, M::Attach),
        tool(p, &icon::smile, M::Menu(Some(Menu::Emoji))),
        editor,
    ]
    .spacing(4)
    .align_y(Center);
    if !a.draft.text().trim().is_empty() {
        entry = entry.push(round(&icon::send, M::Submit, Some(p.send), p.accent, p.on_send));
    }
    let mut composer = column![].width(Fill);
    if let Some(r) = &t.reply {
        let (tint, _) = person(p, &r.sender);
        let close = container(tool(p, &icon::x, M::Unreply))
            .width(Fill)
            .height(Fill)
            .padding([0, 8])
            .align_x(Right)
            .align_y(Center);
        composer = composer.push(
            container(stack![quoted(if r.name == "You" { p.you } else { tint }, &r.name, &r.text, p.ink_muted, p.surface_rail, Fill), close])
                .width(Fill)
                .padding(pad(4.0, 4.0, 2.0, 4.0)),
        );
    }
    let ticked = a.ticked();
    if t.ticked.is_some() {
        // Selecting takes the place of writing.
        let act = |i: &'static Icon, m: M| -> Element<'_> {
            let on = !ticked.is_empty();
            button(container(draw(i, 20.0, if on { p.ink } else { p.line_strong })).center(40)).padding(0).on_press_maybe(on.then_some(m)).style(flat(None, p.surface_raised, p.ink, 20.0)).into()
        };
        entry = row![
            tool(p, &icon::x, M::Select(false)),
            body(format!("{} selected", ticked.len()), p.ink).width(Fill),
            act(&icon::star, M::StarTicked),
            act(&icon::trash, M::Menu(Some(Menu::Delete(ticked.clone())))),
            act(&icon::forward, M::Menu(Some(Menu::Forward(ticked.clone())))),
        ]
        .spacing(4)
        .align_y(Center);
    } else if a.chat(&t.chat).is_some_and(|c| c.blocked) {
        entry = row![container(preview("You blocked this contact.", p.ink_muted)).width(Fill).padding([0, 12]), button(strong("Unblock", p.accent)).padding([10, 16]).on_press(M::Unblock).style(flat(None, p.surface_raised, p.accent, 20.0))].align_y(Center);
    }
    let composer = container(composer.push(entry))
        .width(Fill)
        .padding(4.0)
        .style(move |_| container::Style {
            background: Some(iced::Background::Color(p.surface_input)),
            border: iced::Border {
                radius: 24.0.into(),
                ..iced::Border::default()
            },
            ..container::Style::default()
        });
    let footer = container(composer).width(Fill).padding(pad(4.0, 12.0, 10.0, 12.0));
    // The message bar floats on the same wallpaper as the messages.
    let mut below = stack![column![area, footer].width(Fill).height(Fill)].width(Fill).height(Fill);
    if a.pattern {
        below = below.push_under(iced::Element::new(Wallpaper(p)));
    }
    boxed(column![header, hairline(p), below].width(Fill).height(Fill), p.ground, 0.0)
        .width(Fill)
        .height(Fill)
        .into()
}

/// A quoted message: a coloured bar, who wrote it, and the start of it.
fn quoted<'a>(tint: iced::Color, who: &'a str, text: &'a str, ink: iced::Color, ground: iced::Color, width: iced::Length) -> Element<'a> {
    const MOST: usize = 140;
    let mut short: std::borrow::Cow<str> = text.trim().into();
    if let Some((end, _)) = short.char_indices().nth(MOST) {
        short = format!("{}…", short[..end].trim_end()).into();
    }
    let words = column![strong(who, tint), preview(short, ink).wrapping(iced::widget::text::Wrapping::WordOrGlyph)].spacing(1).padding(pad(6.0, 10.0, 6.0, 8.0));
    // The bar is a coloured box showing from under the left end, so it follows the corners.
    let inner = container(words).width(width).style(move |_| container::Style { background: Some(ground.into()), border: iced::Border { radius: iced::border::right(8.0), ..iced::Border::default() }, ..container::Style::default() });
    let bar = container(iced::widget::Space::new().width(8.0).height(Fill)).style(move |_| container::Style { background: Some(tint.into()), border: iced::Border { radius: iced::border::left(8.0), ..iced::Border::default() }, ..container::Style::default() });
    stack![container(inner).padding(pad(0.0, 0.0, 0.0, 4.0)).width(width)].push_under(bar).width(width).into()
}

static THREAD_MORE: std::sync::LazyLock<iced::widget::svg::Handle> =
    std::sync::LazyLock::new(|| {
        iced::widget::svg::Handle::from_memory(include_bytes!("../../assets/icons/more.svg"))
    });

/// The photo beside a group member's messages.
const FACE: f32 = 28.0;

fn thread_width(a: &App) -> f32 {
    let chrome = if a.size.0 < 800.0 { RAIL_W } else { RAIL_W + a.list_width() };
    (a.size.0 - chrome).max(260.0)
}

/// Photos and videos sent together: two side by side, three with a tall one, or
/// a square of four with the number of others on the last.
fn album_grid<'a>(a: &'a App, t: &'a Thread, album: &[&'a crate::store::MessageRow], open: bool, w: f32, ground: iced::Color) -> Element<'a> {
    const GAP: f32 = 3.0;
    let p = a.p;
    let half = (w - GAP) / 2.0;
    let tile = |m: &'a crate::store::MessageRow, w: f32, h: f32, more: usize| -> Element<'a> {
        let white = iced::Color::WHITE;
        let shade = |k| iced::Color::from_rgba(0.0, 0.0, 0.0, k);
        let mut face = stack![match t.pictures.get(&m.id) {
            Some(pic) => Element::from(image(pic.clone()).width(w).height(h).content_fit(iced::ContentFit::Cover).border_radius(6.0)),
            None => {
                let (i, size) = if m.kind == "video" { (&icon::play, 32.0) } else { (&icon::download, 24.0) };
                let mark: Element = if a.fetching.contains(&m.id) { meta("Downloading…", p.ink_muted).into() } else { draw(i, size, p.ink_muted).into() };
                boxed(mark, ground, 6.0).center_x(w).center_y(h).into()
            }
        }];
        if let Some(s) = m.seconds.filter(|_| m.kind == "video" && more == 0) {
            face = face.push(container(meta(format!("{}:{:02}", s / 60, s % 60), p.ink_muted)).width(w).height(h).padding(6).align_y(iced::alignment::Vertical::Bottom));
        }
        if more > 0 {
            face = face.push(boxed(title(format!("+{more}"), white), shade(0.55), 6.0).center_x(w).center_y(h));
        }
        let press = match &m.album { Some(album) if more > 0 => M::Unfold(album.clone()), _ => M::File(m.id.clone()) };
        button(face).padding(0).on_press(press).style(flat(None, p.surface_raised, p.ink, 6.0)).into()
    };
    match album {
        [x, y] => {
            // As tall as the pictures are, within reason.
            let tall = |m: &crate::store::MessageRow| match (m.width, m.height) { (Some(w), Some(h)) if w > 0 && h > 0 => h as f32 / w as f32, _ => 1.0 };
            let h = half * ((tall(x) + tall(y)) / 2.0).clamp(1.0, 1.8);
            row![tile(x, half, h, 0), tile(y, half, h, 0)].spacing(GAP).into()
        }
        [x, y, z] => row![tile(x, half, half * 2.0 + GAP, 0), column![tile(y, half, half, 0), tile(z, half, half, 0)].spacing(GAP)].spacing(GAP).into(),
        _ => {
            let shown = if open { album.len() } else { 4 };
            let mut grid = column![].spacing(GAP);
            for (r, pair) in album[..shown].chunks(2).enumerate() {
                let mut line = row![].spacing(GAP);
                for (c, m) in pair.iter().enumerate() {
                    let more = if r * 2 + c == 3 && !open { album.len() - 4 } else { 0 };
                    line = line.push(tile(m, if pair.len() == 1 { w } else { half }, half, more));
                }
                grid = grid.push(line);
            }
            grid.into()
        }
    }
}

fn clock_time(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|d| d.with_timezone(&chrono::Local).format("%-I:%M %P").to_string())
        .unwrap_or_default()
}

fn day_key(ts: i64) -> Option<chrono::NaiveDate> {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|d| d.with_timezone(&chrono::Local).date_naive())
}

fn day_label(ts: i64) -> String {
    use chrono::Datelike;
    let Some(d) = chrono::DateTime::from_timestamp(ts, 0).map(|d| d.with_timezone(&chrono::Local))
    else {
        return String::new();
    };
    let today = chrono::Local::now().date_naive();
    let date = d.date_naive();
    if date == today {
        "TODAY".into()
    } else if today.pred_opt() == Some(date) {
        "YESTERDAY".into()
    } else if date.year() == today.year() {
        d.format("%A, %d %B").to_string().to_uppercase()
    } else {
        d.format("%d %B %Y").to_string().to_uppercase()
    }
}

fn day_separator<'a>(p: &'static Palette, ts: i64) -> Element<'a> {
    container(
        boxed(meta(day_label(ts), p.ink_muted), p.surface_raised, 8.0).padding([3.0, 10.0]),
    )
    .width(Fill)
    .center_x(Fill)
    .into()
}

fn bubble_radius(out: bool, first: bool) -> iced::border::Radius {
    let radius = iced::border::Radius::new(12.0);
    if !first {
        radius
    } else if out {
        radius.top_right(0.0)
    } else {
        radius.top_left(0.0)
    }
}

fn jump_latest<'a>(p: &'static Palette) -> Element<'a> {
    let base = flat(Some(p.surface), p.surface_raised, p.ink, 20.0);
    button(container(draw(&icon::down, 20.0, p.ink)).center(40.0))
        .padding(0)
        .on_press(M::JumpLatest)
        .style(move |theme, status| {
            let mut style = base(theme, status);
            style.shadow = iced::Shadow {
                color: iced::Color::from_rgba(0.0, 0.0, 0.0, if p.dark { 0.45 } else { 0.18 }),
                offset: iced::Vector::new(0.0, 2.0),
                blur_radius: 10.0,
            };
            style
        })
        .into()
}

fn hairline<'a>(p: &'static Palette) -> Element<'a> {
    iced::widget::rule::horizontal(1.0)
        .style(move |_| iced::widget::rule::Style {
            color: p.line,
            radius: 0.0.into(),
            fill_mode: iced::widget::rule::FillMode::Full,
            snap: true,
        })
        .into()
}

fn editor_style(
    p: &'static Palette,
) -> impl Fn(&iced::Theme, iced::widget::text_editor::Status) -> iced::widget::text_editor::Style {
    move |_, _| iced::widget::text_editor::Style {
        background: iced::Background::Color(iced::Color::TRANSPARENT),
        border: iced::Border::default(),
        placeholder: p.ink_muted,
        value: p.ink,
        selection: p.selection,
    }
}

struct Wallpaper(&'static Palette);

/// The pattern on its ground colour. A tile with no transparency is copied
/// instead of blended, which was most of the work of drawing a scrolled frame.
fn wallpaper(p: &Palette) -> iced::widget::svg::Handle {
    let make = |p: &Palette| {
        let hex = |c: iced::Color| { let [r, g, b, _] = c.into_rgba8(); format!("#{r:02x}{g:02x}{b:02x}") };
        let art = include_str!("../../assets/icons/doodle.svg").replace("currentColor", &hex(p.doodle)).replace("#fff", &hex(p.doodle));
        let ground = format!("<rect x=\"-99\" y=\"-99\" width=\"999\" height=\"999\" fill=\"{}\"/>", hex(p.ground));
        let at = art.find('>').map_or(0, |i| i + 1);
        iced::widget::svg::Handle::from_memory(format!("{}{ground}{}", &art[..at], &art[at..]).into_bytes())
    };
    static BOTH: std::sync::OnceLock<[iced::widget::svg::Handle; 2]> = std::sync::OnceLock::new();
    BOTH.get_or_init(|| [make(&LIGHT), make(&DARK)])[p.dark as usize].clone()
}


impl iced::advanced::Widget<M, iced::Theme, iced::Renderer> for Wallpaper {
    fn size(&self) -> iced::Size<iced::Length> {
        iced::Size::new(Fill, Fill)
    }

    fn layout(
        &mut self,
        _tree: &mut iced::advanced::widget::Tree,
        _renderer: &iced::Renderer,
        limits: &iced::advanced::layout::Limits,
    ) -> iced::advanced::layout::Node {
        iced::advanced::layout::Node::new(limits.resolve(Fill, Fill, iced::Size::ZERO))
    }

    fn draw(
        &self,
        _tree: &iced::advanced::widget::Tree,
        renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &iced::advanced::renderer::Style,
        layout: iced::advanced::Layout<'_>,
        _cursor: iced::mouse::Cursor,
        viewport: &iced::Rectangle,
    ) {
        use iced::advanced::{Renderer as _, svg};
        use svg::Renderer as _;

        const WIDTH: f32 = 374.0;
        const HEIGHT: f32 = 666.0;
        let bounds = layout.bounds();
        let Some(clip) = bounds.intersection(viewport) else {
            return;
        };
        let tile = svg::Svg::new(wallpaper(self.0));
        // Draw the edge tiles at full size too; only the viewport clips them.
        renderer.with_layer(clip, |renderer| {
            for row in 0..(bounds.height / HEIGHT).ceil() as u32 {
                for col in 0..(bounds.width / WIDTH).ceil() as u32 {
                    renderer.draw_svg(
                        tile.clone(),
                        iced::Rectangle {
                            x: bounds.x + col as f32 * WIDTH,
                            y: bounds.y + row as f32 * HEIGHT,
                            width: WIDTH,
                            height: HEIGHT,
                        },
                        clip,
                    );
                }
            }
        });
    }
}
