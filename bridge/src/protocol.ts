/**
 * The contract between the Rust app and the bridge: one JSON object per line
 * over stdio. Nothing here may mention Baileys types. Bump PROTOCOL_VERSION
 * only for a change an older app could not read; adding optional fields is not
 * such a change. The Rust mirror is crates/dak/src/protocol.rs.
 */
export const PROTOCOL_VERSION = 1;

export type Kind =
  | 'text' | 'image' | 'video' | 'audio' | 'voice' | 'document' | 'sticker'
  | 'location' | 'contact' | 'poll' | 'deleted' | 'viewOnce' | 'album' | 'unsupported';

/** Status: 0 failed, 1 sending, 2 sent, 3 delivered, 4 read. */
export type Status = 0 | 1 | 2 | 3 | 4;

export interface Media { mime?: string; name?: string; size?: number; width?: number; height?: number; seconds?: number }
/** What a link leads to, as its sender saw it. */
export interface Link { url: string; title: string; text?: string }
export interface Quote { id: string; sender?: string; text: string }

export interface Message {
  id: string;
  chat: string;
  sender?: string;
  senderName?: string;
  fromMe: boolean;
  /** Unix seconds. */
  ts: number;
  kind: Kind;
  text: string;
  status: Status;
  quote?: Quote;
  media?: Media;
  /** How often it was passed on; WhatsApp says "many times" from 5. Absent when never. */
  forwarded?: number;
  /** The `album` message this photo or video belongs to. */
  album?: string;
  /** A tiny JPEG, base64, shown until the file is here, or the picture of `link`. */
  thumb?: string;
  link?: Link;
}

/** Absent means unchanged. */
export interface Chat {
  id: string;
  name?: string;
  ts?: number;
  unread?: number;
  pinned?: boolean;
  mutedUntil?: number;
  archived?: boolean;
  /** Seconds until messages vanish, 0 for never. */
  disappearing?: number;
  blocked?: boolean;
}

export interface Contact { id: string; name?: string; notify?: string }

export type ConnectionState = 'connecting' | 'pairing' | 'open' | 'offline' | 'unlinked' | 'replaced';

/** Kept until the app confirms them, so a crash on either side loses nothing. */
export type DurableEvent =
  | { event: 'chats'; chats: Chat[] }
  | { event: 'contacts'; contacts: Contact[] }
  /** `origin` history is old news; offline and live messages count as unread, only live ones notify. */
  | { event: 'messages'; messages: Message[]; origin: 'history' | 'offline' | 'live' }
  | { event: 'status'; updates: { chat: string; id: string; status: Status }[] }
  | { event: 'edit'; chat: string; id: string; text: string }
  | { event: 'delete'; chat: string; id: string }
  | { event: 'reaction'; chat: string; id: string; sender: string; emoji: string }
  | { event: 'chatGone'; chat: string }
  /** Its messages are gone, the chat stays. */
  | { event: 'chatCleared'; chat: string }
  /** Everyone blocked; anybody else is not. */
  | { event: 'blocklist'; chats: string[] }
  /** Counts for messages the app stored before it knew about them. */
  | { event: 'forwarded'; messages: { chat: string; id: string; count: number }[]; viewOnce: { chat: string; id: string }[];
      /** Members name their album; an entry without one is an album itself. */
      albums: { chat: string; id: string; album?: string }[];
      previews: { chat: string; id: string; thumb?: string; link?: Link }[] }
  /** Everyone in a group, replacing who was known. */
  | { event: 'members'; chat: string; people: string[] }
  /** Absent means unchanged. `gone` removes the message from this account only. */
  | { event: 'mark'; chat: string; id: string; starred?: boolean; pinned?: boolean; gone?: boolean }
  | { event: 'merge'; from: string; to: string };

export type LiveEvent =
  | { event: 'connection'; state: ConnectionState; qr?: string; user?: { id: string; name?: string; username?: string }; detail?: string }
  | { event: 'history'; progress: number }
  | { event: 'typing'; chat: string; active: boolean };

export type Outgoing =
  | (DurableEvent & { seq: number })
  | LiveEvent
  | { id: number; ok: unknown }
  | { id: number; error: string };

/** `store` changes when event numbering starts over. */
export interface Hello { protocol: number; store: string; bridge: string; baileys: string; node: string }

export interface Methods {
  hello: { params: { protocol: number }; result: Hello };
  ack: { params: { seq: number }; result: null };
  connect: { params: Record<string, never>; result: null };
  pair: { params: { phone: string }; result: { code: string } };
  /** `fresh`: nothing was said in this chat before, so our default message timer applies. */
  send: { params: { chat: string; id: string; text: string; quote?: string; at?: number; fresh?: boolean }; result: { ts: number } };
  sendFile: { params: { chat: string; id: string; path: string; caption?: string; fresh?: boolean }; result: { ts: number } };
  react: { params: { chat: string; id: string; emoji: string }; result: null };
  forward: { params: { chat: string; id: string; to: string }; result: null };
  star: { params: { chat: string; id: string; starred: boolean }; result: null };
  /** Pins last 30 days, WhatsApp's longest choice. */
  pin: { params: { chat: string; id: string; pinned: boolean }; result: null };
  /** `everyone` takes the message back; otherwise it is only removed from this account. */
  remove: { params: { chat: string; id: string; everyone: boolean }; result: null };
  read: { params: { chat: string; ids: string[] }; result: null };
  typing: { params: { chat: string; active: boolean }; result: null };
  download: { params: { chat: string; id: string; dir: string }; result: { path: string } };
  profilePhoto: { params: { chat: string }; result: { path: string | null } };
  /** The large version, for looking at. */
  fullPhoto: { params: { chat: string }; result: { path: string | null } };
  modify: { params: { chat: string; pinned?: boolean; archived?: boolean; mutedUntil?: number }; result: null };
  disappearing: { params: { chat: string; seconds: number }; result: null };
  block: { params: { chat: string; blocked: boolean }; result: null };
  clear: { params: { chat: string }; result: null };
  deleteChat: { params: { chat: string }; result: null };
  leave: { params: { chat: string }; result: null };
  callLink: { params: { video: boolean }; result: { url: string } };
  /** Our own profile and privacy choices, as WhatsApp has them now. */
  account: { params: Record<string, never>; result: { name: string; username: string | null; about: string; timer: number; privacy: Record<string, string> } };
  setPrivacy: { params: { name: string; value: string }; result: null };
  /** How long messages in new chats last, in seconds; 0 for ever. */
  setTimer: { params: { seconds: number }; result: null };
  setProfile: { params: { name?: string; about?: string; username?: string }; result: null };
  /** `path` is a square JPEG, or null to remove the photo. */
  setPhoto: { params: { path: string | null }; result: null };
  createGroup: { params: { name: string; people: string[] }; result: { chat: string } };
  logout: { params: Record<string, never>; result: null };
  shutdown: { params: Record<string, never>; result: null };
}
export type Method = keyof Methods;
