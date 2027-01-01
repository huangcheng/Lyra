/**
 * Message list — shadcn v3 mail example (All / Unread tabs live in the parent).
 */

import type { ComponentProps } from 'react';
import { useDraggable } from '@dnd-kit/core';
import { isToday, isSameDay, isSameMonth, subDays } from 'date-fns';
import { Archive, CornerUpLeft, Inbox, Paperclip, SearchX, Star, Trash2 } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { matchMailListShortcut, matchMailSelectionShortcut } from '@/lib/keyboard';
import {
  applyCmdShiftClick,
  applyShiftClick,
  EMPTY_SELECTION,
  extendSelection,
  selectAll,
  selectionReaderId,
  singleSelect,
  targetMessageId,
  toggleKey,
  type ConversationSelection,
} from '@/lib/multi-select';

import { EmptyState } from '@/components/empty-state';
import { ErrorBanner, type ErrorBannerVariant } from '@/components/error-banner';
import { ConversationContextMenu } from '@/components/mail/conversation-context-menu';
import { MailboxColumns, MailboxRow, SelectionBox } from './mailbox-row';
import { BulkActionBar } from './multi-select-stack';
import { Badge } from '@/components/ui/badge';
import { ScrollArea } from '@/components/ui/scroll-area';
import { t } from '@/i18n';
import { ApiError, api } from '@/lib/api-client';
import { ThinkingOrb } from 'thinking-orbs';
import { confirmMoveToTrash } from '@/lib/confirm-trash';
import { groupIntoConversations, type Conversation } from '@/lib/conversation';
import type { ConversationDragData } from '@/lib/conversation-actions';
import { fetchMessagesForView } from '@/lib/load-mail-messages';
import { scheduleFolderRefresh } from '@/lib/refresh-folders';
import { ALL_ACCOUNTS, mapApiMessage, type ApiMessage } from '@/lib/mail-api';
import { formatMailDate, cn } from '@/lib/utils';
import { useSyncingAccounts } from '@/lib/use-syncing-accounts';
import { mailRefreshes } from '@/rxjs/sync-events';
import { useAuthStore } from '@/stores/auth';
import { useMailStore } from '@/stores/mail';
import { useUIStore } from '@/stores/ui';
import type { MailMessage } from '@/types';

function messageLabels(item: MailMessage): string[] {
  const labels: string[] = [];
  if (item.labels) {
    for (const label of item.labels) {
      if (!labels.includes(label)) labels.push(label);
    }
  }
  return labels;
}

type GroupKey = 'groupToday' | 'groupYesterday' | 'groupThisWeek' | 'groupThisMonth' | 'groupOlder';

/** Day-bucket key for a message date — drives the sticky list headers. */
function dayGroupKey(dateStr: string): GroupKey {
  const d = new Date(dateStr);
  const now = new Date();
  if (isSameDay(d, now)) return 'groupToday';
  if (isSameDay(d, subDays(now, 1))) return 'groupYesterday';
  if (d.getTime() > subDays(now, 7).getTime()) return 'groupThisWeek';
  if (isSameMonth(d, now)) return 'groupThisMonth';
  return 'groupOlder';
}

function getBadgeVariantFromLabel(label: string): ComponentProps<typeof Badge>['variant'] {
  if (label.toLowerCase() === 'work' || label.toLowerCase() === 'important') {
    return 'default';
  }
  if (label.toLowerCase() === 'personal') {
    return 'outline';
  }
  return 'secondary';
}

/**
 * View-switch placeholder: keeps the list's row geometry while the first
 * fetch for a folder is in flight, so the panel doesn't pop from rows to a
 * centered spinner and back.
 */
function ListSkeletonRows({ label }: { label: string }) {
  return (
    <div role="status" aria-label={label} className="flex h-full flex-col overflow-hidden">
      {Array.from({ length: 9 }, (_, i) => (
        <div key={i} aria-hidden className="flex w-full animate-pulse gap-2.5 px-4 py-4">
          <div className="w-2 shrink-0" />
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-2">
              <div className="h-3.5 w-2/5 max-w-40 rounded bg-muted" />
              <div className="ml-auto h-3 w-12 rounded bg-muted" />
            </div>
            <div className="mt-1.5 h-3.5 w-3/4 rounded bg-muted" />
            <div className="mt-1.5 h-3 w-full rounded bg-muted" />
          </div>
        </div>
      ))}
    </div>
  );
}

