/**
 * Resizable mail shell with one shared sidebar.
 * Unified inbox is the default account; per-account folders still work.
 */

import { useEffect, useMemo, useState } from 'react';
import { Menu, PenSquare, Search, X, PanelRight } from 'lucide-react';
import { useDefaultLayout } from 'react-resizable-panels';

import { AccountSwitcher } from '@/components/mail/account-switcher';
import { AppLinks } from '@/components/mail/app-links';
import { LyraWordmark } from '@/components/lyra-wordmark';

import { MailDisplay } from '@/components/mail/mail-display';
import { MailDndProvider } from '@/components/mail/mail-dnd';
import { MailList } from '@/components/mail/mail-list';
import { SidebarFolders } from '@/components/mail/sidebar-folders';
import { SyncAllButton } from '@/components/mail/sync-all-button';
import { SyncStatusPopover } from '@/components/mail/sync-status-popover';
import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogTitle,
  DialogTrigger,
} from '@/components/ui/dialog';
import { Input } from '@/components/ui/input';
import { ResizableHandle, ResizablePanel, ResizablePanelGroup } from '@/components/ui/resizable';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs';
import { TooltipProvider } from '@/components/ui/tooltip';
import { t } from '@/i18n';
import { ALL_ACCOUNTS } from '@/lib/mail-api';
import { useMailData } from '@/lib/use-mail-data';
import { useMediaQuery } from '@/lib/use-media-query';
import { useSyncingAccounts } from '@/lib/use-syncing-accounts';
import { ThinkingOrb } from 'thinking-orbs';
import { cn } from '@/lib/utils';
import { useMailStore } from '@/stores/mail';
import { useUIStore } from '@/stores/ui';

/** Green sync dot; thinking-orb constellation while any account is syncing. */
function SyncStatusDot() {
  const locale = useUIStore((s) => s.locale);
  const syncing = useSyncingAccounts().size > 0;

  if (syncing) {
    return (
      <ThinkingOrb
        state="connecting"
        size={20}
        aria-label={t(locale, 'sync.syncing')}
        className="ml-1 size-3.5"
      />
    );
  }
  return (
    <span
      className="size-1.5 rounded-full bg-ok"
      role="status"
      aria-label={t(locale, 'sync.syncComplete')}
    />
  );
}

/** Localized title for the current folder selection. */
function useFolderTitle(): string {
  const locale = useUIStore((s) => s.locale);
  const selectedFolderId = useUIStore((s) => s.selectedFolderId);
  const selectedFolderRole = useUIStore((s) => s.selectedFolderRole);
  if (selectedFolderRole) {
    if (selectedFolderRole === 'starred') return t(locale, 'nav.starred');
    if (
      selectedFolderRole === 'inbox' ||
      selectedFolderRole === 'drafts' ||
      selectedFolderRole === 'sent'
    ) {
      return t(locale, `mail.folder.${selectedFolderRole}`);
    }
    return t(locale, `nav.${selectedFolderRole}`);
  }
  if (selectedFolderId) {
    const folder = useMailStore.getState().folders[selectedFolderId];
    if (folder?.role) return t(locale, `nav.${folder.role}`);
    return folder?.name ?? t(locale, 'nav.inbox');
  }
  return t(locale, 'nav.inbox');
}

