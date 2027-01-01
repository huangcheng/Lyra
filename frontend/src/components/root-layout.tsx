import { Outlet } from '@tanstack/react-router';
import { ConfirmDialogHost } from './confirm-dialog-host';
import { useSyncEventSource } from '@/lib/use-sync-event-source';
import { useMailNotifications } from '@/lib/use-mail-notifications';
import { useEventNotifications } from '@/lib/use-event-notifications';
import { useGlobalShortcuts } from '@/lib/use-global-shortcuts';
import { CommandPaletteRoot } from '@/components/command-palette';
import { ShortcutHelp } from '@/components/shortcut-help';
import { AssistantWidget } from '@/components/assistant-widget';

export function RootLayout() {
  useSyncEventSource();
  useMailNotifications();
  useEventNotifications();
  useGlobalShortcuts();
  return (
    <div className="app-root">
      <Outlet />
      <ConfirmDialogHost />
      <CommandPaletteRoot />
      <ShortcutHelp />
      <AssistantWidget />
    </div>
  );
}
