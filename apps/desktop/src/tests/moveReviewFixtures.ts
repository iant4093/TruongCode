import type { PermissionRequest } from '../contract';
import { SESSION_ID, SESSION_ID_2 } from './fixtures';

export const childId = '33333333-3333-4333-8333-333333333333';

export const moveRequest = {
  id: 'move',
  session_id: SESSION_ID,
  action: 'subagent',
  target: 'session://move/' + SESSION_ID_2 + '/review',
  description: [
    'Workspace /work/demo',
    'Move chat ' + SESSION_ID_2,
    'Title Other chat',
    'Requested by ' + SESSION_ID,
    'Worktree review',
    'Repository /work/demo',
    'Branch truongcode/review',
    'Destination /local data/managed/review',
    'Commit ' + 'a'.repeat(40),
    'Child chats 1',
    'Child ' + childId + ' · Explore',
    'Undo snapshots 3',
    'Messages and models stay with these chats. The move clears saved goals. Their old undo, redo, working directories, effort overrides, worker names and completed shell logs will be cleared. No files will move. Your open chat stays here.',
  ].join('\n'),
} satisfies PermissionRequest;
