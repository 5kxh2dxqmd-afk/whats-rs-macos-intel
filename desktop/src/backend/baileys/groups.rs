//! Group operations. The bridge checks fresh membership and permissions;
//! the desktop files metadata and confirmed changes in its archive.

use super::*;
use crate::group_admin::{Added, Failure, InviteLink, MemberChange, Permission, Refusal};
use crate::model::{
    CommunityInfo, CommunitySubgroup, GROUP_DESCRIPTION_LIMIT, GROUP_NAME_LIMIT, GroupSettings,
    InviteInfo, InviteTarget,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use std::collections::HashSet;
use std::io::{Read, Write};

const GROUP_PHOTO_MAX: usize = 1024 * 1024;

pub(super) enum Pending {
    Metadata { chat: String, rejoined: bool },
    Communities { owner: String, interactive: bool },
    CommunitySubgroup(SubgroupRequest),
    Edit { chat: String, edit: Edit },
    Link { chat: String, reset: bool },
    Preview(InviteTarget),
    Join(InviteTarget),
}

pub(super) struct SubgroupRequest {
    owner: String,
    community: String,
    subgroup: String,
    request: u64,
    approval: Option<bool>,
}

pub(super) enum Edit {
    Name(String),
    Description(String),
    Picture,
    Permission(Permission, bool),
    Add(Vec<String>),
    Member(String, MemberChange),
}

impl Edit {
    fn allowed(&self, row: &Chat, me: Option<&str>) -> bool {
        match self {
            Self::Name(_) | Self::Description(_) | Self::Picture => row.can_edit_info(),
            Self::Permission(..) => row.can_manage_group(),
            Self::Add(_) => row.can_add_members(),
            Self::Member(id, _) => {
                row.can_manage_group()
                    && row.participants.contains(id)
                    && Some(id.as_str()) != me
                    && !row.is_group_creator(id)
            }
        }
    }

    fn params(&self, jpeg: Option<Vec<u8>>) -> Option<Value> {
        Some(match self {
            Self::Name(text) if !text.is_empty() && text.chars().count() <= GROUP_NAME_LIMIT => {
                json!({ "kind": "subject", "text": text })
            }
            Self::Description(text) if text.chars().count() <= GROUP_DESCRIPTION_LIMIT => {
                json!({ "kind": "description", "text": text })
            }
            Self::Picture if jpeg.as_deref().is_none_or(is_group_jpeg) => {
                json!({ "kind": "picture", "jpeg": jpeg.map(|bytes| STANDARD.encode(bytes)) })
            }
            Self::Permission(permission, members) => {
                let permission = match permission {
                    Permission::EditInfo => "info",
                    Permission::SendMessages => "messages",
                    Permission::AddMembers => "add",
                    Permission::ApproveMembers => "approval",
                };
                json!({ "kind": "permission", "permission": permission, "members": members })
            }
            Self::Add(people) if people.len() <= 1024 => {
                json!({ "kind": "participants", "action": "add", "people": people })
            }
            Self::Member(member, change) if person_id(member) => {
                json!({ "kind": "participants", "action": change.kind(), "people": [member] })
            }
            _ => return None,
        })
    }
}

pub(super) fn command(
    w: &mut Worker<'_>,
    bridge: &mut Bridge,
    cmd: Command,
) -> crate::archive::Result<Option<Command>> {
    match cmd {
        Command::SetGroupName { chat, name } => {
            send_edit(w, bridge, chat, Edit::Name(name.trim().to_owned()), None)?
        }
        Command::SetGroupDescription { chat, description } => {
            send_edit(w, bridge, chat, Edit::Description(description), None)?
        }
        Command::SetGroupPicture { chat, jpeg } => send_edit(w, bridge, chat, Edit::Picture, jpeg)?,
        Command::SetGroupPermission {
            chat,
            permission,
            members,
        } => send_edit(w, bridge, chat, Edit::Permission(permission, members), None)?,
        Command::AddGroupMembers { chat, members } => {
            if members.iter().any(|id| !person_id(id)) {
                complete_edit(w, chat, Edit::Add(members), Err(Failure::Failed), true)?;
                return Ok(None);
            }
            let aliases: HashMap<_, _> = w.archive.lids()?.into_iter().collect();
            let row = w.archive.chat(&chat)?;
            let mut seen = HashSet::new();
            let me = w.me.as_deref().map(|id| canonical(id, &aliases));
            let people = members
                .iter()
                .map(|id| canonical(id, &aliases))
                .filter(|id| {
                    Some(id) != me.as_ref()
                        && row
                            .as_ref()
                            .is_none_or(|row| !row.participants.contains(id))
                        && seen.insert(id.clone())
                })
                .collect();
            send_edit(w, bridge, chat, Edit::Add(people), None)?;
        }
        Command::ChangeGroupMember {
            chat,
            member,
            change,
        } => {
            let aliases = w.archive.lids()?.into_iter().collect();
            let member = canonical(&member, &aliases);
            send_edit(w, bridge, chat, Edit::Member(member, change), None)?;
        }
        Command::GroupInviteLink { chat, reset } => {
            let allowed = group_id(&chat)
                && w.archive.chat(&chat)?.is_some_and(|row| {
                    if reset {
                        row.can_manage_group()
                    } else {
                        row.can_share_invite_link()
                    }
                });
            if allowed {
                bridge.ask(
                    "groupInviteLink",
                    json!({ "chat": chat, "reset": reset }),
                    Request::Groups(Box::new(Pending::Link { chat, reset })),
                );
            } else {
                w.ui.emit(Event::GroupInviteLink {
                    chat,
                    reset,
                    result: Err(Failure::Refused),
                });
            }
        }
        Command::PreviewInvite(target) => send_invite(w, bridge, target, false)?,
        Command::JoinInvite(target) => send_invite(w, bridge, target, true)?,
        Command::RefreshCommunities => refresh_communities(w, bridge, true)?,
        Command::CommunitySubgroup {
            community,
            subgroup,
            request,
            approval,
        } => {
            let pending = SubgroupRequest {
                owner: w.me.clone().unwrap_or_default(),
                community,
                subgroup,
                request,
                approval,
            };
            send_subgroup(w, bridge, pending)?;
        }
        unhandled => return Ok(Some(unhandled)),
    }
    Ok(None)
}

fn send_subgroup(
    w: &Worker<'_>,
    bridge: &mut Bridge,
    pending: SubgroupRequest,
) -> crate::archive::Result<()> {
    let error = if pending.owner.is_empty() || !w.link.is_connected() {
        Some(gettext(w.locale, "Not connected to WhatsApp"))
    } else if !visible_subgroup(w, &pending.community, &pending.subgroup)? {
        Some(gettext(w.locale, "This community group is unavailable."))
    } else {
        None
    };
    if let Some(error) = error {
        finish_subgroup(w, pending, Err(error.into_owned()));
        return Ok(());
    }
    let mut params = json!({ "parent": pending.community, "child": pending.subgroup });
    let method = if let Some(approval) = pending.approval {
        params["approval"] = json!(approval);
        "communitySubgroupJoin"
    } else {
        "communitySubgroupPreview"
    };
    bridge.ask(
        method,
        params,
        Request::Groups(Box::new(Pending::CommunitySubgroup(pending))),
    );
    Ok(())
}

fn visible_subgroup(
    w: &Worker<'_>,
    community: &str,
    subgroup: &str,
) -> crate::archive::Result<bool> {
    Ok(community != subgroup
        && group_id(community)
        && group_id(subgroup)
        && w.archive
            .chat(community)?
            .is_none_or(|chat| !chat.locked && !chat.left)
        && w.archive
            .chat(subgroup)?
            .is_none_or(|chat| !chat.locked && !chat.is_parent_group)
        && w.archive.communities()?.iter().any(|row| {
            row.id == community
                && row
                    .subgroups
                    .iter()
                    .any(|group| group.id == subgroup && !group.is_hidden_group)
        }))
}

fn finish_subgroup(
    w: &Worker<'_>,
    pending: SubgroupRequest,
    result: Result<crate::backend::CommunitySubgroupStatus, String>,
) {
    w.ui.emit(Event::CommunitySubgroupResult {
        community: pending.community,
        subgroup: pending.subgroup,
        request: pending.request,
        joining: pending.approval.is_some(),
        result,
    });
}

pub(super) fn refresh_communities(
    w: &Worker<'_>,
    bridge: &mut Bridge,
    interactive: bool,
) -> crate::archive::Result<()> {
    let Some(owner) = w.me.as_ref().filter(|_| w.link.is_connected()) else {
        if interactive {
            w.ui.emit(Event::Communities(w.archive.communities()?));
        }
        return Ok(());
    };
    // Share an in-flight refresh so a later response cannot replace newer
    // state. An explicit request still needs a UI result if that read fails.
    for (request, _) in bridge.pending.values_mut() {
        if let Request::Groups(pending) = request
            && let Pending::Communities {
                owner: active,
                interactive: report,
            } = pending.as_mut()
            && active.as_str() == owner.as_str()
        {
            *report |= interactive;
            return Ok(());
        }
    }
    bridge.ask(
        "communities",
        json!({}),
        Request::Groups(Box::new(Pending::Communities {
            owner: owner.clone(),
            interactive,
        })),
    );
    Ok(())
}

/// Called before showing the local chooser. The send path checks again, and
/// the bridge verifies current membership and lock state before uploading.
pub(super) fn may_pick_picture(w: &Worker<'_>, chat: &str) -> crate::archive::Result<bool> {
    Ok(w.link.is_connected()
        && w.me.is_some()
        && group_id(chat)
        && w.archive.chat(chat)?.is_some_and(|row| row.can_edit_info()))
}

/// Run on the blocking picker task and forward the JPEG to `SetGroupPicture`.
pub(super) fn pick_picture(locale: Locale) -> Option<Result<Vec<u8>, String>> {
    let path = rfd::FileDialog::new()
        .set_title(gettext(locale, "Choose a group photo"))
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

/// The new-group dialog keeps a file path for its local preview until Create.
pub(super) fn pick_new_picture(locale: Locale, cache: &Path) -> Option<Result<PathBuf, String>> {
    pick_picture(locale).map(|result| {
        result.and_then(|jpeg| stage_new_picture(cache, &jpeg).map_err(|error| error.to_string()))
    })
}

fn stage_new_picture(cache: &Path, jpeg: &[u8]) -> io::Result<PathBuf> {
    std::fs::create_dir_all(cache)?;
    let hash = crate::backend::sticker_store::content_hash(jpeg);
    let path = cache.join(format!("new-group-{hash}.jpg"));
    let mut file = tempfile::NamedTempFile::new_in(cache)?;
    file.write_all(jpeg)?;
    file.persist(&path).map_err(|error| error.error)?;
    Ok(path)
}

fn is_group_jpeg(bytes: &[u8]) -> bool {
    (4..=GROUP_PHOTO_MAX).contains(&bytes.len())
        && bytes.starts_with(&[0xff, 0xd8])
        && bytes.ends_with(&[0xff, 0xd9])
}

/// Only read a staged new-group JPEG in this account's media cache.
pub(super) fn read_new_picture(cache: &Path, path: &Path) -> io::Result<Vec<u8>> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid staged group photo");
    let root = cache.canonicalize()?;
    let name = path.file_name().and_then(|name| name.to_str());
    if !name.is_some_and(|name| name.starts_with("new-group-") && name.ends_with(".jpg"))
        || !std::fs::symlink_metadata(path)?.is_file()
    {
        return Err(invalid());
    }
    let path = path.canonicalize()?;
    if path.parent() != Some(root.as_path()) {
        return Err(invalid());
    }
    let mut jpeg = Vec::new();
    std::fs::File::open(path)?
        .take(GROUP_PHOTO_MAX as u64 + 1)
        .read_to_end(&mut jpeg)?;
    if !is_group_jpeg(&jpeg) {
        return Err(invalid());
    }
    Ok(jpeg)
}

fn send_edit(
    w: &mut Worker<'_>,
    bridge: &mut Bridge,
    chat: String,
    edit: Edit,
    jpeg: Option<Vec<u8>>,
) -> crate::archive::Result<()> {
    if !w.link.is_connected() || w.me.is_none() {
        return complete_edit(w, chat, edit, Err(Failure::Offline), true);
    }
    let allowed = group_id(&chat)
        && w.archive
            .chat(&chat)?
            .is_some_and(|row| edit.allowed(&row, w.me.as_deref()));
    if !allowed {
        return complete_edit(w, chat, edit, Err(Failure::Refused), true);
    }
    // Serialize mutations from this worker so late replies can't restore old local state.
    if edit_pending(bridge, &chat) {
        return complete_edit(w, chat, edit, Err(Failure::Failed), false);
    }
    if matches!(&edit, Edit::Add(people) if people.is_empty()) {
        return complete_edit(w, chat, edit, Ok(&Value::Null), true);
    }
    let Some(params) = edit.params(jpeg) else {
        return complete_edit(w, chat, edit, Err(Failure::Failed), true);
    };
    cancel_metadata(bridge, &chat);
    w.ui.emit(Event::GroupSaving {
        chat: chat.clone(),
        saving: true,
    });
    bridge.ask(
        "groupEdit",
        json!({ "chat": chat, "edit": params }),
        Request::Groups(Box::new(Pending::Edit { chat, edit })),
    );
    Ok(())
}

fn private_invite_source(
    w: &Worker<'_>,
    chat: &str,
    id: &str,
) -> crate::archive::Result<Option<String>> {
    if !person_id(chat)
        || id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Ok(None);
    }
    let Some(me) = &w.me else { return Ok(None) };
    let aliases = w.archive.lids()?.into_iter().collect();
    let original = chat;
    let chat = canonical(chat, &aliases);
    if chat == canonical(me, &aliases) {
        return Ok(None);
    }
    let mut row = w.archive.message(&chat, id)?;
    if row.is_none() && original != chat {
        row = w.archive.message(original, id)?;
    }
    Ok(row
        .filter(|message| {
            !message.from_me
                && !message.forwarded
                && !message.edited
                && person_id(&message.sender)
                && canonical(&message.sender, &aliases) == chat
                && matches!(message.content, crate::model::Content::GroupInvitation {
                expires: Some(expires), missing_join_fields: false, ..
            } if expires > now())
        })
        .map(|_| chat))
}

