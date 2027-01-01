import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Subscription } from 'rxjs';
import { apiStream } from '@/lib/api-client';
import { connectSyncSse, mailRefreshes, syncEventSubject } from './sync-events';

vi.mock('@/lib/api-client', () => ({ apiStream: vi.fn() }));

describe('mail refresh and stream recovery', () => {
  let subscriptions: Subscription;
  beforeEach(() => {
    subscriptions = new Subscription();
    vi.useFakeTimers();
    vi.mocked(apiStream).mockReset();
  });
  afterEach(() => {
    subscriptions.unsubscribe();
    vi.restoreAllMocks();
    vi.useRealTimers();
  });

  it('refreshes early for committed batches and coalesces events for the selected view', async () => {
    const refresh = vi.fn();
    subscriptions.add(mailRefreshes('a', 'inbox').subscribe(refresh));
    syncEventSubject.next({ type: 'sync_started', accountId: 'a' });
    syncEventSubject.next({ type: 'mail_committed', accountId: 'a', folderId: 'sent' });
    syncEventSubject.next({ type: 'sync_complete', accountId: 'b' });
    await vi.advanceTimersByTimeAsync(500);
    expect(refresh).not.toHaveBeenCalled();
    for (let i = 0; i < 4; i++) {
      syncEventSubject.next({ type: 'mail_committed', accountId: 'a', folderId: 'inbox' });
    }
    await vi.advanceTimersByTimeAsync(500);
    expect(refresh).toHaveBeenCalledTimes(1);
    syncEventSubject.next({ type: 'sync_error', accountId: 'a', error: 'failed' });
    await vi.advanceTimersByTimeAsync(500);
    expect(refresh).toHaveBeenCalledTimes(2);
  });

  it('catches up after tab resume and while the visible stream is quiet', async () => {
    const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
    const refresh = vi.fn();
    subscriptions.add(mailRefreshes().subscribe(refresh));
    await vi.advanceTimersByTimeAsync(60_500);
    expect(refresh).not.toHaveBeenCalled();
    hidden.mockReturnValue(false);
    document.dispatchEvent(new Event('visibilitychange'));
    window.dispatchEvent(new Event('online'));
    await vi.advanceTimersByTimeAsync(500);
    expect(refresh).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(refresh).toHaveBeenCalledTimes(2);
  });

  it('reopens a silent connection, ignores heartbeats and reads split CRLF frames', async () => {
    const signals: AbortSignal[] = [];
    let controller: ReadableStreamDefaultController<Uint8Array>;
    vi.mocked(apiStream).mockImplementation(async (_url, signal) => {
      signals.push(signal!);
      const body = new ReadableStream<Uint8Array>({
        start(c) {
          controller = c;
        },
      });
      return { body } as Response;
    });
    const refresh = vi.fn();
    const receive = vi.fn();
    subscriptions.add(mailRefreshes().subscribe(refresh));
    subscriptions.add(connectSyncSse().subscribe(receive));
    const write = (text: string) => controller.enqueue(new TextEncoder().encode(text));
    await vi.advanceTimersByTimeAsync(30_000);
    write(': keep-alive\n\n');
    await vi.advanceTimersByTimeAsync(30_000);
    expect(signals).toHaveLength(1);
    expect(receive).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(16_100);
    expect(signals[0].aborted).toBe(true);
    expect(signals).toHaveLength(2);
    refresh.mockClear();
    write(': keep-alive\n\n');
    await vi.advanceTimersByTimeAsync(500);
    expect(refresh).toHaveBeenCalledTimes(1);
    const event = { type: 'mail_committed', accountId: 'a', folderId: 'f' };
    write('data: ' + JSON.stringify(event) + '\r');
    write('\n\r\n');
    await vi.advanceTimersByTimeAsync(1);
    expect(receive).toHaveBeenCalledWith(event);
    controller!.close();
    await vi.advanceTimersByTimeAsync(1100);
    expect(signals).toHaveLength(3);
    subscriptions.unsubscribe();
    expect(signals[2].aborted).toBe(true);
  });
});
