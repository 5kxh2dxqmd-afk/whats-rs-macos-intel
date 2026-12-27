use super::*;

const ACCOUNT: &str = "15550000000@s.whatsapp.net";
const CHAT: &str = "15550000001@s.whatsapp.net";
const OTHER: &str = "15550000002@s.whatsapp.net";

fn fixture() -> Archive {
    let archive = Archive::in_memory().unwrap();
    archive
        .set_meta(super::super::ACCOUNT_KEY, ACCOUNT)
        .unwrap();
    archive.set_meta("baileys_blocklist", "[]").unwrap();
    for chat in [CHAT, OTHER] {
        archive.ensure_chat(chat, "Fixture").unwrap();
        archive.set_ephemeral(chat, 0, 1).unwrap();
    }
    archive
}

fn connect(audit: PathBuf, archive: &Archive) -> Access {
    let mut access = Access::new(audit);
    access.connection(Some(ACCOUNT));
    access.app_unlocked(true);
    let reply = access.respond(archive, &json!({
        "jsonrpc":"2.0", "id":0, "method":"initialize", "params":{"protocolVersion":"2025-06-18"}
    })).unwrap();
    assert_eq!(reply["result"]["protocolVersion"], "2025-06-18");
    assert!(
        access
            .respond(
                archive,
                &json!({
                    "jsonrpc":"2.0", "method":"notifications/initialized"
                })
            )
            .is_none()
    );
    access
}

fn text(chat: &str, id: &str, when: i64) -> Message {
    Message {
        id: id.into(),
        chat: chat.into(),
        sender: chat.into(),
        sender_name: Some("Hidden fixture sender".into()),
        from_me: false,
        timestamp: when,
        history_order: None,
        content: Content::Text {
            text: id.into(),
            preview: None,
        },
        status: Delivery::Delivered,
        delivered_at: None,
        read_at: None,
        quoted: None,
        reactions: Vec::new(),
        edited: false,
        mentions: Vec::new(),
        forwarded: false,
        thumbnail: None,
    }
}

fn recent() -> Value {
    json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"read_recent"}})
}

fn denied(reply: Option<Value>) -> bool {
    reply.unwrap()["result"]["isError"] == true
}

fn denied_text(reply: Option<Value>) -> String {
    let reply = reply.expect("expected a reply");
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    reply["result"]["content"][0]["text"]
        .as_str()
        .expect("denial text")
        .to_owned()
}

#[test]
fn preview_always_denies_and_audits_explicit_intent_without_identifiers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mcp-audit.log");
    let archive = fixture();
    archive
        .insert_message(&text(CHAT, "private message", 1), None)
        .unwrap();
    let mut access = connect(path.clone(), &archive);
    assert!(denied(access.respond(&archive, &recent())));
    assert!(access.approve(&archive, CHAT));
    assert_eq!(access.approved_chat(), Some(CHAT));
    let request = json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
        "params":{"name":"search_messages","arguments":{"query":"private secret"}}});
    assert!(denied(access.respond(&archive, &request)));
    assert!(access.approve(&archive, OTHER));
    assert_eq!(
        access.approved_chat(),
        Some(OTHER),
        "replaces the only approval"
    );
    access.revoke().unwrap();
    assert!(access.approved_chat().is_none());
    let log = std::fs::read_to_string(path).unwrap();
    assert!(log.contains("approval recorded"));
    assert!(log.contains("revocation recorded"));
    assert!(log.contains("search denied") && log.contains("read denied"));
    for private in [
        ACCOUNT,
        CHAT,
        OTHER,
        "private",
        "secret",
        "Hidden fixture sender",
    ] {
        assert!(!log.contains(private));
    }
}

