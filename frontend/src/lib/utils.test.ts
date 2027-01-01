import { describe, expect, it } from 'vitest';
import { formatMailDate } from './utils';

describe('formatMailDate', () => {
  it('uses the reader language for the date and snooze clock', () => {
    const localTime = new Date(2026, 8, 20, 15, 4);
    expect(formatMailDate(localTime, 'en', 'day')).toBe('Sep 20');
    expect(formatMailDate(localTime, 'zh', 'day')).toContain('9月20日');
    expect(formatMailDate(localTime, 'en', 'compact')).toContain('Sep');
    expect(formatMailDate(localTime, 'zh', 'compact')).toContain('9月');
    expect(formatMailDate(localTime, 'zh', 'time')).toContain('15:04');
    expect(formatMailDate(localTime, 'en', 'time')).toContain('PM');
  });
  it('renders malformed timestamps without crashing the reader', () => {
    expect(formatMailDate('invalid', 'en', 'full')).toBe('—');
  });
});
