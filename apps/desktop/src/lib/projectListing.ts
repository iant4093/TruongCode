import type { HomeOverview, ProjectDto } from '../contract';

export interface ProjectListing {
  workspace: string;
  request: number;
  projects: ProjectDto[];
}

// Both native reads list every project, including the active workspace even
// if it has no chats. Only the recent chats themselves are capped. During a
// cold load the first complete reply can populate every switcher. A later
// complete reply replaces that list, including any removals.
function complete(list: ProjectListing) {
  return list.workspace.length > 0 && list.projects.some((row) => row.path === list.workspace);
}

export function latestProjectListing(previous: ProjectListing | null, next: ProjectListing): ProjectListing {
  if (!previous || previous.workspace !== next.workspace) return next;
  const ready = complete(next);
  if (complete(previous) !== ready) return ready ? next : previous;
  return next.request > previous.request && next.projects.length ? next : previous;
}

// A slower Home read still owns its recent chats. Do not let it recreate a
// project withdrawn by a newer list, including via a synthesized rail group.
export function listedOverview(overview: HomeOverview, list: ProjectListing): HomeOverview {
  if (overview.projects === list.projects || overview.workspace_path !== list.workspace || !complete(list)) {
    return overview;
  }
  const paths = new Set(list.projects.map((project) => project.path));
  const sessions = overview.sessions.filter((row) => paths.has(row.workspace_path));
  if (sessions.length === overview.sessions.length && overview.projects.length === list.projects.length &&
      overview.projects.every((project, index) => {
        const current = list.projects[index]!;
        return project.path === current.path && project.name === current.name &&
          project.updated_at === current.updated_at && project.session_count === current.session_count;
      })) return overview;
  return { ...overview, projects: list.projects, sessions };
}