#[test]
fn only_synthetic_current_unlocked_evidence_allows_the_scoped_projection() {
    let dir = tempfile::tempdir().unwrap();
    let archive = fixture();
    for (chat, id, when) in [
        (CHAT, "match yes", 1),
        (CHAT, "match unknown", 2),
        (CHAT, "match expiring", 3),
        (CHAT, "match kept", 4),
        (CHAT, "match pending", 5),
        (CHAT, "match revoked", 6),
        (OTHER, "match other chat", 7),
        (CHAT, "match removal pending", 8),
        (CHAT, "match removal confirmed", 9),
    ] {
        let mut row = text(chat, id, when);
        if id == "match pending" {
            row.status = Delivery::Pending;
        } else if id.ends_with("revoked") {
            row.content = Content::Revoked;
        }
        archive.insert_message(&row, None).unwrap();
    }
    archive
        .queue_message_removal(ACCOUNT, CHAT, "match removal pending")
        .unwrap();
    archive
        .confirm_message_removal(ACCOUNT, &[CHAT.into()], "match removal confirmed")
        .unwrap();
    let mut access = connect(dir.path().join("audit"), &archive);
    assert!(access.approve(&archive, CHAT));
    let evidence = |row: &Message| match row.id.as_str() {
        "match unknown" => Expiry::Unknown,
        "match expiring" => Expiry::Disappearing(Some(i64::MAX)),
        "match kept" => Expiry::Kept,
        _ => Expiry::Permanent,
    };
    let request = json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
        "params":{"name":"search_messages","arguments":{"query":"MATCH"}}});
    for lock in [LockState::Unknown, LockState::Locked] {
        assert!(denied(
            access.respond_with(&archive, &request, lock, evidence)
        ));
    }
    let reply = access
        .respond_with(&archive, &request, LockState::Unlocked, evidence)
        .unwrap();
    let rows: Value =
        serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        rows,
        json!([{"timestamp":1,"fromMe":false,"text":"match yes"}])
    );
    access.app_unlocked(false);
    access.app_unlocked(true);
    assert!(denied(access.respond_with(
        &archive,
        &request,
        LockState::Unlocked,
        evidence
    )));
    assert!(access.approve(&archive, CHAT));
    access.connection(None);
    access.connection(Some(ACCOUNT));
    assert!(denied(access.respond_with(
        &archive,
        &request,
        LockState::Unlocked,
        evidence
    )));
    access.connection(Some(OTHER));
    assert!(
        !access.approve(&archive, CHAT),
        "archive of another account"
    );
}

#[test]
fn transport_advertises_only_read_tools_and_never_handles_an_approval_request() {
    let dir = tempfile::tempdir().unwrap();
    let archive = fixture();
    let mut access = connect(dir.path().join("audit"), &archive);
    let tools = access
        .respond(
            &archive,
            &json!({
                "jsonrpc":"2.0", "id":3, "method":"tools/list"
            }),
        )
        .unwrap();
    let tools = tools["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0]["name"], "read_recent");
    assert_eq!(tools[1]["name"], "search_messages");
    assert!(
        tools
            .iter()
            .all(|tool| tool["annotations"]["readOnlyHint"] == true)
    );
    let attempt = access
        .respond(
            &archive,
            &json!({
                "jsonrpc":"2.0", "id":4, "method":"approve", "params":{"chat":CHAT}
            }),
        )
        .unwrap();
    assert_eq!(attempt["error"]["code"], -32601);
    assert!(access.approved_chat().is_none());
}

#[test]
fn malformed_scope_overrides_and_newly_restricted_chats_are_denied() {
    let dir = tempfile::tempdir().unwrap();
    let archive = fixture();
    let mut access = connect(dir.path().join("audit"), &archive);
    assert!(access.approve(&archive, CHAT));
    let read = |access: &mut Access, request: &Value| {
        access.respond_with(&archive, request, LockState::Unlocked, |_| {
            Expiry::Permanent
        })
    };
    for request in [
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"read_recent","arguments":{"chat":OTHER}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"search_messages","arguments":{"query":" "}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"send_message"}}),
    ] {
        assert!(denied(read(&mut access, &request)));
    }
    archive
        .set_meta("baileys_blocklist", &json!([CHAT]).to_string())
        .unwrap();
    assert!(denied(read(&mut access, &recent())));
    archive.set_meta("baileys_blocklist", "[]").unwrap();
    archive.set_locked(CHAT, true).unwrap();
    assert!(denied(read(&mut access, &recent())));
}

#[test]
fn clear_denials_cover_uninitialized_unapproved_locked_and_unavailable_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let archive = fixture();
    archive
        .insert_message(&text(CHAT, "private fixture", 1), None)
        .unwrap();
    let mut fresh = Access::new(dir.path().join("fresh-audit"));
    let not_ready = denied_text(fresh.respond(&archive, &recent()));
    assert!(not_ready.contains("initialization"), "{not_ready}");

    let mut access = connect(dir.path().join("audit"), &archive);
    let unapproved = denied_text(access.respond(&archive, &recent()));
    assert!(unapproved.contains("Approve"), "{unapproved}");

    assert!(access.approve(&archive, CHAT));
    let unavailable = denied_text(access.respond(&archive, &recent()));
    assert!(unavailable.contains("cannot verify"), "{unavailable}");
    assert!(!unavailable.contains("private fixture"));

    let locked = denied_text(access.respond_with(
        &archive,
        &recent(),
        LockState::Locked,
        |_| Expiry::Permanent,
    ));
    assert!(locked.contains("locked"), "{locked}");

    let invalid = denied_text(access.respond_with(
        &archive,
        &json!({
            "jsonrpc":"2.0", "id":9, "method":"tools/call",
            "params":{"name":"send_message"}
        }),
        LockState::Unlocked,
        |_| Expiry::Permanent,
    ));
    assert!(invalid.contains("read_recent"), "{invalid}");
}

