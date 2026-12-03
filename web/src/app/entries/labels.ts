import type { BadgeStatus, DiffLabels } from '@odinscode/carbide-ng-core';

export const DIFF_LABELS: Partial<DiffLabels> = {
  unchanged: '{count} gleiche Zeilen',
  addedLine: 'hinzugefügt',
  removedLine: 'entfernt',
  next: 'Nächste Änderung',
  identical: 'Keine Unterschiede.',
};
import type { EntryKind, EntryListing, RelationKind } from '../api';

export const KIND_LABEL: Record<EntryKind, string> = {
  decision: 'Entscheidung',
  fact: 'Fakt',
  rule: 'Regel',
  note: 'Notiz',
  skill: 'Skill',
  session: 'Sitzung',
  state: 'Arbeitsstand',
};

export const RELATION_LABEL: Record<RelationKind, { readonly outgoing: string; readonly incoming: string }> = {
  supersedes: { outgoing: 'ersetzt', incoming: 'ersetzt durch' },
  extends: { outgoing: 'erweitert', incoming: 'erweitert durch' },
  derived_from: { outgoing: 'abgeleitet aus', incoming: 'Grundlage für' },
  relates_to: { outgoing: 'verwandt mit', incoming: 'verwandt mit' },
};

export function entryStatus(entry: Pick<EntryListing, 'expired' | 'superseded_by'>): {
  readonly label: string;
  readonly badge: BadgeStatus;
} {
  if (entry.superseded_by.length > 0) {
    return { label: 'überholt', badge: 'neutral' };
  }
  if (entry.expired) {
    return { label: 'verfallen', badge: 'neutral' };
  }
  return { label: 'gültig', badge: 'positive' };
}
