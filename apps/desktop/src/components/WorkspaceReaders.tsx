// File and diff views share rendering code. Bundle them behind one local
// import so a disconnected first open can't cache a failed child module
// that a fresh URL for the parent would be unable to retry.
import { FileViewer } from './FileViewer';
import { ReviewPanel } from './ReviewPanel';
import { SourceSnapshot } from './SourceSnapshot';

export const WorkspaceReaders = { FileViewer, ReviewPanel, SourceSnapshot };
