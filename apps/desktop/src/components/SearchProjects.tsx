import { FolderOpen } from 'lucide-react';
import type { SearchProject } from '../lib/searchProjects';
import { RESULT_KEYS, resultFieldBlocked } from '../lib/sessionResultKeys';

export function SearchProjects({ projects, onBrowse }: {
  projects: readonly SearchProject[];
  onBrowse: (project: SearchProject) => void;
}) {
  return (
    <div className="search-project-matches" role="group" aria-label="Matching projects">
      <span>Browse recent chats in</span>
      {projects.map(project => (
        <button key={JSON.stringify([project.path, project.name])} type="button"
          className="button search-project-match" data-result-item="" aria-keyshortcuts={RESULT_KEYS}
          aria-label={'Browse recent chats in ' + project.name}
          title={'Clear the search and show recent chats in ' + project.name}
          onKeyDown={event => {
            if ((event.key === 'Enter' || event.key === ' ') &&
                (event.altKey || event.metaKey || event.ctrlKey || event.shiftKey || event.repeat ||
                 event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229)) event.preventDefault();
          }}
          onClick={event => {
            if (!event.defaultPrevented && !event.altKey && !event.metaKey && !event.ctrlKey && !event.shiftKey &&
                event.button === 0 && event.currentTarget.isConnected && !resultFieldBlocked(event.currentTarget)) {
              onBrowse(project);
            }
          }}>
          <FolderOpen size={14} aria-hidden="true" />
          <span>{project.name}</span>
        </button>
      ))}
    </div>
  );
}
