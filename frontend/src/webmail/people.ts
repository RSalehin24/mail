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

export function folderName(folder: Folder): string { return folder.name === 'INBOX' ? 'Inbox' : folder.name; }

const ORDER = ['INBOX', '\\Drafts', '\\Sent', '\\Archive', '\\Junk', '\\Trash'];

/** Inbox and the special folders first, in the usual order, then the user's own by name. */
export function sortedFolders(folders: Folder[]): Folder[] {
  const rank = (folder: Folder) => {
    const place = ORDER.indexOf(folder.name === 'INBOX' ? 'INBOX' : folder.special ?? '');
    return place < 0 ? ORDER.length : place;
  };
  return [...folders].sort((left, right) => rank(left) - rank(right) || left.name.localeCompare(right.name));
}
