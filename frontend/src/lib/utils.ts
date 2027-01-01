/**
 * Shared helpers for the Lyra web client.
 */

import type { SupportedLocale } from '@/types';
import { clsx, type ClassValue } from 'clsx';
import { twMerge } from 'tailwind-merge';

export function cn(...inputs: ClassValue[]) {
  return twMerge(clsx(inputs));
}

const dateStyles = {
  time: { timeStyle: 'short' },
  day: { month: 'short', day: 'numeric' },
  compact: { month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' },
  full: { dateStyle: 'medium', timeStyle: 'short' },
} satisfies Record<string, Intl.DateTimeFormatOptions>;

// Lists can render hundreds of rows. Reuse the formatter for each locale and style.
const dateFormatters = new Map<string, Intl.DateTimeFormat>();

export function formatMailDate(
  value: Date | string,
  locale: SupportedLocale,
  style: keyof typeof dateStyles,
): string {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return '—';
  const key = locale + style;
  let formatter = dateFormatters.get(key);
  if (!formatter) {
    formatter = new Intl.DateTimeFormat(locale === 'zh' ? 'zh-CN' : 'en-US', dateStyles[style]);
    dateFormatters.set(key, formatter);
  }
  return formatter.format(date);
}

const CJK_CHAR = /[\u3400-\u9FFF\uF900-\uFAFF]/g;

export function getInitials(nameOrEmail: string): string {
  // CJK names read best as their first one or two characters; mixing a latin
  // letter with a hanzi ("M帐") looks broken.
  const cjk = nameOrEmail.match(CJK_CHAR);
  if (cjk && cjk.length > 0) return cjk.slice(0, 2).join('');
  const parts = nameOrEmail.split(/[@.\s]+/).filter(Boolean);
  if (parts.length === 0) return '?';
  if (parts.length === 1) return parts[0].charAt(0).toUpperCase();
  return (parts[0].charAt(0) + parts[parts.length - 1].charAt(0)).toUpperCase();
}

const AVATAR_TONE_COUNT = 12;

/**
 * Deterministic avatar tone class (`avatar-tone-N`) for a sender. Muted
 * correspondence pastels — the only decorative color allowed on lists.
 */
export function avatarTone(seed: string): string {
  let h = 0;
  for (let i = 0; i < seed.length; i++) h = (h * 31 + seed.charCodeAt(i)) | 0;
  return `avatar-tone-${Math.abs(h) % AVATAR_TONE_COUNT}`;
}