/** Account switcher + folder tree + footer. Shared by desktop panel and mobile drawer. */
function NavContent({ isCollapsed, onDismiss }: { isCollapsed: boolean; onDismiss?: () => void }) {
  const locale = useUIStore((s) => s.locale);
  const openCompose = useUIStore((s) => s.openCompose);
  return (
    <div className="flex h-full min-w-0 flex-1 flex-col bg-sidebar">
      {onDismiss && (
        <div className="flex h-16 shrink-0 items-center gap-1 pl-5 pr-14">
          <LyraWordmark />
          <div className="ml-auto flex text-muted-foreground">
            <SyncAllButton />
            <SyncStatusPopover />
          </div>
        </div>
      )}
      <Button
        variant="outline"
        className={cn(
          'h-10 justify-start gap-3 rounded-md border-input bg-background text-sm font-semibold text-primary shadow-xs hover:bg-sidebar-accent hover:text-primary dark:bg-background max-lg:h-11 lg:mt-4',
          isCollapsed ? 'mx-auto size-9 justify-center p-0' : 'mx-3 px-3',
        )}
        onClick={() => {
          onDismiss?.();
          openCompose();
        }}
        aria-label={t(locale, 'mail.compose')}
      >
        <PenSquare className="size-[17px]" />
        {!isCollapsed && (
          <>
            {t(locale, 'mail.compose')}
            <kbd
              aria-hidden
              className="ml-auto hidden font-mono text-xs font-normal text-muted-foreground lg:inline"
            >
              C
            </kbd>
          </>
        )}
      </Button>
      <div className="scrollbar-hover mt-2 flex min-h-0 flex-1 flex-col overflow-x-hidden overflow-y-auto">
        <SidebarFolders isCollapsed={isCollapsed} />
        {onDismiss && <AppLinks collapsed={isCollapsed} />}
      </div>
      <div className="flex items-center justify-center gap-1 border-t p-2">
        <div className="min-w-0 flex-1">
          <AccountSwitcher isCollapsed={isCollapsed} />
        </div>
        {!isCollapsed && (
          <span className="mr-3">
            <SyncStatusDot />
          </span>
        )}
      </div>
    </div>
  );
}

function MailSearch() {
  const locale = useUIStore((s) => s.locale);
  const searchQuery = useUIStore((s) => s.searchQuery);
  const setSearchQuery = useUIStore((s) => s.setSearchQuery);
  const setSelectedMessage = useUIStore((s) => s.setSelectedMessage);
  return (
    <div role="search" className="relative min-w-0 flex-1 lg:max-w-[640px]">
      <Search className="pointer-events-none absolute left-3 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" />
      <Input
        placeholder={t(locale, 'mail.searchPlaceholder')}
        aria-label={t(locale, 'mail.searchPlaceholder')}
        type="search"
        className="h-10 border-transparent bg-muted pl-9 pr-8 shadow-none focus-visible:border-primary focus-visible:bg-background focus-visible:ring-2 lg:h-9"
        value={searchQuery}
        onChange={(e) => {
          setSelectedMessage(null);
          setSearchQuery(e.target.value);
        }}
      />
    </div>
  );
}

