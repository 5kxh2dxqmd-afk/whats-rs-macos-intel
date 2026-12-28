import { proto } from 'baileys';
import type { AnyMessageContent, WAMessageContent } from 'baileys';
import type { InteractiveButton, InteractiveOption } from './protocol.ts';

type Button = { display: InteractiveButton; replies: AnyMessageContent[] };
type Row = InteractiveOption & { id: string };

/** Only unwrap ordinary transport containers, never view-once, edits or status posts. */
export function actionableContent(content: WAMessageContent | null | undefined) {
  for (let depth = 0; content && depth < 5; depth++) {
    if (content.viewOnceMessage || content.viewOnceMessageV2 || content.viewOnceMessageV2Extension
      || content.audioMessage?.viewOnce || content.imageMessage?.viewOnce || content.videoMessage?.viewOnce
      || content.editedMessage || content.groupStatusMessage || content.groupStatusMessageV2) return undefined;
    const wrapper = content.ephemeralMessage ?? content.deviceSentMessage ?? content.documentWithCaptionMessage;
    if (!wrapper) return content;
    content = wrapper.message;
  }
  return undefined;
}

const present = (value: unknown): string | undefined =>
  typeof value === 'string' && value.trim() ? value : undefined;

function object(value: unknown): Record<string, unknown> {
  return value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {};
}

function parse(params: string | null | undefined) {
  try { return object(JSON.parse(params ?? '')); } catch { return {}; }
}

function reply(id: unknown, label: unknown, type: 'plain' | 'template', index: unknown): Button[] {
  const key = present(id), text = present(label);
  if (!key || !text || typeof index !== 'number' || !Number.isSafeInteger(index) || index < 0) return [];
  return [{ display: { label: text, action: 'reply' }, replies: [{ type, buttonReply: { id: key, displayText: text, index } }] }];
}

function row(id: unknown, title: unknown, section: unknown, description: unknown): Row[] {
  const key = present(id), label = present(title);
  if (!key || !label) return [];
  return [{ id: key, title: label, section: present(section) ?? '', description: present(description) ?? '' }];
}

function select(label: string, rows: Row[], kind: 'list' | 'native'): Button[] {
  if (!rows.length) return [];
  // Duplicate IDs have no unambiguous selection on the sender's side.
  if (new Set(rows.map(row => row.id)).size !== rows.length) return [];
  const options = rows.map(({ title, section, description }) => ({ title, section, description }));
  const replies = rows.map(({ id, title, description }): AnyMessageContent => kind === 'list'
    ? { listReply: { title, description, listType: proto.Message.ListResponseMessage.ListType.SINGLE_SELECT,
        singleSelectReply: { selectedRowId: id } } }
    : { nativeFlowResponse: { name: 'single_select', params: { id }, body: title } });
  return [{ display: { label, action: 'select', options }, replies }];
}

function native(message: proto.Message.IInteractiveMessage) {
  return (message.nativeFlowMessage?.buttons ?? []).flatMap((button, index) => {
    const params = parse(button.buttonParamsJson);
    if (button.name === 'quick_reply') {
      // Pinned Baileys documents native quick reply as a template button response.
      return reply(params.id, params.display_text, 'template', index);
    }
    if (button.name !== 'single_select' || !Array.isArray(params.sections)) return [];
    const label = present(params.title);
    if (!label) return [];
    const rows = params.sections.flatMap(value => {
      const section = object(value);
      if (!Array.isArray(section.rows)) return [];
      return section.rows.flatMap(value => {
        const entry = object(value);
        return row(entry.id, entry.title, section.title, entry.description);
      });
    });
    return select(label, rows, 'native');
  });
}

/** One ordered projection drives both the public choices and the private replies. */
export function interactiveButtons(content: WAMessageContent | null | undefined): Button[] {
  const message = actionableContent(content);
  if (message?.buttonsMessage) {
    return (message.buttonsMessage.buttons ?? []).flatMap((button, index) =>
      button.type === proto.Message.ButtonsMessage.Button.Type.RESPONSE
        ? reply(button.buttonId, button.buttonText?.displayText, 'plain', index) : []);
  }
  const list = message?.listMessage;
  if (list?.listType === proto.Message.ListMessage.ListType.SINGLE_SELECT) {
    const label = present(list.buttonText);
    return label ? select(label, (list.sections ?? []).flatMap(section =>
      (section.rows ?? []).flatMap(entry => row(entry.rowId, entry.title, section.title, entry.description))), 'list') : [];
  }
  if (message?.interactiveMessage) return native(message.interactiveMessage);
  const template = message?.templateMessage;
  if (template?.interactiveMessageTemplate) return native(template.interactiveMessageTemplate);
  const hydrated = template?.hydratedTemplate ?? template?.hydratedFourRowTemplate;
  return (hydrated?.hydratedButtons ?? []).flatMap(button =>
    reply(button.quickReplyButton?.id, button.quickReplyButton?.displayText, 'template', button.index));
}
