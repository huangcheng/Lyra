import type { LucideIcon } from 'lucide-react';

export function EmptyState({
  icon: Icon,
  title,
  hint,
  quiet = false,
}: {
  icon?: LucideIcon;
  title: string;
  hint?: string;
  quiet?: boolean;
}) {
  return (
    <div className="rise-in flex h-full min-h-[200px] flex-col items-center justify-center gap-2 p-8 text-center">
      {Icon && (
        <Icon aria-hidden className="mb-2 size-7 text-muted-foreground" strokeWidth={1.35} />
      )}
      <p
        className={
          quiet
            ? 'text-[15px] font-medium text-muted-foreground'
            : 'font-display text-lg font-semibold tracking-tight'
        }
      >
        {title}
      </p>
      {hint ? <p className="max-w-xs text-sm text-muted-foreground">{hint}</p> : null}
    </div>
  );
}
