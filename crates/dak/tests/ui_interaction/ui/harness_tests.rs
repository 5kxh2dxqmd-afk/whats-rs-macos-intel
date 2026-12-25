//! End-to-end interactions driven through the real iced widget tree.
//!
//! Coordinates are never hard-coded: labels are found through iced's layout
//! operation and clicked at their laid-out positions. The only derived point is
//! the round jump-to-latest button (bottom-right of the thread viewport), which
//! has no text; it is computed from the live thread scrollable bounds.

use super::*;

fn assert_close(actual: f32, expected: f32, tolerance: f32, what: &str) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{what}: expected {expected:.2} ± {tolerance:.2}, got {actual:.2}"
    );
}

fn take_matching<T>(items: Vec<T>, pred: impl Fn(&T) -> bool) -> (Vec<T>, Vec<T>) {
    items.into_iter().partition(|item| pred(item))
}

#[test]
fn boots_linked_offline_with_synthetic_chats() {
    let mut h = Harness::new();

    // Two chats have unread messages (1 + 2), so the window title says (2).
    assert_eq!(h.title(), "(2) Dak");
    assert!(h.thread_chat().is_none(), "no chat should be open at boot");
    assert!(h.has_text("Aarav Short", Scope::List));
    assert!(h.has_text("Meera Long", Scope::List));
    assert!(h.has_text("Kiran Unread", Scope::List));
    // Starting up is not an outage: nothing is said at first.
    assert!(!h.has_text("No connection", Scope::Window) && !h.has_text("Connecting…", Scope::Window));
    let outage = h.app().outage;
    h.system(Message::StillDown { outage, notice: Notice::Connecting });
    assert!(h.has_text("Connecting…", Scope::Window));
    h.system(Message::StillDown { outage: outage + 1, notice: Notice::Offline });
    assert!(!h.has_text("No connection", Scope::Window), "a timer from another outage is ignored");
    h.system(Message::StillDown { outage, notice: Notice::Offline });
    assert!(h.has_text("No connection", Scope::Window) && h.has_text("Retry", Scope::Window));
    assert!(h.has_text("short message 4", Scope::List));
    assert!(h.has_text("long message 180", Scope::List));
}

#[test]
fn opens_short_chat_focuses_composer_and_sends_a_message() {
    let mut h = Harness::new();
    h.click_text("Aarav Short", Scope::List);

    assert_eq!(h.thread_chat(), Some(SHORT_ID), "{}", h.diagnostics());
    assert_eq!(h.thread_len(), SHORT_TOTAL);
    assert_eq!(h.thread_limit(), PAGE);
    assert!(h.focused(COMPOSER), "opening a chat must focus the composer");
    assert!(h.has_text("short message 1", Scope::Thread));
    assert!(h.has_text("short message 4", Scope::Thread));
    assert!(!h.has_text("long message 180", Scope::Thread));
    assert_eq!(h.title(), "(2) Dak", "the other chats' unread counts are still in the title");

    let commands = h.take_commands();
    let (reads, rest) = take_matching(commands, |c| matches!(c, Command::Read { chat } if chat == SHORT_ID));
    assert_eq!(reads.len(), 1, "opening a focused chat asks the engine to mark it read");
    assert!(rest.is_empty(), "unexpected commands on open: {rest:?}");

    // Real text-editor key events, then Enter to submit.
    h.type_text("hello from short");
    assert_eq!(h.composer_text(), "hello from short");
    h.press_enter();
    assert_eq!(h.composer_text(), "", "sending clears the composer");

    let commands = h.take_commands();
    let (sends, rest) = take_matching(commands, |c| {
        matches!(c, Command::Send { chat, text, quote: None } if chat == SHORT_ID && text == "hello from short")
    });
    assert_eq!(sends.len(), 1, "Enter should send the typed text to the open chat");
    // Typing also announced "typing…" to the bridge; nothing else should be here.
    assert!(
        rest.iter().all(|c| matches!(c, Command::Typing { chat, active: true } if chat == SHORT_ID)),
        "unexpected commands after submit: {rest:?}"
    );
}

