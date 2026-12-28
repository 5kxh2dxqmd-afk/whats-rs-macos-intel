//! Account profile, privacy, and pictures through the Baileys bridge.

use super::*;
use crate::new_group::{CreateFailure, Created};
use crate::privacy::{PrivacyChoice, PrivacyKind};
use std::collections::HashSet;
use std::io::Write;

const NAME: &str = "me_name";
const ABOUT: &str = "me_about";

pub(super) enum Pending {
    Account {
        refresh_profile: bool,
    },
    Privacy(PrivacyKind),
    Name(String),
    About(String),
    Photo(tempfile::NamedTempFile),
    Avatar {
        id: String,
        full: bool,
    },
    Group {
        request: u64,
        subject: String,
        picture: Option<Result<Vec<u8>, ()>>,
    },
}

pub(super) fn command(
    w: &mut Worker<'_>,
    bridge: &mut Bridge,
    cmd: Command,
) -> crate::archive::Result<Option<Command>> {
    match cmd {
        Command::FetchAccountPrivacy => fetch_account(bridge),
        Command::SetAccountPrivacy { kind, choice } => {
            if crate::privacy::wire_set(kind, choice).is_some() {
                bridge.ask(
                    "setPrivacy",
                    json!({ "name": kind.wire_name(), "value": wire_choice(choice) }),
                    Request::Profile(Box::new(Pending::Privacy(kind))),
                );
            } else {
                w.ui.emit(Event::AccountPrivacyFailed { kind });
            }
        }
        Command::SetProfile { name, about } => {
            if name.is_none() && about.is_none() {
                return Ok(None);
            }
            // A fetch already in flight may return the old profile after a write.
            for (request, _) in bridge.pending.values_mut() {
                if let Request::Profile(pending) = request
                    && let Pending::Account { refresh_profile } = pending.as_mut()
                {
                    *refresh_profile = false;
                }
            }
            // Separate replies preserve a successful field if the other is rejected.
            if let Some(name) = name {
                bridge.ask(
                    "setProfile",
                    json!({ "name": name }),
                    Request::Profile(Box::new(Pending::Name(name))),
                );
            }
            if let Some(about) = about {
                bridge.ask(
                    "setProfile",
                    json!({ "about": about }),
                    Request::Profile(Box::new(Pending::About(about))),
                );
            }
        }
        Command::SetProfilePicture(jpeg) => {
            let file = w
                .dirs
                .as_ref()
                .ok_or_else(|| io::Error::other("account directory is unavailable"))
                .and_then(|dirs| stage_photo(&dirs.state, &jpeg));
            match file {
                Ok(file) if file.path().to_str().is_some() => {
                    let params = json!({ "path": file.path().to_str() });
                    bridge.ask(
                        "setPhoto",
                        params,
                        Request::Profile(Box::new(Pending::Photo(file))),
                    );
                }
                _ => photo_error(w),
            }
        }
        Command::FetchAvatar { id, full, .. } => fetch_avatar(w, bridge, id, full),
        Command::CreateGroup {
            request,
            subject,
            members,
            picture,
        } => {
            let subject = subject.trim().to_owned();
            match group_people(w.me.as_deref(), &subject, members) {
                Ok(people) => {
                    // Snapshot the selected JPEG before the RPC. A deleted or
                    // replaced staging file must not change a later upload.
                    let picture = picture.map(|path| {
                        let dirs = w.dirs.as_ref().ok_or(())?;
                        super::groups::read_new_picture(&dirs.media_cache_dir(), &path)
                            .map_err(|_| ())
                    });
                    bridge.ask(
                        "createGroup",
                        json!({ "name": subject, "people": people }),
                        Request::Profile(Box::new(Pending::Group {
                            request,
                            subject,
                            picture,
                        })),
                    );
                }
                Err(failure) => group_result(w, request, Err(failure)),
            }
        }
        unhandled => return Ok(Some(unhandled)),
    }
    Ok(None)
}

fn created_group(value: &Value) -> Option<&str> {
    value.get("ok")?["chat"]
        .as_str()
        .filter(|id| super::groups::group_id(id))
}

