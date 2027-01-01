/**
 * RxJS stream for sync events.
 *
 * Subscribes to `GET /api/v1/sync/events` (SSE, bearer auth) and retries
 * with backoff. Role: ASYNC / RECOVERY only — no Zustand writes here.
 */

import {
  Observable,
  Subject,
  retry,
  timer,
  timeout,
  filter,
  fromEvent,
  merge,
  auditTime,
  throttleTime,
  asyncScheduler,
  share,
  switchMap,
  startWith,
} from 'rxjs';

import { apiStream } from '@/lib/api-client';
import type { SyncEvent } from '@/types';

export const syncEventSubject = new Subject<SyncEvent>();

export const syncEvents$: Observable<SyncEvent> = syncEventSubject.asObservable();

const KNOWN_TYPES = new Set<SyncEvent['type']>([
  'sync_started',
  'folder_progress',
  'mail_committed',
  'folder_complete',
  'incremental_complete',
  'sync_error',
  'sync_complete',
]);

export function parseSyncEvent(raw: string): SyncEvent | null {
  try {
    const value = JSON.parse(raw) as { type?: unknown };
    if (typeof value.type !== 'string' || !KNOWN_TYPES.has(value.type as SyncEvent['type'])) {
      return null;
    }
    return value as SyncEvent;
  } catch {
    return null;
  }
}

function framesFromBuffer(buffer: string): { frames: string[]; rest: string } {
  const frames: string[] = [];
  let rest = buffer;
  let idx = rest.indexOf('\n\n');
  while (idx >= 0) {
    frames.push(rest.slice(0, idx));
    rest = rest.slice(idx + 2);
    idx = rest.indexOf('\n\n');
  }
  return { frames, rest };
}

export function dataFromSseFrame(frame: string): string | null {
  const dataLines: string[] = [];
  for (const line of frame.split('\n')) {
    if (line.startsWith('data:')) {
      dataLines.push(line.slice(5).trimStart());
    }
  }
  if (dataLines.length === 0) return null;
  return dataLines.join('\n');
}

// The server sends keepalive comments every 15 seconds. A silent proxy or
// suspended connection can leave read() pending forever without a close.
const SILENCE_MS = 45_000;
const reconnected = new Subject<void>();

export function connectSyncSse(): Observable<SyncEvent> {
  let attempted = false;
  return new Observable<SyncEvent | null>((subscriber) => {
    const ac = new AbortController();
    const reconnect = attempted;
    attempted = true;
    const run = async () => {
      const res = await apiStream('/sync/events', ac.signal);
      if (!res.body) throw new Error('SSE response had no body');
      if (ac.signal.aborted) return;
      const reader = res.body.getReader();
      const decoder = new TextDecoder();
      let buffer = '';
      let first = true;
      while (!ac.signal.aborted) {
        const { done, value } = await reader.read();
        if (ac.signal.aborted) return;
        if (done) throw new Error('Sync stream closed');
        if (first && reconnect) reconnected.next();
        first = false;
        subscriber.next(null); // Heartbeat bytes reset the watchdog, including comments.
        buffer = (buffer + decoder.decode(value, { stream: true })).replace(/\r\n/g, '\n');
        const split = framesFromBuffer(buffer);
        buffer = split.rest;
        for (const frame of split.frames) {
          const data = dataFromSseFrame(frame);
          if (!data) continue;
          const event = parseSyncEvent(data);
          if (event) subscriber.next(event);
        }
      }
    };
    void run().catch((err: unknown) => {
      if (!ac.signal.aborted) subscriber.error(err);
    });
    return () => ac.abort();
  }).pipe(
    timeout(SILENCE_MS),
    retry({
      resetOnSuccess: true,
      delay: (_error: unknown, count: number) => timer(Math.min(1000 * 2 ** (count - 1), 60_000)),
    }),
    filter((event): event is SyncEvent => event !== null),
  );
}

/** Read the server's cached view, never start a provider sync from a browser timer.
 * SSE has no replay. Revalidate on resume and after a quiet minute even if a
 * proxy has swallowed the stream. Filter before coalescing across accounts. */
export function mailRefreshes(accountId?: string, folderId?: string | null) {
  const scoped = syncEvents$.pipe(filter((ev) => !accountId || ev.accountId === accountId));
  const committed = scoped.pipe(
    filter((ev) => ev.type === 'mail_committed' && (!folderId || ev.folderId === folderId)),
    // One early refresh, then at most one every two seconds during a large import.
    throttleTime(2000, asyncScheduler, { leading: true, trailing: true }),
  );
  const finished = scoped.pipe(
    filter((ev) => ev.type === 'sync_complete' || ev.type === 'sync_error'),
  );
  const resume = merge(
    reconnected,
    fromEvent(window, 'online'),
    fromEvent(window, 'focus'),
    fromEvent(document, 'visibilitychange'),
  ).pipe(filter(() => !document.hidden));
  const changes = merge(committed, finished, resume).pipe(share());
  const fallback = changes.pipe(
    startWith(null),
    switchMap(() => timer(60_000, 60_000)),
    filter(() => !document.hidden && navigator.onLine),
  );
  return merge(changes, fallback).pipe(auditTime(300));
}
