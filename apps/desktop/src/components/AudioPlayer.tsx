import { useId, type SyntheticEvent } from 'react';
import { Music2 } from 'lucide-react';
import { useFilePlayback, videoRates } from '../lib/fileVideo';

export function AudioPlayer({ name, meta, src, suspended, onLoadedMetadata, onError }: {
  name: string;
  meta: string;
  src: string;
  suspended: boolean;
  onLoadedMetadata: (event: SyntheticEvent<HTMLAudioElement>) => void;
  onError: () => void;
}) {
  const shortcuts = useId();
  const { controls, handleKey, speed, changeSpeed, speedKey, warning } = useFilePlayback<HTMLAudioElement>(src, suspended);
  return (
    <figure className="file-preview-audio-figure">
      <div className="file-preview-audio-stage" data-audio-stage>
        <div className="file-preview-media-head">
          <span className="file-preview-media-icon" aria-hidden="true">
            <Music2 size={22} strokeWidth={1.6} />
          </span>
          <div className="file-preview-media-heading">
            <div className="file-preview-media-name" title={name}>{name}</div>
            <div className="file-preview-media-kind">Audio preview · built-in player</div>
          </div>
        </div>
        <audio {...controls} className="file-preview-audio" data-audio-preview
          aria-label={'Audio preview: ' + name} aria-describedby={shortcuts}
          aria-keyshortcuts="Space M ArrowLeft ArrowRight"
          onKeyDownCapture={handleKey} onKeyUpCapture={handleKey}
          onLoadedMetadata={onLoadedMetadata} onError={onError} />
      </div>
      <figcaption className="file-preview-media-caption">
        <span className="file-preview-media-meta mono" data-audio-meta>{meta}</span>
        <select className="settings-select file-video-speed" data-audio-speed tabIndex={0}
          aria-label="Playback speed" title="Playback speed" value={speed} disabled={suspended}
          onKeyDown={speedKey} onChange={event => changeSpeed(Number(event.currentTarget.value))}>
          {!videoRates.includes(speed) && <option value={speed}>{speed}×</option>}
          {videoRates.map(rate => <option key={rate} value={rate}>{rate}×</option>)}
        </select>
      </figcaption>
      <span id={shortcuts} className="file-video-keys">Space to play or pause · M to mute · ← → to seek 5s</span>
      {warning && <span className="file-video-keys" role="status">{warning}</span>}
    </figure>
  );
}