/// Extract the one photo upload for a confirmed group creation. Run
/// `response` before dispatching the returned command so the chat is filed.
pub(super) fn group_picture(pending: &mut Pending, value: &Value) -> Option<Command> {
    let Pending::Group { picture, .. } = pending else {
        return None;
    };
    let chat = created_group(value)?;
    if !matches!(picture, Some(Ok(_))) {
        return None;
    }
    let jpeg = picture.take()?.ok()?;
    Some(Command::SetGroupPicture {
        chat: chat.to_owned(),
        jpeg: Some(jpeg),
    })
}

fn fetch_account(bridge: &mut Bridge) {
    if bridge.pending.values().any(|(request, _)| {
        matches!(request, Request::Profile(pending) if matches!(
            pending.as_ref(), Pending::Account { .. }
        ))
    }) {
        return;
    }
    let refresh_profile = !bridge.pending.values().any(|(request, _)| {
        matches!(request, Request::Profile(pending) if matches!(
            pending.as_ref(), Pending::Name(_) | Pending::About(_)
        ))
    });
    bridge.ask(
        "account",
        json!({}),
        Request::Profile(Box::new(Pending::Account { refresh_profile })),
    );
}

fn fetch_avatar(w: &Worker<'_>, bridge: &mut Bridge, id: String, full: bool) {
    // A preview proxy refuses profile photo downloads; do not even ask the
    // bridge for a path that would only be refused.
    if !profile_photos_allowed() {
        avatar(w, id, full, None, false);
        return;
    }
    // The bridge deduplicates thumbnails and manages its own TTL. The v1
    // profilePhoto request has no forced refresh flag.
    if bridge.pending.values().any(|(request, _)| {
        matches!(request, Request::Profile(pending) if matches!(
            pending.as_ref(), Pending::Avatar { id: pending_id, full: pending_full }
                if pending_id == &id && *pending_full == full
        ))
    }) {
        return;
    }
    bridge.ask(
        if full { "fullPhoto" } else { "profilePhoto" },
        json!({ "chat": id }),
        Request::Profile(Box::new(Pending::Avatar { id, full })),
    );
}

fn profile_photos_allowed() -> bool {
    !crate::proxy::preview_proxy_blocks_direct()
}

/// At link-open, publish cached identity before asking for the current About.
pub(super) fn connected(
    w: &mut Worker<'_>,
    bridge: &mut Bridge,
    name: Option<&str>,
) -> crate::archive::Result<()> {
    if let Some(name) = name.filter(|name| !name.is_empty()) {
        w.archive.set_meta(NAME, name)?;
    }
    emit_me(w)?;
    fetch_account(bridge);
    Ok(())
}

/// Refresh a thumbnail once the bridge has invalidated its cached copy.
pub(super) fn photo_changed(w: &Worker<'_>, bridge: &mut Bridge, value: &Value) {
    let Some(id) = string(&value["chat"]) else {
        return;
    };
    // Ignore older RPC replies for this picture; the bridge waits for the
    // invalidation before looking up the new thumbnail.
    bridge.pending.retain(|_, (request, _)| {
        !matches!(request, Request::Profile(pending) if matches!(
            pending.as_ref(), Pending::Avatar { id: pending_id, .. } if pending_id == &id
        ))
    });
    let removed = value["removed"].as_bool() == Some(true);
    avatar(w, id.clone(), true, None, false);
    if removed {
        avatar(w, id, false, None, false);
    } else {
        fetch_avatar(w, bridge, id, false);
    }
}

