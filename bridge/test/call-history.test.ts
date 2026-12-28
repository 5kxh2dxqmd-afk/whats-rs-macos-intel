import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { test } from 'node:test';
import { deflateSync } from 'node:zlib';
import { proto, WAMessageStubType } from 'baileys';
import type { WASocket } from 'baileys';
import { callHistoryMessage, callHistoryRecord, inlineCallHistory } from '../src/call-history.ts';
import type { CallHistoryEntry } from '../src/protocol.ts';
import { Store } from '../src/store.ts';
import { WhatsApp } from '../src/wa.ts';

const ME = '919800000009@s.whatsapp.net';
const ME_LID = '900000000009@lid';
const PEER = '919800000011@s.whatsapp.net';
const PEER_LID = '110000000011@lid';
const OTHER = '919800000012@s.whatsapp.net';
const GROUP = '120363000000000001@g.us';

const canonical = (jid: string): string => {
  if (jid === PEER_LID) return PEER;
  return jid.replace(/:\d+@/, '@');
};
const owns = (id: string): boolean => id === ME || id === ME_LID;

function message(id: string, chat: string, ts: number, extra: Record<string, unknown> = {}): any {
  const { key, fromMe, ...rest } = extra as { key?: Record<string, unknown>; fromMe?: unknown };
  return {
    ...rest,
    key: { remoteJid: chat, id, fromMe: fromMe === true, ...key },
    messageTimestamp: ts,
  };
}

function callLog(log: Record<string, unknown>, extra: Record<string, unknown> = {}): any {
  return message(String(extra.id ?? 'LOG1'), String(extra.chat ?? PEER), Number(extra.ts ?? 100), {
    ...extra,
    message: { callLogMesssage: log },
  });
}

function record(extra: Record<string, unknown>): proto.ICallLogRecord {
  return {
    callId: 'CALL1', startTime: 100, isIncoming: false, callResult: proto.CallLogRecord.CallResult.CONNECTED,
    ...extra,
  } as proto.ICallLogRecord;
}

function fakeSocket(account = ME) {
  const ev = Object.assign(new EventEmitter(), { isBuffering: (): boolean => false });
  return {
    ev,
    ws: new EventEmitter(),
    user: { id: account, name: 'Fixture', username: 'fixture' },
    getStatus: () => 'open',
    authState: { creds: { me: { id: account } }, keys: { set: async () => {}, get: async () => ({}) } },
    groupFetchAllParticipating: async () => ({}),
    fetchBlocklist: async () => [],
    resyncAppState: async () => {},
    destroy: async () => {},
  };
}

function setup() {
  const store = new Store(':memory:');
  const events: any[] = [];
  const sock = fakeSocket();
  const wa = new WhatsApp('.', store, event => events.push(event), () => {});
  wa.attach(sock as unknown as WASocket, async () => {});
  const drain = () => {
    const page = store.pending(0);
    if (page.length) store.ack(page[page.length - 1]!.seq);
    return page.map(({ seq, ...event }) => event as any);
  };
  const receive = (messages: any[], type: 'notify' | 'append' = 'notify') => {
    sock.ev.emit('messages.upsert', { messages, type });
    return drain();
  };
  return { store, events, sock, wa, drain, receive };
}