#[test]
fn revocation_is_immediate_for_lock_disconnect_connection_and_chat_restrictions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audit");
    let archive = fixture();
    let mut access = connect(path.clone(), &archive);

    assert!(access.approve(&archive, CHAT));
    access.chat_restricted(OTHER);
    assert_eq!(access.approved_chat(), Some(CHAT));
    access.chat_restricted(CHAT);
    assert!(access.approved_chat().is_none());

    assert!(access.approve(&archive, CHAT));
    access.app_unlocked(false);
    assert!(access.approved_chat().is_none());
    access.app_unlocked(true);
    assert!(access.approve(&archive, CHAT));

    access.connection(Some(ACCOUNT));
    assert!(access.approved_chat().is_none(), "reconnect revokes");
    assert!(access.approve(&archive, CHAT));
    access.connection(None);
    assert!(access.approved_chat().is_none());
    access.connection(Some(ACCOUNT));
    assert!(access.approve(&archive, CHAT));

    access.revoke().unwrap();
    assert!(access.approved_chat().is_none());

    let log = std::fs::read_to_string(path).unwrap();
    assert!(log.contains("revocation recorded"));
    assert!(!log.contains(ACCOUNT) && !log.contains(CHAT) && !log.contains(OTHER));
}

#[test]
fn ineligible_chat_shapes_and_account_mismatch_cannot_be_approved() {
    let dir = tempfile::tempdir().unwrap();
    let archive = fixture();
    let mut access = connect(dir.path().join("audit"), &archive);
    let left = "15550000003@s.whatsapp.net";
    let timed = "15550000004@s.whatsapp.net";
    let unknown_timer = "15550000005@s.whatsapp.net";
    for (chat, name) in [(left, "Left"), (timed, "Timed"), (unknown_timer, "Unknown timer")] {
        archive.ensure_chat(chat, name).unwrap();
    }
    archive.set_ephemeral(left, 0, 1).unwrap();
    archive.set_left(left, true).unwrap();
    archive.set_ephemeral(timed, 86_400, 1).unwrap();
    for chat in [
        left,
        timed,
        unknown_timer,
        "15550000009@s.whatsapp.net",
        "broadcast@broadcast",
        "not-a-chat",
    ] {
        assert!(!access.approve(&archive, chat), "{chat}");
        assert!(access.approved_chat().is_none());
    }
    archive.set_meta(super::super::ACCOUNT_KEY, OTHER).unwrap();
    assert!(!access.approve(&archive, CHAT), "another archive account");
    assert!(access.approved_chat().is_none());
}

#[test]
fn a_revoked_request_never_discloses_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audit");
    let archive = fixture();
    archive
        .insert_message(&text(CHAT, "private fixture", 1), None)
        .unwrap();
    let mut access = connect(path.clone(), &archive);
    assert!(access.approve(&archive, CHAT));
    let params = json!({"name":"read_recent"});
    let reply = access.tool(
        &archive,
        &json!(5),
        &params,
        true,
        LockState::Unlocked,
        |_| Expiry::Permanent,
        || true,
    );
    assert_eq!(reply["result"]["isError"], true);
    assert!(!reply.to_string().contains("private fixture"));
    assert!(
        reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("revoked")
    );
    let log = std::fs::read_to_string(path).unwrap();
    assert!(log.contains("read denied") && !log.contains("read allowed"));
}

#[test]
fn failed_audit_refuses_approval_and_blocks_disclosure_after_approval() {
    let dir = tempfile::tempdir().unwrap();
    let archive = fixture();
    let path = dir.path().join("audit");
    let mut access = connect(path.clone(), &archive);
    assert!(access.approve(&archive, CHAT));
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert!(denied(access.respond_with(
        &archive,
        &recent(),
        LockState::Unlocked,
        |_| Expiry::Permanent
    )));
    assert!(access.revoke().is_err());
    assert!(access.approved_chat().is_none());
    assert!(!access.approve(&archive, CHAT));
}
