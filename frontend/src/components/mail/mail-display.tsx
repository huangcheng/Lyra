/**
 * Reading pane — conversation stack.
 *
 * Messages that share an account + normalized subject (Re:/Fwd: stripped)
 * render as Fastmail-style stacked cards: oldest first, unread and the
 * latest expanded, the rest collapsed to a one-line header. Toolbar
 * actions act on the selected message; reply/forward open the composer.
 */

import { addDays, addHours, nextSaturday } from 'date-fns';
import {
  Archive,
  Check,
  ChevronLeft,
  ChevronRight,
  Clock,
  FolderInput,
  Forward,
  MoreHorizontal,
  Reply,
  ReplyAll,
  Trash2,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { ThinkingOrb } from 'thinking-orbs';

import { MessageCard } from '@/components/mail/message-card';
import { BulkActionBar, SelectionStackFrame } from '@/components/mail/multi-select-stack';

import { Button } from '@/components/ui/button';
import { Calendar } from '@/components/ui/calendar';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuPortal,
} from '@/components/ui/dropdown-menu';
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover';
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { Separator } from '@/components/ui/separator';
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip';
import { t, type SupportedLocale } from '@/i18n';
import { api } from '@/lib/api-client';
import { confirmMoveToTrash } from '@/lib/confirm-trash';
import { baseSubject, conversationMembers, groupIntoConversations } from '@/lib/conversation';
import {
  messageActionUrl,
  replyFromList,
  forwardFromList,
  editDraftFromList,
} from '@/lib/conversation-actions';
import { suggestAiSpam } from '@/lib/ai-api';
import { AiEventDialog } from '@/components/mail/ai-event-dialog';
import { useAiSettings } from '@/lib/use-ai-settings';
import { suggestLabel, verdictTone, type SpamSuggestion } from '@/lib/spam-assist';
import { MARK_READ_OPEN_DWELL_MS } from '@/lib/mark-read-policy';
import { markMessageReadOnServer } from '@/lib/mark-message-read';
import { mapApiMessage, type ApiMessage } from '@/lib/mail-api';
import { buildAccountMoveFolderEntries, type MoveFolderEntry } from '@/lib/folder-tree';
import { useMediaQuery } from '@/lib/use-media-query';
import { formatMailDate, cn } from '@/lib/utils';
import { useAuthStore } from '@/stores/auth';
import { useMailStore } from '@/stores/mail';
import { useUIStore } from '@/stores/ui';

const SCROLL_END_THRESHOLD_PX = 32;

function folderPickerLabel(entry: MoveFolderEntry, locale: SupportedLocale): string {
  return entry.role ? t(locale, `mail.folder.${entry.role}`) : entry.name;
}

function isScrolledToBottom(el: HTMLElement): boolean {
  return el.scrollHeight - el.scrollTop - el.clientHeight <= SCROLL_END_THRESHOLD_PX;
}