function ListPane({
  mobile = false,
  wide = false,
  toggleReader,
}: {
  mobile?: boolean;
  wide?: boolean;
  toggleReader?: () => void;
}) {
  const locale = useUIStore((s) => s.locale);
  const layoutLabel = t(locale, wide ? 'mail.showReader' : 'mail.hideReader');
  const listTab = useUIStore((s) => s.listTab);
  const setListTab = useUIStore((s) => s.setListTab);
  const openCompose = useUIStore((s) => s.openCompose);
  const folderTitle = useFolderTitle();
  return (
    <Tabs
      defaultValue="all"
      value={listTab}
      onValueChange={(value) => setListTab(value as 'all' | 'unread')}
      className="flex h-full flex-col gap-0"
    >
      <div className="flex h-14 shrink-0 items-center gap-1 border-b px-1 sm:px-4 max-lg:border-b-0">
        {mobile ? (
          <DialogTrigger asChild>
            <Button
              variant="ghost"
              size="icon"
              className="size-11 shrink-0"
              aria-label={t(locale, 'nav.folders')}
            >
              <Menu className="h-4 w-4" />
            </Button>
          </DialogTrigger>
        ) : null}
        <h1 className="min-w-0 truncate font-display text-xl font-semibold tracking-tight">
          {folderTitle}
        </h1>
        <TabsList className="ml-auto h-full shrink-0 gap-4 rounded-none bg-transparent p-0">
          {(['all', 'unread'] as const).map((tab) => (
            <TabsTrigger
              key={tab}
              value={tab}
              className="h-full flex-none rounded-none border-0 border-b-2 px-0 text-[13px] text-muted-foreground data-[state=active]:border-primary data-[state=active]:bg-transparent data-[state=active]:text-primary data-[state=active]:shadow-none dark:data-[state=active]:border-primary dark:data-[state=active]:bg-transparent"
            >
              {t(locale, tab === 'all' ? 'mail.allMail' : 'mail.unread')}
            </TabsTrigger>
          ))}
        </TabsList>
        {toggleReader && (
          <>
            <span className="mx-1.5 h-4 w-px bg-border" />
            <Button
              variant="ghost"
              size="icon"
              className="size-8 shrink-0 text-muted-foreground"
              onClick={toggleReader}
              title={layoutLabel}
              aria-label={layoutLabel}
            >
              <PanelRight className={cn(!wide && 'text-primary')} />
            </Button>
          </>
        )}
        {mobile ? (
          <Button
            variant="ghost"
            size="icon"
            className="size-11 shrink-0"
            onClick={() => openCompose()}
            aria-label={t(locale, 'mail.compose')}
          >
            <PenSquare className="h-4 w-4" />
          </Button>
        ) : null}
      </div>
      {mobile && (
        <div className="px-4 pb-2">
          <MailSearch />
        </div>
      )}
      <TabsContent value="all" className="m-0 min-h-0 flex-1">
        <MailList wide={wide} />
      </TabsContent>
      <TabsContent value="unread" className="m-0 min-h-0 flex-1">
        <MailList wide={wide} />
      </TabsContent>
    </Tabs>
  );
}

