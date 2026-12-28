import type { AnyMessageContent, WASocket } from 'baileys';
import { jidNormalizedUser } from 'baileys';
import type { SaveContact } from './protocol.ts';

const pn = /^\d{7,15}@s\.whatsapp\.net$/;
const person = /^(?:\d{7,15}@s\.whatsapp\.net|\d+@lid)$/;

export async function checkNumber(sock: Pick<WASocket, 'onWhatsApp'>, phone: string): Promise<string | null> {
  if (typeof phone !== 'string' || !/^[1-9]\d{6,14}$/.test(phone)) throw new Error('invalid international phone number');
  const results = await sock.onWhatsApp(`${phone}@s.whatsapp.net`);
  if (!results) throw new Error('number lookup did not return a result');
  const match = results.find(row => row.exists);
  if (!match) return null;
  const jid = jidNormalizedUser(match.jid);
  if (!pn.test(jid)) throw new Error('number lookup did not return a phone JID');
  return jid;
}

export async function savePerson(sock: Pick<WASocket, 'addOrEditContact'>, id: string, input: SaveContact) {
  const name = typeof input.name === 'string' ? input.name.trim() : '';
  const firstName = typeof input.firstName === 'string' ? input.firstName.trim() : '';
  if (typeof id !== 'string' || !person.test(id) || !name || typeof input.toPhone !== 'boolean' ||
    (input.firstName !== undefined && typeof input.firstName !== 'string')) throw new Error('invalid contact');
  await sock.addOrEditContact(id, {
    fullName: name, firstName,
    ...(pn.test(id) ? { pnJid: id } : { lidJid: id }),
    saveOnPrimaryAddressbook: input.toPhone,
  });
  return { name, firstName: firstName || null };
}

export function contactContent(name: string, vcard: string): AnyMessageContent {
  if (typeof name !== 'string' || !name.trim() || typeof vcard !== 'string' ||
      !vcard.startsWith('BEGIN:VCARD\n') || !vcard.endsWith('\nEND:VCARD')) {
    throw new Error('invalid contact card');
  }
  // Baileys converts a single card from contacts[0], without the outer name.
  return { contacts: { displayName: name, contacts: [{ displayName: name, vcard }] } };
}
