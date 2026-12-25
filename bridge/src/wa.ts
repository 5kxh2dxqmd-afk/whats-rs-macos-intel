/**
 * The only stateful code that touches Baileys. Everything it learns leaves as
 * contract events; everything the app wants arrives as contract methods.
 */
import { mkdirSync, rmSync } from 'node:fs';
import { basename, extname, join } from 'node:path';
import { createWriteStream } from 'node:fs';
import { rename } from 'node:fs/promises';
import { pipeline } from 'node:stream/promises';
import makeWASocket, {
  Browsers, DisconnectReason, defaultReconnectPolicy, downloadMediaMessage, isJidBroadcast, isJidGroup, isJidNewsletter,
  isLidUser, jidNormalizedUser, normalizeMessageContent, proto, useSqliteAuthState,
} from 'baileys';
import type { AnyMessageContent, Chat as WAChat, Contact as WAContact, GroupMetadata, WAMessage, WAMessageKey, WASocket } from 'baileys';
import { body, message, muteSeconds, num, status } from './convert.ts';
import { log, waLogger } from './log.ts';
import type { Chat, Contact, DurableEvent, LiveEvent, Message, Methods } from './protocol.ts';
import { Store } from './store.ts';

type Auth = Awaited<ReturnType<typeof useSqliteAuthState>>;
type P<M extends keyof Methods> = Methods[M]['params'];
type R<M extends keyof Methods> = Promise<Methods[M]['result']>;

const MIME: Record<string, string> = {
  '.jpg': 'image/jpeg', '.jpeg': 'image/jpeg', '.png': 'image/png', '.webp': 'image/webp', '.mp4': 'video/mp4', '.pdf': 'application/pdf',
  '.txt': 'text/plain', '.csv': 'text/csv', '.zip': 'application/zip', '.mp3': 'audio/mpeg', '.ogg': 'audio/ogg',
  '.docx': 'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
  '.xlsx': 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
  '.pptx': 'application/vnd.openxmlformats-officedocument.presentationml.presentation',
};
const EXT: Record<string, string> = Object.fromEntries(Object.entries(MIME).map(([e, m]) => [m, e]));

export class WhatsApp {
  #dir: string;
  #store: Store;
  #emit: (e: LiveEvent) => void;
  #flush: () => void;
  #auth?: Auth;
  #sock?: WASocket;
  #groups = new Map<string, GroupMetadata>();

  constructor(dir: string, store: Store, emit: (e: LiveEvent) => void, flush: () => void) {
    this.#dir = dir;
    this.#store = store;
    this.#emit = emit;
    this.#flush = flush;
  }

  // --- identity -------------------------------------------------------------

  /** One id per person: the phone-number id when known, else WhatsApp's private one. */
  id = (jid: string): string => {
    const n = jidNormalizedUser(jid);
    return isLidUser(n) ? (this.#store.alias(n) ?? n) : n;
  };

  #learn(lid?: string | null, pn?: string | null) {
    if (!lid || !pn) return;
    let [l, p] = [jidNormalizedUser(lid), jidNormalizedUser(pn)];
    if (isLidUser(p)) [l, p] = [p, l];
    if (!isLidUser(l) || isLidUser(p) || !p) return;
    if (this.#store.putAlias(l, p)) this.#store.push({ event: 'merge', from: l, to: p });
  }

  #chatOf(key: WAMessageKey): string | undefined {
    const jid = key.remoteJid;
    if (!jid || isJidBroadcast(jid) || isJidNewsletter(jid)) return undefined;
    if (!isJidGroup(jid)) this.#learn(jid, key.remoteJidAlt);
    this.#learn(key.participant, key.participantAlt);
    return this.id(jid);
  }

  // --- storing --------------------------------------------------------------