export function MailDisplay({ fullWidth = false }: { fullWidth?: boolean }) {
  const locale = useUIStore((s) => s.locale);
  const markReadPolicy = useUIStore((s) => s.markReadPolicy);
  const selectedMessageId = useUIStore((s) => s.selectedMessageId);
  const setSelectedMessage = useUIStore((s) => s.setSelectedMessage);
  const selectedConversationKeys = useUIStore((s) => s.selectedConversationKeys);
  const selectionAnchorKey = useUIStore((s) => s.selectionAnchorKey);
  const mutedMessageIds = useUIStore((s) => s.mutedMessageIds);
  const toggleMuteMessage = useUIStore((s) => s.toggleMuteMessage);
  const token = useAuthStore((s) => s.token);
  const isMobile = useMediaQuery('(max-width: 1023px)');
  const mail = useMailStore((s) => (selectedMessageId ? s.messages[selectedMessageId] : null));
  const messages = useMailStore((s) => s.messages);
  const folders = useMailStore((s) => s.folders);
  const upsertMessage = useMailStore((s) => s.upsertMessage);
  const markMessageRead = useMailStore((s) => s.markMessageRead);
  const toggleStar = useMailStore((s) => s.toggleStar);
  const removeMessage = useMailStore((s) => s.removeMessage);

  const [actionError, setActionError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const bodyScrollRef = useRef<HTMLDivElement>(null);
  const autoMarkedIdRef = useRef<string | null>(null);
  const today = new Date();

  // Selected conversation's position in the current list view — drives the
  // ‹ n / total › pager in the toolbar.
  const selectedAccountId = useUIStore((s) => s.selectedAccountId);
  const selectedFolderId = useUIStore((s) => s.selectedFolderId);
  const selectedFolderRole = useUIStore((s) => s.selectedFolderRole);
  const searchQuery = useUIStore((s) => s.searchQuery);
  const listTab = useUIStore((s) => s.listTab);
  const mutedMessageIdsList = useUIStore((s) => s.mutedMessageIds);
  const getMessagesForView = useMailStore((s) => s.getMessagesForView);

  const viewConversations = useMemo(() => {
    const items = getMessagesForView(
      {
        accountId: selectedAccountId,
        folderId: selectedFolderId,
        folderRole: selectedFolderRole,
      },
      { messages, folders },
    );
    const filtered = (listTab === 'unread' ? items.filter((m) => !m.isRead) : items).filter(
      (m) => !mutedMessageIdsList.includes(m.id),
    );
    return groupIntoConversations(filtered);
  }, [
    getMessagesForView,
    messages,
    folders,
    selectedAccountId,
    selectedFolderId,
    selectedFolderRole,
    listTab,
    mutedMessageIdsList,
  ]);

  const multi = selectedConversationKeys.length > 1 && searchQuery.trim().length < 2;
  const selectedConvos = useMemo(
    () => viewConversations.filter((c) => selectedConversationKeys.includes(c.key)),
    [viewConversations, selectedConversationKeys],
  );
  /** Pager position within the selection while multi-selecting. */
  const multiPosition = useMemo(() => {
    const idx = selectedConvos.findIndex((c) => c.key === selectionAnchorKey);
    return { index: Math.max(0, idx), total: selectedConvos.length };
  }, [selectedConvos, selectionAnchorKey]);

  const convoPosition = useMemo(() => {
    if (!mail) return { index: -1, total: viewConversations.length };
    const idx = viewConversations.findIndex((c) => c.messages.some((m) => m.id === mail.id));
    return { index: idx, total: viewConversations.length };
  }, [viewConversations, mail]);

  const stepConversation = (delta: 1 | -1) => {
    if (multi) {
      const next = selectedConvos[multiPosition.index + delta];
      if (!next) return;
      const target = next.messages.find((m) => !m.isRead) ?? next.latest;
      useUIStore.getState().applyConversationSelection(
        {
          keys: selectedConversationKeys,
          anchor: next.key,
          focus: next.key,
        },
        target.id,
      );
      return;
    }
    const next = viewConversations[convoPosition.index + delta];
    if (!next) return;
    const target = next.messages.find((m) => !m.isRead) ?? next.latest;
    if (fullWidth) return setSelectedMessage(target.id);
    useUIStore
      .getState()
      .applyConversationSelection(
        { keys: [next.key], anchor: next.key, focus: next.key },
        target.id,
      );
  };

  const conversation = useMemo(
    () => (mail ? conversationMembers(mail, messages) : []),
    [mail, messages],
  );
  // Thread-root id as the expand-override reset key (conversationKeyOf was
  // removed with subject-based grouping).
  const conversationKey = conversation.length ? `th:${conversation[0].id}` : null;

  // Conversation partners may live in folders the current view never
  // loaded (e.g. the Inbox original while reading Sent). Subject search is
  // unreliable for long special-char subjects (FTS tokenization), so
  // prefetch the whole account listing once per account instead.
  const accountPrefetchRef = useRef<Set<string>>(new Set());
  useEffect(() => {
    if (!mail || !token) return;
    const accountId = mail.accountId;
    if (accountPrefetchRef.current.has(accountId)) return;
    accountPrefetchRef.current.add(accountId);
    const params = new URLSearchParams({ accountId });
    void api<ApiMessage[]>(`/messages?${params}`)
      .then((data) => {
        for (const raw of data) upsertMessage(mapApiMessage(raw));
      })
      .catch(() => {
        accountPrefetchRef.current.delete(accountId);
      });
  }, [mail, token, upsertMessage]);

  // Hide partners sitting in Trash unless the selected message is there.
  const visibleConversation = useMemo(() => {
    if (!mail) return [];
    const selectedInTrash = folders[mail.folderId]?.role === 'trash';
    if (selectedInTrash) return conversation;
    return conversation.filter((m) => folders[m.folderId]?.role !== 'trash');
  }, [mail, conversation, folders]);

  // Expand state: unread and the latest message open by default; the user
  // can toggle any card. Overrides reset when the conversation changes
  // (state adjusted during render — React's documented reset pattern).
  const [expandOverrides, setExpandOverrides] = useState<Record<string, boolean>>({});
  const [expandOverridesKey, setExpandOverridesKey] = useState<string | null>(conversationKey);
  if (conversationKey !== expandOverridesKey) {
    setExpandOverridesKey(conversationKey);
    setExpandOverrides({});
  }
  const latestId = visibleConversation.length
    ? visibleConversation[visibleConversation.length - 1].id
    : null;
  const isExpanded = useCallback(
    (id: string, isRead: boolean) => expandOverrides[id] ?? (!isRead || id === latestId),
    [expandOverrides, latestId],
  );

  const tryAutoMarkRead = useCallback(async () => {
    if (!selectedMessageId || !token || markReadPolicy === 'manual') return;
    if (autoMarkedIdRef.current === selectedMessageId) return;
    const ok = await markMessageReadOnServer(selectedMessageId);
    if (ok) autoMarkedIdRef.current = selectedMessageId;
  }, [selectedMessageId, token, markReadPolicy]);

  useEffect(() => {
    if (markReadPolicy !== 'on_open' || !mail || mail.isRead) return;
    const timer = window.setTimeout(() => {
      void tryAutoMarkRead();
    }, MARK_READ_OPEN_DWELL_MS);
    return () => window.clearTimeout(timer);
  }, [markReadPolicy, mail, tryAutoMarkRead]);

  useEffect(() => {
    if (markReadPolicy !== 'on_scroll_end' || !mail || mail.isRead) return;
    const el = bodyScrollRef.current;
    if (!el) return;

    const onScroll = () => {
      if (isScrolledToBottom(el)) void tryAutoMarkRead();
    };

    const raf = requestAnimationFrame(() => {
      if (isScrolledToBottom(el)) void tryAutoMarkRead();
    });

    el.addEventListener('scroll', onScroll, { passive: true });
    return () => {
      cancelAnimationFrame(raf);
      el.removeEventListener('scroll', onScroll);
    };
  }, [markReadPolicy, mail, tryAutoMarkRead, visibleConversation.length]);

  // A collapsed card may have only a snippet. Fetch detail before quoting.
  const handleReplyFor = (id: string, all: boolean) => {
    void replyFromList(id, all).then(setActionError);
  };

  const handleForwardFor = (id: string) => {
    void forwardFromList(id).then(setActionError);
  };

  /** Hover-panel trash on a specific card (selection cleared only if it was selected). */
  const handleTrashFor = async (id: string) => {
    if (!token || busy) return;
    if (!(await confirmMoveToTrash(locale))) return;
    setBusy(true);
    setActionError(null);
    try {
      await api(`/messages/${id}/trash`, { method: 'POST' });
      removeMessage(id);
      if (selectedMessageId === id) setSelectedMessage(null);
    } catch (err: unknown) {
      setActionError(err instanceof Error ? err.message : t(locale, 'common.error'));
    } finally {
      setBusy(false);
    }
  };

  const aiSettings = useAiSettings();
  const [aiVerdict, setAiVerdict] = useState<SpamSuggestion | null>(null);
  const [eventDialogFor, setEventDialogFor] = useState<string | null>(null);
  const [aiBusy, setAiBusy] = useState(false);

  /** Suggest-mode spam check: verdict only — filing stays a user action. */
  const handleAiSpamCheck = async () => {
    if (!mail || aiBusy) return;
    setAiBusy(true);
    setAiVerdict(null);
    try {
      setAiVerdict(await suggestAiSpam(mail.id));
    } catch (err) {
      setActionError(err instanceof Error ? err.message : t(locale, 'common.error'));
    } finally {
      setAiBusy(false);
    }
  };

  const handleAction = async (action: 'trash' | 'archive' | 'spam' | 'notSpam') => {
    if (!token || !mail || busy) return;
    if (action === 'trash' && !(await confirmMoveToTrash(locale))) return;
    setBusy(true);
    setActionError(null);
    try {
      await api(messageActionUrl(action, mail.id), { method: 'POST' });
      removeMessage(mail.id);
      setSelectedMessage(null);
    } catch (err: unknown) {
      setActionError(err instanceof Error ? err.message : t(locale, 'common.error'));
    } finally {
      setBusy(false);
    }
  };

  const handleMoveToFolder = async (folderId: string) => {
    if (!token || !mail || busy || folderId === mail.folderId) return;
    setBusy(true);
    setActionError(null);
    try {
      await api(`/messages/${mail.id}/move`, {
        method: 'POST',
        body: JSON.stringify({ folderId }),
      });
      removeMessage(mail.id);
      setSelectedMessage(null);
    } catch (err: unknown) {
      setActionError(err instanceof Error ? err.message : t(locale, 'common.error'));
    } finally {
      setBusy(false);
    }
  };

  const handleCopyToFolder = async (folderId: string) => {
    if (!token || !mail || busy || folderId === mail.folderId) return;
    setBusy(true);
    setActionError(null);
    try {
      await api(`/messages/${mail.id}/copy`, {
        method: 'POST',
        body: JSON.stringify({ folderId }),
      });
    } catch (err: unknown) {
      setActionError(err instanceof Error ? err.message : t(locale, 'common.error'));
    } finally {
      setBusy(false);
    }
  };

  const handleSnooze = async (until: Date) => {
    if (!token || !mail || busy) return;
    setBusy(true);
    setActionError(null);
    try {
      await api(`/messages/${mail.id}/snooze`, {
        method: 'POST',
        body: JSON.stringify({ until: until.toISOString() }),
      });
      removeMessage(mail.id);
      setSelectedMessage(null);
    } catch (err: unknown) {
      setActionError(err instanceof Error ? err.message : t(locale, 'common.error'));
    } finally {
      setBusy(false);
    }
  };

  const handlePatch = async (body: {
    isRead?: boolean;
    isStarred?: boolean;
    labels?: string[];
  }) => {
    if (!token || !mail) return;
    try {
      await api(`/messages/${mail.id}`, {
        method: 'PATCH',
        body: JSON.stringify(body),
      });
    } catch {
      return;
    }
    if (body.isRead === false) {
      upsertMessage({ ...mail, isRead: false });
    }
    if (body.isRead === true) {
      markMessageRead(mail.id);
    }
    if (body.isStarred !== undefined) {
      toggleStar(mail.id);
    }
    if (body.labels !== undefined) {
      upsertMessage({ ...useMailStore.getState().messages[mail.id], labels: body.labels });
    }
  };

  const [labelsOpen, setLabelsOpen] = useState(false);
  const [labelDraft, setLabelDraft] = useState('');
  const mailLabels = mail?.labels ?? [];
  const addLabel = async () => {
    const slug = labelDraft
      .trim()
      .toLowerCase()
      .replace(/[^a-z0-9-_ ]+/g, '')
      .replace(/[ _]+/g, '-')
      .replace(/^-+|-+$/g, '');
    if (!slug) return;
    const next = mailLabels.includes(slug) ? mailLabels : [...mailLabels, slug];
    setLabelDraft('');
    await handlePatch({ labels: next });
  };
  const removeLabel = (label: string) =>
    void handlePatch({ labels: mailLabels.filter((l) => l !== label) });

  const accountFolders = useMemo(
    () =>
      buildAccountMoveFolderEntries(
        Object.values(folders).filter((f) => f.accountId === mail?.accountId),
        folders,
      ),
    [folders, mail?.accountId],
  );

  const disabled = !mail || busy;
  const toolbarIconClass =
    'shrink-0 rounded text-muted-foreground max-lg:size-11 [&_svg]:size-[17px] hover:bg-accent hover:text-foreground disabled:opacity-50';

  // No selection: hide the ghost action bar on desktop (mobile keeps Back only).
  const showToolbar = Boolean(mail) || isMobile || fullWidth;

  const wrapContent = (node: ReactNode) =>
    multi && mail ? (
      <SelectionStackFrame count={selectedConvos.length}>{node}</SelectionStackFrame>
    ) : (
      node
    );

  return (
    <div className="@container/reader flex h-full min-h-0 flex-col">
      {multi && mail ? (
        <BulkActionBar
          convos={selectedConvos}
          position={multiPosition}
          onStep={stepConversation}
          onError={setActionError}
        />
      ) : showToolbar ? (
        <>
          <div className="flex min-h-14 shrink-0 items-center gap-1 px-1 @min-[400px]/reader:px-3 border-b">
            <div className="flex min-w-0 flex-1 flex-wrap items-center gap-0 @min-[450px]/reader:gap-1.5">
              {isMobile || fullWidth ? (
                <Button
                  variant="ghost"
                  size={fullWidth ? 'sm' : 'icon'}
                  className={toolbarIconClass}
                  onClick={() => setSelectedMessage(null)}
                >
                  <ChevronLeft className="h-4 w-4" />
                  <span className={fullWidth ? '' : 'sr-only'}>{t(locale, 'common.back')}</span>
                </Button>
              ) : null}
              {mail && !isMobile && convoPosition.index >= 0 && searchQuery.trim().length < 2 ? (
                <div className="flex items-center gap-0.5 font-mono text-[11px] tabular-nums text-muted-foreground">
                  <Button
                    variant="ghost"
                    size="icon"
                    className={toolbarIconClass}
                    disabled={convoPosition.index <= 0}
                    onClick={() => stepConversation(-1)}
                  >
                    <ChevronLeft className="h-4 w-4" />
                    <span className="sr-only">{t(locale, 'mail.prevConversation')}</span>
                  </Button>
                  <span>
                    {convoPosition.index + 1} / {convoPosition.total}
                  </span>
                  <Button
                    variant="ghost"
                    size="icon"
                    className={toolbarIconClass}
                    disabled={convoPosition.index + 1 >= convoPosition.total}
                    onClick={() => stepConversation(1)}
                  >
                    <ChevronRight className="h-4 w-4" />
                    <span className="sr-only">{t(locale, 'mail.nextConversation')}</span>
                  </Button>
                </div>
              ) : null}
              {mail && (
                <div className="ml-2 hidden items-center gap-0.5 border-l pl-2 @min-[740px]/reader:flex">
                  <Button variant="ghost" size="sm" onClick={() => handleReplyFor(mail.id, false)}>
                    <Reply />
                    {t(locale, 'mail.reply')}
                  </Button>
                  <Button variant="ghost" size="sm" onClick={() => handleReplyFor(mail.id, true)}>
                    <ReplyAll />
                    {t(locale, 'mail.replyAll')}
                  </Button>
                  <Button variant="ghost" size="sm" onClick={() => handleForwardFor(mail.id)}>
                    <Forward />
                    {t(locale, 'mail.forward')}
                  </Button>
                </div>
              )}
              <div className="flex-1" />
              {mail ? (
                <>
                  <Tooltip>
                    <TooltipTrigger asChild>
                      <Button
                        variant="ghost"
                        size="icon"
                        className={toolbarIconClass}
                        disabled={disabled}
                        onClick={() => void handleAction('archive')}
                      >
                        <Archive className="h-4 w-4" />
                        <span className="sr-only">{t(locale, 'mail.archive')}</span>
                      </Button>
                    </TooltipTrigger>
                    <TooltipContent>{t(locale, 'mail.archive')}</TooltipContent>
                  </Tooltip>
                  <Tooltip>
                    <TooltipTrigger asChild>
                      <Button
                        variant="ghost"
                        size="icon"
                        className={toolbarIconClass}
                        disabled={disabled}
                        onClick={() => void handleAction('trash')}
                      >
                        <Trash2 className="h-4 w-4" />
                        <span className="sr-only">{t(locale, 'mail.moveToTrash')}</span>
                      </Button>
                    </TooltipTrigger>
                    <TooltipContent>{t(locale, 'mail.moveToTrash')}</TooltipContent>
                  </Tooltip>
                  <Tooltip>
                    <Popover>
                      <PopoverTrigger asChild>
                        <TooltipTrigger asChild>
                          <Button
                            variant="ghost"
                            size="icon"
                            className={toolbarIconClass}
                            disabled={disabled}
                          >
                            <FolderInput className="h-4 w-4" />
                            <span className="sr-only">{t(locale, 'mail.moveToFolder')}</span>
                          </Button>
                        </TooltipTrigger>
                      </PopoverTrigger>
                      <TooltipContent>{t(locale, 'mail.moveToFolder')}</TooltipContent>
                      <PopoverContent className="w-60 p-1" align="start">
                        <div className="max-h-72 overflow-y-auto">
                          {accountFolders.length === 0 ? (
                            <p className="px-2 py-1.5 text-xs text-muted-foreground">
                              {t(locale, 'mail.noFolders')}
                            </p>
                          ) : (
                            accountFolders.map((f) => (
                              <button
                                key={f.id}
                                type="button"
                                disabled={busy || f.id === mail?.folderId}
                                className="focus-ring flex w-full items-center justify-between gap-2 rounded-sm py-1.5 pr-2 text-sm hover:bg-accent disabled:opacity-40"
                                style={{ paddingLeft: `${0.5 + f.depth * 0.75}rem` }}
                                onClick={() => void handleMoveToFolder(f.id)}
                              >
                                <span className="truncate">{folderPickerLabel(f, locale)}</span>
                                {f.id === mail?.folderId ? (
                                  <Check className="size-3.5 shrink-0" />
                                ) : null}
                              </button>
                            ))
                          )}
                        </div>
                      </PopoverContent>
                    </Popover>
                  </Tooltip>
                  {mail?.isDraft ? (
                    <Tooltip>
                      <TooltipTrigger asChild>
                        <Button
                          variant="ghost"
                          size="icon"
                          className={toolbarIconClass}
                          disabled={disabled}
                          onClick={() => void editDraftFromList(mail.id).then(setActionError)}
                        >
                          <Reply className="h-4 w-4" />
                          <span className="sr-only">{t(locale, 'mail.editDraft')}</span>
                        </Button>
                      </TooltipTrigger>
                      <TooltipContent>{t(locale, 'mail.editDraft')}</TooltipContent>
                    </Tooltip>
                  ) : null}
                  <Tooltip>
                    <Popover>
                      <PopoverTrigger asChild>
                        <TooltipTrigger asChild>
                          <Button
                            variant="ghost"
                            size="icon"
                            className={toolbarIconClass}
                            disabled={disabled}
                          >
                            <Clock className="h-4 w-4" />
                            <span className="sr-only">{t(locale, 'mail.snooze')}</span>
                          </Button>
                        </TooltipTrigger>
                      </PopoverTrigger>
                      <PopoverContent className="flex max-h-[85dvh] w-[min(535px,94vw)] flex-col items-center overflow-auto p-0 sm:flex-row">
                        <div className="flex flex-col gap-2 border-r px-2 py-4">
                          <div className="px-4 text-sm font-medium">
                            {t(locale, 'mail.snoozeUntil')}
                          </div>
                          <div className="grid min-w-[250px] gap-1">
                            <Button
                              variant="ghost"
                              className="justify-start font-normal"
                              onClick={() => void handleSnooze(addHours(today, 4))}
                            >
                              {t(locale, 'mail.laterToday')}{' '}
                              <span className="ml-auto text-muted-foreground">
                                {formatMailDate(addHours(today, 4), locale, 'time')}
                              </span>
                            </Button>
                            <Button
                              variant="ghost"
                              className="justify-start font-normal"
                              onClick={() => void handleSnooze(addDays(today, 1))}
                            >
                              {t(locale, 'mail.tomorrow')}
                              <span className="ml-auto text-muted-foreground">
                                {formatMailDate(addDays(today, 1), locale, 'time')}
                              </span>
                            </Button>
                            <Button
                              variant="ghost"
                              className="justify-start font-normal"
                              onClick={() => void handleSnooze(nextSaturday(today))}
                            >
                              {t(locale, 'mail.thisWeekend')}
                              <span className="ml-auto text-muted-foreground">
                                {formatMailDate(nextSaturday(today), locale, 'time')}
                              </span>
                            </Button>
                            <Button
                              variant="ghost"
                              className="justify-start font-normal"
                              onClick={() => void handleSnooze(addDays(today, 7))}
                            >
                              {t(locale, 'mail.nextWeek')}
                              <span className="ml-auto text-muted-foreground">
                                {formatMailDate(addDays(today, 7), locale, 'time')}
                              </span>
                            </Button>
                          </div>
                        </div>
                        <div className="p-2">
                          <Calendar
                            mode="single"
                            onSelect={(date) => {
                              if (!date) return;
                              const until = new Date(date);
                              until.setHours(18, 0, 0, 0);
                              void handleSnooze(until);
                            }}
                          />
                        </div>
                      </PopoverContent>
                    </Popover>
                    <TooltipContent>{t(locale, 'mail.snooze')}</TooltipContent>
                  </Tooltip>
                </>
              ) : null}
            </div>
            {mail ? (
              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <Button
                    variant="ghost"
                    size="icon"
                    className={toolbarIconClass}
                    disabled={disabled}
                  >
                    {aiBusy ? (
                      <ThinkingOrb state="solving" size={20} />
                    ) : (
                      <MoreHorizontal className="h-4 w-4" />
                    )}
                    <span className="sr-only">{t(locale, 'mail.more')}</span>
                  </Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end" className="w-[min(13rem,48vw)]">
                  <DropdownMenuItem onSelect={() => handleReplyFor(mail.id, false)}>
                    <Reply /> {t(locale, 'mail.reply')}
                  </DropdownMenuItem>
                  <DropdownMenuItem onSelect={() => handleReplyFor(mail.id, true)}>
                    <ReplyAll /> {t(locale, 'mail.replyAll')}
                  </DropdownMenuItem>
                  <DropdownMenuItem onSelect={() => handleForwardFor(mail.id)}>
                    <Forward /> {t(locale, 'mail.forward')}
                  </DropdownMenuItem>
                  <DropdownMenuSeparator />
                  <DropdownMenuSub>
                    <DropdownMenuSubTrigger>
                      {t(locale, 'mail.copyToFolder')}
                    </DropdownMenuSubTrigger>
                    <DropdownMenuPortal>
                      <DropdownMenuSubContent className="max-h-72 w-[min(13rem,calc(52vw-2rem))] min-w-0 overflow-y-auto">
                        {accountFolders.length === 0 ? (
                          <DropdownMenuItem disabled>
                            {t(locale, 'mail.noFolders')}
                          </DropdownMenuItem>
                        ) : (
                          accountFolders.map((folder) => (
                            <DropdownMenuItem
                              key={folder.id}
                              style={{ paddingLeft: `${0.5 + folder.depth * 0.75}rem` }}
                              disabled={busy || folder.id === mail.folderId}
                              onSelect={() => void handleCopyToFolder(folder.id)}
                            >
                              <span className="truncate">{folderPickerLabel(folder, locale)}</span>
                            </DropdownMenuItem>
                          ))
                        )}
                      </DropdownMenuSubContent>
                    </DropdownMenuPortal>
                  </DropdownMenuSub>
                  {folders[mail.folderId]?.role === 'spam' ? (
                    <DropdownMenuItem onSelect={() => void handleAction('notSpam')}>
                      {t(locale, 'mail.notSpam')}
                    </DropdownMenuItem>
                  ) : (
                    <DropdownMenuItem onSelect={() => void handleAction('spam')}>
                      {t(locale, 'mail.moveToJunk')}
                    </DropdownMenuItem>
                  )}
                  {aiSettings?.enabled && aiSettings.features.calendar && (
                    <DropdownMenuItem onSelect={() => setEventDialogFor(mail.id)}>
                      {t(locale, 'aiEvent.open')}
                    </DropdownMenuItem>
                  )}
                  {aiSettings?.enabled && aiSettings.spamMode === 'suggest' && (
                    <DropdownMenuItem disabled={aiBusy} onSelect={() => void handleAiSpamCheck()}>
                      {t(locale, 'mail.aiSpamCheck')}
                    </DropdownMenuItem>
                  )}
                  <DropdownMenuSeparator />
                  {!mail.isRead ? (
                    <DropdownMenuItem onClick={() => void handlePatch({ isRead: true })}>
                      {t(locale, 'mail.markRead')}
                    </DropdownMenuItem>
                  ) : null}
                  <DropdownMenuItem onClick={() => void handlePatch({ isRead: false })}>
                    {t(locale, 'mail.markUnread')}
                  </DropdownMenuItem>
                  <DropdownMenuItem
                    onClick={() => void handlePatch({ isStarred: !mail.isStarred })}
                  >
                    {mail.isStarred ? t(locale, 'mail.unstar') : t(locale, 'mail.starThread')}
                  </DropdownMenuItem>
                  <DropdownMenuItem onClick={() => setLabelsOpen(true)}>
                    {t(locale, 'mail.addLabel')}
                  </DropdownMenuItem>
                  <DropdownMenuItem
                    onClick={() => {
                      toggleMuteMessage(mail.id);
                      if (!mutedMessageIds.includes(mail.id)) {
                        setSelectedMessage(null);
                      }
                    }}
                  >
                    {mutedMessageIds.includes(mail.id)
                      ? t(locale, 'mail.unmuteThread')
                      : t(locale, 'mail.muteThread')}
                  </DropdownMenuItem>
                </DropdownMenuContent>
              </DropdownMenu>
            ) : null}
          </div>
          <Separator />
        </>
      ) : null}
      {aiVerdict ? (
        <div className="flex items-start gap-2 border-b border-border/60 bg-accent/40 px-4 py-2 text-xs">
          <span
            className={cn('font-medium', verdictTone(aiVerdict) === 'spam' && 'text-destructive')}
          >
            {suggestLabel(verdictTone(aiVerdict), locale)} · {aiVerdict.confidence}%
          </span>
          <span className="min-w-0 flex-1 text-muted-foreground">{aiVerdict.reason}</span>
          {verdictTone(aiVerdict) === 'spam' ? (
            <Button
              variant="ghost"
              size="sm"
              className="h-6 rounded-full px-2"
              disabled={busy}
              onClick={() => void handleAction('spam')}
            >
              {t(locale, 'mail.aiSpamMove')}
            </Button>
          ) : null}
        </div>
      ) : null}
      {actionError ? (
        <div className="border-b bg-destructive/10 px-4 py-2 text-sm text-destructive">
          {actionError}
        </div>
      ) : null}
      {eventDialogFor ? (
        <AiEventDialog
          key={eventDialogFor}
          messageId={eventDialogFor}
          locale={locale}
          onClose={() => setEventDialogFor(null)}
        />
      ) : null}
      {wrapContent(
        mail ? (
          <div className="flex min-h-0 flex-1 flex-col">
            <div
              ref={bodyScrollRef}
              className="min-h-0 flex-1 overflow-auto bg-background [overflow-anchor:auto]"
            >
              <div className="w-full px-5 py-5 @min-[620px]/reader:px-8 @min-[620px]/reader:py-7 @min-[1180px]/reader:max-w-[1180px]">
                <header className="pb-5">
                  <h2 className="font-display text-xl font-semibold leading-snug [overflow-wrap:anywhere] @min-[520px]/reader:text-[23px]">
                    {(visibleConversation.length > 1 && baseSubject(mail.subject)) ||
                      mail.subject ||
                      t(locale, 'mail.noSubject')}
                  </h2>
                  {visibleConversation.length > 1 && (
                    <p className="mt-1.5 text-sm text-muted-foreground">
                      {t(locale, 'mail.conversationCount', { count: visibleConversation.length })}
                    </p>
                  )}
                </header>
                <div className="space-y-4">
                  {visibleConversation.map((member) => (
                    <MessageCard
                      key={member.id}
                      messageId={member.id}
                      expanded={isExpanded(member.id, member.isRead)}
                      onToggle={() =>
                        setExpandOverrides((prev) => ({
                          ...prev,
                          [member.id]: !isExpanded(member.id, member.isRead),
                        }))
                      }
                      onReply={(all) => handleReplyFor(member.id, all)}
                      onForward={() => handleForwardFor(member.id)}
                      onTrash={
                        visibleConversation.length > 1 || multi
                          ? () => void handleTrashFor(member.id)
                          : undefined
                      }
                    />
                  ))}
                </div>
                {!multi && !mail.isDraft && (
                  <div className="mt-7 flex flex-wrap gap-x-5 border-t pt-2">
                    <Button
                      variant="ghost"
                      className="h-10 rounded-none px-0 text-[13px] text-muted-foreground hover:bg-transparent hover:text-primary has-[>svg]:px-0"
                      disabled={busy}
                      onClick={() => handleReplyFor(mail.id, false)}
                    >
                      <Reply /> {t(locale, 'mail.reply')}
                    </Button>
                    <Button
                      variant="ghost"
                      className="h-10 rounded-none px-0 text-[13px] text-muted-foreground hover:bg-transparent hover:text-primary has-[>svg]:px-0"
                      disabled={busy}
                      onClick={() => handleReplyFor(mail.id, true)}
                    >
                      <ReplyAll /> {t(locale, 'mail.replyAll')}
                    </Button>
                    <Button
                      variant="ghost"
                      className="h-10 rounded-none px-0 text-[13px] text-muted-foreground hover:bg-transparent hover:text-primary has-[>svg]:px-0"
                      disabled={busy}
                      onClick={() => handleForwardFor(mail.id)}
                    >
                      <Forward /> {t(locale, 'mail.forward')}
                    </Button>
                  </div>
                )}
              </div>
            </div>
          </div>
        ) : (
          <ReaderStart />
        ),
      )}
      <Dialog open={labelsOpen && !!mail} onOpenChange={setLabelsOpen}>
        <DialogContent className="sm:max-w-sm">
          <DialogHeader>
            <DialogTitle>{t(locale, 'mail.manageLabels')}</DialogTitle>
          </DialogHeader>
          <div className="flex flex-wrap gap-1.5">
            {mailLabels.length === 0 ? (
              <p className="text-xs text-muted-foreground">{t(locale, 'mail.noLabels')}</p>
            ) : (
              mailLabels.map((label) => (
                <button
                  key={label}
                  type="button"
                  onClick={() => void removeLabel(label)}
                  className="focus-ring rounded-full border border-border bg-muted/40 px-2.5 py-1 text-[11px] text-muted-foreground transition-colors hover:border-destructive/40 hover:text-destructive"
                  title={t(locale, 'mail.removeLabel')}
                >
                  {label} ×
                </button>
              ))
            )}
          </div>
          <form
            className="flex gap-2"
            onSubmit={(e) => {
              e.preventDefault();
              void addLabel();
            }}
          >
            <input
              value={labelDraft}
              onChange={(e) => setLabelDraft(e.target.value)}
              placeholder={t(locale, 'mail.labelPlaceholder')}
              maxLength={40}
              className="h-8 flex-1 rounded-md border border-input bg-transparent px-2.5 text-sm outline-none focus-visible:border-foreground/35"
            />
            <Button type="submit" variant="outline" size="sm" disabled={!labelDraft.trim()}>
              {t(locale, 'common.add')}
            </Button>
          </form>
          <DialogFooter className="text-[11px] text-muted-foreground">
            {t(locale, 'mail.labelsBestEffort')}
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}

function ReaderStart() {
  const locale = useUIStore((s) => s.locale);
  const actions = [
    {
      label: t(locale, 'shortcuts.compose'),
      key: 'C',
      run: () => useUIStore.getState().openCompose(),
    },
    {
      label: t(locale, 'shortcuts.search'),
      key: '/',
      run: () => useUIStore.getState().setPaletteOpen(true, ''),
    },
    {
      label: t(locale, 'shortcuts.title'),
      key: '?',
      run: () => useUIStore.getState().setShortcutHelpOpen(true),
    },
  ];
  return (
    <div className="m-auto w-full max-w-[340px] px-7 pb-14">
      <h2 className="mb-4 font-display text-lg font-semibold">{t(locale, 'mail.selectMessage')}</h2>
      {actions.map(({ label, key, run }) => (
        <button
          key={key}
          type="button"
          onClick={run}
          className="focus-ring flex h-11 w-full items-center justify-between border-t text-[13px] text-muted-foreground hover:text-primary"
        >
          {label}
          <kbd className="font-mono text-xs">{key}</kbd>
        </button>
      ))}
    </div>
  );
}
