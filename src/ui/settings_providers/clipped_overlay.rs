use gpui::{
    AnyElement, App, Bounds, ContentMask, Element, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, Pixels, Window,
};
use std::{cell::Cell, rc::Rc};

/// Preserve the viewport for both deferred painting and hitbox registration.
pub(super) fn clipped_overlay(child: impl IntoElement) -> ClippedOverlay {
    let mask = Rc::new(Cell::new(None));
    ClippedOverlay {
        child: Some(
            MaskedChild {
                child: child.into_any_element(),
                mask: mask.clone(),
            }
            .into_any_element(),
        ),
        mask,
    }
}

pub(super) struct ClippedOverlay {
    child: Option<AnyElement>,
    mask: Rc<Cell<Option<ContentMask<Pixels>>>>,
}

struct MaskedChild {
    child: AnyElement,
    mask: Rc<Cell<Option<ContentMask<Pixels>>>>,
}

impl IntoElement for ClippedOverlay {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl IntoElement for MaskedChild {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for ClippedOverlay {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<gpui::ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.as_mut().unwrap().request_layout(window, cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) {
        let mask = window.content_mask();
        self.mask.set(Some(mask));
        window.defer_draw(
            self.child.take().unwrap(),
            window.element_offset(),
            5,
            Some(mask),
        );
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }
}

impl Element for MaskedChild {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<gpui::ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_content_mask(self.mask.get(), |window| {
            self.child.prepaint(window, cx);
        });
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_content_mask(self.mask.get(), |window| self.child.paint(window, cx));
    }
}
