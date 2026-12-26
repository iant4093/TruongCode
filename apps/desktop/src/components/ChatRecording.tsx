import { useContext, useMemo, type ReactNode } from 'react';
import { ChatRecordingContext, recordingClip } from '../lib/chatRecording';
import type { TurnView } from '../lib/ledger';
import { Clip } from './ReplyMedia';

export function ChatRecording({ turn, index, onResize, children }: {
  turn: TurnView;
  index: number;
  onResize?: () => void;
  children: ReactNode;
}) {
  const scope = useContext(ChatRecordingContext);
  const item = useMemo(() => scope && recordingClip(scope, turn, index), [scope, turn, index]);
  if (!scope || !item) return children;
  return <Clip item={item} slot={scope.slot} onResize={onResize}>{children}</Clip>;
}
