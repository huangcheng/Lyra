/**
 * One message inside the reader's conversation stack.
 *
 * Owns its full-body fetch (list payloads carry no body), remote-content
 * gating, OpenGPG banner, and tracking-pixel advisory. Collapsed cards
 * render a single header row with a snippet; expanding selects the
 * message so the toolbar acts on it. Both states show a hover action
 * panel (trash / reply / reply-all / forward) when handlers are passed.
 */

import { File, Forward, Paperclip, Reply, ReplyAll, Shield, Trash2 } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';

import { OpengpgMessageBanner } from '@/components/mail/opengpg-message-banner';
import { DkimStatus } from '@/components/mail/dkim-status';
import { Avatar, AvatarImage } from '@/components/ui/avatar';
import { Button } from '@/components/ui/button';
import { t } from '@/i18n';
import { api } from '@/lib/api-client';
import { downloadAttachment, formatBytes, resolveInlineImages } from '@/lib/attachments';
import { useAvatar } from '@/lib/avatar';
import { ThinkingOrb } from 'thinking-orbs';
import { MailerChip } from '@/components/mailer-chip';
import { MARK_READ_OPEN_DWELL_MS } from '@/lib/mark-read-policy';
import { markMessageReadOnServer } from '@/lib/mark-message-read';
import { mapApiMessage, type ApiMessage } from '@/lib/mail-api';
import { allowSenderPrivacy } from '@/lib/privacy-api';
import { sanitizeEmailHtmlForFrame } from '@/lib/sanitize-email-html';
import { MailBodyFrame } from '@/components/mail/mail-body-frame';
import { formatMailDate, cn } from '@/lib/utils';
import { useAuthStore } from '@/stores/auth';
import { useMailStore } from '@/stores/mail';
import { useUIStore } from '@/stores/ui';

interface MessageCardProps {
  messageId: string;
  expanded: boolean;
  onToggle: () => void;
  /** Hover-panel actions; all three must be present for the panel to render. */
  onReply?: (all: boolean) => void;
  onForward?: () => void;
  onTrash?: () => void;
}