test('missed call stubs project only for valid non-own chats and keep the call id', () => {
  const group = callHistoryMessage(
    message('M-GROUP', GROUP, 100, {
      messageStubType: WAMessageStubType.CALL_MISSED_GROUP_VIDEO,
      key: { remoteJid: GROUP, id: 'M-GROUP', fromMe: false, participant: PEER_LID },
    }),
    GROUP, canonical, owns, false,
  );
  assert.deepEqual(group, {
    id: 'M-GROUP', chat: GROUP, sender: PEER, fromMe: false, ts: 100, duration: 0,
    outcome: 'missed', source: 'missed', group: true, video: true,
  });
  const outgoing = callHistoryMessage(
    message('M-OUT', PEER, 101, {
      messageStubType: WAMessageStubType.CALL_MISSED_VOICE,
      key: { remoteJid: PEER, id: 'M-OUT', fromMe: true },
    }),
    PEER, canonical, owns, true,
  );
  assert.equal(outgoing?.outcome, 'no_answer');
  assert.equal(outgoing?.group, false);
  assert.equal(outgoing?.video, false);
  // View-once flags, malformed ids, own chats, invalid chats and zero timestamps are not calls.
  for (const [m, chat] of [
    [message('M1', PEER, 100, { messageStubType: WAMessageStubType.CALL_MISSED_VIDEO, key: { remoteJid: PEER, id: 'M1', isViewOnce: true } }), PEER],
    [message('bad id', PEER, 100, { messageStubType: WAMessageStubType.CALL_MISSED_VIDEO }), PEER],
    [message('M2', ME, 100, { messageStubType: WAMessageStubType.CALL_MISSED_VIDEO }), ME],
    [message('M3', 'not-a-chat', 100, { messageStubType: WAMessageStubType.CALL_MISSED_VIDEO }), 'not-a-chat'],
    [message('M4', PEER, 0, { messageStubType: WAMessageStubType.CALL_MISSED_VIDEO }), PEER],
  ] as const) {
    assert.equal(callHistoryMessage(m, chat, canonical, owns, false), null);
  }
  // A live call offer without a completed outcome is consumed but not filed.
  assert.equal(callHistoryMessage(
    message('LIVE', PEER, 100, { message: { call: { callKey: Buffer.from('LIVE') } } }), PEER, canonical, owns, false,
  ), null);
  // An unrelated message is left to the ordinary message path.
  assert.equal(callHistoryMessage(
    message('TEXT', PEER, 100, { message: { conversation: 'hello' } }), PEER, canonical, owns, false,
  ), undefined);
});

test('call log bubbles map outcomes, group counts and phone-history trust', () => {
  const connected = callHistoryMessage(
    callLog({
      callOutcome: proto.Message.CallLogMessage.CallOutcome.CONNECTED,
      durationSecs: 754, isVideo: true,
      participants: [
        { jid: PEER_LID, callOutcome: proto.Message.CallLogMessage.CallOutcome.CONNECTED },
        { jid: '919800000011:4@s.whatsapp.net', callOutcome: proto.Message.CallLogMessage.CallOutcome.CONNECTED },
        { jid: ME, callOutcome: proto.Message.CallLogMessage.CallOutcome.CONNECTED },
        { jid: OTHER, callOutcome: proto.Message.CallLogMessage.CallOutcome.REJECTED },
      ],
    }, { id: 'LOG-GROUP', chat: GROUP, ts: 200, fromMe: true }),
    GROUP, canonical, owns, true,
  );
  assert.deepEqual(connected, {
    id: 'LOG-GROUP', chat: GROUP, sender: undefined, fromMe: true, ts: 200, duration: 754, outcome: 'answered',
    source: 'message', group: true, video: true, participants: 2,
  });
  for (const [outcome, expected] of [
    [proto.Message.CallLogMessage.CallOutcome.MISSED, 'missed'],
    [proto.Message.CallLogMessage.CallOutcome.SILENCED_BY_DND, 'missed'],
    [proto.Message.CallLogMessage.CallOutcome.SILENCED_UNKNOWN_CALLER, 'missed'],
    [proto.Message.CallLogMessage.CallOutcome.REJECTED, 'declined'],
    [proto.Message.CallLogMessage.CallOutcome.ACCEPTED_ELSEWHERE, 'answered_elsewhere'],
    [proto.Message.CallLogMessage.CallOutcome.FAILED, 'failed'],
  ] as const) {
    assert.equal(callHistoryMessage(callLog({ callOutcome: outcome, durationSecs: 0 }, { id: 'O' }), PEER, canonical, owns, true)?.outcome, expected);
  }
  // Omitted outcome with a positive duration is an older answered entry; omitted with no duration is not filed.
  assert.equal(callHistoryMessage(callLog({ durationSecs: 9 }, { id: 'A1' }), PEER, canonical, owns, true)?.outcome, 'answered');
  assert.equal(callHistoryMessage(callLog({}, { id: 'A2' }), PEER, canonical, owns, true), null);
  // Ongoing and unknown outcomes are never filed.
  assert.equal(callHistoryMessage(callLog({ callOutcome: proto.Message.CallLogMessage.CallOutcome.ONGOING, durationSecs: 9 }, { id: 'A3' }), PEER, canonical, owns, true), null);
  assert.equal(callHistoryMessage(callLog({ callOutcome: 99, durationSecs: 9 }, { id: 'A4' }), PEER, canonical, owns, true), null);
  // A peer's live bubble is not proof; our own device's bubble and history bubbles are.
  assert.equal(callHistoryMessage(callLog({ callOutcome: 0, durationSecs: 5 }, { id: 'LIVE-PEER' }), PEER, canonical, owns, false), null);
  assert.equal(callHistoryMessage(callLog({ callOutcome: 0, durationSecs: 5 }, { id: 'LIVE-OWN', fromMe: true }), PEER, canonical, owns, false)?.outcome, 'answered');
  assert.equal(callHistoryMessage(callLog({ callOutcome: 0, durationSecs: 5 }, { id: 'HIST-PEER' }), PEER, canonical, owns, true)?.outcome, 'answered');
});