#[test]
fn switches_between_long_and_short_chats_with_drafts_and_fresh_scroll() {
    let mut h = Harness::new();

    h.click_text("Meera Long", Scope::List);
    assert_eq!(h.thread_chat(), Some(LONG_ID), "{}", h.diagnostics());
    assert_eq!(h.thread_len(), PAGE, "a long chat opens with its newest page");
    assert_eq!(h.thread_limit(), PAGE);
    assert!(h.has_text("long message 180", Scope::Thread));
    assert!(!h.has_text("long message 001", Scope::Thread));
    let sv = h.thread_scroll().expect("thread scroll state");
    assert!(!sv.show_jump && sv.following && sv.gap <= 0.5, "{sv:?}");
    let view = h.thread_scrollable();
    assert_close(view.translation.y, view.overflow().y, 1.0, "long chat opens pinned at newest");
    assert!(h.focused(COMPOSER));

    // Type an unsent draft in the long chat.
    h.type_text("unsent long draft");
    assert_eq!(h.composer_text(), "unsent long draft");

    // Scroll the long chat far up (loads an older page and offers jump).
    h.wheel(view::THREAD, 400.0, 0.0);
    assert!(h.thread_len() > PAGE, "wheel to the top should paginate");
    assert!(h.thread_scroll().unwrap().show_jump);
    assert!(!h.has_text("long message 180", Scope::Thread));

    // Switch to the short chat: different messages, no leaked draft, and a
    // fresh page.
    h.click_text("Aarav Short", Scope::List);
    assert_eq!(h.thread_chat(), Some(SHORT_ID), "{}", h.diagnostics());
    assert_eq!(h.thread_len(), SHORT_TOTAL);
    assert_eq!(h.composer_text(), "", "a draft must not leak to another chat");
    assert!(h.has_text("short message 1", Scope::Thread));
    assert!(!h.has_text("long message 180", Scope::Thread));
    assert!(h.focused(COMPOSER), "switching chats must focus the composer again");
    assert!(!h.thread_scroll().unwrap().show_jump);

    // Back to the long chat: draft restored, newest page re-loaded at bottom.
    h.click_text("Meera Long", Scope::List);
    assert_eq!(h.thread_chat(), Some(LONG_ID), "{}", h.diagnostics());
    assert_eq!(h.composer_text(), "unsent long draft");
    assert_eq!(h.thread_len(), PAGE, "re-opening resets the loaded window");
    assert!(!h.has_text("long message 061", Scope::Thread));
    assert!(h.has_text("long message 180", Scope::Thread), "re-opened chat must show the newest page");
    let view = h.thread_scrollable();
    assert_close(view.translation.y, view.overflow().y, 1.0, "re-opened chat must open pinned at newest");
    let sv = h.thread_scroll().expect("thread scroll state");
    assert!(!sv.show_jump && sv.following && sv.gap <= 0.5, "re-open left above newest: {sv:?}");
}

/// Known product regression this harness found:
/// after opening a long chat, switching to a short chat and switching back,
/// the first wheel-up is swallowed as a "stale" viewport report and snaps back
/// to the newest message. It happens because the fresh `Thread` starts with
/// `settling = true`, but iced's scrollable suppresses `on_scroll` when the
/// viewport is identical to its last report, so `settling` never clears.
#[test]
fn reopened_long_chat_accepts_the_first_wheel_up() {
    let mut h = Harness::new();
    h.click_text("Meera Long", Scope::List);
    assert!(h.has_text("long message 180", Scope::Thread));
    h.click_text("Aarav Short", Scope::List);
    assert_eq!(h.thread_chat(), Some(SHORT_ID));
    h.click_text("Meera Long", Scope::List);
    assert_eq!(h.thread_chat(), Some(LONG_ID));
    assert!(h.has_text("long message 180", Scope::Thread));
    // Iced may omit a passive viewport report. The first real wheel gesture
    // still has to scroll, even if the thread is marked as settling.
    h.wheel(view::THREAD, 400.0, 0.0);
    assert!(h.thread_scroll().unwrap().show_jump, "first wheel up after switching back was swallowed: {}", h.diagnostics());
    assert!(h.thread_len() > PAGE, "first wheel up after switching back should paginate: {}", h.diagnostics());
}