export function MessageCard({
  messageId,
  expanded,
  onToggle,
  onReply,
  onForward,
  onTrash,
}: MessageCardProps) {
  const locale = useUIStore((s) => s.locale);
  const markReadPolicy = useUIStore((s) => s.markReadPolicy);
  const setSelectedMessage = useUIStore((s) => s.setSelectedMessage);
  const token = useAuthStore((s) => s.token);
  const mail = useMailStore((s) => s.messages[messageId]);
  const upsertMessage = useMailStore((s) => s.upsertMessage);
  const markMessageRead = useMailStore((s) => s.markMessageRead);

  // A one-time permission belongs to this detail fetch, never to a cached list row.
  const [imagePolicy, setImagePolicy] = useState<ApiMessage['remoteImagePolicy']>('block');
  const [allowRemoteContent, setAllowRemoteContent] = useState(false);
  const [bodyLoading, setBodyLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [reloadNonce, setReloadNonce] = useState(0);
  const [attachmentError, setAttachmentError] = useState<string | null>(null);
  const autoMarkedRef = useRef(false);
  const avatarUrl = useAvatar(expanded ? mail?.from.email : undefined);

  // Always fetch the detail payload on expand (mirrors the old reader):
  // only GET /messages/:id sets remoteContentBlocked / opengpg, and list
  // payloads carry no body. Refetch once when remote content is allowed.
  const fetchedWithRemoteRef = useRef(false);
  const fetchedDetailRef = useRef(false);
  useEffect(() => {
    if (!expanded || !token) return;
    if (fetchedDetailRef.current && !(allowRemoteContent && !fetchedWithRemoteRef.current)) return;
    let cancelled = false;
    const load = async () => {
      setLoadError(null);
      setBodyLoading(true);
      try {
        const qs = allowRemoteContent ? '?remote_content=allow' : '';
        const msg = await api<ApiMessage>(`/messages/${messageId}${qs}`);
        if (cancelled) return;
        fetchedDetailRef.current = true;
        if (allowRemoteContent) fetchedWithRemoteRef.current = true;
        setImagePolicy(msg.remoteImagePolicy);
        upsertMessage(mapApiMessage(msg));
      } catch (err: unknown) {
        if (!cancelled) setLoadError(err instanceof Error ? err.message : 'Failed to load message');
      } finally {
        if (!cancelled) setBodyLoading(false);
      }
    };
    void load();
    return () => {
      cancelled = true;
    };
  }, [expanded, messageId, token, upsertMessage, allowRemoteContent, reloadNonce]);

  // on_open mark-read for expanded cards. The selected message is already
  // handled by MailDisplay (both policies), so skip it here.
  const isSelected = useUIStore((s) => s.selectedMessageId === messageId);
  useEffect(() => {
    if (!expanded || isSelected || !mail || mail.isRead || markReadPolicy === 'manual') return;
    if (autoMarkedRef.current) return;
    const timer = window.setTimeout(() => {
      autoMarkedRef.current = true;
      void markMessageReadOnServer(messageId).then((ok) => {
        if (ok) markMessageRead(messageId);
      });
    }, MARK_READ_OPEN_DWELL_MS);
    return () => window.clearTimeout(timer);
  }, [expanded, isSelected, mail, markReadPolicy, messageId, markMessageRead]);

  // Sanitize + resolve cid: before first paint when possible, so we don't
  // mount broken images then remount with blob URLs (layout bounce).
  const bodyHtml = mail?.bodyHtml ?? null;
  const bodyAttachments = mail?.attachments;
  const [resolvedBody, setResolvedBody] = useState<{ html: string; source: string } | null>(null);
  useEffect(() => {
    if (!bodyHtml) return;
    let revoke: (() => void) | null = null;
    let cancelled = false;
    const sanitized = sanitizeEmailHtmlForFrame(bodyHtml);
    void resolveInlineImages(sanitized, bodyAttachments).then((resolved) => {
      if (cancelled) {
        resolved.revoke();
        return;
      }
      revoke = resolved.revoke;
      setResolvedBody({ html: resolved.html, source: bodyHtml });
    });
    return () => {
      cancelled = true;
      if (revoke) revoke();
    };
  }, [bodyHtml, bodyAttachments]);
  const hasInlineCid = Boolean(bodyHtml && /src=["']cid:/i.test(bodyHtml));
  const renderHtml =
    resolvedBody && resolvedBody.source === bodyHtml
      ? resolvedBody.html
      : hasInlineCid
        ? null
        : bodyHtml
          ? sanitizeEmailHtmlForFrame(bodyHtml)
          : null;

  // Tracking-pixel advisory on the rendered body. MailBodyFrame scans the
  // framed document and reports pixel-like images; the advisory resets when
  // the rendered body changes (keyed during render).
  const [pixelAdvisory, setPixelAdvisory] = useState(false);
  const [advisoryFor, setAdvisoryFor] = useState<string | null>(renderHtml);
  if (renderHtml !== advisoryFor) {
    setAdvisoryFor(renderHtml);
    setPixelAdvisory(false);
  }
  const handleTrackingPixel = useCallback(() => setPixelAdvisory(true), []);

  if (!mail) return null;

  const fromLabel = mail.from.name || mail.from.email;
  const recipient = mail.to[0]?.name || mail.to[0]?.email;
  const snippet = (mail.snippet || mail.bodyText || '').replace(/\s+/g, ' ').trim();
  const visibleAttachments = (mail.attachments ?? []).filter((a) => !a.isInline);

  const handleHeaderClick = () => {
    // Expanding a card inside a multi-select stack must not collapse the
    // selection (setSelectedMessage clears it); single-select re-points the
    // reader to the clicked message as before.
    if (useUIStore.getState().selectedConversationKeys.length === 0) {
      setSelectedMessage(messageId);
    }
    onToggle();
  };

  // Apple Mail-style hover actions: trash / reply / reply-all / forward on
  // this message. Revealed on card hover or keyboard focus within the card.
  const hoverPanel =
    onReply && onForward && onTrash ? (
      <div
        role="toolbar"
        aria-label={t(locale, 'mail.messageActions')}
        className="flex items-center gap-1 rounded-lg bg-background/95 p-1 opacity-0 ring-1 ring-border/60 transition-opacity duration-100 pointer-events-none focus-within:pointer-events-auto focus-within:opacity-100 group-hover:pointer-events-auto group-hover:opacity-100"
        onClick={(e) => e.stopPropagation()}
      >
        {(
          [
            { icon: Trash2, label: t(locale, 'mail.moveToTrash'), action: onTrash },
            { icon: Reply, label: t(locale, 'mail.reply'), action: () => onReply(false) },
            { icon: ReplyAll, label: t(locale, 'mail.replyAll'), action: () => onReply(true) },
            { icon: Forward, label: t(locale, 'mail.forward'), action: onForward },
          ] as const
        ).map(({ icon: Icon, label, action }) => (
          <button
            key={label}
            type="button"
            title={label}
            aria-label={label}
            onClick={action}
            className="focus-ring flex size-8 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          >
            <Icon className="size-4" />
          </button>
        ))}
      </div>
    ) : null;

  if (!expanded) {
    return (
      <div className="group relative">
        <button
          type="button"
          onClick={handleHeaderClick}
          className="focus-ring flex w-full items-center gap-3 rounded-lg border border-border bg-muted/60 px-3 py-2.5 text-left text-sm transition-colors hover:bg-accent/50"
        >
          {!mail.isRead && <span className="sr-only">{t(locale, 'mail.unread')}</span>}
          <span className="flex w-2.5 shrink-0 justify-center">
            {!mail.isRead ? <span className="size-1.5 rounded-full bg-unread" aria-hidden /> : null}
          </span>
          <span className={cn('max-w-[35%] truncate', !mail.isRead && 'font-semibold')}>
            {fromLabel}
          </span>
          <span className="min-w-0 flex-1 truncate text-muted-foreground">{snippet}</span>
          <span className="shrink-0 text-[11px] tabular-nums text-muted-foreground">
            {formatMailDate(mail.date, locale, 'compact')}
          </span>
        </button>
        {hoverPanel ? (
          <div className="absolute top-1/2 right-2 -translate-y-1/2">{hoverPanel}</div>
        ) : null}
      </div>
    );
  }

  const showRemoteBanner = Boolean(mail.remoteContentBlocked) && !allowRemoteContent;

  return (
    <article className="group relative min-w-0 [overflow-wrap:anywhere]">
      {hoverPanel ? <div className="absolute top-0 right-0 z-10">{hoverPanel}</div> : null}
      <button
        type="button"
        onClick={handleHeaderClick}
        className="focus-ring mb-5 flex w-full items-start gap-3 border-b pb-5 text-left text-sm focus-visible:ring-inset"
      >
        {avatarUrl && (
          <Avatar className="size-10 shrink-0 rounded empty:hidden">
            <AvatarImage src={avatarUrl} alt="" />
          </Avatar>
        )}
        <div className="grid min-w-0 flex-1 gap-0.5">
          <div className="truncate text-[14px] font-semibold" title={mail.from.email}>
            {!mail.isRead ? (
              <span className="mr-1.5 inline-block size-1.5 rounded-full bg-unread align-middle">
                <span className="sr-only">{t(locale, 'mail.unread')}</span>
              </span>
            ) : null}
            {fromLabel}
            {mail.from.name && mail.from.email && (
              <span
                className="ml-2 hidden text-[13px] font-normal text-muted-foreground @min-[460px]/reader:inline"
                title={mail.from.email}
              >
                {mail.from.email}
              </span>
            )}
          </div>
          {mail.from.name && mail.from.email && (
            <div className="truncate text-[13px] text-muted-foreground @min-[460px]/reader:hidden">
              {mail.from.email}
            </div>
          )}
          {recipient && (
            <div className="truncate text-[13px] text-muted-foreground">
              <span className="font-medium">{t(locale, 'mail.to')}:</span> {recipient}
            </div>
          )}
        </div>
        {mail.date ? (
          <div
            className="max-w-[38%] text-right text-xs leading-5 text-muted-foreground"
            title={formatMailDate(mail.date, locale, 'full')}
          >
            <span className="hidden @min-[500px]/reader:inline">
              {formatMailDate(mail.date, locale, 'full')}
            </span>
            <span className="@min-[500px]/reader:hidden">
              {formatMailDate(mail.date, locale, 'compact')}
            </span>
          </div>
        ) : null}
      </button>
      {mail.opengpg ? (
        <OpengpgMessageBanner
          locale={locale}
          status={mail.opengpg}
          onUnlocked={() => setReloadNonce((n) => n + 1)}
        />
      ) : null}
      {showRemoteBanner ? (
        <div className="pb-3">
          <div className="flex flex-wrap items-center gap-2 rounded-lg border border-border px-3.5 py-2.5 text-[12.5px] text-muted-foreground">
            <Shield className="size-3.5 shrink-0" aria-hidden />
            <span className="min-w-36 flex-1">{t(locale, 'mail.remoteContentHidden')}</span>
            <button
              type="button"
              className="focus-ring shrink-0 rounded-md font-medium text-foreground underline underline-offset-2 hover:text-foreground/80"
              onClick={() => setAllowRemoteContent(true)}
            >
              {t(locale, 'mail.showRemoteContent')}
            </button>
            <button
              type="button"
              className="focus-ring shrink-0 rounded-md font-medium text-foreground underline underline-offset-2 hover:text-foreground/80"
              onClick={() => {
                void allowSenderPrivacy(mail.from.email)
                  .then(() => setAllowRemoteContent(true))
                  .catch(() => {});
              }}
            >
              {t(locale, 'mail.alwaysShowFromSender')}
            </button>
          </div>
        </div>
      ) : null}
      {pixelAdvisory && !showRemoteBanner ? (
        <div className="pb-3">
          <div
            className="flex items-center gap-2 rounded-lg border border-border/80 bg-muted/40 px-3.5 py-2 text-[12px] text-muted-foreground"
            role="status"
          >
            <Shield className="size-3.5 shrink-0 opacity-70" aria-hidden />
            <span className="min-w-0 flex-1">{t(locale, 'mail.trackingPixelHint')}</span>
          </div>
        </div>
      ) : null}
      {mail.dkim || mail.mailer ? (
        <div className="flex flex-wrap items-center gap-2 pb-3">
          {mail.dkim ? <DkimStatus dkim={mail.dkim} locale={locale} /> : null}
          <MailerChip mailer={mail.mailer} locale={locale} />
        </div>
      ) : null}
      <div className="pt-1 pb-2 text-[15px] leading-[1.7]">
        {loadError ? (
          <div className="flex flex-col items-start gap-3">
            <p className="whitespace-pre-wrap text-destructive">{loadError}</p>
            <Button variant="outline" size="sm" onClick={() => setReloadNonce((n) => n + 1)}>
              {t(locale, 'common.retry')}
            </Button>
          </div>
        ) : bodyLoading && !mail.bodyHtml && !mail.bodyText ? (
          <div className="flex items-center justify-center py-8" aria-hidden>
            <ThinkingOrb state="searching" size={64} />
          </div>
        ) : mail.bodyHtml && !renderHtml ? (
          <div className="flex items-center justify-center py-8" aria-hidden>
            <ThinkingOrb state="composing" size={64} />
          </div>
        ) : renderHtml ? (
          // Sanitized via sanitizeEmailHtmlForFrame (class/style kept — the
          // sandboxed frame isolates them); cid: images already resolved.
          <MailBodyFrame
            policy={imagePolicy}
            html={renderHtml}
            onTrackingPixel={handleTrackingPixel}
          />
        ) : mail.bodyText ? (
          <div className="whitespace-pre-wrap max-w-[80ch] text-[15px] leading-[1.6]">
            {mail.bodyText}
          </div>
        ) : (
          <div className="flex flex-col items-start gap-3 text-muted-foreground">
            <p>{t(locale, 'mail.bodyUnavailable')}</p>
            <Button variant="outline" size="sm" onClick={() => setReloadNonce((n) => n + 1)}>
              {t(locale, 'common.retry')}
            </Button>
          </div>
        )}
        {visibleAttachments.length > 0 ? (
          <div className="mt-4 space-y-1.5">
            <div className="flex items-center gap-1.5 text-[11px] font-medium uppercase tracking-wide text-muted-foreground">
              <Paperclip className="size-3" aria-hidden />
              {t(locale, 'mail.attachments')}
            </div>
            <ul className="flex flex-wrap gap-1.5">
              {visibleAttachments.map((att) => (
                <li key={att.id}>
                  <button
                    type="button"
                    title={att.filename}
                    onClick={() =>
                      void downloadAttachment(att).catch(() =>
                        setAttachmentError(t(locale, 'mail.attachmentDownloadError')),
                      )
                    }
                    className="focus-ring flex max-w-xs items-center gap-2 rounded-md border border-border bg-muted/40 px-2.5 py-1.5 text-left text-xs transition-colors hover:bg-accent"
                  >
                    <File className="size-3.5 shrink-0 text-muted-foreground" aria-hidden />
                    <span className="min-w-0">
                      <span className="block truncate font-medium">
                        {att.filename || t(locale, 'mail.attachmentUnnamed')}
                      </span>
                      {att.sizeBytes != null ? (
                        <span className="block text-muted-foreground">
                          {formatBytes(att.sizeBytes)}
                        </span>
                      ) : null}
                    </span>
                  </button>
                </li>
              ))}
            </ul>
            {attachmentError ? <p className="text-xs text-destructive">{attachmentError}</p> : null}
          </div>
        ) : null}
      </div>
    </article>
  );
}