/** Draggable wrapper around a conversation row. */
function DraggableConversationRow({
  convo,
  dragConvos,
  children,
}: {
  convo: Conversation;
  /** Non-null when dragging a row that is part of a multi-selection. */
  dragConvos?: Conversation[];
  children: React.ReactNode;
}) {
  // Cross-account moves are rejected per folder, so a mixed-account drag
  // only carries the dragged row's own account.
  const dragged = (dragConvos ?? [convo]).filter(
    (c) => c.latest.accountId === convo.latest.accountId,
  );
  const messageIds = dragged.flatMap((c) => c.messages.map((m) => m.id));
  const folderIds = [...new Set(dragged.flatMap((c) => c.messages.map((m) => m.folderId)))];
  // No `attributes` spread: without a KeyboardSensor they would only add a
  // duplicate role="button" tab stop around the row's own interactive div.
  const { listeners, setNodeRef, isDragging } = useDraggable({
    id: `convo:${convo.key}`,
    data: {
      type: 'conversation',
      accountId: convo.latest.accountId,
      messageIds,
      folderIds,
      subject: convo.latest.subject,
      count: dragged.length > 1 ? dragged.length : messageIds.length,
      selectionDrag: dragged.length > 1,
    } satisfies ConversationDragData,
  });
  return (
    <div ref={setNodeRef} {...listeners} className={cn(isDragging && 'opacity-40')}>
      {children}
    </div>
  );
}