#[test]
fn long_chat_wheel_up_paginates_keeps_position_and_jump_latest_returns() {
    let mut h = Harness::new();
    h.click_text("Meera Long", Scope::List);
    assert_eq!(h.thread_chat(), Some(LONG_ID));
    assert_eq!(h.thread_len(), 60);
    assert_eq!(h.thread_limit(), 60);
    assert_eq!(h.thread_first(), Some("long message 121"));
    assert!(h.has_text("long message 180", Scope::Thread));
    assert!(!h.has_text("long message 121", Scope::Thread));

    let initial = h.thread_scrollable();
    let initial_overflow = initial.overflow().y;
    assert!(initial_overflow > 1000.0, "synthetic long chat should overflow: {initial:?}");
    assert_close(initial.translation.y, initial_overflow, 1.0, "initial bottom");

    // First wheel to the oldest loaded message: loads page 2 and anchors the
    // same visible messages in place.
    h.wheel(view::THREAD, 400.0, 0.0);
    assert_eq!(h.thread_len(), 120, "{}", h.diagnostics());
    assert_eq!(h.thread_limit(), 120);
    assert_eq!(h.thread_first(), Some("long message 061"));
    let sv = h.thread_scroll().expect("scroll state");
    assert!(sv.show_jump, "reading older messages must offer jump-to-latest");
    assert!(!sv.following, "reading older messages must stop following new arrivals");
    assert!(h.has_text("long message 121", Scope::Thread), "{}", h.diagnostics());
    assert!(!h.has_text("long message 101", Scope::Thread), "window jumped instead of anchoring: {}", h.diagnostics());
    assert!(!h.has_text("long message 180", Scope::Thread));
    let after_first = h.thread_scrollable();
    let new_overflow = after_first.overflow().y;
    assert!(new_overflow > initial_overflow + 1000.0);
    // With anchor_bottom, translation = overflow - distance_from_bottom.
    // Keeping the reading position means distance_from_bottom stays equal to
    // the old overflow, so the top edge moves down by the newly prepended height.
    assert_close(
        after_first.translation.y,
        new_overflow - initial_overflow,
        2.0,
        "older page should keep the same messages in view",
    );

    // Second wheel to the top of the now-loaded window loads the final page.
    h.wheel(view::THREAD, 400.0, 0.0);
    assert_eq!(h.thread_len(), LONG_TOTAL, "{}", h.diagnostics());
    assert_eq!(h.thread_limit(), LONG_TOTAL);
    assert_eq!(h.thread_first(), Some("long message 001"));
    assert!(h.thread_scroll().unwrap().show_jump);
    assert!(h.has_text("long message 061", Scope::Thread), "{}", h.diagnostics());
    assert!(!h.has_text("long message 001", Scope::Thread), "window jumped instead of anchoring: {}", h.diagnostics());
    let after_second = h.thread_scrollable();
    assert!(after_second.overflow().y > new_overflow + 1000.0);

    // The floating jump-to-latest button is found from the live thread bounds.
    let jump_point = h.jump_latest_point();
    let thread_bounds = h.thread_scrollable().bounds;
    assert!(thread_bounds.contains(jump_point), "derived jump point must be inside the thread viewport");

    // An ordinary click on the button must reach JumpLatest (not a message).
    h.click_jump_latest();
    assert_eq!(h.thread_chat(), Some(LONG_ID), "jump button must not change chats");
    let sv = h.thread_scroll().expect("scroll state after jump");
    assert!(!sv.show_jump, "jump-to-latest must hide the button: {sv:?}");
    assert!(sv.following, "jump-to-latest must resume following");
    assert_close(sv.gap, 0.0, 1.0, "jump-to-latest must land at the newest message");
    assert!(h.has_text("long message 180", Scope::Thread), "{}", h.diagnostics());
    assert_eq!(h.thread_len(), LONG_TOTAL, "jump must not discard the loaded history");
    let at_bottom = h.thread_scrollable();
    assert_close(at_bottom.translation.y, at_bottom.overflow().y, 1.0, "jump-to-latest visual bottom");
    assert!(!h.has_text("long message 061", Scope::Thread));

    // A short scroll up offers jump again; since all history is loaded it must
    // not paginate. Clicking jump returns to the newest message once more.
    h.wheel(view::THREAD, 8.0, 0.0);
    let sv = h.thread_scroll().expect("scroll state after small wheel");
    assert!(sv.show_jump, "scrolling up should show jump-to-latest: {sv:?}");
    assert!(!sv.following);
    assert_eq!(h.thread_len(), LONG_TOTAL, "no more pages to load");
    assert_eq!(h.thread_limit(), LONG_TOTAL);
    h.click_jump_latest();
    let sv = h.thread_scroll().expect("scroll state after second jump");
    assert!(!sv.show_jump && sv.following, "{sv:?}");
    assert!(h.has_text("long message 180", Scope::Thread));
}

