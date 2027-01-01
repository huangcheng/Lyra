import { Link } from '@tanstack/react-router';
import { ArrowLeft, type LucideIcon } from 'lucide-react';
import { LyraWordmark } from '@/components/lyra-wordmark';
import { cn } from '@/lib/utils';
import { t } from '@/i18n';
import { useUIStore } from '@/stores/ui';

export type SlimNavItem = {
  key: string;
  label: string;
  icon: LucideIcon;
  active?: boolean;
  onClick?: () => void;
};

/** Logo + back-to-mail link — the shared top of every standalone page's
 * left panel. Lets subsystem pages (Calendar, Contacts) put their own
 * source lists directly under it instead of carrying a separate nav rail. */
export function SlimPanelHeader() {
  const locale = useUIStore((s) => s.locale);
  return (
    <>
      <div className="flex items-center gap-2.5 px-2.5 pb-3 pt-1">
        <LyraWordmark />
      </div>
      <Link
        to="/"
        className="mb-1 flex items-center gap-2 rounded px-2.5 py-2 text-[13px] text-muted-foreground hover:bg-accent"
      >
        <ArrowLeft size={16} /> {t(locale, 'nav.mail')}
      </Link>
    </>
  );
}

export function SlimPageNav({ section, items }: { section: string; items: SlimNavItem[] }) {
  return (
    <aside className="flex w-[232px] shrink-0 flex-col gap-1 border-r bg-sidebar px-3 py-3">
      <SlimPanelHeader />
      <div className="px-2.5 pb-1 pt-0.5 text-[11px] font-semibold uppercase tracking-[0.8px] text-muted-foreground">
        {section}
      </div>
      {items.map((item) => (
        <button
          key={item.key}
          onClick={item.onClick}
          className={cn(
            'focus-ring flex items-center gap-2 rounded px-2.5 py-2 text-left text-[13px]',
            item.active
              ? 'bg-sidebar-accent font-semibold text-sidebar-accent-foreground'
              : 'text-foreground hover:bg-accent',
          )}
        >
          <item.icon
            size={16}
            className={item.active ? 'text-sidebar-accent-foreground' : 'text-muted-foreground'}
          />
          {item.label}
        </button>
      ))}
    </aside>
  );
}
