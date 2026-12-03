/** A working state split into the parts the project page shows side by side. */
export interface StateParts {
  readonly goal: string | null;
  readonly done: readonly string[];
  readonly next: readonly string[];
  readonly questions: readonly string[];
  readonly files: readonly string[];
  /** Markdown of what fits none of the known sections: other sections and loose text. */
  readonly rest: string;
  /** Whether any of the known sections was found. */
  readonly structured: boolean;
}

type Section = 'goal' | 'done' | 'next' | 'questions' | 'files';

const SECTIONS: readonly [RegExp, Section][] = [
  [/^(ziel|goal)/i, 'goal'],
  [/^(erledigt|done|fertig)/i, 'done'],
  [/^(nächste|next)/i, 'next'],
  [/^(offen|fragen|open)/i, 'questions'],
  [/^(dateien|files)/i, 'files'],
];

function sectionOf(heading: string): Section | null {
  return SECTIONS.find(([pattern]) => pattern.test(heading))?.[1] ?? null;
}

function item(line: string): string | null {
  const match = /^\s*(?:[-*+]|\d+[.)])\s+(.*)$/.exec(line);
  return match ? match[1].replace(/`/g, '').trim() : null;
}

/** Reads the usual sections of a working state: goal, done, next steps, open questions, files. */
export function stateParts(body: string): StateParts {
  const parts: Record<Section, string[]> = { goal: [], done: [], next: [], questions: [], files: [] };
  let title: string | null = null;
  let current: Section | null = null;
  let structured = false;
  const rest: string[] = [];
  for (const line of body.split('\n')) {
    const heading = /^(#{1,6})\s+(.*)$/.exec(line.trim());
    if (heading) {
      const text = heading[2].trim();
      if (heading[1].length === 1 && title === null) {
        title = text.replace(/^(stand|state)\s*:\s*/i, '');
        current = null;
        continue;
      }
      current = sectionOf(text);
      structured ||= current !== null;
      if (current === null) {
        rest.push('', `**${text}**`, '');
      }
      continue;
    }
    if (current === null) {
      rest.push(line);
      continue;
    }
    if (!line.trim()) {
      continue;
    }
    if (current === 'goal') {
      parts.goal.push(line.trim());
    } else {
      const entry = item(line);
      if (entry) {
        parts[current].push(entry);
      } else if (current === 'files') {
        parts.files.push(...line.split(/[\s,]+/).map((f) => f.replace(/`/g, '')).filter(Boolean));
      } else {
        rest.push(line);
      }
    }
  }
  return {
    goal: parts.goal.length ? parts.goal.join(' ') : title,
    done: parts.done,
    next: parts.next,
    questions: parts.questions,
    files: parts.files,
    rest: rest.join('\n').trim(),
    structured,
  };
}