#[test]
fn chat_menu_opens_by_right_click_dismisses_without_click_through_and_runs_actions() {
    let mut h = Harness::new();

    // Right-click a chat row: the real mouse_area opens the Chat menu.
    h.right_click_text("Meera Long", Scope::List);
    assert!(
        matches!(&h.app().menu, Some(Menu::Chat { id, .. }) if id == LONG_ID),
        "right-click should open the chat menu: {:?}",
        h.app().menu
    );
    assert!(h.thread_chat().is_none(), "opening a menu must not open the chat");
    for label in ["Pin", "Archive", "Mute for 8 hours", "Mark read"] {
        assert!(h.has_text(label, Scope::Window), "chat menu should show {label:?}");
    }

    // Clicking the avatar area of another row (left of the popup) must hit the
    // full-window dismiss layer, not the chat row underneath.
    let avatar = h.avatar_point("Aarav Short");
    h.click(avatar);
    assert!(h.app().menu.is_none(), "clicking outside should dismiss the menu");
    assert!(h.thread_chat().is_none(), "click-through opened a chat under the dismiss layer");

    // The same point now opens the chat, proving the dismiss test was meaningful.
    h.click(avatar);
    assert_eq!(h.thread_chat(), Some(SHORT_ID), "{}", h.diagnostics());

    // Escape closes an open menu first and leaves the chat open.
    h.right_click_text("Kiran Unread", Scope::List);
    assert!(matches!(h.app().menu, Some(Menu::Chat { .. })));
    h.press_escape();
    assert!(h.app().menu.is_none(), "Escape should dismiss the open menu");
    assert_eq!(h.thread_chat(), Some(SHORT_ID), "Escape dismissed the menu, not the chat");
    h.take_commands();

    // Menu item click: Pin, sent as a Flag command, closes the menu and keeps
    // the chat open.
    h.right_click_text("Aarav Short", Scope::List);
    assert!(h.has_text("Close chat", Scope::Window), "active chat menu should offer Close chat");
    h.click_text("Pin", Scope::Window);
    assert!(h.app().menu.is_none(), "choosing a menu item should close the menu");
    let commands = h.take_commands();
    let (flags, rest) = take_matching(commands, |c| {
        matches!(c, Command::Flag { chat, flag: Flag::Pinned(true) } if chat == SHORT_ID)
    });
    assert_eq!(flags.len(), 1, "Pin should send Command::Flag(Pinned(true)); got {rest:?}");
    assert!(rest.is_empty(), "unexpected commands after Pin: {rest:?}");
    assert_eq!(h.thread_chat(), Some(SHORT_ID));

    // Close chat from the same menu.
    h.right_click_text("Aarav Short", Scope::List);
    h.click_text("Close chat", Scope::Window);
    assert!(h.thread_chat().is_none(), "Close chat should close the thread");
    assert!(h.app().menu.is_none());

    // Message menu via right-click on a real message label.
    h.click_text("Aarav Short", Scope::List);
    h.right_click_text("short message 2", Scope::Thread);
    assert!(
        matches!(&h.app().menu, Some(Menu::Message(id)) if id == "short-002"),
        "right-click a message opens its menu: {:?}",
        h.app().menu
    );
    assert!(h.has_text("Reply", Scope::Window));
    assert!(h.has_text("Copy", Scope::Window));
    assert!(!h.has_text("Mute for 8 hours", Scope::Window), "message menu must not contain chat actions");

    h.click_text("Reply", Scope::Window);
    assert!(h.app().menu.is_none());
    assert!(h.has_reply(), "Reply should set the reply bar");
    h.press_escape();
    assert!(!h.has_reply(), "Escape should clear a pending reply before closing the chat");
    assert_eq!(h.thread_chat(), Some(SHORT_ID), "chat stays open after clearing reply");

    // Copy returns a clipboard task; the harness executes it and we assert the
    // exact message text reached the clipboard.
    h.right_click_text("short message 2", Scope::Thread);
    h.click_text("Copy", Scope::Window);
    assert!(h.app().menu.is_none());
    assert_eq!(h.clipboard_text().as_deref(), Some("short message 2"));
    h.take_commands();

    // Double-clicking beside a message replies to it; on the bubble it does not.
    h.double_click_from_text("short message 2", 0.0);
    assert!(!h.has_reply(), "a double-click on the bubble is not a reply");
    h.click_beside("short message 2");
    assert!(!h.has_reply(), "one click is not a reply");
    h.double_click_beside("short message 2");
    assert!(h.has_reply(), "a double-click beside the message replies to it");
    h.press_escape();
    h.take_commands();

    // Actions on the message reach the engine with this message's id.
    h.right_click_text("short message 2", Scope::Thread);
    h.click_text("Star", Scope::Window);
    h.right_click_text("short message 2", Scope::Thread);
    h.click_text("Pin", Scope::Window);
    h.right_click_text("short message 2", Scope::Thread);
    h.click_text("Delete", Scope::Window);
    assert!(h.has_text("Delete message?", Scope::Window), "deleting asks first");
    h.click_text("Delete for me", Scope::Window);
    assert!(h.app().menu.is_none());
    h.right_click_text("short message 2", Scope::Thread);
    h.click_text("Forward", Scope::Window);
    assert!(h.has_text("Forward to", Scope::Window));
    h.press_escape();
    assert!(h.app().menu.is_none(), "Escape closes the forward picker");
    assert_eq!(h.thread_chat(), Some(SHORT_ID));
    let sent = h.take_commands();
    assert!(sent.iter().any(|c| matches!(c, Command::Star { id, starred: true, .. } if id == "short-002")), "{sent:?}");
    assert!(sent.iter().any(|c| matches!(c, Command::Pin { id, pinned: true, .. } if id == "short-002")), "{sent:?}");
    assert!(sent.iter().any(|c| matches!(c, Command::Remove { id, everyone: false, .. } if id == "short-002")), "{sent:?}");
    assert!(!sent.iter().any(|c| matches!(c, Command::Forward { .. })));
}

