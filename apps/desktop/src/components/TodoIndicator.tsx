import { Circle, CircleDot } from 'lucide-react';
import type { TodoItem } from '../contract';
import type { TodoSummary } from '../lib/todos';

// Labels have already passed the same display guard as the Inspector. A
// current task beyond the limited preview gets a position only, never text.
export function TodoIndicator({ summary, todos, disabled, onOpen }: {
  summary: TodoSummary;
  todos: readonly TodoItem[];
  disabled: boolean;
  onOpen: (anchor: HTMLElement) => void;
}) {
  const current = summary.current;
  if (!current) return null;
  const { index, running } = current;
  const title = todos[index]?.content ?? 'Task ' + (index + 1);
  const Glyph = running ? CircleDot : Circle;
  const progress = summary.done + ' of ' + summary.total + ' tasks done';
  const detail = running > 1 ? running + ' in progress' : running ? 'In progress' : 'Next task';
  const label = 'Show working plan · ' + progress + ' · ' + detail + ' · ' + title;
  return (
    <button type="button" className="todo-indicator" disabled={disabled}
      aria-label={label} title={label} aria-controls="dock-panel-inspector"
      onClick={(event) => onOpen(event.currentTarget)}>
      <Glyph size={13} aria-hidden="true" />
      <span className="tabular">{summary.done}/{summary.total}</span>
      <bdi>{title}</bdi>
      {running > 1 && <span className="muted tabular">+{running - 1}</span>}
    </button>
  );
}
