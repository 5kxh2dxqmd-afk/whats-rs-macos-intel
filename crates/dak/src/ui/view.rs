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
                "%H:%M"
            } else {
                "%d %b %Y"
            })
            .to_string()
        })
        .unwrap_or_default()
}

pub fn view(a: &App) -> Element<'_> {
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
        let mut card = column![
            display("Link Dak", p.ink),
            body(
                "On your phone, open WhatsApp → Linked devices → Link a device.",
                p.ink_muted
            )
        ]
        .spacing(18)
        .max_width(420)
        .align_x(Center);
        if a.by_phone {
            let digits: String = a.phone.chars().filter(char::is_ascii_digit).collect();
            card = card
                .push(
                    text_input("Phone number with country code", &a.phone)
                        .on_input(M::Phone)
                        .padding(12),
                )
                .push(primary(
                    p,
                    "Get pairing code",
                    (8..=15).contains(&digits.len()).then_some(M::Pair),
                ));
            if let Some(code) = &a.code {
                card = match code {
                    Ok(s) if s.is_empty() => card.push(body("Requesting code…", p.ink_muted)),
                    Ok(s) => card.push(display(s, p.ink)),
                    Err(e) => card.push(body(e, p.danger)),
                };
            }
        } else if let Some(q) = &a.qr {
            card = card.push(image(q.clone()).width(260).height(260));
        } else {
            card = card
                .push(body("Waiting for QR code…", p.ink_muted))
                .push(outline(p, "Reconnect", p.ink, M::Reconnect));
        }
        card = card
            .push(outline(
                p,
                if a.by_phone {
                    "Use QR code"
                } else {
                    "Link with phone number"
                },
                p.ink,
                M::ByPhone(!a.by_phone),
            ))
            .push(meta(
                "Dak is an unofficial client. WhatsApp may restrict your account.",
                p.ink_muted,
            ));
        return root
            .push(
                boxed(scrollable(container(card).center_x(Fill)), p.surface, 0.)
                    .center(Fill)
                    .padding(24),
            )
            .into();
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
            row![list(a), thread(a)].into()
        }
    };
    let base = root.push(row![rail, content].height(Fill));
    let Some(menu) = &a.menu else {
        return base.into();
    };
    let mut actions = column![].spacing(4).width(250);
    match menu {
        Menu::App => {
            actions = actions
                .push(item(p, &icon::delivered, "Mark all read", M::MarkAllRead))
                .push(item(p, &icon::gear, "Settings", M::Go(Screen::Settings)))
        }
        Menu::LogOut => {
            actions = actions.push(heading("Log out of Dak?", p.ink)).push(item(
                p,
                &icon::logout,
                "Confirm logout",
                M::LogOut,
            ))
        }
        Menu::Chat { id, .. } => {
            if let Some(c) = a.chat(id) {
                actions = actions
                    .push(item(
                        p,
                        &icon::pin,
                        if c.pinned { "Unpin" } else { "Pin" },
                        M::Flag(id.clone(), Flag::Pinned(!c.pinned)),
                    ))
                    .push(item(
                        p,
                        &icon::archive,
                        if c.archived { "Unarchive" } else { "Archive" },
                        M::Flag(id.clone(), Flag::Archived(!c.archived)),
                    ))
                    .push(item(
                        p,
                        &icon::belloff,
                        if c.muted {
                            "Unmute"
                        } else {
                            "Mute for 8 hours"
                        },
                        M::Flag(
                            id.clone(),
                            Flag::MutedUntil(if c.muted {
                                0
                            } else {
                                chrono::Utc::now().timestamp() + 28800
                            }),
                        ),
                    ))
                    .push(item(
                        p,
                        &icon::delivered,
                        "Mark read",
                        M::MarkRead(id.clone()),
                    ));
            }
        }
        Menu::Message(id) => {
            let mut emojis = row![].spacing(2);
            for e in ["👍", "❤️", "😂", "😮", "🙏"] {
                emojis = emojis.push(
                    button(name(e, p.ink))
                        .on_press(M::React(id.clone(), e))
                        .style(flat(None, p.surface_raised, p.ink, 12.)),
                );
            }
            actions = actions
                .push(emojis)
                .push(item(p, &icon::reply, "Reply", M::Reply(id.clone())))
                .push(item(p, &icon::copy, "Copy", M::Copy(id.clone())));
        }
    }
    let dismiss = button(iced::widget::Space::new().width(Fill).height(Fill))
        .style(flat(None, iced::Color::TRANSPARENT, p.ink, 0.))
        .on_press(M::Menu(None));
    stack![
        base,
        dismiss,
        container(
            container(actions.push(item(p, &icon::x, "Cancel", M::Menu(None))))
                .padding(12)
                .style(menu_box(p))
        )
        .center(Fill)
    ]
    .into()
}

