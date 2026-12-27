//! Explicit account-state writes for favorites with a known message source.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Default)]
pub(super) struct State {
    next: u64,
    latest: HashMap<String, u64>,
    dispatch: Option<Change>,
}

#[derive(Debug, PartialEq, Eq, Clone, Deserialize, Serialize)]
struct Origin {
    owner: String,
    chat: String,
    id: String,
}

pub(super) struct Change {
    hash: String,
    favorite: bool,
    path: PathBuf,
    origin: Origin,
    ticket: u64,
}

pub(super) fn changed(
    w: &mut Worker<'_>,
    path: PathBuf,
    hash: String,
    favorite: bool,
) -> Option<Command> {
    let state = &mut w.local.sticker_session.2;
    state.latest.remove(&hash);
    state.dispatch = None;
    let source = remember_source(w, &path, &hash, favorite).ok().flatten();
    let Some(origin) = source.filter(|origin| {
        w.link.is_connected()
            && w.me.as_deref() == Some(origin.owner.as_str())
            && w.deferred.is_some()
    }) else {
        local_notice(w, favorite, false);
        return None;
    };
    let state = &mut w.local.sticker_session.2;
    state.next = state.next.wrapping_add(1);
    let ticket = state.next;
    state.latest.insert(hash.clone(), ticket);
    state.dispatch = Some(Change { hash, favorite, path: path.clone(), origin, ticket });
    Some(if favorite { Command::SaveSticker { path } } else { Command::ForgetSticker { path } })
}

fn remember_source(
    w: &Worker<'_>,
    path: &Path,
    hash: &str,
    favorite: bool,
) -> crate::archive::Result<Option<Origin>> {
    let owner = w.archive.meta(ACCOUNT_KEY)?.or_else(|| w.me.clone());
    let Some(owner) = owner else { return Ok(None) };
    let key = format!("baileys_favorite_source:{hash}");
    if favorite
        && let Some(source) = w.archive.sticker_source_by_path(path)?
    {
        let origin = Origin { owner: owner.clone(), chat: source.chat, id: source.id };
        if source.has_audio || !eligible(&w.archive, &origin)? {
            return Ok(None);
        }
        if let Ok(value) = serde_json::to_string(&origin) {
            w.archive.set_meta(&key, &value)?;
        }
        return Ok(Some(origin));
    }
    let origin = w.archive.meta(&key)?
        .and_then(|stored| serde_json::from_str::<Origin>(&stored).ok())
        .filter(|origin| origin.owner == owner);
    if let Some(origin) = origin
        && eligible(&w.archive, &origin)?
    {
        return Ok(Some(origin));
    }
    Ok(None)
}

fn eligible(archive: &Archive, origin: &Origin) -> crate::archive::Result<bool> {
    Ok(visible_chat(archive, &origin.chat)?
        && archive.message(&origin.chat, &origin.id)?.is_some_and(|message| {
            matches!(message.content, crate::model::Content::Sticker { audio: None, .. })
        }))
}

pub(super) fn take(w: &mut Worker<'_>, cmd: &Command) -> crate::archive::Result<Option<(Value, Change)>> {
    let (path, favorite) = match cmd {
        Command::SaveSticker { path } => (path, true),
        Command::ForgetSticker { path } => (path, false),
        _ => return Ok(None),
    };
    let Some(change) = w.local.sticker_session.2.dispatch.take()
        .filter(|change| change.path == *path && change.favorite == favorite)
    else { return Ok(None) };
    if w.me.as_deref() != Some(change.origin.owner.as_str()) || !eligible(&w.archive, &change.origin)? {
        complete(w, change, false);
        return Ok(None);
    }
    let params = json!({
        "chat": change.origin.chat, "id": change.origin.id, "hash": change.hash, "favorite": change.favorite,
    });
    Ok(Some((params, change)))
}

pub(super) fn complete(w: &mut Worker<'_>, change: Change, confirmed: bool) {
    let latest = &mut w.local.sticker_session.2.latest;
    if latest.get(&change.hash) != Some(&change.ticket) { return; }
    latest.remove(&change.hash);
    if confirmed {
        w.ui.emit(Event::Info((if change.favorite {
            gettext(w.locale, "Favorite change sent to WhatsApp")
        } else {
            gettext(w.locale, "Favorite removal sent to WhatsApp")
        }).into_owned()));
    } else {
        local_notice(w, change.favorite, true);
    }
}

fn local_notice(w: &Worker<'_>, favorite: bool, attempted: bool) {
    w.ui.emit(Event::Info((match (favorite, attempted) {
        (true, false) => gettext(w.locale, "Favorite saved on this computer only"),
        (false, false) => gettext(w.locale, "Favorite removed on this computer only"),
        (true, true) => gettext(w.locale, "Favorite saved here; WhatsApp did not confirm the change"),
        (false, true) => gettext(w.locale, "Favorite removed here; WhatsApp did not confirm the change"),
    }).into_owned()));
}
