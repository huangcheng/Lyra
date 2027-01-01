import { Link } from '@tanstack/react-router';
import { BarChart3, CalendarDays, Settings, Users, Mail } from 'lucide-react';
import { ThemeToggle } from '@/components/theme-toggle';
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip';
import { t } from '@/i18n';
import { cn } from '@/lib/utils';
import { useUIStore } from '@/stores/ui';

const destinations = [
  { to: '/calendar', icon: CalendarDays, key: 'nav.calendar' },
  { to: '/contacts', icon: Users, key: 'nav.contacts' },
  { to: '/dashboard', icon: BarChart3, key: 'nav.dashboard' },
  { to: '/settings', icon: Settings, key: 'nav.settings' },
] as const;

export function AppLinks({ collapsed, header = false }: { collapsed: boolean; header?: boolean }) {
  const locale = useUIStore((s) => s.locale);
  if (header && !collapsed)
    return (
      <nav className="flex h-full items-stretch gap-1 text-sm font-medium">
        <span
          aria-current="page"
          className="flex items-center gap-2 border-b-2 border-primary px-3 text-primary"
        >
          <Mail className="size-[17px]" />
          {t(locale, 'nav.mail')}
        </span>
        {destinations.slice(0, 2).map(({ to, icon: Icon, key }) => (
          <Link
            key={to}
            to={to}
            className="focus-ring flex items-center gap-2 border-b-2 border-transparent px-3 text-muted-foreground hover:bg-muted hover:text-foreground"
          >
            <Icon className="size-[17px]" />
            {t(locale, key)}
          </Link>
        ))}
      </nav>
    );
  return (
    <nav
      className={cn(
        header ? 'flex items-center gap-1' : 'mx-3 mt-auto flex flex-col border-t pt-2 pb-2',
        !header && collapsed && 'mx-1 items-center',
      )}
    >
      {(header ? destinations.slice(2) : destinations).map(({ to, icon: Icon, key }) => {
        const label = t(locale, key);
        const link = (
          <Link
            key={to}
            to={to}
            aria-label={label}
            className={cn(
              'focus-ring flex h-9 items-center gap-3 rounded px-2.5 text-[13px] hover:bg-accent max-lg:h-11',
              collapsed && 'size-9 justify-center p-0',
            )}
          >
            <Icon className="size-4 text-muted-foreground" strokeWidth={1.6} />
            {!collapsed && label}
          </Link>
        );
        if (collapsed)
          return (
            <Tooltip key={to}>
              <TooltipTrigger asChild>{link}</TooltipTrigger>
              <TooltipContent side={header ? 'bottom' : 'right'}>{label}</TooltipContent>
            </Tooltip>
          );
        return to === '/settings' ? (
          <div key={to} className="flex items-center [&>a]:flex-1">
            {link}
            <ThemeToggle isCollapsed />
          </div>
        ) : (
          link
        );
      })}
      {collapsed && <ThemeToggle isCollapsed />}
    </nav>
  );
}
