import { CornerUpLeft, Paperclip, Star } from 'lucide-react';
import { useState, type MouseEventHandler } from 'react';
import { t } from '@/i18n';
import type { Conversation } from '@/lib/conversation';
import { patchMessages } from '@/lib/conversation-actions';
import { cn } from '@/lib/utils';
import { useUIStore } from '@/stores/ui';

export function SelectionBox({
  label,
  checked,
  partial = false,
  onChange,
}: {
  label: string;
  checked: boolean;
  partial?: boolean;
  onChange: () => void;
}) {
  return (
    <label className="flex size-8 shrink-0 cursor-pointer items-center justify-center">
      <input
        type="checkbox"
        aria-label={label}
        checked={checked}
        ref={(el) => {
          if (el) el.indeterminate = partial;
        }}
        onChange={onChange}
        className="size-3.5 cursor-pointer accent-primary focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
      />
    </label>
  );
}

// Keep column widths independent of sender length, attachment presence and scroll position.
const columns = 'grid min-w-0 flex-1 grid-cols-[minmax(148px,21%)_1fr_36px_84px] items-center';
export function MailboxColumns() {
  const locale = useUIStore((s) => s.locale);
  return (
    <div className={cn(columns, 'ml-12 text-xs font-medium text-muted-foreground')}>
      <span>{t(locale, 'mail.from')}</span>
      <span>{t(locale, 'mail.subject')}</span>
      <span className="sr-only">{t(locale, 'mail.attachments')}</span>
      <span className="col-start-4 text-right">{t(locale, 'mail.date')}</span>
    </div>
  );
}

export function MailboxRow({
  convo,
  checked,
  account,
  labels,
  timestamp,
  snippet,
  onToggle,
  onOpen,
  onError,
}: {
  convo: Conversation;
  checked: boolean;
  account?: string;
  labels: string[];
  timestamp: string;
  snippet: string;
  onToggle: () => void;
  onOpen: MouseEventHandler<HTMLButtonElement>;
  onError: (error: string | null) => void;
}) {
  const locale = useUIStore((s) => s.locale);
  const [busy, setBusy] = useState(false);
  const { latest, unreadCount, anyStarred, anyReplied, messages } = convo;
  const subject = latest.subject || t(locale, 'mail.noSubject');
  const unread = unreadCount > 0;
  const star = t(locale, anyStarred ? 'mail.unstar' : 'mail.star');
  const hasFiles = messages.some(
    (m) => m.attachments?.some((a) => !a.isInline) ?? m.hasAttachments,
  );
  const toggleStar = async () => {
    setBusy(true);
    const result = await patchMessages(
      messages.map((m) => m.id),
      { isStarred: !anyStarred },
    );
    onError(result.error);
    setBusy(false);
  };
  return (
    <div
      className={cn(
        'flex items-center border-b border-border/75 pl-3 pr-5 text-sm hover:bg-accent',
        !unread && 'bg-muted/45',
        checked && 'bg-sidebar-accent hover:bg-sidebar-accent',
      )}
    >
      <SelectionBox
        label={t(locale, 'mail.selectConversation', { subject })}
        checked={checked}
        onChange={onToggle}
      />
      <button
        type="button"
        className="focus-ring flex size-8 shrink-0 items-center justify-center rounded text-ter-foreground hover:text-foreground"
        title={star}
        aria-label={star}
        disabled={busy}
        onClick={toggleStar}
      >
        <Star
          className={cn('size-4', anyStarred && 'fill-amber-400 text-amber-500')}
          strokeWidth={1.6}
        />
      </button>
      <button
        type="button"
        className={cn(
          columns,
          'focus-ring relative ml-4 h-11 cursor-pointer text-left focus-visible:ring-inset',
          unread && 'font-semibold',
        )}
        onClick={onOpen}
      >
        {unread && (
          <span className="absolute -left-3 size-1.5 rounded-full bg-unread">
            <span className="sr-only">{t(locale, 'mail.unread')}</span>
          </span>
        )}
        <span className="flex items-center gap-2 overflow-hidden pr-5">
          <span className="truncate" title={latest.from.email}>
            {latest.from.name || latest.from.email}
          </span>
          {messages.length > 1 && (
            <span
              className="text-xs font-medium text-muted-foreground"
              aria-label={t(locale, 'mail.conversationCount', { count: messages.length })}
            >
              {messages.length}
            </span>
          )}
          {anyReplied && <CornerUpLeft className="size-3.5 shrink-0 text-muted-foreground" />}
        </span>
        <span className="flex min-w-0 items-center gap-2">
          {account && (
            <span className="max-w-24 shrink-0 truncate rounded bg-accent px-1.5 text-xs font-medium text-muted-foreground">
              {account}
            </span>
          )}
          {labels.length > 0 && (
            <span
              className="max-w-24 shrink-0 truncate rounded border px-1.5 text-xs font-medium text-muted-foreground"
              title={labels.join(', ')}
            >
              {labels.join(', ')}
            </span>
          )}
          <span className="truncate" title={subject}>
            {subject}
            {snippet && <span className="font-normal text-muted-foreground"> — {snippet}</span>}
          </span>
        </span>
        <span className="justify-self-center">
          {hasFiles && (
            <Paperclip
              className="size-3.5 text-muted-foreground"
              aria-label={t(locale, 'mail.attachments')}
            />
          )}
        </span>
        <time
          dateTime={latest.date}
          className={cn('text-right text-xs tabular-nums', !unread && 'text-muted-foreground')}
        >
          {timestamp}
        </time>
      </button>
    </div>
  );
}
