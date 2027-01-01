import React from 'react';

import { toast } from '@/components/ui';
import { useConfigStore } from '@/stores/useConfigStore';
import { useProjectsStore } from '@/stores/useProjectsStore';

type ProfileNotice = {
  code: string;
  files: string[];
  message: string;
};

const isProfileNotice = (value: unknown): value is ProfileNotice => {
  if (!value || typeof value !== 'object') return false;
  const notice = value as Record<string, unknown>;
  return typeof notice.code === 'string'
    && typeof notice.message === 'string'
    && Array.isArray(notice.files)
    && notice.files.every((file) => typeof file === 'string');
};

type StartupNotice = { code: string; message: string };

const isStartupNotice = (value: unknown): value is StartupNotice => {
  if (!value || typeof value !== 'object') return false;
  const notice = value as Record<string, unknown>;
  return typeof notice.code === 'string' && typeof notice.message === 'string';
};

const readNotices = async (): Promise<{ profile: ProfileNotice[]; startup: StartupNotice[] }> => {
  const response = await fetch('/health', { method: 'GET', cache: 'no-store' });
  if (!response.ok) return { profile: [], startup: [] };
  const health = await response.json() as { openCodeProfileNotices?: unknown; startupNotices?: unknown };
  return {
    profile: Array.isArray(health.openCodeProfileNotices) ? health.openCodeProfileNotices.filter(isProfileNotice) : [],
    startup: Array.isArray(health.startupNotices) ? health.startupNotices.filter(isStartupNotice) : [],
  };
};

const STARTUP_NOTICE_TITLES: Record<string, string> = {
  startup_upgrade_not_applied: 'Runtime upgrade not applied',
  startup_records_isolated: 'Startup set records aside',
  startup_projects_left_out: 'Some projects are not open',
  project_settings_left_out: 'Some project settings are not used',
};

const LEFT_OUT_CODE = 'startup_projects_left_out';
const LEFT_OUT_SHOWN = 5;

/** Which projects are not open, and why, for those who may know. The health answer is open to anybody and names none. */
const describeProjectsLeftOut = async (): Promise<string | null> => {
  const reasons = await Promise.all(useProjectsStore.getState().projects.map(async (project) => {
    const response = await fetch(`/api/path?directory=${encodeURIComponent(project.path)}`, { cache: 'no-store' }).catch(() => null);
    if (response?.status !== 409) return null;
    const body = await response.json().catch(() => null) as { code?: unknown; error?: unknown } | null;
    if (body?.code !== 'native_project_left_out' || typeof body.error !== 'string') return null;
    return `${project.label?.trim() || project.path.split('/').filter(Boolean).pop() || project.path}: ${body.error}`;
  }));
  const named = reasons.filter((reason): reason is string => reason !== null);
  if (named.length === 0) return null;
  const more = named.length - LEFT_OUT_SHOWN;
  return [...named.slice(0, LEFT_OUT_SHOWN), ...(more > 0 ? [`And ${more} more.`] : []), 'You can add and use other projects.'].join(' ');
};

const retireLegacyCursorPlugin = async (): Promise<void> => {
  const response = await fetch('/api/config/legacy-cursor-plugin/retire', { method: 'POST' });
  const body = await response.json().catch(() => null) as { error?: unknown } | null;
  if (!response.ok) {
    throw new Error(typeof body?.error === 'string' ? body.error : `Request failed (${response.status})`);
  }
};

const LEGACY_CURSOR_TOAST_ID = 'opencode-legacy-cursor-plugin';

// Startup no longer blocks on profile cleanup it cannot finish safely. The
// notice is read once each time initialization completes (startup and every
// OpenCode restart) and stays until the user acts on it.
export const OpenCodeProfileNotices: React.FC = () => {
  const isInitialized = useConfigStore((state) => state.isInitialized);

  React.useEffect(() => {
    if (!isInitialized) return;
    let cancelled = false;

    const retire = async () => {
      try {
        await retireLegacyCursorPlugin();
        toast.dismiss(LEGACY_CURSOR_TOAST_ID);
        toast.success('Legacy Cursor plugin retired', {
          description: 'A backup was kept. OpenCode restarts once active chats finish.',
        });
      } catch (error) {
        toast.error('Could not retire the legacy Cursor plugin', {
          description: error instanceof Error ? error.message : String(error),
        });
      }
    };

    void readNotices()
      .then(({ profile: notices, startup }) => {
        if (cancelled) return;
        // Startup continued past something it used to refuse; say so once per code.
        for (const [code, title] of Object.entries(STARTUP_NOTICE_TITLES)) {
          const entry = startup.find((item) => item.code === code);
          if (entry) toast.warning(title, { id: `startup-notice-${code}`, description: entry.message, duration: Infinity });
          else toast.dismiss(`startup-notice-${code}`);
        }
        if (startup.some((item) => item.code === LEFT_OUT_CODE)) {
          void describeProjectsLeftOut().then((description) => {
            if (!cancelled && description) toast.warning(STARTUP_NOTICE_TITLES[LEFT_OUT_CODE], { id: `startup-notice-${LEFT_OUT_CODE}`, description, duration: Infinity });
          });
        }
        const notice = notices.find((entry) => entry.code === 'legacy_cursor_plugin_conflict');
        if (!notice) {
          toast.dismiss(LEGACY_CURSOR_TOAST_ID);
          return;
        }
        toast.warning('Legacy Cursor plugin still active', {
          id: LEGACY_CURSOR_TOAST_ID,
          description: `${notice.message}${notice.files.length > 0 ? ` ${notice.files.join(', ')}` : ''}`,
          duration: Infinity,
          action: {
            label: 'Retire Plugin',
            onClick: () => { void retire(); },
          },
        });
      })
      .catch(() => {});

    return () => {
      cancelled = true;
    };
  }, [isInitialized]);

  return null;
};
