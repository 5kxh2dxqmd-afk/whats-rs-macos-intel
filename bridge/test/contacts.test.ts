import assert from 'node:assert/strict';
import { test } from 'node:test';
import { checkNumber, contactContent, savePerson } from '../src/contacts.ts';

const entered = '15550100200';
const canonical = '15550100300@s.whatsapp.net';

test('number lookup uses the canonical reply, distinguishes no match and refuses malformed input', async () => {
  const socket = {
    async onWhatsApp(jid: string) {
      assert.equal(jid, `${entered}@s.whatsapp.net`);
      return [{ jid: canonical, exists: true }];
    },
  };
  assert.equal(await checkNumber(socket, entered), canonical);
  assert.equal(await checkNumber({ onWhatsApp: async () => [] }, entered), null);
  await assert.rejects(checkNumber({ onWhatsApp: async () => undefined }, entered), /did not return a result/);
  await assert.rejects(checkNumber(socket, `${entered}@lid`), /invalid international phone/);
  await assert.rejects(checkNumber({
    onWhatsApp: async () => [{ jid: '1234567@lid', exists: true }],
  }, entered), /did not return a phone JID/);
});

test('both phone and WhatsApp-only saves sync the name; only the primary phone flag differs', async () => {
  for (const toPhone of [true, false]) {
    await savePerson({
      async addOrEditContact(id, contact) {
        assert.equal(id, canonical);
        assert.deepEqual(contact, {
          fullName: 'Alex Example',
          firstName: 'Alex',
          pnJid: canonical,
          saveOnPrimaryAddressbook: toPhone,
        });
      },
    }, canonical, { name: 'Alex Example', firstName: 'Alex', toPhone });
  }
  const lid = '1234567@lid';
  assert.deepEqual(await savePerson({
    async addOrEditContact(id, contact) {
      assert.equal(id, lid);
      assert.deepEqual(contact, {
        fullName: 'Alex Example', firstName: '', lidJid: lid, saveOnPrimaryAddressbook: false,
      });
    },
  }, lid, { name: 'Alex Example', toPhone: false }), { name: 'Alex Example', firstName: null });
});

test('the single-card payload names the nested contact as Baileys expects', () => {
  const vcard = 'BEGIN:VCARD\nVERSION:3.0\nFN:Alex\nTEL;type=CELL;waid=15550100200:+15550100200\nEND:VCARD';
  assert.deepEqual(contactContent('Alex', vcard), {
    contacts: { displayName: 'Alex', contacts: [{ displayName: 'Alex', vcard }] },
  });
  assert.throws(() => contactContent('Alex', 'not a vCard'), /invalid contact card/);
});
