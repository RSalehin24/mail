// How people, sizes and quoted text are written in the webmail.
import type { Folder, Person } from './api';
import type { IconName } from '../icons';

export function personName(person: Person | { name: string; address: string }): string {
  return person.name?.trim() || person.address || 'Unknown';
}

export function addressList(people: Person[]): string {
  return people.map(person => person.address).filter(Boolean).join(', ');
}

/** Addresses typed as text: commas, semicolons or spaces between them. */
export function parseAddresses(text: string): string[] {
  return text.split(/[\s,;]+/).map(part => part.trim()).filter(Boolean);
}

export function fileSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/** The original text, each line marked as quoted. */
export function quoted(text: string): string {
  return text.replace(/\r\n/g, '\n').split('\n').map(line => `> ${line}`).join('\n');
}

const FOLDER_ICONS: Record<string, IconName> = {
  '\\Sent': 'SendOutlined', '\\Drafts': 'DraftsOutlined', '\\Trash': 'DeleteOutlined',
  '\\Junk': 'ReportGmailerrorredOutlined', '\\Archive': 'ArchiveOutlined',
};

export function folderIcon(folder: Folder): IconName {
  if (folder.name === 'INBOX') return 'InboxOutlined';
  return (folder.special && FOLDER_ICONS[folder.special]) || 'FolderOutlined';
}

/** Inbox and Spam as people call them; the server keeps the names mail apps expect (INBOX, Junk). */
export function folderName(folder: Folder): string {
  if (folder.name === 'INBOX') return 'Inbox';
  return folder.special === '\\Junk' ? 'Spam' : folder.name;
}

/** Unread mail the Unread view shows: every folder but Trash and Spam. */
export function unreadCount(folders: Folder[]): number {
  return folders.filter(folder => folder.special !== '\\Trash' && folder.special !== '\\Junk')
    .reduce((sum, folder) => sum + folder.unread, 0);
}

const ORDER = ['INBOX', '\\Drafts', '\\Sent', '\\Archive', '\\Junk', '\\Trash'];

/** Inbox and the special folders first, in the usual order, then the user's own by name. */
export function sortedFolders(folders: Folder[]): Folder[] {
  const rank = (folder: Folder) => {
    const place = ORDER.indexOf(folder.name === 'INBOX' ? 'INBOX' : folder.special ?? '');
    return place < 0 ? ORDER.length : place;
  };
  return [...folders].sort((left, right) => rank(left) - rank(right) || left.name.localeCompare(right.name));
}

/** Label colours: mid tones that carry white text in light and dark themes. */
const LABEL_COLORS = ['#2563eb', '#c026d3', '#c2410c', '#0e7490', '#15803d', '#be185d', '#7c3aed', '#a16207'];

/** A label keeps its colour when renamed (it follows the label, not the name). */
export function labelColor(id: number): string {
  return LABEL_COLORS[Math.abs(id) % LABEL_COLORS.length];
}

/** The short tag each label shows when the folders are icons only: as few letters as tell it
 * apart from every other label ("C", then "Cl" when "Contracts" exists too, then first and
 * last letters, then a number), so no two labels ever look the same. */
export function labelTags(labels: { id: number; name: string }[]): Map<number, string> {
  const letters = (name: string) => [...name].filter(character => /[\p{L}\p{N}]/u.test(character));
  const shaped = (characters: string[]) => characters.map((character, index) => (index === 0 ? character.toUpperCase() : character.toLowerCase())).join('');
  const stages = (name: string, place: number) => {
    const chars = letters(name);
    const first = chars[0] ?? '#';
    return [shaped(chars.slice(0, 1)), shaped(chars.slice(0, 2)), shaped(chars.slice(0, 3)),
      shaped([first, chars.at(-1) ?? '']), `${first.toUpperCase()}${place + 1}`].filter(Boolean);
  };
  const candidates = labels.map((label, place) => stages(label.name, place));
  const tags = new Map<number, string>();
  labels.forEach((label, place) => {
    const own = candidates[place];
    const tag = own.find((candidate, stage) => candidates.every((other, index) => index === place || other[stage] !== candidate))
      ?? own[own.length - 1];
    tags.set(label.id, tag);
  });
  // A tag chosen at one stage could equal another label's tag from a different stage.
  const used = new Set<string>();
  for (const label of labels) {
    const base = tags.get(label.id) ?? '#';
    let tag = base;
    for (let number = 2; used.has(tag); number++) tag = `${base}${number}`;
    used.add(tag);
    tags.set(label.id, tag);
  }
  return tags;
}