test('call log records resolve direct, group and call-link chats without own-chat leaks', () => {
  const outgoing = callHistoryRecord(record({
    callId: 'OUT1', startTime: 300, isIncoming: false, duration: 42, isVideo: true,
    participants: [
      { userJid: '919800000011:2@s.whatsapp.net', callResult: proto.CallLogRecord.CallResult.CONNECTED },
      { userJid: ME, callResult: proto.CallLogRecord.CallResult.CONNECTED },
    ],
  }), canonical, owns);
  assert.deepEqual(outgoing, {
    id: 'OUT1', chat: PEER, sender: undefined, fromMe: true, ts: 300, duration: 42, outcome: 'answered',
    source: 'record', group: false, video: true, participants: undefined,
  });
  const incoming = callHistoryRecord(record({
    callId: 'IN1', startTime: 310, isIncoming: true, callCreatorJid: PEER_LID,
    callResult: proto.CallLogRecord.CallResult.CANCELLED,
  }), canonical, owns);
  assert.equal(incoming?.chat, PEER);
  assert.equal(incoming?.outcome, 'missed');
  assert.equal(incoming?.sender, PEER);
  const outgoingMissed = callHistoryRecord(record({
    callId: 'IN2', startTime: 311, isIncoming: false, callResult: proto.CallLogRecord.CallResult.MISSED,
    participants: [{ userJid: PEER, callResult: proto.CallLogRecord.CallResult.MISSED }],
  }), canonical, owns);
  assert.equal(outgoingMissed?.outcome, 'no_answer');
  const group = callHistoryRecord(record({
    callId: 'GRP1', startTime: 320, isIncoming: true, callCreatorJid: PEER, groupJid: GROUP,
    callResult: proto.CallLogRecord.CallResult.CONNECTED, duration: 90,
    participants: [
      { userJid: PEER_LID, callResult: proto.CallLogRecord.CallResult.CONNECTED },
      { userJid: OTHER, callResult: proto.CallLogRecord.CallResult.CONNECTED },
      { userJid: OTHER, callResult: proto.CallLogRecord.CallResult.REJECTED },
      { userJid: ME, callResult: proto.CallLogRecord.CallResult.CONNECTED },
    ],
  }), canonical, owns);
  assert.equal(group?.chat, GROUP);
  assert.equal(group?.group, true);
  assert.equal(group?.participants, 3);
  const link = callHistoryRecord(record({
    callId: 'LINK1', startTime: 330, isIncoming: false, isCallLink: true, groupJid: GROUP,
    callResult: proto.CallLogRecord.CallResult.CONNECTED, duration: 8,
  }), canonical, owns);
  assert.equal(link?.chat, null);
  assert.equal(link?.group, true);
  // Malformed records, own chats, missing participants and invalid group ids are rejected.
  for (const value of [
    record({ callId: 'bad id' }),
    record({ callId: 'ZERO-TS', startTime: 0 }),
    record({ callId: 'BAD-INCOMING', isIncoming: undefined }),
    record({ callId: 'ONGOING', callResult: proto.CallLogRecord.CallResult.ONGOING }),
    record({ callId: 'UPCOMING', callResult: proto.CallLogRecord.CallResult.UPCOMING }),
    record({ callId: 'OWN-IN', isIncoming: true, callCreatorJid: ME }),
    record({ callId: 'OWN-OUT', isIncoming: false, participants: [{ userJid: ME_LID, callResult: 0 }] }),
    record({ callId: 'NO-PEER', isIncoming: false, participants: [{ userJid: ME, callResult: 0 }] }),
    record({ callId: 'BAD-GROUP', groupJid: 'not-a-group@g.us' }),
    record({ callId: 'BAD-GROUP2', groupJid: 'group' }),
  ]) {
    assert.equal(callHistoryRecord(value, canonical, owns), undefined);
  }
});