pub(super) fn response(
    w: &mut Worker<'_>,
    pending: Pending,
    value: &Value,
) -> crate::archive::Result<()> {
    let result = value.get("ok");
    match pending {
        Pending::Account { refresh_profile } => {
            let privacy = result.and_then(|result| result["privacy"].as_object());
            if let Some(result) = result.filter(|_| refresh_profile) {
                for (field, key) in [("name", NAME), ("about", ABOUT)] {
                    if let Some(text) = result[field].as_str() {
                        w.archive.set_meta(key, text)?;
                    }
                }
                emit_me(w)?;
            }
            w.ui.emit(Event::AccountPrivacy {
                values: privacy.map(privacy_values).unwrap_or_default(),
                failed: privacy.is_none(),
            });
        }
        Pending::Privacy(kind) => w.ui.emit(if result.is_some_and(Value::is_null) {
            Event::AccountPrivacySaved { kind }
        } else {
            Event::AccountPrivacyFailed { kind }
        }),
        Pending::Name(name) => {
            if result.is_some_and(Value::is_null) {
                w.archive.set_meta(NAME, &name)?;
                emit_me(w)?;
            } else {
                profile_error(w, gettext(w.locale, "Could not change your name: {error}"));
            }
        }
        Pending::About(about) => {
            if result.is_some_and(Value::is_null) {
                w.archive.set_meta(ABOUT, &about)?;
                emit_me(w)?;
            } else {
                profile_error(w, gettext(w.locale, "Could not change your About: {error}"));
            }
        }
        Pending::Photo(file) => {
            if result.is_some_and(Value::is_null) {
                if let Some(id) = &w.me {
                    // Keep the confirmed JPEG as our preview until the bridge
                    // has a fresh avatar from WhatsApp.
                    let path = file.path().with_file_name("desktop-own.jpg");
                    if file.persist(&path).is_ok() {
                        for full in [false, true] {
                            avatar(w, id.clone(), full, Some(path.clone()), true);
                        }
                    } else {
                        for full in [false, true] {
                            avatar(w, id.clone(), full, None, false);
                        }
                    }
                }
            } else {
                photo_error(w);
            }
        }
        Pending::Avatar { id, full } => {
            let path = result
                .and_then(|result| result["path"].as_str())
                .map(str::trim)
                .filter(|path| !path.is_empty())
                .map(PathBuf::from);
            avatar(w, id, full, path, false);
        }
        Pending::Group {
            request,
            subject,
            picture,
        } => {
            if let Some(chat) = created_group(value) {
                file_group(w, chat, &subject)?;
                group_result(
                    w,
                    request,
                    Ok(Created {
                        chat: chat.to_owned(),
                        // The RPC returns the group ID, with no confirmed list of refusals.
                        unadded: Vec::new(),
                    }),
                );
                if matches!(picture, Some(Err(()))) {
                    w.ui.emit(Event::Error(
                        gettext(w.locale, "Could not read the new group's photo.").into_owned(),
                    ));
                }
            } else {
                group_result(w, request, Err(CreateFailure::Failed));
            }
        }
    }
    Ok(())
}

fn photo_error(w: &Worker<'_>) {
    profile_error(
        w,
        gettext(w.locale, "Could not change your profile picture: {error}"),
    );
}

fn profile_error(w: &Worker<'_>, template: std::borrow::Cow<'_, str>) {
    w.ui.emit(Event::Error(template.replace(
        "{error}",
        &gettext(w.locale, "WhatsApp did not confirm the change."),
    )));
}

fn emit_me(w: &Worker<'_>) -> crate::archive::Result<()> {
    if let Some(id) = &w.me {
        w.ui.emit(Event::Me {
            id: id.clone(),
            lid: None,
            name: w.archive.meta(NAME)?.filter(|name| !name.is_empty()),
            about: w.archive.meta(ABOUT)?.filter(|about| !about.is_empty()),
        });
    }
    Ok(())
}

fn stage_photo(state: &Path, jpeg: &[u8]) -> io::Result<tempfile::NamedTempFile> {
    let dir = state.join("profile-photos");
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(&dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(jpeg)?;
    Ok(file)
}

/// Run on a blocking thread; forward a selected JPEG as `SetProfilePicture`.
pub(super) fn pick_profile_picture(locale: Locale) -> Option<Result<Vec<u8>, String>> {
    let path = rfd::FileDialog::new()
        .set_title(gettext(locale, "Choose a profile picture"))
        .add_filter(
            gettext(locale, "Images"),
            &["jpg", "jpeg", "png", "webp", "gif"],
        )
        .pick_file()?;
    Some((|| {
        let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
        let picture = crate::bounded_image::decode_photo(&bytes)?;
        let side = picture.width().min(picture.height());
        let square = picture.crop_imm(
            (picture.width() - side) / 2,
            (picture.height() - side) / 2,
            side,
            side,
        );
        let size = side.min(640);
        let resized = square.resize_exact(size, size, image::imageops::FilterType::Lanczos3);
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85)
            .encode_image(&resized.to_rgb8())
            .map_err(|error| error.to_string())?;
        Ok(jpeg)
    })())
}