export function Mail() {
  const locale = useUIStore((s) => s.locale);
  const selectedAccountId = useUIStore((s) => s.selectedAccountId);
  const selectedFolderId = useUIStore((s) => s.selectedFolderId);
  const selectedMessageId = useUIStore((s) => s.selectedMessageId);
  const selectedFolderRole = useUIStore((s) => s.selectedFolderRole);
  const setSelectedFolder = useUIStore((s) => s.setSelectedFolder);
  const folders = useMailStore((s) => s.folders);
  const getFoldersForAccount = useMailStore((s) => s.getFoldersForAccount);
  const accountFolders = useMemo(
    () =>
      selectedAccountId === ALL_ACCOUNTS ? [] : getFoldersForAccount(selectedAccountId, folders),
    [folders, getFoldersForAccount, selectedAccountId],
  );

  useMailData();

  useEffect(() => {
    if (selectedAccountId === ALL_ACCOUNTS) return;
    if (selectedFolderId) return;
    const inbox = accountFolders.find((f) => f.role === 'inbox') ?? accountFolders[0];
    if (inbox) setSelectedFolder(inbox.id);
  }, [selectedAccountId, selectedFolderId, accountFolders, setSelectedFolder]);

  const [isCollapsed, setIsCollapsed] = useState(false);
  const isMobile = useMediaQuery('(max-width: 1023px)');
  const [drawerOpen, setDrawerOpen] = useState(false);

  // Close the drawer once the user has picked an account or folder
  // (adjusted during render, not in an effect).
  const drawerSelectionKey = `${selectedAccountId}|${selectedFolderId}|${selectedFolderRole}`;
  const [drawerClosedFor, setDrawerClosedFor] = useState(drawerSelectionKey);
  if (drawerSelectionKey !== drawerClosedFor) {
    setDrawerClosedFor(drawerSelectionKey);
    setDrawerOpen(false);
  }

  const [split, setSplit] = useState(() => {
    try {
      return localStorage.getItem('lyra.readingPane') === 'right';
    } catch {
      return false;
    }
  });
  const toggleReader = () => {
    useUIStore.getState().setSelectedMessage(null);
    setSplit(!split);
    try {
      localStorage.setItem('lyra.readingPane', split ? 'off' : 'right');
    } catch {
      /* Use the current session if persistence is unavailable. */
    }
  };
  const splitLayout = useDefaultLayout({ id: 'lyra-mail', panelIds: ['nav', 'list', 'view'] });
  const wideLayout = useDefaultLayout({ id: 'lyra-mail-wide', panelIds: ['nav', 'list'] });
  const { defaultLayout, onLayoutChanged } = split ? splitLayout : wideLayout;

  if (isMobile) {
    return (
      <TooltipProvider delayDuration={0}>
        <MailDndProvider>
          <Dialog open={drawerOpen} onOpenChange={setDrawerOpen}>
            <div className="relative flex h-full flex-col bg-background">
              {/* ListPane stays mounted (hidden) while reading so a
                server-restored selection still loads its view — and going
                back keeps the list scroll. */}
              <div className={selectedMessageId ? 'absolute inset-0 hidden' : 'h-full'}>
                <ListPane mobile />
              </div>
              {selectedMessageId ? <MailDisplay /> : null}
            </div>
            <DialogContent
              showCloseButton={false}
              aria-describedby={undefined}
              className="left-0 top-0 flex h-dvh w-80 max-w-[92vw] translate-x-0 translate-y-0 gap-0 rounded-none border-0 p-0 sm:max-w-80"
            >
              <DialogTitle className="sr-only">{t(locale, 'nav.folders')}</DialogTitle>
              <DialogClose asChild>
                <Button
                  variant="ghost"
                  size="icon"
                  className="absolute right-2 top-3.5"
                  aria-label={t(locale, 'mail.close')}
                >
                  <X />
                </Button>
              </DialogClose>
              <NavContent isCollapsed={false} onDismiss={() => setDrawerOpen(false)} />
            </DialogContent>
          </Dialog>
        </MailDndProvider>
      </TooltipProvider>
    );
  }

  return (
    <TooltipProvider delayDuration={0}>
      <MailDndProvider>
        <div className="flex h-full flex-col bg-background">
          <header className="flex h-[60px] shrink-0 items-center gap-6 border-b px-5">
            <LyraWordmark />
            <AppLinks header collapsed={false} />
            <MailSearch />
            <div className="ml-auto flex items-center gap-1 text-muted-foreground">
              <SyncAllButton />
              <SyncStatusPopover />
              <div className="mx-2 h-5 w-px bg-border" />
              <AppLinks header collapsed />
            </div>
          </header>
          <ResizablePanelGroup
            key={split ? 'split' : 'wide'}
            orientation="horizontal"
            defaultLayout={
              defaultLayout ?? (split ? { nav: 17, list: 29, view: 54 } : { nav: 17, list: 83 })
            }
            onLayoutChanged={onLayoutChanged}
            className="h-full flex-1 items-stretch"
          >
            <ResizablePanel
              id="nav"
              defaultSize="17%"
              collapsedSize={48}
              collapsible
              minSize={200}
              maxSize={264}
              onResize={(size) => {
                setIsCollapsed(size.inPixels <= 56);
              }}
              className={cn(
                isCollapsed && 'min-w-[50px] transition-[min-width] duration-200 ease-out-quart',
              )}
            >
              <NavContent isCollapsed={isCollapsed} />
            </ResizablePanel>
            <ResizableHandle withHandle />
            <ResizablePanel
              id="list"
              defaultSize={split ? '29%' : '83%'}
              minSize={306}
              className="bg-background"
            >
              <div className={cn('h-full', !split && selectedMessageId && 'hidden')}>
                <ListPane wide={!split} toggleReader={toggleReader} />
              </div>
              {!split && selectedMessageId && <MailDisplay fullWidth />}
            </ResizablePanel>
            {split && (
              <>
                <ResizableHandle withHandle />
                <ResizablePanel id="view" defaultSize="54%" minSize="30%">
                  <MailDisplay />
                </ResizablePanel>
              </>
            )}
          </ResizablePanelGroup>
        </div>
      </MailDndProvider>
    </TooltipProvider>
  );
}
