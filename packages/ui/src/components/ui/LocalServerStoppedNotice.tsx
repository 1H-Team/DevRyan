import React from 'react';

import { toast } from '@/components/ui';
import { isDesktopLocalOriginActive } from '@/lib/desktop';
import { useI18n } from '@/lib/i18n';
import { useConfigStore } from '@/stores/useConfigStore';
import { createLocalServerWatch, probeLocalServer } from '@/sync/local-server-watch';

const TOAST_ID = 'devryan-local-server-stopped';

/**
 * Says that the local server has stopped instead of leaving the user waiting
 * for a reconnection. It stays until the connection is back.
 */
export const LocalServerStoppedNotice: React.FC = () => {
  const { t } = useI18n();
  const stopped = useConfigStore((state) => state.localServerStopped);

  React.useEffect(() => {
    const watch = createLocalServerWatch({
      isLocal: isDesktopLocalOriginActive,
      probe: () => probeLocalServer(),
      onChange: (localServerStopped) => { useConfigStore.setState({ localServerStopped }); },
    });
    // Startup has its own screen: only a connection that was there can be lost.
    const follow = (state: { isConnected: boolean; hasEverConnected: boolean }) => {
      watch.setDisconnected(state.hasEverConnected && !state.isConnected);
    };
    follow(useConfigStore.getState());
    const unsubscribe = useConfigStore.subscribe(follow);
    window.addEventListener('devryan:system-resume', watch.resumed);
    return () => {
      window.removeEventListener('devryan:system-resume', watch.resumed);
      unsubscribe();
      watch.stop();
    };
  }, []);

  React.useEffect(() => {
    if (!stopped) return;
    toast.error(t('connection.localServerStopped.title'), {
      id: TOAST_ID, description: t('connection.localServerStopped.description'), duration: Infinity,
    });
    return () => { toast.dismiss(TOAST_ID); };
  }, [stopped, t]);

  return null;
};