fn avatar(w: &Worker<'_>, id: String, full: bool, path: Option<PathBuf>, changed: bool) {
    w.ui.emit(Event::Avatar {
        id,
        full,
        path,
        changed,
    });
}

fn wire_choice(choice: PrivacyChoice) -> &'static str {
    match choice {
        PrivacyChoice::Everyone => "all",
        PrivacyChoice::Contacts => "contacts",
        PrivacyChoice::Except => "contact_blacklist",
        PrivacyChoice::Nobody => "none",
        PrivacyChoice::SameAsLastSeen => "match_last_seen",
        PrivacyChoice::Known => "known",
    }
}

fn privacy_values(privacy: &serde_json::Map<String, Value>) -> Vec<(PrivacyKind, PrivacyChoice)> {
    const CHOICES: [PrivacyChoice; 6] = [
        PrivacyChoice::Everyone,
        PrivacyChoice::Contacts,
        PrivacyChoice::Except,
        PrivacyChoice::Nobody,
        PrivacyChoice::SameAsLastSeen,
        PrivacyChoice::Known,
    ];
    PrivacyKind::ALL
        .into_iter()
        .filter_map(|kind| {
            let value = privacy.get(kind.wire_name())?.as_str()?;
            let choice = CHOICES
                .into_iter()
                .find(|choice| wire_choice(*choice) == value)?;
            kind.to_wire()
                .is_valid_value(&choice.to_wire())
                .then_some((kind, choice))
        })
        .collect()
}

fn jid_on(id: &str, server: &str) -> bool {
    id.split_once('@').is_some_and(|(user, host)| {
        host == server
            && !user.is_empty()
            && user
                .bytes()
                .all(|byte| byte.is_ascii_digit() || byte == b'-')
    })
}

fn group_people(
    me: Option<&str>,
    subject: &str,
    members: Vec<String>,
) -> Result<Vec<String>, CreateFailure> {
    if subject.is_empty() {
        return Err(CreateFailure::NoName);
    }
    if subject.chars().count() > crate::model::GROUP_NAME_LIMIT {
        return Err(CreateFailure::NameTooLong);
    }
    let mut unique = HashSet::new();
    let mut people = Vec::new();
    for id in members {
        if Some(id.as_str()) == me {
            continue;
        }
        if !jid_on(&id, "s.whatsapp.net") && !jid_on(&id, "lid") {
            return Err(CreateFailure::NoMembers);
        }
        if unique.insert(id.clone()) {
            people.push(id);
        }
    }
    if people.is_empty() {
        return Err(CreateFailure::NoMembers);
    }
    Ok(people)
}

fn file_group(w: &Worker<'_>, chat: &str, subject: &str) -> crate::archive::Result<()> {
    w.archive.begin_batch()?;
    w.archive.ensure_chat(chat, subject)?;
    if let Some(row) = w.archive.chat(chat)? {
        // Bridge chat and member events may already have filed authoritative data.
        if !row.group_subject_known {
            w.archive
                .set_group_info(chat, Some(subject), &row.participants, row.read_only)?;
        }
        // Creation establishes the initial admin role, but cannot supersede
        // confirmed membership or permissions that have already been filed.
        if !row.left && row.info_locked.is_none() && row.group_settings.is_none() {
            w.archive.set_group_rights(chat, false, true)?;
        }
    }
    w.archive.touch_activity(chat, now())?;
    w.archive.end_batch()?;
    w.emit_chat(chat)
}