  /** Runs `work` and commits every event it pushes as one unit, then sends them. */
  #commit(work: () => void) {
    this.#store.transaction(work);
    this.#flush();
  }

  #take(messages: WAMessage[]): Message[] {
    const out: Message[] = [];
    for (const m of messages) {
      const chat = this.#chatOf(m.key);
      const dto = chat && message(m, chat, this.id, this.#sock?.user?.id);
      if (!chat || !dto) continue;
      if (m.message) this.#store.putRaw(chat, dto.id, dto.ts, proto.WebMessageInfo.encode(proto.WebMessageInfo.fromObject(m)).finish());
      out.push(dto);
    }
    return out;
  }

  #raw(chat: string, id: string): WAMessage | undefined {
    const bytes = this.#store.getRaw(chat, id);
    return bytes && (proto.WebMessageInfo.decode(bytes) as WAMessage);
  }

  #chats(chats: Partial<WAChat>[], full: boolean) {
    const out: Chat[] = [];
    for (const c of chats) {
      if (!c.id || isJidBroadcast(c.id) || isJidNewsletter(c.id)) continue;
      if (!isJidGroup(c.id)) this.#learn(c.lidJid ?? c.id, c.pnJid);
      const chat: Chat = { id: this.id(c.id) };
      if (c.name) chat.name = c.name;
      const ts = num(c.conversationTimestamp as never);
      if (ts) chat.ts = ts;
      // Later updates carry increments, which the app counts itself. Only "read" and full lists are absolute.
      if (full && c.unreadCount != null) chat.unread = Math.max(0, c.unreadCount);
      else if (c.unreadCount === 0) chat.unread = 0;
      if (c.pinned !== undefined) chat.pinned = !!c.pinned;
      if (c.muteEndTime !== undefined) chat.mutedUntil = muteSeconds(c.muteEndTime as never);
      if (c.archived != null) chat.archived = c.archived;
      if (full || Object.keys(chat).length > 1) out.push(chat);
    }
    if (out.length) this.#store.push({ event: 'chats', chats: out });
  }

  #contacts(contacts: Partial<WAContact>[]) {
    const out: Contact[] = [];
    for (const c of contacts) {
      if (!c.id) continue;
      this.#learn(c.lid ?? c.id, c.phoneNumber ?? c.id);
      const name = c.name ?? c.verifiedName;
      if (!name && !c.notify) continue;
      out.push({ id: this.id(c.id), ...(name ? { name } : {}), ...(c.notify ? { notify: c.notify } : {}) });
    }
    if (out.length) this.#store.push({ event: 'contacts', contacts: out });
  }

  #groupNames(groups: Partial<GroupMetadata>[]) {
    const chats = groups.filter(g => g.id && g.subject).map(g => ({ id: g.id!, name: g.subject! }));
    if (chats.length) this.#store.push({ event: 'chats', chats });
  }

  // --- connection -----------------------------------------------------------

  async connect(): R<'connect'> {
    if (!this.#sock) await this.#open();
    const s = this.#sock!.getStatus();
    if (s === 'idle' || s === 'closed') this.#start();
    return null;
  }

  #start() {
    // Failures also arrive as connection.update, where they are reported.
    this.#sock?.connect().catch(e => log('info', 'connect attempt ended', e));
  }

  async #open() {
    mkdirSync(this.#dir, { recursive: true });
    this.#auth ??= await useSqliteAuthState({ dbPath: join(this.#dir, 'session.db'), driver: 'node:sqlite' });
    const auth = this.#auth;
    const sock = makeWASocket({
      auth: auth.state,
      autoConnect: false,
      reconnect: c => (c.isLoggedIn || c.initiatedBy === 'local' || c.statusCode === DisconnectReason.restartRequired ? defaultReconnectPolicy(c) : c.attempt < 20 ? 1500 : false),
      logger: waLogger,
      browser: Browsers.appropriate('Desktop'),
      markOnlineOnConnect: false,
      syncFullHistory: false,
      recentMessageCache: undefined,
      cachedGroupMetadata: async jid => this.#groups.get(jid),
      getMessage: async key => (key.remoteJid && key.id ? (this.#raw(this.id(key.remoteJid), key.id)?.message ?? undefined) : undefined),
    });
    this.#sock = sock;
    this.attach(sock, auth.saveCreds);
  }

  /** Separate from `#open` so tests can drive a socket that never connects. */
  attach(sock: WASocket, saveCreds: () => Promise<void>) {
    this.#sock = sock;
    const on: WASocket['ev']['on'] = (name, handler) =>
      sock.ev.on(name, arg => {
        try { handler(arg) } catch (e) { log('error', `handling ${String(name)}`, e) }
      });

    on('creds.update', () => { saveCreds().catch(e => log('error', 'saving session', e)) });

    on('connection.update', u => {
      const user = sock.user ? { id: this.id(sock.user.id), ...(sock.user.name ? { name: sock.user.name } : {}) } : undefined;
      if (u.qr) this.#emit({ event: 'connection', state: 'pairing', qr: u.qr });
      else if (u.connection === 'connecting') this.#emit({ event: 'connection', state: 'connecting' });
      else if (u.connection === 'open') {
        if (sock.user) this.#learn(sock.user.lid, sock.user.id);
        this.#emit({ event: 'connection', state: 'open', ...(user ? { user } : {}) });
        this.#loadGroups(sock).catch(e => log('warn', 'loading groups', e));
      } else if (u.connection === 'close') {
        const err = u.lastDisconnect?.error as (Error & { output?: { statusCode?: number } }) | undefined;
        const code = err?.output?.statusCode;
        if (code === DisconnectReason.restartRequired) return;
        if (code === DisconnectReason.loggedOut || code === DisconnectReason.multideviceMismatch) void this.#forget();
        else this.#emit({ event: 'connection', state: code === DisconnectReason.connectionReplaced ? 'replaced' : 'offline', detail: err?.message ?? '' });
      }
    });

    on('messaging-history.set', h => {
      this.#commit(() => {
        for (const m of h.lidPnMappings ?? []) this.#learn(m.lid, m.pn);
        this.#contacts(h.contacts);
        this.#chats(h.chats, true);
        for (let i = 0; i < h.messages.length; i += 200) {
          const messages = this.#take(h.messages.slice(i, i + 200));
          if (messages.length) this.#store.push({ event: 'messages', messages, origin: 'history' });
        }
      });
      if (h.progress != null) this.#emit({ event: 'history', progress: h.progress });
    });

    on('lid-mapping.update', m => this.#commit(() => this.#learn(m.lid, m.pn)));
    on('chats.upsert', c => this.#commit(() => this.#chats(c, true)));
    on('chats.update', c => this.#commit(() => this.#chats(c as Partial<WAChat>[], false)));
    on('chats.delete', ids => this.#commit(() => ids.forEach(c => this.#store.push({ event: 'chatGone', chat: this.id(c) }))));
    on('contacts.upsert', c => this.#commit(() => this.#contacts(c)));
    on('contacts.update', c => this.#commit(() => this.#contacts(c)));
    on('groups.upsert', g => this.#commit(() => { g.forEach(x => this.#groups.set(x.id, x)); this.#groupNames(g) }));
    on('groups.update', g => this.#commit(() => { g.forEach(x => x.id && this.#groups.delete(x.id)); this.#groupNames(g) }));
    on('group-participants.update', g => { this.#groups.delete(g.id) });

    on('messages.upsert', u => this.#commit(() => {
      const messages = this.#take(u.messages);
      if (messages.length) this.#store.push({ event: 'messages', messages, origin: u.type === 'notify' ? 'live' : 'offline' });
    }));

    on('messages.update', list => this.#commit(() => {
      const updates: { chat: string; id: string; status: 0 | 1 | 2 | 3 | 4 }[] = [];
      for (const { key, update } of list) {
        const chat = this.#chatOf(key);
        if (!chat || !key.id) continue;
        if (update.status != null) updates.push({ chat, id: key.id, status: status(update.status) });
        const edited = normalizeMessageContent(update.message)?.editedMessage?.message ?? update.message?.editedMessage?.message;
        if (edited) this.#store.push({ event: 'edit', chat, id: key.id, text: body(edited)?.text ?? '' });
        else if (update.message) {
          // A message that could not be read at first and has now arrived.
          const old = this.#raw(chat, key.id);
          const messages = this.#take([{ ...old, ...update, key } as WAMessage]);
          if (messages.length) this.#store.push({ event: 'messages', messages, origin: 'offline' });
        } else if (update.message === null) this.#store.push({ event: 'delete', chat, id: key.id });
      }
      if (updates.length) this.#store.push({ event: 'status', updates });
    }));

    on('message-receipt.update', list => this.#commit(() => {
      // Groups report per person; the first delivery or read is enough for the tick.
      const updates = list.flatMap(({ key, receipt }) => {
        const chat = this.#chatOf(key);
        if (!chat || !key.id || !key.fromMe) return [];
        return [{ chat, id: key.id, status: (num(receipt.readTimestamp as never) || num(receipt.playedTimestamp as never) ? 4 : 3) as 3 | 4 }];
      });
      if (updates.length) this.#store.push({ event: 'status', updates });
    }));

    on('messages.delete', d => {
      if ('all' in d) return;
      this.#commit(() => d.keys.forEach(k => {
        const chat = this.#chatOf(k);
        if (chat && k.id) this.#store.push({ event: 'delete', chat, id: k.id });
      }));
    });

    on('messages.reaction', list => this.#commit(() => {
      for (const { key, reaction } of list) {
        const chat = this.#chatOf(key);
        const by = reaction.key?.fromMe ? sock.user?.id : (reaction.key?.participant ?? reaction.key?.remoteJid);
        if (chat && key.id && by) this.#store.push({ event: 'reaction', chat, id: key.id, sender: this.id(by), emoji: reaction.text ?? '' });
      }
    }));

    on('presence.update', p => {
      const active = Object.values(p.presences).some(x => x.lastKnownPresence === 'composing' || x.lastKnownPresence === 'recording');
      this.#emit({ event: 'typing', chat: this.id(p.id), active });
    });
  }

  async #loadGroups(sock: WASocket) {
    const groups = Object.values(await sock.groupFetchAllParticipating());
    this.#commit(() => {
      for (const g of groups) this.#groups.set(g.id, g);
      this.#groupNames(groups);
    });
  }

  /** The phone unlinked this device: the session is useless, so start clean and offer a new code. */
  async #forget() {
    const [sock, auth] = [this.#sock, this.#auth];
    this.#sock = undefined;
    this.#auth = undefined;
    this.#groups.clear();
    await sock?.destroy().catch(() => {});
    auth?.close();
    this.#store.wipe();
    for (const suffix of ['', '-wal', '-shm']) rmSync(join(this.#dir, `session.db${suffix}`), { force: true });
    this.#emit({ event: 'connection', state: 'unlinked' });
  }

  #live(): WASocket {
    const s = this.#sock;
    if (!s || s.getStatus() !== 'open') throw new Error('offline');
    return s;
  }

  // --- actions --------------------------------------------------------------

  async pair({ phone }: P<'pair'>): R<'pair'> {
    if (!this.#sock) throw new Error('offline');
    return { code: await this.#sock.requestPairingCode(phone.replace(/\D/g, '')) };
  }

  async #deliver(chat: string, id: string, content: AnyMessageContent, options: object = {}) {
    const sent = await this.#live().sendMessage(chat, content, { messageId: id, ...options });
    if (!sent) throw new Error('not sent');
    return { ts: num(sent.messageTimestamp as never) };
  }

  send({ chat, id, text, quote, at }: P<'send'>): R<'send'> {
    const quoted = quote ? this.#raw(chat, quote) : undefined;
    return this.#deliver(chat, id, { text }, { ...(quoted ? { quoted } : {}), ...(at ? { scheduledTimestamp: at } : {}) });
  }

  sendFile({ chat, id, path, caption }: P<'sendFile'>): R<'sendFile'> {
    const mimetype = MIME[extname(path).toLowerCase()] ?? 'application/octet-stream';
    const file = { url: path };
    const extra = caption ? { caption } : {};
    const content: AnyMessageContent = /^image\/(jpeg|png)$/.test(mimetype) ? { image: file, mimetype, ...extra }
      : mimetype === 'video/mp4' ? { video: file, mimetype, ...extra }
      : { document: file, mimetype, fileName: basename(path), ...extra };
    return this.#deliver(chat, id, content);
  }

  async react({ chat, id, emoji }: P<'react'>): R<'react'> {
    const m = this.#raw(chat, id);
    if (!m) throw new Error('message not found');
    await this.#live().sendMessage(chat, { react: { text: emoji, key: m.key } });
    return null;
  }

  async read({ chat, ids }: P<'read'>): R<'read'> {
    const keys = ids.flatMap(id => this.#raw(chat, id)?.key ?? []);
    if (keys.length) await this.#live().readMessages(keys);
    return null;
  }

  async typing({ chat, active }: P<'typing'>): R<'typing'> {
    await this.#live().sendPresenceUpdate(active ? 'composing' : 'paused', chat);
    return null;
  }

  async modify({ chat, pinned, archived, mutedUntil }: P<'modify'>): R<'modify'> {
    const s = this.#live();
    if (pinned !== undefined) await s.chatModify({ pin: pinned }, chat);
    if (mutedUntil !== undefined) await s.chatModify({ mute: mutedUntil ? mutedUntil * 1000 : null }, chat);
    if (archived !== undefined) {
      const bytes = this.#store.lastRaw(chat);
      if (!bytes) throw new Error('no messages to archive');
      const { key, messageTimestamp } = proto.WebMessageInfo.decode(bytes) as WAMessage;
      await s.chatModify({ archive: archived, lastMessages: [{ key, messageTimestamp }] }, chat);
    }
    return null;
  }

  async download({ chat, id, dir }: P<'download'>): R<'download'> {
    const m = this.#raw(chat, id);
    const info = m && body(m.message)?.media;
    if (!m || !info) throw new Error('file not found');
    mkdirSync(dir, { recursive: true });
    // The sender picks the file name, so keep only its extension, and only a plain one.
    const wanted = extname(info.name ?? '').toLowerCase();
    const ext = /^\.[a-z0-9]{1,8}$/.test(wanted) ? wanted : (EXT[(info.mime ?? '').split(';')[0]!.trim()] ?? '.bin');
    const path = join(dir, `${id.replace(/[^A-Za-z0-9]/g, '')}${ext}`);
    const sock = this.#live();
    const stream = await downloadMediaMessage(m, 'stream', {}, { logger: waLogger, reuploadRequest: sock.updateMediaMessage });
    await pipeline(stream, createWriteStream(`${path}.part`));
    await rename(`${path}.part`, path);
    return { path };
  }

  async logout(): R<'logout'> {
    if (this.#sock?.getStatus() === 'open') await this.#sock.logout().catch(e => log('warn', 'logout', e));
    if (this.#sock) await this.#forget();
    return null;
  }

  async close() {
    await this.#sock?.destroy().catch(() => {});
    this.#auth?.close();
  }
}