test('inline history accepts only supported own history sync payloads and checks the inner type', async () => {
  const syncType = proto.HistorySync.HistorySyncType.RECENT;
  const fixture = proto.HistorySync.encode({
    syncType,
    callLogRecords: [{ callId: 'CALL-INLINE', startTime: 100, isIncoming: true, callCreatorJid: PEER }],
  }).finish();
  const notification = (type: proto.HistorySync.HistorySyncType | undefined, payload: Uint8Array | undefined) => ({
    key: { remoteJid: ME, id: 'sync', fromMe: true },
    message: { protocolMessage: {
      type: proto.Message.ProtocolMessage.Type.HISTORY_SYNC_NOTIFICATION,
      historySyncNotification: { ...(type === undefined ? {} : { syncType: type }), ...(payload ? { initialHistBootstrapInlinePayload: payload } : {}) },
    } },
  });
  assert.deepEqual((await inlineCallHistory(notification(syncType, deflateSync(fixture)) as any)).map(record => record.callId), ['CALL-INLINE']);
  assert.deepEqual(await inlineCallHistory(notification(syncType, deflateSync(proto.HistorySync.encode({ syncType: proto.HistorySync.HistorySyncType.FULL, callLogRecords: [{ callId: 'CALL-INLINE' }] }).finish())) as any), []);
  assert.deepEqual(await inlineCallHistory(notification(proto.HistorySync.HistorySyncType.ON_DEMAND, deflateSync(fixture)) as any), []);
  assert.deepEqual(await inlineCallHistory(notification(undefined, deflateSync(fixture)) as any), []);
  assert.deepEqual(await inlineCallHistory({ ...notification(syncType, deflateSync(fixture)), key: { remoteJid: ME, id: 'sync', fromMe: false } } as any), []);
  assert.deepEqual(await inlineCallHistory(notification(syncType, undefined) as any), []);
  await assert.rejects(inlineCallHistory(notification(syncType, Buffer.from('not-zlib')) as any));
});