fn send_invite(
    w: &Worker<'_>,
    bridge: &mut Bridge,
    target: InviteTarget,
    joining: bool,
) -> crate::archive::Result<()> {
    let params = match &target {
        InviteTarget::Link(code)
            if !code.is_empty()
                && code.len() <= 128
                && code.bytes().all(|byte| byte.is_ascii_alphanumeric()) =>
        {
            Some(json!({ "code": code }))
        }
        InviteTarget::Message { chat, id } => {
            private_invite_source(w, chat, id)?.map(|chat| json!({ "chat": chat, "id": id }))
        }
        _ => None,
    };
    if let Some(params) = params {
        let (method, result) = if joining {
            ("groupInviteJoin", Pending::Join(target.clone()))
        } else {
            ("groupInvitePreview", Pending::Preview(target.clone()))
        };
        bridge.ask(method, params, Request::Groups(Box::new(result)));
    } else {
        let error = gettext(w.locale, "This group invite is unavailable.").into_owned();
        w.ui.emit(if joining {
            Event::InviteJoined {
                target,
                result: Err(error),
            }
        } else {
            Event::InvitePreview {
                target,
                result: Err(error),
            }
        });
    }
    Ok(())
}

fn pending_metadata(request: &Request, chat: &str) -> bool {
    matches!(request, Request::Groups(pending)
        if matches!(pending.as_ref(), Pending::Metadata { chat: id, .. } if id == chat))
}