fn list(a: &App) -> Element<'_> {
    let p = a.p;
    let mut filters = row![].spacing(4);
    for (s, f) in [
        ("All", Filter::All),
        ("Unread", Filter::Unread),
        ("Groups", Filter::Groups),
        ("Archive", Filter::Archived),
    ] {
        filters = filters.push(chip(p, s.into(), a.filter == f, M::Filter(f)));
    }
    let mut rows = column![];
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
    let start = ((a.list_y / ROW) as usize)
        .saturating_sub(3)
        .min(a.shown.len());
    let end = (start + (a.size.1 / ROW).ceil() as usize + 7).min(a.shown.len());
    rows = rows.push(gap(1., start as f32 * ROW));
    for i in start..end {
        let c = &a.chats[a.shown[i]];
        let active = a.thread.as_ref().is_some_and(|t| t.chat == c.id);
        let mut first = row![
            cut(heading(&c.name, p.ink)),
            meta(
                time(c.ts),
                if c.unread > 0 { p.accent } else { p.ink_muted }
            )
        ]
        .spacing(6);
        if c.pinned {
            first = first.push(draw(&icon::pin, 14., p.ink_muted));
        }
        let mut second = row![].spacing(5).align_y(Center);
        if !c.draft.is_empty() {
            second = second.push(cut(preview(format!("Draft: {}", c.draft), p.accent)));
        } else if let Some(l) = &c.last {
            if l.from_me {
                second = second.push(ticks(p, l.status));
            }
            second = second.push(cut(preview(
                if l.text.is_empty() { &l.kind } else { &l.text },
                p.ink_muted,
            )));
        }
        if c.unread > 0 {
            second = second.push(badge(p, c.unread));
        }
        let main = row![
            avatar(p, &c.id, &c.name, 48.),
            column![first, second].spacing(3).width(Fill)
        ]
        .spacing(12)
        .align_y(Center);
        rows = rows.push(
            row![
                button(main)
                    .width(Fill)
                    .padding(12)
                    .on_press(M::Open(c.id.clone()))
                    .style(flat(
                        active.then_some(p.surface_raised),
                        p.surface_raised,
                        p.ink,
                        12.
                    )),
                tool(p, &icon::down, M::ChatMenu(i))
            ]
            .height(ROW)
            .align_y(Center),
        );
    }
    rows = rows.push(gap(1., (a.shown.len() - end) as f32 * ROW));
    let top = column![
        row![
            title("Chats", p.ink),
            wide(),
            tool(p, &icon::newchat, M::Key(Shortcut::Search)),
            tool(p, &icon::down, M::Menu(Some(Menu::App)))
        ]
        .align_y(Center),
        text_input("Search or enter a phone number", &a.search)
            .id(SEARCH)
            .on_input(M::Search)
            .padding(10),
        filters
    ]
    .spacing(10)
    .padding(12)
    .height(LIST_TOP);
    let mut panel = column![top];
    if a.link != Link::Open {
        panel = panel.push(item(p, &icon::alert, "Offline · Reconnect", M::Reconnect));
    }
    boxed(
        panel.push(
            scrollable(rows)
                .height(Fill)
                .direction(thin())
                .style(scroll(p))
                .on_scroll(|v| M::ListScrolled(v.absolute_offset().y)),
        ),
        p.surface,
        0.,
    )
    .width(if a.size.0 < 800. {
        iced::Length::Fill
    } else {
        iced::Length::Fixed(362.)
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
    let mut label = column![cut(heading(who, p.ink))].width(Fill);
    if t.typing {
        label = label.push(preview("typing…", p.accent));
    }
    let header = boxed(
        row![
            avatar(p, &t.chat, who, 40.),
            label,
            tool(p, &icon::x, M::Close)
        ]
        .spacing(12)
        .align_y(Center),
        p.surface_rail,
        0.,
    )
    .padding(12);
    let mut messages = column![].spacing(6).padding(18).width(Fill);
    for m in &t.messages {
        let mut b = column![]
            .spacing(3)
            .max_width((a.size.0 - 480.).max(220.) * 0.78);
        if !m.from_me && t.chat.ends_with("@g.us") {
            b = b.push(strong(&m.sender_name, person(p, &m.sender_name).0));
        }
        if let Some((_, _, s, q)) = &m.quote {
            b = b.push(
                boxed(
                    column![strong(s, p.accent), preview(q, p.ink_muted)],
                    p.surface_raised,
                    6.,
                )
                .padding(6),
            );
        }
        if let Some(pic) = t.pictures.get(&m.id) {
            b = b.push(
                button(image(pic.clone()).width(210))
                    .on_press(M::File(m.id.clone()))
                    .padding(0),
            );
        } else if matches!(
            m.kind.as_str(),
            "image" | "video" | "audio" | "document" | "sticker" | "file"
        ) {
            let label = if a.fetching.contains(&m.id) {
                "Downloading…"
            } else if a.failed_to_load(&m.id) {
                "Retry download"
            } else {
                m.file_name.as_deref().unwrap_or(&m.kind)
            };
            b = b.push(
                button(preview(label, p.ink))
                    .style(flat(None, p.surface_raised, p.ink, 6.))
                    .on_press(M::File(m.id.clone())),
            );
        }
        if !m.text.is_empty() {
            b = b.push(body(&m.text, p.ink));
        }
        if !m.reactions.is_empty() {
            b = b.push(preview(&m.reactions, p.ink));
        }
        let mut foot = row![meta(time(m.ts), p.ink_muted)]
            .spacing(5)
            .align_y(Center);
        if m.from_me {
            foot = foot.push(ticks(p, m.status));
            if m.status == 0 {
                foot = foot.push(button("Retry").on_press(M::Retry(m.id.clone())));
            }
        }
        foot = foot.push(
            button(draw(&icon::down, 14., p.ink_muted))
                .padding(1)
                .style(flat(None, p.surface_raised, p.ink, 4.))
                .on_press(M::Menu(Some(Menu::Message(m.id.clone())))),
        );
        let bubble = boxed(
            b.push(foot),
            if m.from_me { p.bubble_out } else { p.bubble_in },
            12.,
        )
        .padding([7, 12]);
        let line = container(bubble).width(Fill);
        messages = messages.push(if m.from_me { line.align_x(Right) } else { line });
    }
    let history = scrollable(messages)
        .id(THREAD)
        .height(Fill)
        .style(scroll(p))
        .anchor_bottom()
        .on_scroll(|v| {
            let overflow = v.content_bounds().height - v.bounds().height;
            M::ThreadScrolled {
                from_top: overflow - v.absolute_offset().y,
                overflow,
            }
        });
    let mut area = stack![];
    if a.pattern {
        area = area.push(
            draw(&icon::doodle, 500., p.doodle)
                .width(Fill)
                .height(Fill)
                .content_fit(iced::ContentFit::Cover),
        );
    }
    let mut pane = column![header, area.push(history).height(Fill).width(Fill)];
    if let Some(r) = &t.reply {
        pane = pane.push(
            boxed(
                row![
                    cut(body(format!("{}: {}", r.name, r.text), p.ink)),
                    tool(p, &icon::x, M::Unreply)
                ]
                .align_y(Center),
                p.surface_raised,
                8.,
            )
            .padding(8),
        );
    }
    let editor = text_editor(&a.draft)
        .id(COMPOSER)
        .placeholder("Type a message")
        .padding(12)
        .on_action(M::Edit)
        .key_binding(|k| {
            if k.key == keyboard::Key::Named(keyboard::key::Named::Enter) && !k.modifiers.shift() {
                Some(text_editor::Binding::Custom(M::Submit))
            } else {
                text_editor::Binding::from_key_press(k)
            }
        });
    boxed(
        pane.push(
            boxed(
                row![
                    tool(p, &icon::clip, M::Attach),
                    editor,
                    round(&icon::send, M::Submit, Some(p.send), p.accent, p.on_send)
                ]
                .spacing(8)
                .align_y(Center),
                p.surface,
                0.,
            )
            .padding(10),
        ),
        p.ground,
        0.,
    )
    .width(Fill)
    .height(Fill)
    .into()
}
