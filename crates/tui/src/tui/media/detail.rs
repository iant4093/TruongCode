//! Actual pixels are a second, explicitly requested decode, limited to
//! the attachment that supplied the still already visible on screen.
use super::{
    AppState, ImageView, KeyCode, KeyEvent, KeyModifiers, MediaViewer, Overlay, Preview, Thumbnail,
    Uuid,
};
use std::sync::Arc;

#[derive(Default, Clone, PartialEq)]
pub(in crate::tui) enum Detail {
    #[default]
    Idle,
    Pending(Box<Request>),
    Failed,
}

#[derive(Clone, PartialEq)]
pub(in crate::tui) struct Request {
    ticket: Uuid,
    still: Arc<Thumbnail>,
    view: ImageView,
    revision: Option<(i64, u64)>,
}

impl AppState {
    pub(in crate::tui) fn detail_visible(&self) -> bool {
        self.media_visible()
            && matches!(&self.overlay,Overlay::Media(menu)
            if menu.opened_epoch==self.transcript_epoch && menu.frame.is_some()
            && menu.panel.is_none() && !menu.removing() && menu.view.painted.is_some())
    }
}

impl MediaViewer {
    pub(in crate::tui) fn still_id(&self) -> Option<blake3::Hash> {
        match &self.preview {
            Preview::Ready(image) => image.still,
            _ => None,
        }
    }

    pub(in crate::tui) fn wants_detail(&self, key: KeyEvent) -> bool {
        if !key.modifiers.is_empty() && key.modifiers != KeyModifiers::SHIFT {
            return false;
        }
        let Preview::Ready(still) = &self.preview else {
            return false;
        };
        still.still.is_some()
            && match key.code {
                KeyCode::Char('a' | 'A') => true,
                KeyCode::Char('f' | 'F') => self.view.actual_after_fill(still.original),
                _ => false,
            }
    }

    pub(in crate::tui) fn show_resident_pixels(&mut self) -> bool {
        if matches!(&self.preview,Preview::Ready(image) if image.still.is_some() && image.pixels.dimensions()==image.original)
        {
            self.view.toggle_actual();
            self.pointer.clear();
            self.detail = Detail::Idle;
            true
        } else {
            false
        }
    }

    pub(in crate::tui) fn request_detail(&mut self, revision: Option<(i64, u64)>) -> Option<Uuid> {
        let Preview::Ready(still) = &self.preview else {
            return None;
        };
        let ticket = Uuid::new_v4();
        self.detail = Detail::Pending(Box::new(Request {
            ticket,
            still: still.clone(),
            view: self.view,
            revision,
        }));
        Some(ticket)
    }

    pub(in crate::tui) fn deliver_detail(
        &mut self,
        ticket: Uuid,
        preview: Option<Thumbnail>,
        current: bool,
        revision: impl FnOnce() -> Option<(i64, u64)>,
    ) {
        let Detail::Pending(request) = &self.detail else {
            return;
        };
        if request.ticket != ticket {
            return;
        }
        if !current
            || self.view != request.view
            || !matches!(&self.preview, Preview::Ready(displayed) if Arc::ptr_eq(displayed,&request.still))
        {
            self.detail = Detail::Idle;
            return;
        }
        if let Some(image) = preview.filter(|image| {
            image.still.is_some()
                && image.still == request.still.still
                && image.animation.is_none()
                && image.original == request.still.original
                && image.pixels.dimensions() == image.original
                && request.revision.is_none_or(|seen| revision() == Some(seen))
        }) {
            self.preview = Preview::Ready(Arc::new(image));
            self.show_resident_pixels();
        } else {
            self.detail = Detail::Failed;
        }
    }
}
