/**
 * Zustand store for mail data.
 *
 * Owns normalised mail data: messages, folders, threads, accounts.
 */

import { create } from 'zustand';

import { ALL_ACCOUNTS, STANDARD_FOLDER_ROLES, type StandardFolderRole } from '@/lib/mail-api';
import { scheduleFolderRefresh } from '@/lib/refresh-folders';
import type { MailAccount, MailFolder, MailMessage, MailThread } from '@/types';

export interface UnifiedFolder {
  role: StandardFolderRole;
  unreadCount: number;
  totalCount: number;
}

/**
 * Merge an incoming (often list-/snippet-only) message over the cached one.
 * List payloads carry no body; detail fetches do. Never let a list payload
 * wipe a body or OpenPGP status the reader already fetched.
 */
function mergeMessage(existing: MailMessage | undefined, incoming: MailMessage): MailMessage {
  if (!existing) return incoming;
  const incomingHasBody = incoming.bodyHtml != null || incoming.bodyText != null;
  if (incomingHasBody) {
    // Detail fetch must not wipe a list-row snippet (empty snippet + bodyText
    // would otherwise grow the list when the reader opens).
    return {
      ...incoming,
      snippet: incoming.snippet || existing.snippet,
    };
  }
  const existingHasBody = existing.bodyHtml != null || existing.bodyText != null;
  if (!existingHasBody) return incoming;
  return {
    ...incoming,
    bodyHtml: existing.bodyHtml,
    remoteContentBlocked: existing.remoteContentBlocked,
    attachments: incoming.attachments ?? existing.attachments,
    bodyText: existing.bodyText,
    opengpg: incoming.opengpg ?? existing.opengpg,
    snippet: incoming.snippet || existing.snippet,
  };
}

interface MailState {
  accounts: MailAccount[];
  folders: Record<string, MailFolder>;
  messages: Record<string, MailMessage>;
  threads: Record<string, MailThread>;

  getAccountById: (id: string) => MailAccount | undefined;
  getFoldersForAccount: (
    accountId: string,
    /** Explicit folders snapshot — pass the subscribed value so memo deps are honored. */
    folders?: Record<string, MailFolder>,
  ) => MailFolder[];
  getUnifiedFolders: () => UnifiedFolder[];
  getMessagesForFolder: (folderId: string) => MailMessage[];
  getMessagesForView: (
    opts: {
      accountId: string | typeof ALL_ACCOUNTS;
      folderId: string | null;
      folderRole: string | null;
    },
    /** Explicit store snapshots — pass the subscribed values so memo deps are honored. */
    snapshot?: {
      messages?: Record<string, MailMessage>;
      folders?: Record<string, MailFolder>;
    },
  ) => MailMessage[];
  getThreadById: (id: string) => MailThread | undefined;

  setAccounts: (accounts: MailAccount[]) => void;
  setFolders: (folders: MailFolder[]) => void;
  upsertFolder: (folder: MailFolder) => void;
  upsertMessage: (message: MailMessage) => void;
  replaceMessagesForView: (
    opts: {
      accountId: string | typeof ALL_ACCOUNTS;
      folderId: string | null;
      folderRole: string | null;
    },
    messages: MailMessage[],
  ) => void;
  upsertThread: (thread: MailThread) => void;
  markMessageRead: (id: string) => void;
  toggleStar: (id: string) => void;
  removeMessage: (id: string) => void;

  /** Server-authoritative Starred badge total (null = not fetched yet). */
  starredCount: number | null;
  setStarredCount: (count: number | null) => void;
}