export function MailList({ wide = false }: { wide?: boolean }) {
  const locale = useUIStore((s) => s.locale);
  const selectedAccountId = useUIStore((s) => s.selectedAccountId);
  const selectedFolderId = useUIStore((s) => s.selectedFolderId);
  const selectedFolderRole = useUIStore((s) => s.selectedFolderRole);
  const selectedMessageId = useUIStore((s) => s.selectedMessageId);
  const selectedConversationKeys = useUIStore((s) => s.selectedConversationKeys);
  const applyConversationSelection = useUIStore((s) => s.applyConversationSelection);
  const setSelectedMessage = useUIStore((s) => s.setSelectedMessage);
  const searchQuery = useUIStore((s) => s.searchQuery);
  const listTab = useUIStore((s) => s.listTab);
  const mutedMessageIds = useUIStore((s) => s.mutedMessageIds);
  const token = useAuthStore((s) => s.token);
  const syncing = useSyncingAccounts().size > 0;
  const upsertMessage = useMailStore((s) => s.upsertMessage);
  const removeMessage = useMailStore((s) => s.removeMessage);
  const replaceMessagesForView = useMailStore((s) => s.replaceMessagesForView);
  const accounts = useMailStore((s) => s.accounts);
  const messages = useMailStore((s) => s.messages);
  const folders = useMailStore((s) => s.folders);
  const getMessagesForView = useMailStore((s) => s.getMessagesForView);
  const showAccountBadge = selectedAccountId === ALL_ACCOUNTS && accounts.length > 1;
  const items = useMemo(
    () =>
      getMessagesForView(
        {
          accountId: selectedAccountId,
          folderId: selectedFolderId,
          folderRole: selectedFolderRole,
        },
        { messages, folders },
      ),
    [
      getMessagesForView,
      messages,
      folders,
      selectedAccountId,
      selectedFolderId,
      selectedFolderRole,
    ],
  );

  const [loading, setLoading] = useState(false);
  const [searchHits, setSearchHits] = useState<{ key: string; ids: string[] } | null>(null);
  const [searchRetry, setSearchRetry] = useState(0);
  const searchKey = JSON.stringify([
    searchQuery.trim(),
    selectedAccountId,
    selectedFolderId,
    selectedFolderRole,
    searchRetry,
  ]);
  const [fetchError, setFetchError] = useState<{
    message: string;
    variant: ErrorBannerVariant;
  } | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  const resolveFetchError = useCallback(
    (err: unknown): { message: string; variant: ErrorBannerVariant } => {
      if (err instanceof ApiError && err.code === 'network') {
        return { message: t(locale, 'common.offline'), variant: 'offline' };
      }
      if (err instanceof ApiError) {
        return { message: err.message, variant: 'error' };
      }
      return { message: t(locale, 'common.loadError'), variant: 'error' };
    },
    [locale],
  );

  const viewOpts = useMemo(
    () => ({
      accountId: selectedAccountId,
      folderId: selectedFolderId,
      folderRole: selectedFolderRole,
    }),
    [selectedAccountId, selectedFolderId, selectedFolderRole],
  );

  const activeRequest = useRef<AbortController | null>(null);
  const loadMessages = useCallback(async () => {
    if (!token) return;
    activeRequest.current?.abort();
    const request = new AbortController();
    activeRequest.current = request;
    setLoading(true);
    try {
      const mapped = await fetchMessagesForView(viewOpts, request.signal);
      if (request.signal.aborted) return;
      replaceMessagesForView(viewOpts, mapped);
      setFetchError(null);
      // A server-restored selection that the freshly loaded view doesn't
      // contain (message moved/deleted, or read on the unread tab) dangles —
      // clear it so the reader doesn't wait on a message that won't come.
      const selected = useUIStore.getState().selectedMessageId;
      if (selected && !useMailStore.getState().messages[selected]) {
        useUIStore.getState().setSelectedMessage(null);
      }
      // Self-heal stale sidebar badges: empty list but folder still claims unread.
      if (mapped.length === 0 && viewOpts.folderId) {
        const folder = useMailStore.getState().folders[viewOpts.folderId];
        if (folder && folder.unreadCount > 0) scheduleFolderRefresh();
      } else if (mapped.length === 0 && viewOpts.folderRole) {
        const unified = useMailStore.getState().getUnifiedFolders();
        const row = unified.find((f) => f.role === viewOpts.folderRole);
        if (row && row.unreadCount > 0) scheduleFolderRefresh();
      }
    } catch (err) {
      if (!request.signal.aborted) setFetchError(resolveFetchError(err));
    } finally {
      if (!request.signal.aborted) setLoading(false);
    }
  }, [token, viewOpts, replaceMessagesForView, resolveFetchError]);

  useEffect(() => {
    if (!token) return;

    const q = searchQuery.trim();
    if (q.length >= 2) {
      let current = true;
      const handle = window.setTimeout(() => {
        void (async () => {
          try {
            const params = new URLSearchParams({ q });
            if (selectedAccountId !== ALL_ACCOUNTS) params.set('accountId', selectedAccountId);
            if (selectedFolderId) params.set('folderId', selectedFolderId);
            const data = await api<ApiMessage[]>(`/messages/search?${params}`);
            if (!current) return;
            const mapped = data.map(mapApiMessage);
            for (const msg of mapped) upsertMessage(msg);
            setSearchHits({ key: searchKey, ids: mapped.map((m) => m.id) });
            setFetchError(null);
          } catch (err) {
            if (!current) return;
            setSearchHits({ key: searchKey, ids: [] });
            setFetchError(resolveFetchError(err));
          }
        })();
      }, 280);
      return () => {
        current = false;
        window.clearTimeout(handle);
      };
    }

    // Folder/role view reload — a fetch effect synchronizing with the
    // server; loadMessages shows its loading state synchronously on purpose.
    // oxlint-disable-next-line set-state-in-effect
    void loadMessages();
    return () => activeRequest.current?.abort();
  }, [
    token,
    searchQuery,
    searchKey,
    selectedAccountId,
    selectedFolderId,
    selectedFolderRole,
    upsertMessage,
    loadMessages,
    resolveFetchError,
  ]);

  useEffect(() => {
    if (!token || searchQuery.trim().length >= 2) return;
    const sub = mailRefreshes(
      selectedAccountId === ALL_ACCOUNTS ? undefined : selectedAccountId,
      selectedFolderId,
    ).subscribe(() => void loadMessages());
    return () => sub.unsubscribe();
  }, [token, searchQuery, selectedAccountId, selectedFolderId, loadMessages]);

  // Search hits only apply while a query is active — masking the stored
  // hits during render keeps the exit-from-search path effect-free.
  const searching = Boolean(token) && searchQuery.trim().length >= 2;
  const showSearchOrb = searching && searchHits?.key !== searchKey;
  const activeHits = searching ? (showSearchOrb ? [] : searchHits?.ids) : null;
  const source = activeHits?.flatMap((id) => (messages[id] ? [messages[id]] : [])) ?? items;
  const filtered = (listTab === 'unread' ? source.filter((item) => !item.isRead) : source).filter(
    (item) => !mutedMessageIds.includes(item.id),
  );
  // One row per conversation; the latest message drives the row.
  const conversations = useMemo(() => groupIntoConversations(filtered), [filtered]);
  const visibleKeys = useMemo(() => conversations.map((c) => c.key), [conversations]);
  const selectedConvos = useMemo(
    () => conversations.filter((c) => selectedConversationKeys.includes(c.key)),
    [conversations, selectedConversationKeys],
  );

  /** Current selection snapshot from the store (handlers read it lazily). */
  const currentSelection = (): ConversationSelection => {
    const s = useUIStore.getState();
    return {
      keys: s.selectedConversationKeys,
      anchor: s.selectionAnchorKey,
      focus: s.selectionFocusKey,
    };
  };

  /** In the full inbox, selecting a row for batch actions must never mark it read. */
  const commitSelection = (sel: ConversationSelection) => {
    applyConversationSelection(sel, selectionReaderId(conversations, sel.anchor, !wide));
  };

  const openConversation = (convo: Conversation) => {
    if (wide) setSelectedMessage(targetMessageId(convo));
    else commitSelection(singleSelect(convo.key));
  };

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented || document.querySelector('[role="dialog"],[role="menu"]')) return;
      if (
        e.key === 'Enter' &&
        e.target instanceof Element &&
        e.target.closest('button, a, input, [role="button"]')
      )
        return;
      const isMac = /Mac|iPhone|iPad/.test(navigator.platform || '');
      const selAction = matchMailSelectionShortcut(e, e.target, isMac);
      if (selAction && conversations.length > 0 && !(wide && selectedMessageId)) {
        e.preventDefault();
        if (selAction === 'select-all') {
          commitSelection(selectAll(visibleKeys));
        } else {
          commitSelection(
            extendSelection(visibleKeys, currentSelection(), selAction === 'extend-next' ? 1 : -1),
          );
        }
        return;
      }
      const action = matchMailListShortcut(e, e.target);
      if (!action) return;
      if (wide && action === 'back' && (selectedMessageId || currentSelection().keys.length)) {
        e.preventDefault();
        setSelectedMessage(null);
        return;
      }
      if (!conversations.length) return;
      const focusKey = currentSelection().focus;
      const currentIdx = conversations.findIndex((c) =>
        selectedMessageId ? c.messages.some((m) => m.id === selectedMessageId) : c.key === focusKey,
      );
      if (action === 'next' || action === 'prev') {
        e.preventDefault();
        const idx =
          action === 'next'
            ? Math.min(currentIdx + 1, conversations.length - 1)
            : Math.max(currentIdx - 1, 0);
        openConversation(conversations[idx]);
      } else if (action === 'open') {
        const current = conversations[Math.max(currentIdx, 0)];
        if (current && !current.messages.some((m) => m.id === selectedMessageId)) {
          e.preventDefault();
          openConversation(current);
        }
      } else if (action === 'back') {
        const sel = currentSelection();
        if (sel.keys.length > 1 && sel.anchor) {
          e.preventDefault();
          commitSelection(singleSelect(sel.anchor));
        } else if (sel.keys.length === 1) {
          // Single selection made via the new key-based path: Esc clears
          // keys and reader together so highlight and j/k stay in sync.
          e.preventDefault();
          applyConversationSelection(EMPTY_SELECTION, null);
        } else if (selectedMessageId) {
          e.preventDefault();
          setSelectedMessage(null);
        }
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
    // oxlint-disable-next-line exhaustive-deps
  }, [conversations, visibleKeys, selectedMessageId, setSelectedMessage, wide]);

  // Selection pruning: conversations that left the view (archived, moved,
  // tab/filter change) drop out of the selection; the anchor falls back to
  // the last surviving key.
  useEffect(() => {
    const s = useUIStore.getState();
    if (s.selectedConversationKeys.length === 0) return;
    const visible = new Set(visibleKeys);
    const keys = s.selectedConversationKeys.filter((k) => visible.has(k));
    if (keys.length === s.selectedConversationKeys.length) return;
    const anchor =
      s.selectionAnchorKey && visible.has(s.selectionAnchorKey)
        ? s.selectionAnchorKey
        : (keys[keys.length - 1] ?? null);
    const focus =
      s.selectionFocusKey && visible.has(s.selectionFocusKey) ? s.selectionFocusKey : anchor;
    // oxlint-disable-next-line set-state-in-effect
    s.applyConversationSelection(
      { keys, anchor, focus },
      selectionReaderId(conversations, anchor, !wide),
    );
  }, [conversations, visibleKeys, wide]);

  // Interleave sticky day-group headers (Today / Yesterday / This week …).
  const listRows = useMemo(() => {
    type Row =
      { type: 'header'; key: GroupKey } | { type: 'convo'; convo: (typeof conversations)[number] };
    const rows: Row[] = [];
    let lastKey: GroupKey | '' = '';
    for (const convo of conversations) {
      const k = dayGroupKey(convo.latest.date);
      if (!wide && k !== lastKey) {
        rows.push({ type: 'header', key: k });
        lastKey = k;
      }
      rows.push({ type: 'convo', convo });
    }
    return rows;
  }, [conversations, wide]);

  if (!searching && loading && filtered.length === 0 && !fetchError) {
    return <ListSkeletonRows label={t(locale, 'common.loading')} />;
  }

  if (filtered.length === 0 && !fetchError && !showSearchOrb) {
    const isSearch = activeHits !== null;
    return (
      <EmptyState
        icon={isSearch ? SearchX : Inbox}
        title={
          !isSearch && syncing ? t(locale, 'mail.noMessagesSyncing') : t(locale, 'mail.noMessages')
        }
        hint={isSearch || syncing ? undefined : t(locale, 'mail.noMessagesHint')}
      />
    );
  }

  return (
    <div className="flex h-full flex-col">
      {showSearchOrb ? (
        <div className="flex items-center justify-center gap-2 py-4 text-muted-foreground">
          <ThinkingOrb state="searching" size={20} />
          <span className="text-xs">{t(locale, 'common.loading')}</span>
        </div>
      ) : null}
      {fetchError ? (
        <ErrorBanner
          message={fetchError.message}
          variant={fetchError.variant}
          retryLabel={t(locale, 'common.retry')}
          onRetry={() => {
            if (searchQuery.trim().length >= 2) {
              setFetchError(null);
              setSearchRetry((n) => n + 1);
            } else {
              void loadMessages();
            }
          }}
        />
      ) : null}
      {actionError ? (
        <div className="border-b bg-destructive/10 px-4 py-2 text-sm text-destructive">
          {actionError}
        </div>
      ) : null}
      {wide && conversations.length > 0 && (
        <div className="flex h-10 shrink-0 items-center border-b bg-muted/80 pl-3 pr-5">
          <SelectionBox
            label={t(locale, 'shortcuts.selectAll')}
            checked={selectedConvos.length === conversations.length}
            partial={selectedConvos.length > 0 && selectedConvos.length < conversations.length}
            onChange={() =>
              commitSelection(
                selectedConvos.length === conversations.length
                  ? EMPTY_SELECTION
                  : selectAll(visibleKeys),
              )
            }
          />
          {selectedConvos.length ? (
            <BulkActionBar convos={selectedConvos} onError={setActionError} />
          ) : (
            <MailboxColumns />
          )}
        </div>
      )}
      <ScrollArea className="min-h-0 flex-1">
        <div className="flex flex-col">
          {listRows.map((row) => {
            if (row.type === 'header') {
              return (
                <div
                  key={`h-${row.key}`}
                  className="sticky top-0 z-10 bg-background px-5 pt-3 pb-2 text-[11px] font-medium uppercase tracking-[0.09em] text-muted-foreground"
                >
                  {t(locale, `mail.${row.key}`)}
                </div>
              );
            }
            const convo = row.convo;
            const item = convo.latest;
            const account = accounts.find((a) => a.id === item.accountId);
            const accountLabel = account?.displayName || account?.emailAddress;
            const labels = messageLabels(item);
            const fromLabel = item.from.name || item.from.email;
            const isSelected =
              selectedConversationKeys.length > 0
                ? selectedConversationKeys.includes(convo.key)
                : convo.messages.some((m) => m.id === selectedMessageId);
            const isUnread = convo.unreadCount > 0;
            const timestamp = formatMailDate(
              item.date,
              locale,
              isToday(item.date) ? 'time' : 'day',
            );
            const snippet = (item.snippet || '').replace(/\s+/g, ' ').trim();
            const subjectNorm = (item.subject || '').replace(/\s+/g, ' ').trim();
            const showSnippet =
              snippet.length > 0 &&
              (subjectNorm.length === 0 || !snippet.startsWith(subjectNorm.slice(0, 60)));
            const hasAttachments =
              item.attachments?.some((a) => !a.isInline) ?? item.hasAttachments;
            const onOpen = (e: React.MouseEvent) => {
              const sel = currentSelection();
              if (e.shiftKey && (e.metaKey || e.ctrlKey)) {
                commitSelection(applyCmdShiftClick(sel, visibleKeys, convo.key));
              } else if (e.shiftKey) {
                commitSelection(applyShiftClick(sel, visibleKeys, convo.key));
              } else if (e.metaKey || e.ctrlKey) {
                commitSelection(toggleKey(sel, convo.key));
              } else {
                openConversation(convo);
              }
            };
            const onContext = () => {
              if (!currentSelection().keys.includes(convo.key))
                commitSelection(singleSelect(convo.key));
            };
            const quickAction = (e: React.MouseEvent, action: 'archive' | 'trash') => {
              e.stopPropagation();
              void (async () => {
                if (action === 'trash' && !(await confirmMoveToTrash(locale))) return;
                try {
                  await api(`/messages/${item.id}/${action}`, { method: 'POST' });
                  removeMessage(item.id);
                  if (selectedMessageId === item.id) setSelectedMessage(null);
                } catch {
                  /* list row quick actions stay quiet */
                }
              })();
            };
            return (
              <DraggableConversationRow
                key={convo.key}
                convo={convo}
                dragConvos={
                  selectedConversationKeys.length > 1 &&
                  selectedConversationKeys.includes(convo.key)
                    ? selectedConvos
                    : undefined
                }
              >
                <ConversationContextMenu
                  convo={convo}
                  multiConvos={
                    selectedConversationKeys.length > 1 &&
                    selectedConversationKeys.includes(convo.key)
                      ? selectedConvos
                      : undefined
                  }
                  onActionError={setActionError}
                >
                  {wide ? (
                    <div onContextMenu={onContext}>
                      <MailboxRow
                        convo={convo}
                        checked={isSelected}
                        account={showAccountBadge ? accountLabel : undefined}
                        labels={labels}
                        timestamp={timestamp}
                        snippet={showSnippet ? snippet : ''}
                        onOpen={onOpen}
                        onToggle={() => commitSelection(toggleKey(currentSelection(), convo.key))}
                        onError={setActionError}
                      />
                    </div>
                  ) : (
                    <div
                      role="button"
                      tabIndex={0}
                      aria-pressed={isSelected}
                      className={cn(
                        'focus-ring group relative flex w-full cursor-pointer gap-1.5 border-b border-border/75 pl-1.5 pr-5 py-3 text-left text-sm transition-[background-color,box-shadow] duration-150 ease-out-quart select-none hover:bg-accent/40 focus-visible:ring-inset',
                        isSelected && 'bg-sidebar-accent hover:bg-sidebar-accent',
                      )}
                      onClick={onOpen}
                      onContextMenu={onContext}
                      onKeyDown={(e) => {
                        if (
                          (e.key === 'Enter' || e.key === ' ') &&
                          !e.shiftKey &&
                          !e.metaKey &&
                          !e.ctrlKey
                        ) {
                          e.preventDefault();
                          commitSelection(singleSelect(convo.key));
                        }
                      }}
                    >
                      {isUnread && <span className="sr-only">{t(locale, 'mail.unread')}</span>}
                      <div
                        role="toolbar"
                        aria-label={t(locale, 'mail.messageActions')}
                        className="absolute right-2 top-1 z-10 flex items-center gap-1 rounded bg-background p-0.5 opacity-0 shadow-none ring-1 ring-border/60 transition-opacity duration-100 pointer-events-none group-hover:pointer-events-auto group-hover:opacity-100 focus-within:pointer-events-auto focus-within:opacity-100"
                        onClick={(e) => e.stopPropagation()}
                      >
                        <button
                          type="button"
                          className="focus-ring flex size-8 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                          title={t(locale, 'mail.archive')}
                          aria-label={t(locale, 'mail.archive')}
                          onClick={(e) => quickAction(e, 'archive')}
                        >
                          <Archive className="size-4" aria-hidden />
                        </button>
                        <button
                          type="button"
                          className="focus-ring flex size-8 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                          title={t(locale, 'mail.moveToTrash')}
                          aria-label={t(locale, 'mail.moveToTrash')}
                          onClick={(e) => quickAction(e, 'trash')}
                        >
                          <Trash2 className="size-4" aria-hidden />
                        </button>
                      </div>
                      <div className="flex w-2 shrink-0 items-start justify-center pt-2">
                        {convo.anyReplied ? (
                          <CornerUpLeft
                            className={cn('h-3 w-3', 'text-ter-foreground')}
                            aria-hidden
                          />
                        ) : isUnread ? (
                          <span className="size-1.5 rounded-full bg-unread" aria-hidden />
                        ) : null}
                      </div>
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-2">
                          <div
                            className={cn(
                              'min-w-0 truncate text-[14px]',
                              isUnread ? 'font-semibold' : 'font-medium',
                            )}
                          >
                            {fromLabel}
                          </div>
                          {convo.anyStarred && (
                            <Star
                              role="img"
                              aria-label={t(locale, 'nav.starred')}
                              className="size-3.5 shrink-0 fill-amber-400 text-amber-500"
                            />
                          )}
                          {convo.messages.length > 1 ? (
                            <span
                              className="shrink-0 rounded-full border border-border px-1.5 text-[11px] leading-4 tabular-nums text-muted-foreground"
                              aria-label={t(locale, 'mail.conversationCount', {
                                count: convo.messages.length,
                              })}
                            >
                              {convo.messages.length}
                            </span>
                          ) : null}
                          {showAccountBadge && accountLabel ? (
                            <Badge
                              variant="outline"
                              className="max-w-[26%] shrink truncate rounded-md px-1.5 py-0 text-[11px] font-normal"
                            >
                              {accountLabel}
                            </Badge>
                          ) : null}
                          <div
                            className={cn(
                              'ml-auto shrink-0 font-mono text-[11px] tabular-nums text-muted-foreground group-hover:opacity-0',
                            )}
                          >
                            {timestamp}
                          </div>
                        </div>
                        <div
                          className={cn(
                            'mt-0.5 truncate text-sm leading-snug',
                            isUnread ? 'font-medium text-foreground' : 'text-foreground/90',
                          )}
                        >
                          {item.subject || t(locale, 'mail.noSubject')}
                        </div>
                        {showSnippet ? (
                          <div className="mt-0.5 flex items-center gap-1 text-[13px] leading-5 text-muted-foreground">
                            {hasAttachments ? (
                              <Paperclip
                                className="size-3 shrink-0 text-ter-foreground"
                                aria-hidden
                              />
                            ) : null}
                            <span className="min-w-0 truncate">{snippet.slice(0, 160)}</span>
                          </div>
                        ) : null}
                        {labels.length ? (
                          <div className="mt-1 flex flex-wrap items-center gap-1.5">
                            {labels.map((label) => (
                              <Badge
                                key={label}
                                variant={getBadgeVariantFromLabel(label)}
                                className="rounded-md"
                              >
                                {label}
                              </Badge>
                            ))}
                          </div>
                        ) : null}
                      </div>
                    </div>
                  )}
                </ConversationContextMenu>
              </DraggableConversationRow>
            );
          })}
        </div>
      </ScrollArea>
    </div>
  );
}