test('history sync files missed stubs and phone call bubbles once as callHistory, never as chat messages', async () => {
  const { store, wa, sock, drain, receive } = setup();
  try {
    const missedStub = message('M1', PEER, 100, {
      messageStubType: WAMessageStubType.CALL_MISSED_VIDEO,
    });
    const phoneBubble = callLog({
      callOutcome: proto.Message.CallLogMessage.CallOutcome.CONNECTED, durationSecs: 12, isVideo: false,
    }, { id: 'L1', ts: 110 });
    const groupStub = message('G1', GROUP, 120, {
      messageStubType: WAMessageStubType.CALL_MISSED_GROUP_VOICE,
      key: { remoteJid: GROUP, id: 'G1', fromMe: false, participant: PEER_LID },
    });
    const ownChat = message('OWN1', ME, 130, { messageStubType: WAMessageStubType.CALL_MISSED_VOICE });
    const viewOnce = message('VO1', PEER, 140, {
      messageStubType: WAMessageStubType.CALL_MISSED_VOICE,
      key: { remoteJid: PEER, id: 'VO1', fromMe: false, isViewOnce: true },
    });
    drain();
    sock.ev.emit('lid-mapping.update', { lid: PEER_LID, pn: PEER });
    sock.ev.emit('messaging-history.set', {
      chats: [], contacts: [], isLatest: false,
      messages: [missedStub, phoneBubble, groupStub, ownChat, viewOnce],
    });
    const events = drain();
    assert.equal(events.some(event => event.event === 'messages'), false, 'call messages do not enter the chat transcript');
    const entries = events.flatMap(event => event.event === 'callHistory' ? event.entries : []) as CallHistoryEntry[];
    assert.ok(entries.some(entry => entry.id === 'M1' && entry.outcome === 'missed' && entry.video === true && entry.source === 'missed'));
    assert.ok(entries.some(entry => entry.id === 'L1' && entry.outcome === 'answered' && entry.duration === 12 && entry.source === 'message'));
    assert.ok(entries.some(entry => entry.id === 'G1' && entry.chat === GROUP && entry.group === true && entry.sender === PEER && entry.outcome === 'missed'));
    assert.equal(entries.some(entry => entry.id === 'OWN1' || entry.id === 'VO1'), false);
    assert.ok(events.filter(event => event.event === 'callHistory').every(event => event.backfill === true));

    // A live peer callLog bubble is not accepted as proof, while our own device's bubble is.
    drain();
    const liveEvents = receive([
      callLog({ callOutcome: 0, durationSecs: 5 }, { id: 'PEER-LIVE', ts: 150 }),
      callLog({ callOutcome: 0, durationSecs: 5 }, { id: 'OWN-LIVE', ts: 151, fromMe: true }),
    ]);
    assert.equal(liveEvents.some(event => event.event === 'messages'), false);
    const liveEntries = liveEvents.flatMap(event => event.event === 'callHistory' ? event.entries : []);
    assert.deepEqual(liveEntries.map((entry: CallHistoryEntry) => entry.id), ['OWN-LIVE']);
    assert.equal(liveEvents.find(event => event.event === 'callHistory').backfill, false);
    assert.equal(store.isCleared(PEER, 'PEER-LIVE'), false);
  } finally {
    await wa.close();
    store.close();
  }
});

test('history sync ignores own chats and respects learned privacy-id aliases', async () => {
  const { store, wa, sock, drain } = setup();
  try {
    sock.ev.emit('lid-mapping.update', { lid: PEER_LID, pn: PEER });
    sock.ev.emit('messaging-history.set', {
      chats: [], contacts: [], isLatest: false,
      messages: [message('G1', GROUP, 120, {
        messageStubType: WAMessageStubType.CALL_MISSED_GROUP_VOICE,
        key: { remoteJid: GROUP, id: 'G1', fromMe: false, participant: PEER_LID },
      })],
    });
    const entries = drain().flatMap(event => event.event === 'callHistory' ? event.entries : []) as CallHistoryEntry[];
    assert.equal(entries.length, 1);
    assert.equal(entries[0]!.sender, PEER);
    assert.equal(entries[0]!.group, true);
  } finally {
    await wa.close();
    store.close();
  }
});