export const useMailStore = create<MailState>((set, get) => ({
  accounts: [],
  folders: {},
  messages: {},
  threads: {},

  getAccountById: (id) => get().accounts.find((a) => a.id === id),

  getFoldersForAccount: (accountId, folders) =>
    Object.values(folders ?? get().folders)
      .filter((f) => f.accountId === accountId)
      .sort((a, b) => a.sortOrder - b.sortOrder),

  getUnifiedFolders: () => {
    const folders = Object.values(get().folders);
    return STANDARD_FOLDER_ROLES.map((role) => {
      const matching = folders.filter((f) => f.role === role);
      return {
        role,
        unreadCount: matching.reduce((sum, f) => sum + f.unreadCount, 0),
        totalCount: matching.reduce((sum, f) => sum + f.totalCount, 0),
      };
    });
  },

  getMessagesForFolder: (folderId) =>
    Object.values(get().messages)
      .filter((m) => m.folderId === folderId)
      .sort((a, b) => new Date(b.date).getTime() - new Date(a.date).getTime()),

  getMessagesForView: ({ accountId, folderId, folderRole }, snapshot) => {
    const messages = Object.values(snapshot?.messages ?? get().messages);
    const folders = snapshot?.folders ?? get().folders;
    const filtered = messages.filter((m) => {
      if (accountId !== ALL_ACCOUNTS && m.accountId !== accountId) return false;
      if (folderId) return m.folderId === folderId;
      if (folderRole === 'starred') return m.isStarred;
      if (folderRole) return folders[m.folderId]?.role === folderRole;
      return false;
    });
    return filtered.sort((a, b) => new Date(b.date).getTime() - new Date(a.date).getTime());
  },

  getThreadById: (id) => get().threads[id],

  setAccounts: (accounts) => set({ accounts }),

  setFolders: (folders) =>
    set({
      folders: Object.fromEntries(folders.map((f) => [f.id, f])),
    }),

  upsertFolder: (folder) =>
    set((state) => ({
      folders: { ...state.folders, [folder.id]: folder },
    })),

  upsertMessage: (message) =>
    set((state) => ({
      messages: {
        ...state.messages,
        [message.id]: mergeMessage(state.messages[message.id], message),
      },
    })),

  replaceMessagesForView: ({ accountId, folderId, folderRole }, incoming) =>
    set((state) => {
      const ids = new Set(incoming.map((m) => m.id));
      const next = { ...state.messages };
      for (const [id, msg] of Object.entries(state.messages)) {
        if (accountId !== ALL_ACCOUNTS && msg.accountId !== accountId) continue;
        const inView = folderId
          ? msg.folderId === folderId
          : folderRole === 'starred'
            ? msg.isStarred
            : folderRole
              ? state.folders[msg.folderId]?.role === folderRole
              : false;
        if (inView && !ids.has(id)) delete next[id];
      }
      for (const msg of incoming) next[msg.id] = mergeMessage(next[msg.id], msg);
      return { messages: next };
    }),

  upsertThread: (thread) =>
    set((state) => ({
      threads: { ...state.threads, [thread.id]: thread },
    })),

  markMessageRead: (id) => {
    const msg = get().messages[id];
    if (!msg || msg.isRead) return;
    set((state) => {
      const current = state.messages[id];
      if (!current) return state;
      return {
        messages: {
          ...state.messages,
          [id]: { ...current, isRead: true },
        },
      };
    });
    // Folder unread badges live on GET /folders — refresh after flag changes.
    scheduleFolderRefresh();
  },

  toggleStar: (id) =>
    set((state) => {
      const msg = state.messages[id];
      if (!msg) return state;
      const starred = !msg.isStarred;
      return {
        messages: {
          ...state.messages,
          [id]: { ...msg, isStarred: starred },
        },
        // Runs only after a successful server PATCH (see patchMessages /
        // handlePatch), so the server-total badge can follow the flip.
        starredCount:
          state.starredCount === null ? null : Math.max(0, state.starredCount + (starred ? 1 : -1)),
      };
    }),

  starredCount: null,
  setStarredCount: (count) => set({ starredCount: count }),

  removeMessage: (id) => {
    set((state) => {
      const { [id]: _removed, ...rest } = state.messages;
      return { messages: rest };
    });
    // Trash / move / snooze remove the row locally; badge totals need a refetch.
    scheduleFolderRefresh();
  },
}));