fn cancel_metadata(bridge: &mut Bridge, chat: &str) {
    bridge
        .pending
        .retain(|_, (request, _)| !pending_metadata(request, chat));
}

fn edit_pending(bridge: &Bridge, chat: &str) -> bool {
    bridge.pending.values().any(|(request, _)| {
        matches!(request, Request::Groups(pending)
        if matches!(pending.as_ref(), Pending::Edit { chat: id, .. } if id == chat))
    })
}

/// Call on opening or reconnecting a watched chat. The request is quiet.
pub(super) fn refresh(
    w: &Worker<'_>,
    bridge: &mut Bridge,
    chat: &str,
) -> crate::archive::Result<()> {
    request_metadata(w, bridge, chat, false)
}

fn request_metadata(
    w: &Worker<'_>,
    bridge: &mut Bridge,
    chat: &str,
    rejoined: bool,
) -> crate::archive::Result<()> {
    if !group_id(chat)
        || !w.link.is_connected()
        || edit_pending(bridge, chat)
        || (!rejoined && w.archive.chat(chat)?.is_some_and(|row| row.left))
        || bridge
            .pending
            .values()
            .any(|(request, _)| pending_metadata(request, chat))
    {
        return Ok(());
    }
    bridge.ask(
        "groupMetadata",
        json!({ "chat": chat }),
        Request::Groups(Box::new(Pending::Metadata {
            chat: chat.to_owned(),
            rejoined,
        })),
    );
    Ok(())
}