test('expired and disappearing call-history messages are not projected', async () => {
  const { store, wa, drain, receive } = setup();
  try {
    const now = Math.floor(Date.now() / 1000);
    store.scheduleExpiry(PEER, 'EXPIRED-STUB', 1);
    let events = receive([
      message('EXPIRED-STUB', PEER, now, { messageStubType: WAMessageStubType.CALL_MISSED_VOICE }),
    ]);
    assert.deepEqual(events, []);

    store.expireMessage(PEER, 'EXPIRED-LOG');
    drain();
    events = receive([
      callLog({ callOutcome: 0, durationSecs: 5 }, { id: 'EXPIRED-LOG', ts: now, fromMe: true }),
    ]);
    assert.deepEqual(events, []);

    store.setExpiry(PEER, 60);
    events = receive([
      callLog({ callOutcome: 0, durationSecs: 5 }, { id: 'OLD-LOG', ts: now - 120, fromMe: true }),
    ]);
    assert.deepEqual(events, []);
    events = receive([
      callLog({ callOutcome: 0, durationSecs: 5 }, { id: 'LIVE-LOG', ts: now, fromMe: true }),
    ]);
    assert.deepEqual(
      events.flatMap(event => event.event === 'callHistory' ? event.entries.map((entry: CallHistoryEntry) => entry.id) : []),
      ['LIVE-LOG'],
    );
    // Ordinary expired-message handling is unchanged: its replay still expires and emits delete.
    store.setExpiry(PEER, 0);
    events = receive([
      message('TEXT-OLD', PEER, now - 120, { message: { conversation: 'old' }, ephemeralDuration: 60 }),
    ]);
    assert.deepEqual(events, [{ event: 'delete', chat: PEER, id: 'TEXT-OLD' }]);
  } finally {
    await wa.close();
    store.close();
  }
});

test('inline history call records are emitted only for the still-live account and ignore a replaced socket', async () => {
  const { store, wa, drain, sock } = setup();
  try {
    const syncType = proto.HistorySync.HistorySyncType.RECENT;
    const fixture = proto.HistorySync.encode({
      syncType,
      callLogRecords: [
        { callId: 'CALL-1', startTime: 200, isIncoming: false, duration: 61, isVideo: true, callResult: proto.CallLogRecord.CallResult.CONNECTED,
          participants: [{ userJid: PEER, callResult: proto.CallLogRecord.CallResult.CONNECTED }] },
        { callId: 'CALL-OWN', startTime: 201, isIncoming: true, callCreatorJid: ME },
        { callId: 'CALL-ONGOING', startTime: 202, isIncoming: true, callCreatorJid: PEER, callResult: proto.CallLogRecord.CallResult.ONGOING },
      ],
    }).finish();
    const notification = {
      key: { remoteJid: ME, id: 'sync-inline', fromMe: true },
      message: { protocolMessage: {
        type: proto.Message.ProtocolMessage.Type.HISTORY_SYNC_NOTIFICATION,
        historySyncNotification: { syncType, initialHistBootstrapInlinePayload: deflateSync(fixture) },
      } },
    };
    drain();
    sock.ev.emit('messages.upsert', { messages: [notification], type: 'notify' });
    // Wait for the async inflate/commit, collecting events without dropping them.
    let events: any[] = [];
    for (let i = 0; i < 30; i++) {
      events = events.concat(drain());
      if (events.some(event => event.event === 'callHistory')) break;
      await new Promise(resolve => setImmediate(resolve));
    }
    assert.ok(events.some(event => event.event === 'callHistory'));
    const entries = events.flatMap(event => event.event === 'callHistory' ? event.entries : []) as CallHistoryEntry[];
    assert.deepEqual(entries.map(entry => entry.id), ['CALL-1']);
    assert.equal(entries[0]!.chat, PEER);
    assert.equal(entries[0]!.outcome, 'answered');
    assert.equal(entries[0]!.duration, 61);
    assert.equal(entries[0]!.video, true);
    assert.ok(events.filter(event => event.event === 'callHistory').every(event => event.backfill === true));
    // A replaced socket invalidates an inline sync already being decoded.
    sock.ev.emit('messages.upsert', { messages: [notification], type: 'notify' });
    const replacement = fakeSocket();
    wa.attach(replacement as unknown as WASocket, async () => {});
    await new Promise(resolve => setTimeout(resolve, 20));
    assert.equal(drain().some(event => event.event === 'callHistory'), false);
  } finally {
    await wa.close();
    store.close();
  }
});