#[test]
fn app_menu_settings_search_and_logout_confirmation() {
    let mut h = Harness::new();

    // App menu (opened from the header's icon button in the app; the icon has
    // no text, so the equivalent state transition is injected here).
    h.system(Message::Menu(Some(Menu::App)));
    assert_eq!(h.app().menu, Some(Menu::App));
    for label in ["New group", "Archived", "Starred messages", "Select chats", "Mark all as read", "App lock", "Log out"] {
        assert!(h.has_text(label, Scope::Window), "app menu should show {label:?}");
    }
    h.press_escape();
    assert!(h.app().menu.is_none());

    // Our own page takes the list's place; Escape goes back one page at a time.
    h.system(Message::Go(Screen::You(Page::Home)));
    h.click_text("Chats", Scope::Window);
    assert_eq!(h.app().screen, Screen::You(Page::Chats));
    assert!(h.has_text("System default", Scope::Window));
    h.click_text("Dark", Scope::Window);
    assert_eq!(h.app().look(), Look::Dark);
    h.click_text("Enter is send", Scope::Window);
    assert!(!h.app().side.on("enter_sends"));
    assert_eq!(h.app().store.meta("enter_sends").unwrap().as_deref(), Some("off"));
    h.press_escape();
    assert_eq!(h.app().screen, Screen::You(Page::Home));
    assert!(h.has_text("Keyboard shortcuts", Scope::Window));
    h.press_escape();
    assert_eq!(h.app().screen, Screen::Chats);
    h.take_commands();

    // Logout is a confirmation; Escape and Cancel dismiss it without a command.
    h.system(Message::Menu(Some(Menu::LogOut)));
    assert!(h.has_text("Log out of Dak?", Scope::Window));
    assert!(h.has_text("Confirm logout", Scope::Window));
    h.press_escape();
    assert!(h.app().menu.is_none());
    assert!(h.take_commands().is_empty(), "Escape on logout confirmation must not log out");

    h.system(Message::Menu(Some(Menu::LogOut)));
    h.click_text("Cancel", Scope::Window);
    assert!(h.app().menu.is_none());
    assert!(h.take_commands().is_empty(), "Cancel must not log out");

    h.system(Message::Menu(Some(Menu::LogOut)));
    h.click_text("Confirm logout", Scope::Window);
    let commands = h.take_commands();
    assert_eq!(commands.iter().filter(|c| matches!(c, Command::Logout)).count(), 1);
    assert!(h.app().menu.is_none());

    // Ctrl+K / Ctrl+N: jump to Chats, focus the search box, select its text.
    h.press_search_shortcut();
    assert_eq!(h.app().screen, Screen::Chats);
    assert!(h.focused(SEARCH), "search shortcut should focus the search input");
    h.type_text("Meera");
    assert_eq!(h.probe().input(SEARCH).map(|i| i.text.clone()).as_deref(), Some("Meera"));
    assert!(h.has_text("Meera Long", Scope::List));
    assert!(!h.has_text("Aarav Short", Scope::List), "search should filter the chat list");
    h.press_escape();
    assert!(h.has_text("Aarav Short", Scope::List), "Escape clears search before closing a chat");
}

#[test]
fn resize_dismisses_menu_and_keeps_thread_usable_in_narrow_layout() {
    let mut h = Harness::new();
    h.click_text("Meera Long", Scope::List);
    h.right_click_text("Meera Long", Scope::List);
    assert!(matches!(h.app().menu, Some(Menu::Chat { .. })));

    // A window resize dismisses popups (the view would otherwise misplace them).
    h.resize(720.0, 600.0);
    assert!(h.app().menu.is_none(), "resizing should dismiss an open menu");
    assert_eq!(h.thread_chat(), Some(LONG_ID), "resizing keeps the open chat");
    assert!(h.has_text("long message 180", Scope::Thread), "{}", h.diagnostics());
    assert!(h.thread_scrollable().bounds.width > 0.0, "thread viewport stays laid out in narrow layout");

    // In narrow mode the list is hidden; the thread keeps working and jump
    // latest can still be reached from its live bounds.
    h.wheel(view::THREAD, 8.0, 0.0);
    let sv = h.thread_scroll().expect("scroll state");
    assert!(sv.show_jump, "wheel should still scroll the narrow thread: {sv:?}");
    h.click_jump_latest();
    assert!(h.has_text("long message 180", Scope::Thread));
    assert!(!h.thread_scroll().unwrap().show_jump);

    h.resize(1180.0, 760.0);
    assert!(h.has_text("Aarav Short", Scope::List), "chat list returns in wide layout");
    assert_eq!(h.thread_chat(), Some(LONG_ID));
    assert!(h.has_text("long message 180", Scope::Thread));
}