/// An explicit own removal closes the local membership; ordinary changes
/// prompt a fresh metadata read for the group the UI is showing.
pub(super) fn event(
    w: &Worker<'_>,
    bridge: &mut Bridge,
    value: &Value,
) -> crate::archive::Result<()> {
    let Some(chat) = value["chat"].as_str().filter(|id| group_id(id)) else {
        return Ok(());
    };
    if value["left"].as_bool() == Some(true) {
        cancel_metadata(bridge, chat);
        w.archive.set_left(chat, true)?;
        w.emit_chat(chat)?;
        bridge.pending.retain(|_, (request, _)| {
            let Request::Groups(group) = request else {
                return true;
            };
            let Pending::CommunitySubgroup(pending) = group.as_ref() else {
                return true;
            };
            if pending.subgroup != chat && pending.community != chat {
                return true;
            }
            w.ui.emit(Event::CommunitySubgroupResult {
                community: pending.community.clone(),
                subgroup: pending.subgroup.clone(),
                request: pending.request,
                joining: pending.approval.is_some(),
                result: Err(gettext(w.locale, "This community group is unavailable.").into_owned()),
            });
            false
        });
    } else {
        let rejoined = value["rejoined"].as_bool() == Some(true);
        if rejoined || w.watched_chat.as_deref() == Some(chat) {
            // Keep an explicit rejoin proof until its metadata settles.
            let rejoined = rejoined || bridge.pending.values().any(|(request, _)| {
                matches!(request, Request::Groups(pending) if matches!(
                    pending.as_ref(), Pending::Metadata { chat: id, rejoined: true } if id == chat
                ))
            });
            cancel_metadata(bridge, chat);
            request_metadata(w, bridge, chat, rejoined)?;
        }
    }
    Ok(())
}

pub(super) fn response(
    w: &mut Worker<'_>,
    pending: Pending,
    value: &Value,
) -> crate::archive::Result<()> {
    let result = value
        .get("ok")
        .filter(|body| body.as_bool() != Some(false))
        .ok_or_else(|| failure(value));
    match pending {
        Pending::Metadata { chat, rejoined } => {
            if let Some(snapshot) = result
                .ok()
                .and_then(snapshot)
                .filter(|info| info.chat == chat)
            {
                save_snapshot(w, snapshot, rejoined)?;
            }
        }
        Pending::Communities { owner, interactive } => {
            if w.me.as_deref() == Some(owner.as_str()) {
                let saved = if let Ok(value) = result
                    && w.link.is_connected()
                {
                    save_communities(w, value)?
                } else {
                    false
                };
                if !saved && interactive {
                    let error = if w.link.is_connected() {
                        gettext(w.locale, "WhatsApp did not return a community list.")
                    } else {
                        gettext(w.locale, "Not connected to WhatsApp")
                    };
                    w.ui.emit(Event::CommunitiesRefreshFailed(error.into_owned()));
                }
            }
        }
        Pending::CommunitySubgroup(pending) => subgroup_response(w, pending, value)?,
        Pending::Edit { chat, edit } => complete_edit(w, chat, edit, result, true)?,
        Pending::Link { chat, reset } => {
            let member = w
                .archive
                .chat(&chat)?
                .is_some_and(|row| row.is_group() && !row.left);
            let result = result.and_then(|value| {
                if !member {
                    return Err(Failure::Refused);
                }
                let code = value["code"].as_str().ok_or(Failure::Failed)?;
                InviteLink::new(format!("https://chat.whatsapp.com/{code}")).ok_or(Failure::Failed)
            });
            w.ui.emit(Event::GroupInviteLink {
                chat,
                reset,
                result,
            });
        }
        Pending::Preview(target) => {
            let result = result
                .ok()
                .and_then(invite_preview)
                .ok_or_else(|| invite_error(w.locale, value));
            w.ui.emit(Event::InvitePreview { target, result });
        }
        Pending::Join(target) => {
            let result = if let Some(info) = result.ok().and_then(snapshot) {
                let chat = info.chat.clone();
                save_snapshot(w, info, true)?;
                Ok((chat, false))
            } else {
                Err(invite_error(w.locale, value))
            };
            w.ui.emit(Event::InviteJoined { target, result });
        }
    }
    Ok(())
}

