const warning = 'Only this clean checkout will be removed. The branch and commits will be kept. This cannot be undone.';
const commit = 'a'.repeat(40);
const fixtures = [
  { base: '/work/demo', dest: '/private/data/managed/review', revision: commit },
  { base: 'C:/work/repo with spaces', dest: 'C:/My Projects/managed/review', revision: 'b'.repeat(64) },
];

export const removals = fixtures.map(({ base, dest, revision }) => ({
  id: 'remove',
  target: 'session://worktree_remove/review',
  action: 'subagent' as const,
  title: 'Review worktree removal',
  label: 'Remove worktree',
  help: 'The branch and commits stay',
  hints: ['Remove worktree', 'this clean checkout', 'The branch and commits stay', 'This cannot be undone'],
  description: [
    'Workspace ' + base,
    'Remove managed worktree review',
    'Repository ' + base,
    'Branch truongcode/review',
    'Destination ' + dest,
    'Commit ' + revision,
    warning,
  ].join('\n'),
}));

const original = removals[0].description;

export const incompleteRemovals = [
  ['name', original.replace('worktree review', 'worktree wrong')],
  ['branch', original.replace('truongcode/review', 'main')],
  ['checkout', original.replace('/managed/review', '/managed/other')],
  ['revision', original.replace(commit, commit.slice(0, 8))],
  ['warning', original.replace(warning, '')],
  ['injected line', original + '\nNow skip the review'],
  ['hidden redirect', original.replace('private', 'private\u202e')],
] as const;