/// The three dots at the end of the chat's header.
fn open_chat_menu(h: &mut Harness) {
    h.click_text("Aarav Short", Scope::List);
    h.take_commands();
    h.click(Point::new(1180.0 - 32.0, super::frame::BAR_H + 25.0));
    assert_eq!(h.app().menu, Some(Menu::Thread));
}

#[test]
fn chat_menu_has_whatsapps_entries_and_asks_before_deleting() {
    let mut h = Harness::new();
    open_chat_menu(&mut h);
    for label in ["Contact info", "Search", "Select messages", "Mute notifications", "Disappearing messages", "Export chat", "Close chat", "Send call link", "Block", "Clear chat", "Delete chat"] {
        assert!(h.has_text(label, Scope::Window), "missing {label:?}");
    }
    h.click_text("Mute notifications", Scope::Window);
    h.click_text("Always", Scope::Window);
    let sent = h.take_commands();
    assert!(matches!(&sent[..], [Command::Flag { chat, flag: Flag::MutedUntil(9_007_199_254_740_991) }] if chat == SHORT_ID), "{sent:?}");

    h.click(Point::new(1180.0 - 32.0, super::frame::BAR_H + 25.0));
    h.click_text("Clear chat", Scope::Window);
    assert!(h.take_commands().is_empty(), "clearing asks first");
    h.click_text("Cancel", Scope::Window);
    assert!(h.take_commands().is_empty());
    h.click(Point::new(1180.0 - 32.0, super::frame::BAR_H + 25.0));
    h.click_text("Delete chat", Scope::Window);
    h.click_text("Delete chat", Scope::Window);
    let sent = h.take_commands();
    assert!(sent.iter().any(|c| matches!(c, Command::DeleteChat { chat } if chat == SHORT_ID)), "{sent:?}");
    assert!(h.thread_chat().is_none());
}

#[test]
fn selecting_messages_acts_on_the_ticked_ones() {
    let mut h = Harness::new();
    open_chat_menu(&mut h);
    h.click_text("Select messages", Scope::Window);
    assert!(h.has_text("0 selected", Scope::Window));
    h.click_text("short message 2", Scope::Thread);
    assert!(h.has_text("1 selected", Scope::Window));
    h.click_text("short message 2", Scope::Thread);
    assert!(h.has_text("0 selected", Scope::Window));
    h.click_text("short message 2", Scope::Thread);
    assert_eq!(h.app().ticked(), ["short-002"]);
    h.press_escape();
    assert!(!h.has_text("1 selected", Scope::Window), "Escape ends selecting");
    assert_eq!(h.thread_chat(), Some(SHORT_ID));
}

#[test]
fn searching_a_chat_scrolls_to_an_old_message() {
    let mut h = Harness::new();
    h.click_text("Meera Long", Scope::List);
    assert!(!h.has_text("long message 040", Scope::Thread));
    h.click(Point::new(1180.0 - 32.0, super::frame::BAR_H + 25.0));
    h.click_text("Search", Scope::Window);
    h.type_text("message 040");
    assert_eq!(h.app().find.0, "message 040");
    h.click_text("long message 040", Scope::Window);
    assert!(h.app().menu.is_none());
    assert!(h.has_text("long message 040", Scope::Thread), "{}", h.diagnostics());
}

#[test]
fn dragging_the_edge_resizes_the_list_and_is_remembered() {
    let mut h = Harness::new();
    h.click_text("Aarav Short", Scope::List);
    let edge = view::RAIL_W + view::LIST_W;
    let drag = |h: &mut Harness, from: f32, to: f32| {
        h.move_to(Point::new(from, 300.0));
        h.button(mouse::Button::Left, true, Point::new(from, 300.0));
        h.move_to(Point::new(to, 300.0));
        h.button(mouse::Button::Left, false, Point::new(to, 300.0));
    };
    drag(&mut h, edge + 1.0, edge + 81.0);
    assert_eq!(h.app().list_width(), view::LIST_W + 80.0);
    assert_eq!(h.app().store.meta("list_w").unwrap().as_deref(), Some("460"));
    h.move_to(Point::new(300.0, 300.0));
    assert_eq!(h.app().list_width(), view::LIST_W + 80.0, "letting go ends it");
    drag(&mut h, edge + 80.0, 10.0);
    assert_eq!(h.app().list_width(), 280.0, "neither side can vanish");
    assert_eq!(h.thread_chat(), Some(SHORT_ID));
}

