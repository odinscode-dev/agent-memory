import type { BadgeStatus } from '@odinscode/carbide-ng-core';
import type { TaskStatus } from '../api';

export const STATUS_LABEL: Record<TaskStatus, string> = {
  open: 'offen',
  in_progress: 'in Arbeit',
  done: 'erledigt',
  needs_input: 'Rückfrage',
  failed: 'gescheitert',
};

export const STATUS_BADGE: Record<TaskStatus, BadgeStatus> = {
  open: 'neutral',
  in_progress: 'info',
  done: 'positive',
  needs_input: 'critical',
  failed: 'negative',
};

export const LOG_LABEL: Record<string, string> = {
  created: 'angelegt',
  added: 'ergänzt',
  started: 'begonnen',
  resumed: 'fortgesetzt',
  done: 'erledigt',
  needs_input: 'Rückfrage',
  failed: 'gescheitert',
  answered: 'beantwortet',
  note: 'Notiz',
  closed: 'geschlossen',
  edited: 'geändert',
};