fn subgroup_response(
    w: &Worker<'_>,
    pending: SubgroupRequest,
    value: &Value,
) -> crate::archive::Result<()> {
    use crate::backend::CommunitySubgroupStatus;
    if w.me.as_deref() != Some(pending.owner.as_str()) {
        return Ok(());
    }
    let result = if !w.link.is_connected() {
        Err(gettext(w.locale, "Not connected to WhatsApp").into_owned())
    } else if !visible_subgroup(w, &pending.community, &pending.subgroup)? {
        Err(gettext(w.locale, "This community group is unavailable.").into_owned())
    } else {
        let body = &value["ok"];
        match body["outcome"].as_str() {
            Some("ready") if pending.approval.is_none() => {
                match (body["subject"].as_str(), body["approval"].as_bool()) {
                    (Some(subject), Some(approval)) => Ok(CommunitySubgroupStatus::Ready {
                        subject: subject.to_owned(),
                        approval,
                    }),
                    _ => {
                        Err(gettext(w.locale, "This community group is unavailable.").into_owned())
                    }
                }
            }
            Some("pending") => Ok(CommunitySubgroupStatus::Pending),
            Some("joined") => {
                let aliases = w.archive.lids()?.into_iter().collect();
                let owner = canonical(&pending.owner, &aliases);
                if let Some(group) = snapshot(&body["group"]).filter(|info| {
                    info.chat == pending.subgroup
                        && info.parent.as_deref() == Some(pending.community.as_str())
                        && !info.community
                        && info
                            .people
                            .iter()
                            .any(|id| canonical(id, &aliases) == owner)
                }) {
                    save_snapshot(w, group, true)?;
                    Ok(CommunitySubgroupStatus::Joined)
                } else {
                    Err(
                        gettext(w.locale, "Could not confirm membership in this group.")
                            .into_owned(),
                    )
                }
            }
            _ => Err(match value["error"].as_str() {
                Some("community join unavailable") => {
                    gettext(w.locale, "Open WhatsApp on your phone")
                }
                Some("community join approval changed") => gettext(
                    w.locale,
                    "The group's approval requirements changed. Select it again.",
                ),
                Some("group offline" | "offline") => gettext(w.locale, "Not connected to WhatsApp"),
                _ => gettext(w.locale, "This community group is unavailable."),
            }
            .into_owned()),
        }
    };
    finish_subgroup(w, pending, result);
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommunityReply {
    communities: Vec<CommunityRow>,
    #[serde(default)]
    subgroup_join: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommunityRow {
    id: String,
    name: Option<String>,
    description: Option<String>,
    participant_count: Option<u32>,
    subgroups: Option<Vec<SubgroupRow>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubgroupRow {
    id: String,
    name: Option<String>,
    participant_count: Option<u32>,
    is_default_subgroup: Option<bool>,
    is_general_chat: Option<bool>,
    is_hidden_group: Option<bool>,
}

fn save_communities(w: &Worker<'_>, value: &Value) -> crate::archive::Result<bool> {
    let Ok(reply) = CommunityReply::deserialize(value) else {
        return Ok(false);
    };
    let rows = reply.communities;
    let mut parents = HashSet::new();
    let mut children = HashSet::new();
    if rows
        .iter()
        .any(|row| !group_id(&row.id) || !parents.insert(row.id.as_str()))
        || rows
            .iter()
            .filter_map(|row| row.subgroups.as_ref())
            .flatten()
            .any(|child| {
                !group_id(&child.id)
                    || parents.contains(child.id.as_str())
                    || !children.insert(child.id.as_str())
            })
    {
        return Ok(false);
    }

    let previous: HashMap<_, _> = w
        .archive
        .communities()?
        .into_iter()
        .map(|community| (community.id.clone(), community))
        .collect();
    let mut snapshot = Vec::with_capacity(rows.len());
    for row in rows {
        let old = previous.get(&row.id);
        let mut subgroups = Vec::new();
        let subgroups_loaded = row.subgroups.is_some();
        for child in row.subgroups.into_iter().flatten() {
            let prior = old.and_then(|old| old.subgroups.iter().find(|entry| entry.id == child.id));
            let archived = w.archive.chat(&child.id)?;
            let is_default_sub_group = child.is_default_subgroup.unwrap_or_else(|| {
                prior.is_some_and(|entry| entry.is_default_sub_group)
                    || archived.as_ref().is_some_and(|chat| {
                        chat.parent_group_jid.as_deref() == Some(row.id.as_str())
                            && chat.is_default_sub_group
                    })
            });
            let name = child
                .name
                .filter(|name| !name.trim().is_empty())
                .or_else(|| prior.map(|entry| entry.name.clone()))
                .or_else(|| archived.map(|chat| chat.name))
                .unwrap_or_else(|| {
                    if is_default_sub_group {
                        gettext(w.locale, "Announcements").into_owned()
                    } else {
                        group_number(&child.id).to_owned()
                    }
                });
            subgroups.push(CommunitySubgroup {
                id: child.id,
                name,
                participant_count: child
                    .participant_count
                    .or_else(|| prior.and_then(|entry| entry.participant_count)),
                is_default_sub_group,
                is_general_chat: child
                    .is_general_chat
                    .unwrap_or_else(|| prior.is_some_and(|entry| entry.is_general_chat)),
                is_hidden_group: child
                    .is_hidden_group
                    .unwrap_or_else(|| prior.is_some_and(|entry| entry.is_hidden_group)),
            });
        }
        let name = row
            .name
            .filter(|name| !name.trim().is_empty())
            .or_else(|| old.map(|entry| entry.name.clone()))
            .unwrap_or_else(|| group_number(&row.id).to_owned());
        snapshot.push((
            CommunityInfo {
                id: row.id,
                name,
                description: row
                    .description
                    .or_else(|| old.and_then(|entry| entry.description.clone()))
                    .filter(|text| !text.trim().is_empty()),
                participant_count: row
                    .participant_count
                    .or_else(|| old.and_then(|entry| entry.participant_count)),
                subgroups,
            },
            subgroups_loaded,
        ));
    }
    // Fills existing chat relationships only. Discovery is not a join.
    w.archive.save_communities(&snapshot)?;
    w.ui.emit(Event::Chats(w.archive.chats()?));
    w.ui.emit(Event::Communities(w.archive.communities()?));
    w.ui.emit(Event::CommunitySubgroupJoinAvailable(reply.subgroup_join));
    Ok(true)
}

fn group_number(id: &str) -> &str {
    id.strip_suffix("@g.us").unwrap_or(id)
}

fn complete_edit(
    w: &Worker<'_>,
    chat: String,
    edit: Edit,
    result: Result<&Value, Failure>,
    clear_saving: bool,
) -> crate::archive::Result<()> {
    let row = w
        .archive
        .chat(&chat)?
        .filter(|row| row.is_group() && !row.left);
    let result = result.and_then(|value| {
        if row.is_none() {
            Err(Failure::Refused)
        } else {
            Ok(value)
        }
    });
    if clear_saving {
        w.ui.emit(Event::GroupSaving {
            chat: chat.clone(),
            saving: false,
        });
    }
    match edit {
        Edit::Add(people) => {
            let result = match (result, row) {
                (Ok(value), Some(row)) => Ok(add_results(w, row, people, value)?),
                (Err(failure), _) => Err(failure),
                _ => Err(Failure::Failed),
            };
            w.ui.emit(Event::GroupMembersAdded { chat, result });
        }
        Edit::Member(member, change) => {
            let member = canonical(&member, &w.archive.lids()?.into_iter().collect());
            let result = result.and_then(|value| match participant_status(value, &member) {
                200 => Ok(()),
                status => Err(Failure::from_code(status)),
            });
            if result.is_ok()
                && let Some(row) = row
            {
                apply_member(w, row, &member, change)?;
            }
            w.ui.emit(Event::GroupMemberChanged {
                chat,
                member,
                change,
                result,
            });
        }
        edit => {
            let result =
                result.and_then(|value| value.is_null().then_some(()).ok_or(Failure::Failed));
            if result.is_ok()
                && let Some(row) = row
            {
                match &edit {
                    Edit::Name(name) => w.archive.set_group_info(
                        &chat,
                        Some(name),
                        &row.participants,
                        row.read_only,
                    )?,
                    Edit::Description(description) => {
                        w.archive.set_group_description(&chat, description)?
                    }
                    Edit::Permission(permission, members) => {
                        save_permission(w, row, *permission, *members)?
                    }
                    Edit::Picture => {}
                    _ => unreachable!(),
                }
                if !matches!(edit, Edit::Picture) {
                    w.emit_chat(&chat)?;
                }
            }
            if let Edit::Permission(permission, _) = edit {
                w.ui.emit(Event::GroupPermissionSaved {
                    chat,
                    permission,
                    result,
                });
            } else if let Err(failure) = result {
                let error = failure.message(w.locale);
                w.ui.emit(Event::Error(error));
            }
        }
    }
    Ok(())
}

fn participant_status(value: &Value, id: &str) -> u16 {
    value["people"]
        .as_array()
        .and_then(|people| {
            let mut matches = people
                .iter()
                .filter(|person| person["id"].as_str() == Some(id));
            let status = matches.next()?["status"].as_u64()?;
            matches.next().is_none().then_some(status)
        })
        .and_then(|code| u16::try_from(code).ok())
        .unwrap_or_default()
}

fn add_results(
    w: &Worker<'_>,
    mut row: Chat,
    requested: Vec<String>,
    value: &Value,
) -> crate::archive::Result<Added> {
    let mut added = Vec::new();
    let mut refused = Vec::new();
    let aliases = w.archive.lids()?.into_iter().collect();
    let mut seen = HashSet::new();
    for id in requested {
        let id = canonical(&id, &aliases);
        if !seen.insert(id.clone()) {
            continue;
        }
        let status = participant_status(value, &id);
        match status {
            200 | 409 => {
                if !row.participants.contains(&id) {
                    row.participants.push(id.clone());
                }
                added.push(id);
            }
            _ => refused.push((id, Refusal::from_code(&status.to_string()))),
        }
    }
    if !added.is_empty() {
        w.archive.set_participants(&row.id, &row.participants)?;
        w.emit_chat(&row.id)?;
    }
    Ok(Added {
        chat: row.id,
        added,
        refused,
    })
}

fn apply_member(
    w: &Worker<'_>,
    mut row: Chat,
    member: &str,
    change: MemberChange,
) -> crate::archive::Result<()> {
    let mut settings = row.group_settings.take().unwrap_or_default();
    match change {
        MemberChange::Promote => {
            if !settings.admins.iter().any(|id| id == member) {
                settings.admins.push(member.to_owned());
            }
        }
        MemberChange::Demote => settings.admins.retain(|id| id != member),
        MemberChange::Remove => {
            settings.admins.retain(|id| id != member);
            row.participants.retain(|id| id != member);
            w.archive.set_participants(&row.id, &row.participants)?;
        }
    }
    w.archive.set_group_settings(&row.id, &settings)?;
    w.emit_chat(&row.id)
}

fn save_permission(
    w: &Worker<'_>,
    mut row: Chat,
    permission: Permission,
    members: bool,
) -> crate::archive::Result<()> {
    let mut settings = row.group_settings.take().unwrap_or_default();
    match permission {
        Permission::EditInfo => return w.archive.set_info_locked(&row.id, !members),
        Permission::SendMessages => {
            settings.announce = !members;
            w.archive
                .set_group_info(&row.id, None, &row.participants, !members && !row.admin)?;
        }
        Permission::AddMembers => settings.members_add = members,
        Permission::ApproveMembers => settings.approval = members,
    }
    w.archive.set_group_settings(&row.id, &settings)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    chat: String,
    subject: String,
    description: String,
    people: Vec<String>,
    admins: Vec<String>,
    creators: Vec<String>,
    admin: bool,
    locked: bool,
    announce: bool,
    members_add: bool,
    approval: bool,
    timer: u32,
    parent: Option<String>,
    community: bool,
    community_announcement: bool,
}

fn snapshot(value: &Value) -> Option<Snapshot> {
    let info = Snapshot::deserialize(value).ok()?;
    (group_id(&info.chat) && !info.people.is_empty() && info.people.iter().all(|id| person_id(id)))
        .then_some(info)
}

fn save_snapshot(w: &Worker<'_>, info: Snapshot, rejoined: bool) -> crate::archive::Result<()> {
    let chat = &info.chat;
    if !rejoined && w.archive.chat(chat)?.is_some_and(|row| row.left) {
        return Ok(());
    }
    let people: HashSet<_> = info.people.iter().map(String::as_str).collect();
    let admins = info
        .admins
        .into_iter()
        .filter(|id| people.contains(id.as_str()))
        .collect();
    let creators = info
        .creators
        .into_iter()
        .filter(|id| people.contains(id.as_str()))
        .collect();
    w.archive.begin_batch()?;
    w.archive.ensure_chat(chat, &info.subject)?;
    w.archive.set_group_info(
        chat,
        Some(&info.subject),
        &info.people,
        info.announce && !info.admin,
    )?;
    w.archive.set_group_description(chat, &info.description)?;
    w.archive.set_group_rights(chat, info.locked, info.admin)?;
    w.archive.set_group_settings(
        chat,
        &GroupSettings {
            announce: info.announce,
            members_add: info.members_add,
            approval: info.approval,
            admins,
            super_admins: creators,
            ..GroupSettings::default()
        },
    )?;
    w.archive.set_group_community_meta(
        chat,
        info.parent.as_deref().filter(|parent| group_id(parent)),
        info.community,
        info.community_announcement,
    )?;
    // A snapshot has no setting timestamp; don't supersede a timed notification.
    if w.archive
        .chat(chat)?
        .is_some_and(|row| row.ephemeral_expiration.is_none())
    {
        w.archive.set_ephemeral(chat, info.timer, 0)?;
    }
    if rejoined {
        w.archive.set_left(chat, false)?;
    }
    w.archive.end_batch()?;
    w.emit_chat(chat)
}

fn invite_preview(value: &Value) -> Option<InviteInfo> {
    let id = string(&value["chat"]).filter(|id| group_id(id))?;
    Some(InviteInfo {
        id,
        subject: value["subject"].as_str()?.to_owned(),
        description: string(&value["description"]),
        members: value["members"]
            .as_u64()
            .and_then(|count| usize::try_from(count).ok()),
        approval: value["approval"].as_bool()?,
    })
}

fn invite_error(locale: Locale, value: &Value) -> String {
    match value["error"].as_str() {
        Some("group approval required") => {
            gettext(locale, "Open this invite on your phone to request to join.")
        }
        Some("group offline") => gettext(locale, "whats-rs is not connected to WhatsApp"),
        _ => gettext(locale, "This group invite is unavailable."),
    }
    .into_owned()
}

fn failure(value: &Value) -> Failure {
    match value["error"].as_str() {
        Some("group offline" | "offline") => Failure::Offline,
        Some("group timeout") => Failure::Timeout,
        Some("group refused") => Failure::Refused,
        Some("group rate limited") => Failure::RateLimited,
        _ => Failure::Failed,
    }
}

fn canonical(id: &str, aliases: &HashMap<String, String>) -> String {
    id.strip_suffix("@lid")
        .and_then(|lid| aliases.get(lid))
        .map_or_else(|| id.to_owned(), |phone| format!("{phone}@s.whatsapp.net"))
}

fn digits(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

pub(super) fn group_id(id: &str) -> bool {
    id.strip_suffix("@g.us").is_some_and(|user| {
        user.split_once('-')
            .map_or_else(|| digits(user), |(a, b)| digits(a) && digits(b))
    })
}

fn person_id(id: &str) -> bool {
    id.split_once('@')
        .is_some_and(|(user, host)| digits(user) && matches!(host, "s.whatsapp.net" | "lid"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GROUP: &str = "123-456@g.us";
    const COMMUNITY: &str = "1001@g.us";
    const NEW_PARENT: &str = "1002@g.us";
    const DISCOVERED: &str = "1003@g.us";
    const ME: &str = "10000001@s.whatsapp.net";
    const OTHER: &str = "10000002@s.whatsapp.net";
    const EXTRA: &str = "10000003@s.whatsapp.net";

    fn group() -> Value {
        json!({
            "chat": GROUP, "subject": "Group fixture", "description": "Description",
            "people": [ME, OTHER], "admins": [ME], "creators": [ME],
            "admin": true, "locked": true, "announce": true, "membersAdd": false,
            "approval": true, "timer": 0, "community": false, "communityAnnouncement": false,
        })
    }

    #[test]
    fn stale_metadata_cannot_restore_a_departed_group() {
        let (events, _) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::default());
        save_snapshot(&w, snapshot(&group()).unwrap(), false).unwrap();
        w.archive.set_left(GROUP, true).unwrap();
        save_snapshot(&w, snapshot(&group()).unwrap(), false).unwrap();
        assert!(w.archive.chat(GROUP).unwrap().unwrap().left);
        save_snapshot(&w, snapshot(&group()).unwrap(), true).unwrap();
        let row = w.archive.chat(GROUP).unwrap().unwrap();
        assert!(!row.left);
        assert!(row.is_group_creator(ME));
        assert_eq!(row.group_description.as_deref(), Some("Description"));
    }

    #[test]
    fn a_private_invite_requires_the_original_incoming_contact_card() {
        let (events, _) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::default());
        w.me = Some(ME.into());
        let wire = |id: &str, sender: &str, expires, can_join| {
            json!({
                "event": "messages", "origin": "history", "messages": [{
                    "chat": OTHER, "id": id, "sender": sender, "fromMe": false, "ts": 1,
                    "kind": "groupInvite", "text": "Fixture caption", "status": 3,
                    "groupInvite": { "name": "Fixture group", "expiresAt": expires, "canJoin": can_join }
                }]
            })
        };
        for (index, (sender, expires, can_join, accepted)) in [
            (OTHER, now() + 60, true, true),
            (OTHER, 0, true, false),
            (OTHER, now() + 60, false, false),
            (EXTRA, now() + 60, true, false),
        ]
        .into_iter()
        .enumerate()
        {
            let id = format!("invite-{index}");
            w.archive.ensure_chat(OTHER, "Peer").unwrap();
            for event in baileys_mapping::events(&wire(&id, sender, expires, can_join)) {
                if let Event::Messages { messages, .. } = event {
                    w.archive.insert_message(&messages[0], None).unwrap();
                }
            }
            assert_eq!(
                private_invite_source(&w, OTHER, &id).unwrap().is_some(),
                accepted
            );
            assert!(private_invite_source(&w, EXTRA, &id).unwrap().is_none());
        }
    }

    #[test]
    fn community_snapshots_preserve_roles_and_move_only_confirmed_links() {
        let (events, _) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::default());
        save_snapshot(&w, snapshot(&group()).unwrap(), false).unwrap();
        w.archive
            .set_group_community_meta(GROUP, Some(COMMUNITY), false, true)
            .unwrap();
        let initial = json!({ "communities": [{
            "id": COMMUNITY, "name": "Fixture", "subgroups": [
                { "id": GROUP, "name": "Announcements" }, { "id": DISCOVERED, "name": "Discoverable" }
            ]
        }] });
        assert!(save_communities(&w, &initial).unwrap());
        let row = w.archive.chat(GROUP).unwrap().unwrap();
        assert!(row.admin);
        assert!(row.is_default_sub_group);
        assert_eq!(row.participants, [ME, OTHER]);
        assert_eq!(row.group_description.as_deref(), Some("Description"));
        assert!(w.archive.chat(DISCOVERED).unwrap().is_none());

        assert!(save_communities(&w, &json!({ "communities": [{ "id": COMMUNITY }] })).unwrap());
        assert_eq!(w.archive.communities().unwrap()[0].subgroups.len(), 2);
        assert!(
            save_communities(
                &w,
                &json!({ "communities": [
            { "id": COMMUNITY }, { "id": NEW_PARENT, "subgroups": [{ "id": GROUP }] }
        ] })
            )
            .unwrap()
        );
        let cached = w.archive.communities().unwrap();
        let old = cached.iter().find(|entry| entry.id == COMMUNITY).unwrap();
        assert_eq!(
            old.subgroups
                .iter()
                .map(|group| group.id.as_str())
                .collect::<Vec<_>>(),
            [DISCOVERED]
        );
        let moved = w.archive.chat(GROUP).unwrap().unwrap();
        assert_eq!(moved.parent_group_jid.as_deref(), Some(NEW_PARENT));
        assert!(!moved.is_default_sub_group);
        assert!(moved.admin);

        assert!(
            save_communities(
                &w,
                &json!({ "communities": [
            { "id": COMMUNITY }, { "id": NEW_PARENT, "subgroups": [] }
        ] })
            )
            .unwrap()
        );
        assert!(
            w.archive
                .chat(GROUP)
                .unwrap()
                .unwrap()
                .parent_group_jid
                .is_none()
        );
    }

    #[test]
    fn subgroup_pending_and_unconfirmed_replies_do_not_create_membership() {
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::default());
        w.me = Some(ME.into());
        w.link = LinkStatus::Connected;
        save_communities(
            &w,
            &json!({ "communities": [{
            "id": COMMUNITY, "subgroups": [{ "id": GROUP }]
        }] }),
        )
        .unwrap();
        let request = || SubgroupRequest {
            owner: ME.into(),
            community: COMMUNITY.into(),
            subgroup: GROUP.into(),
            request: 1,
            approval: Some(true),
        };
        subgroup_response(&w, request(), &json!({ "ok": { "outcome": "pending" } })).unwrap();
        assert!(w.archive.chat(GROUP).unwrap().is_none());
        assert!(received.try_iter().any(|event| matches!(
            event,
            Event::CommunitySubgroupResult {
                result: Ok(crate::backend::CommunitySubgroupStatus::Pending),
                ..
            }
        )));

        let mut joined = group();
        joined["parent"] = json!(COMMUNITY);
        joined["people"] = json!([OTHER]);
        subgroup_response(
            &w,
            request(),
            &json!({ "ok": {
            "outcome": "joined", "group": joined,
        } }),
        )
        .unwrap();
        assert!(w.archive.chat(GROUP).unwrap().is_none());

        joined["people"] = json!([ME, OTHER]);
        subgroup_response(
            &w,
            request(),
            &json!({ "ok": {
            "outcome": "joined", "group": joined,
        } }),
        )
        .unwrap();
        let row = w.archive.chat(GROUP).unwrap().unwrap();
        assert!(!row.left);
        assert_eq!(row.parent_group_jid.as_deref(), Some(COMMUNITY));
    }

    #[test]
    fn malformed_and_cross_account_community_replies_do_not_replace_the_cache() {
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::default());
        w.me = Some(ME.into());
        w.link = LinkStatus::Connected;
        assert!(save_communities(&w, &json!({ "communities": [{ "id": COMMUNITY }] })).unwrap());
        assert!(
            !save_communities(
                &w,
                &json!({ "communities": [
            { "id": COMMUNITY, "subgroups": [{ "id": GROUP }] },
            { "id": NEW_PARENT, "subgroups": [{ "id": GROUP }] }
        ] })
            )
            .unwrap()
        );
        response(
            &mut w,
            Pending::Communities {
                owner: OTHER.into(),
                interactive: true,
            },
            &json!({ "ok": { "communities": [] } }),
        )
        .unwrap();
        assert_eq!(w.archive.communities().unwrap()[0].id, COMMUNITY);
        response(
            &mut w,
            Pending::Communities {
                owner: ME.into(),
                interactive: true,
            },
            &json!({ "ok": false }),
        )
        .unwrap();
        assert!(
            received
                .try_iter()
                .any(|event| matches!(event, Event::CommunitiesRefreshFailed(_)))
        );
        assert_eq!(w.archive.communities().unwrap()[0].id, COMMUNITY);
    }

    #[test]
    fn adds_file_only_matching_positive_participant_replies() {
        let (events, _) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::default());
        save_snapshot(&w, snapshot(&group()).unwrap(), false).unwrap();
        let row = w.archive.chat(GROUP).unwrap().unwrap();
        let confirmed = add_results(&w, row, vec![EXTRA.into(), "9001@lid".into()],
            &json!({ "people": [{ "id": EXTRA, "status": 200 }, { "id": "9004@lid", "status": 200 }] }))
            .unwrap();
        assert_eq!(confirmed.added, [EXTRA]);
        assert_eq!(confirmed.refused, [("9001@lid".into(), Refusal::Other)]);
        assert_eq!(
            w.archive.chat(GROUP).unwrap().unwrap().participants,
            [ME, OTHER, EXTRA]
        );
    }

    #[test]
    fn new_group_photo_is_limited_to_this_cache_and_a_bounded_jpeg() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("media");
        std::fs::create_dir(&cache).unwrap();
        let jpeg = [0xff, 0xd8, 0xff, 0xd9];
        let inside = stage_new_picture(&cache, &jpeg).unwrap();
        let outside = root.path().join(inside.file_name().unwrap());
        std::fs::write(&outside, jpeg).unwrap();
        assert_eq!(read_new_picture(&cache, &inside).unwrap(), jpeg);
        assert!(read_new_picture(&cache, &outside).is_err());
        std::fs::write(&inside, b"not JPEG").unwrap();
        assert!(read_new_picture(&cache, &inside).is_err());
        let oversized = std::fs::OpenOptions::new()
            .write(true)
            .open(&inside)
            .unwrap();
        oversized.set_len(GROUP_PHOTO_MAX as u64 + 1).unwrap();
        assert!(read_new_picture(&cache, &inside).is_err());
    }

    #[test]
    fn interrupted_permission_write_does_not_change_archived_rights() {
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::default());
        save_snapshot(&w, snapshot(&group()).unwrap(), false).unwrap();
        response(
            &mut w,
            Pending::Edit {
                chat: GROUP.into(),
                edit: Edit::Permission(Permission::EditInfo, true),
            },
            &json!({ "ok": false }),
        )
        .unwrap();
        assert_eq!(
            w.archive.chat(GROUP).unwrap().unwrap().info_locked,
            Some(true)
        );
        assert!(received.try_iter().any(|event| matches!(
            event,
            Event::GroupPermissionSaved {
                permission: Permission::EditInfo,
                result: Err(_),
                ..
            }
        )));
    }
}