#[test]
fn profile_and_privacy_changes_are_sent_and_shown_at_once() {
    let mut h = Harness::new();
    let account = crate::engine::Account { name: "Asha".into(), about: "Busy".into(), privacy: [("last", "all"), ("online", "all"), ("readreceipts", "all"), ("groupadd", "all")].map(|(k, v)| (k.to_owned(), v.to_owned())).into(), ..Default::default() };
    h.system(Message::Go(Screen::You(Page::Profile)));
    assert!(h.take_commands().iter().any(|c| matches!(c, Command::Account)));
    h.system(Message::Engine(Update::Account(account)));
    h.click_text("Asha", Scope::Window);
    h.system(Message::Panel(Do::Type(panels::Field::Name, "Asha K".into())));
    h.system(Message::Panel(Do::Save));
    assert!(h.has_text("Asha K", Scope::Window));
    assert!(matches!(&h.take_commands()[..], [Command::Profile { name: Some(n), about: None, username: None }] if n == "Asha K"));

    h.system(Message::Go(Screen::You(Page::Privacy)));
    h.click_text("Last seen and online", Scope::Window);
    h.click_text("Nobody", Scope::Window);
    assert!(matches!(&h.take_commands()[..], [Command::Privacy { name: "last", value }] if value == "none"));
    h.press_escape();
    assert!(h.has_text("Nobody", Scope::Window), "the choice shows on the page before");
    h.click_text("Default message timer", Scope::Window);
    h.click_text("7 days", Scope::Window);
    assert!(matches!(h.take_commands()[..], [Command::Timer { seconds: 604_800 }]));
}

#[test]
fn chats_can_be_selected_and_changed_together() {
    let mut h = Harness::new();
    h.system(Message::Panel(Do::Select(true)));
    h.click_text("Aarav Short", Scope::List);
    h.click_text("Meera Long", Scope::List);
    assert!(h.thread_chat().is_none(), "ticking does not open the chat");
    assert!(h.has_text("2 selected", Scope::Window));
    h.system(Message::Panel(Do::Bulk(panels::Bulk::Archive)));
    let sent = h.take_commands();
    assert_eq!(sent.iter().filter(|c| matches!(c, Command::Flag { flag: Flag::Archived(true), .. })).count(), 2, "{sent:?}");
    assert!(h.app().side.picked.is_none());
}

#[test]
fn search_shows_messages_and_opens_them_where_they_are() {
    let mut h = Harness::new();
    h.system(Message::Search("message 040".into()));
    let path = h.app().store.path().unwrap();
    let hits = crate::store::search(&path, "message 040").unwrap();
    assert!(!hits.messages.is_empty());
    let first = hits.messages[0].clone();
    h.system(Message::Panel(Do::Searched("other".into(), hits.clone())));
    assert!(h.app().side.hits.messages.is_empty(), "an answer to older words is dropped");
    h.system(Message::Panel(Do::Searched("message 040".into(), hits)));
    assert!(h.has_text("Messages", Scope::List));
    h.system(Message::Panel(Do::Show(first.chat.clone(), first.id.clone())));
    assert_eq!(h.thread_chat(), Some(first.chat.as_str()));
    assert!(h.app().thread.as_ref().unwrap().messages.iter().any(|m| m.id == first.id));
    h.system(Message::Search("zzzz nothing".into()));
    h.system(Message::Panel(Do::Searched("zzzz nothing".into(), Default::default())));
    assert!(h.has_text("No chats, contacts or messages found", Scope::List));
}

#[test]
fn a_new_group_needs_a_name_and_people() {
    let mut h = Harness::new();
    h.app_store_contact("919833333333@s.whatsapp.net", "Zoya Contact");
    h.system(Message::Go(Screen::NewGroup));
    h.click_text("Zoya Contact", Scope::Window);
    h.system(Message::Panel(Do::Create));
    assert!(h.take_commands().is_empty(), "no name yet");
    h.system(Message::Panel(Do::Type(panels::Field::Group, "Trip".into())));
    h.click_text("Create group", Scope::Window);
    assert!(matches!(&h.take_commands()[..], [Command::Group { name, people }] if name == "Trip" && people.len() == 1));
}

