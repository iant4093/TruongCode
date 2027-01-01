import { useMemo } from 'react';
import { installedHighlights } from '../lib/releaseHighlights';
import { SectionTitle } from './ui';

export function InstalledHighlights({ version }: { version: string | null }) {
  const release = useMemo(() => installedHighlights(version), [version]);
  if (!release) return null;
  return (
    <>
      <SectionTitle>What’s new</SectionTitle>
      <section className="card installed-highlights" aria-label="Installed release highlights">
        <div className="card-body">
          <div className="muted">Included in this build of TruongCode {release.version}</div>
          <ul tabIndex={0} aria-label={'Changes in TruongCode ' + release.version}>
            {release.items.map(title => <li key={title}><bdi>{title}</bdi></li>)}
          </ul>
        </div>
      </section>
    </>
  );
}