fn group_result(w: &Worker<'_>, request: u64, result: Result<Created, CreateFailure>) {
    w.ui.emit(Event::GroupCreated { request, result });
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &str = "10000001@s.whatsapp.net";
    const PEER: &str = "10000002@s.whatsapp.net";
    const GROUP: &str = "123-456@g.us";

    fn worker(ui: &Ui) -> Worker<'_> {
        let mut w = Worker::new(ui, Archive::in_memory().unwrap(), Locale::default());
        w.me = Some(ME.to_owned());
        w
    }

    #[test]
    fn account_reply_maps_supported_privacy_and_keeps_read_only_values() {
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut w = worker(&ui);
        response(
            &mut w,
            Pending::Account {
                refresh_profile: true,
            },
            &json!({ "ok": {
                "name": "Fixture", "about": "", "privacy": {
                    "last": "contact_blacklist", "online": "match_last_seen",
                    "groupadd": "none", "readreceipts": "none", "calladd": "known",
                    "profile": "future-value", "status": false, "messages": "all"
                }
            }}),
        )
        .unwrap();
        assert!(matches!(
            received.try_recv().unwrap(),
            Event::Me { id, name: Some(name), about: None, .. } if id == ME && name == "Fixture"
        ));
        let Event::AccountPrivacy { values, failed } = received.try_recv().unwrap() else {
            panic!("expected privacy snapshot");
        };
        assert!(!failed);
        assert_eq!(
            values,
            [
                (PrivacyKind::LastSeen, PrivacyChoice::Except),
                (PrivacyKind::Online, PrivacyChoice::SameAsLastSeen),
                (PrivacyKind::GroupAdd, PrivacyChoice::Nobody),
                (PrivacyKind::ReadReceipts, PrivacyChoice::Nobody),
                (PrivacyKind::CallAdd, PrivacyChoice::Known),
            ]
        );
    }

    #[test]
    fn interrupted_writes_do_not_change_the_archive_and_unwind_privacy() {
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut w = worker(&ui);
        w.archive.set_meta(NAME, "Before").unwrap();
        let interrupted = json!({ "ok": false });
        response(&mut w, Pending::Name("Unknown".into()), &interrupted).unwrap();
        assert_eq!(w.archive.meta(NAME).unwrap().as_deref(), Some("Before"));
        assert!(matches!(received.try_recv().unwrap(), Event::Error(_)));

        response(&mut w, Pending::Privacy(PrivacyKind::Online), &interrupted).unwrap();
        assert!(matches!(
            received.try_recv().unwrap(),
            Event::AccountPrivacyFailed {
                kind: PrivacyKind::Online
            }
        ));
        response(
            &mut w,
            Pending::About("New About".into()),
            &json!({ "ok": null }),
        )
        .unwrap();
        assert!(matches!(received.try_recv().unwrap(), Event::Me {
            name: Some(name), about: Some(about), .. } if name == "Before" && about == "New About"));
    }

    #[test]
    fn group_reply_files_existing_members_before_telling_the_window_to_open() {
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut w = worker(&ui);
        assert_eq!(
            group_people(Some(ME), "Club", vec![ME.into(), PEER.into(), PEER.into()]).unwrap(),
            [PEER]
        );
        assert_eq!(
            group_people(Some(ME), "Club", vec![ME.into(), GROUP.into()]),
            Err(CreateFailure::NoMembers)
        );
        w.archive.ensure_chat(GROUP, "Group").unwrap();
        w.archive
            .set_participants(GROUP, &[ME.into(), PEER.into()])
            .unwrap();
        response(
            &mut w,
            Pending::Group {
                request: 4,
                subject: "Club".into(),
                picture: None,
            },
            &json!({ "ok": { "chat": GROUP } }),
        )
        .unwrap();
        assert!(
            matches!(received.try_recv().unwrap(), Event::ChatUpdated(row)
            if row.id == GROUP && row.name == "Club" && row.group_subject_known
                && row.admin && row.participants == [ME, PEER])
        );
        assert!(matches!(received.try_recv().unwrap(), Event::GroupCreated {
            request: 4, result: Ok(Created { chat, unadded }),
        } if chat == GROUP && unadded.is_empty()));
    }

    #[test]
    fn a_confirmed_group_extracts_only_one_upload_for_its_own_id() {
        let jpeg = vec![0xff, 0xd8, 0xff, 0xd9];
        let mut pending = Pending::Group {
            request: 4,
            subject: "Club".into(),
            picture: Some(Ok(jpeg.clone())),
        };
        for failed in [
            json!({"ok": false}),
            json!({"ok": {"chat": PEER}}),
            json!({"ok": {"chat": "-@g.us"}}),
        ] {
            assert!(group_picture(&mut pending, &failed).is_none());
        }
        let success = json!({"ok": {"chat": GROUP}});
        assert!(matches!(
            group_picture(&mut pending, &success),
            Some(Command::SetGroupPicture { chat, jpeg: Some(bytes) })
                if chat == GROUP && bytes == jpeg
        ));
        assert!(group_picture(&mut pending, &success).is_none());
    }

    #[test]
    fn invalid_picture_reports_once_and_group_creation_still_succeeds() {
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut w = worker(&ui);
        let mut pending = Pending::Group {
            request: 4,
            subject: "Club".into(),
            picture: Some(Err(())),
        };
        let success = json!({"ok": {"chat": GROUP}});
        assert!(group_picture(&mut pending, &success).is_none());
        response(&mut w, pending, &success).unwrap();
        assert!(matches!(
            received.try_iter().collect::<Vec<_>>().as_slice(),
            [
                Event::ChatUpdated(_),
                Event::GroupCreated {
                    request: 4,
                    result: Ok(_)
                },
                Event::Error(_)
            ]
        ));
    }

    #[test]
    fn a_creation_reply_preserves_group_permissions_already_filed() {
        let (events, _) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let w = worker(&ui);
        w.archive.ensure_chat(GROUP, "Club").unwrap();
        w.archive.set_group_rights(GROUP, true, false).unwrap();
        file_group(&w, GROUP, "Club").unwrap();
        assert!(!w.archive.chat(GROUP).unwrap().unwrap().can_edit_info());
    }

    #[test]
    fn avatar_reply_accepts_a_bridge_path_or_no_picture() {
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut w = worker(&ui);
        for (payload, full, expected) in [
            (
                json!({ "ok": { "path": "profile-photos/full-a.jpg" } }),
                true,
                Some(PathBuf::from("profile-photos/full-a.jpg")),
            ),
            (json!({ "ok": { "path": null } }), false, None),
            (json!({ "ok": false }), true, None),
        ] {
            response(
                &mut w,
                Pending::Avatar {
                    id: PEER.into(),
                    full,
                },
                &payload,
            )
            .unwrap();
            assert!(matches!(received.try_recv().unwrap(), Event::Avatar {
                id, full: answered_full, path, changed: false,
            } if id == PEER && full == answered_full && path == expected));
        }
    }

    #[test]
    fn the_staged_picture_survives_until_the_reply_and_a_refusal_cleans_it_up() {
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut w = worker(&ui);
        let dir = tempfile::tempdir().unwrap();
        let upload = stage_photo(dir.path(), b"synthetic picture").unwrap();
        let path = upload.path().to_owned();
        let pending = Pending::Photo(upload);
        assert_eq!(std::fs::read(&path).unwrap(), b"synthetic picture");
        response(&mut w, pending, &json!({ "error": "interrupted" })).unwrap();
        assert!(!path.exists());
        assert!(matches!(received.try_recv().unwrap(), Event::Error(_)));
    }

    #[test]
    fn proxy_mode_refuses_profile_photo_lookups() {
        let _lock = crate::proxy::PREVIEW_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        struct ResetPreview;
        impl Drop for ResetPreview {
            fn drop(&mut self) {
                crate::proxy::configure("");
            }
        }
        let _reset = ResetPreview;
        assert!(profile_photos_allowed());
        crate::proxy::configure("http://proxy.invalid:8080");
        assert!(!profile_photos_allowed());
        crate::proxy::block_preview_proxy();
        assert!(!profile_photos_allowed());
    }
}