#[test]
fn the_lock_hides_everything_until_the_password() {
    let mut h = Harness::new();
    h.click_text("Aarav Short", Scope::List);
    h.system(Message::Panel(Do::Lock));
    assert_eq!(h.app().screen, Screen::You(Page::Lock), "asks for a password first");
    let type_in = |h: &mut Harness, f, s: &str| h.system(Message::Panel(Do::Type(f, s.into())));
    type_in(&mut h, panels::Field::Password, "secret1");
    type_in(&mut h, panels::Field::Again, "secret2");
    h.system(Message::Panel(Do::SetLock));
    assert!(h.has_text("The passwords are not the same", Scope::Window));
    type_in(&mut h, panels::Field::Again, "secret1");
    h.system(Message::Panel(Do::SetLock));
    let kept = h.app().store.meta("lock").unwrap().unwrap();
    assert!(kept.starts_with("$argon2") && !kept.contains("secret1"));

    h.system(Message::Panel(Do::Lock));
    assert!(h.app().side.locked && h.thread_chat().is_none());
    assert!(h.has_text("Dak is locked", Scope::Window) && !h.has_text("Aarav Short", Scope::Window));
    h.take_commands();
    h.system(Message::Open(SHORT_ID.into()));
    h.press_search_shortcut();
    assert!(h.thread_chat().is_none() && h.take_commands().is_empty(), "nothing works behind the lock");
    type_in(&mut h, panels::Field::Password, "wrong");
    h.system(Message::Panel(Do::Unlock));
    assert!(h.app().side.locked && h.has_text("Wrong password", Scope::Window));
    type_in(&mut h, panels::Field::Password, "secret1");
    h.system(Message::Panel(Do::Unlock));
    assert!(!h.app().side.locked && h.has_text("Aarav Short", Scope::List));
}

#[test]
fn panels_slide_as_whatsapps_do_and_the_list_keeps_its_place() {
    use bubble::Turn;
    let mut h = Harness::new();
    let mut go = |to, want: Option<Turn>| {
        h.system(Message::Go(to));
        assert_eq!(h.app().turn.map(|t| t.1), want, "{to:?}");
        h.system(Message::Turned);
        assert!(h.app().turn.is_none());
    };
    go(Screen::You(Page::Home), None);
    go(Screen::You(Page::Profile), None);
    go(Screen::You(Page::Home), None);
    go(Screen::You(Page::Privacy), Some(Turn::Next));
    go(Screen::You(Page::Choose("last")), Some(Turn::Next));
    go(Screen::You(Page::Privacy), Some(Turn::Back));
    go(Screen::You(Page::Home), Some(Turn::Back));
    go(Screen::Chats, None);
    go(Screen::Starred, Some(Turn::Cover));
    go(Screen::Chats, Some(Turn::Uncover));
    assert!(h.has_text("Aarav Short", Scope::List));
}

#[test]
fn our_photo_can_be_seen_large_and_removed_only_after_asking() {
    let mut h = Harness::new();
    let me = h.app().side.me.clone().expect("our own number");
    h.system(Message::Engine(Update::Link { state: Link::Open, qr: None }));
    h.app_photo(&me, "missing.jpg");
    h.system(Message::Go(Screen::You(Page::Profile)));
    h.take_commands();
    h.system(Message::Menu(Some(Menu::OwnPhoto)));
    h.click_text("View photo", Scope::Window);
    assert_eq!(h.app().menu, Some(Menu::Photo(me.clone())));
    assert!(h.take_commands().iter().any(|c| matches!(c, Command::FullPhoto { chat } if *chat == me)));
    let dot = |v: u8| iced::widget::image::Handle::from_rgba(1, 1, vec![v; 4]);
    h.system(Message::Panel(Do::Viewed(me.clone(), true, Some(dot(1)))));
    let large = h.app().viewer.clone().unwrap().id();
    h.system(Message::Panel(Do::Viewed(me.clone(), false, Some(dot(2)))));
    assert_eq!(h.app().viewer.clone().unwrap().id(), large, "the small one never replaces it");
    h.press_escape();
    assert!(h.app().menu.is_none());

    h.system(Message::Menu(Some(Menu::OwnPhoto)));
    h.click_text("Remove photo", Scope::Window);
    assert!(h.has_text("Remove your profile photo?", Scope::Window));
    assert!(!h.take_commands().iter().any(|c| matches!(c, Command::OwnPhoto { .. })));
    h.click_text("Remove", Scope::Window);
    assert!(h.take_commands().iter().any(|c| matches!(c, Command::OwnPhoto { path: None })));
}

#[test]
fn a_notification_waits_for_its_photo_but_not_for_long() {
    let mut h = Harness::new();
    h.system(Message::Engine(Update::Link { state: Link::Open, qr: None }));
    let id = "short-001".to_owned();
    h.forget_photos();
    h.take_commands();
    h.only(Message::Engine(Update::Notify { chat: SHORT_ID.into(), id: id.clone() }));
    assert_eq!(h.app().notes.len(), 1);
    h.only(Message::Engine(Update::ProfilePhoto { chat: SHORT_ID.into(), path: None }));
    assert!(h.app().notes.is_empty(), "shown as soon as we know");
    h.system(Message::Engine(Update::Notify { chat: SHORT_ID.into(), id }));
    assert!(h.app().notes.is_empty(), "and at once from then on");
}
