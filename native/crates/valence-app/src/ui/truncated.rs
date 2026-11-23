//! One line of text that ends in "…" when it doesn't fit: CSS `text-overflow: ellipsis`.
//!
//! GPUI 0.2's own `truncate()` (nowrap + `text_ellipsis`) only cuts a text that already knows its
//! final width the first time it's measured in a frame: a non-wrapping text keeps that first size,
//! and any ancestor that sizes itself to its content measures it at full width first. So in
//! tables, grids and flex rows the text was clipped mid-letter. This element reports its full
//! width as its preferred size, may shrink to nothing (like `min-width: 0`), and cuts the text to
//! the bounds it actually got when it paints.
//!
//! Like GPUI's own text, it takes its style (font, colour, decoration, alignment, and the parent's
//! hover state) from the surrounding text style during layout. Reading it again at paint would be
//! wrong for overlays such as dialogs, which paint outside their parents' text style.

use gpui::{
    App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement, LayoutId, Pixels, SharedString, Size, Style,
    TextStyle, Window, point, px,
};

const ELLIPSIS: &str = "…";

pub struct Truncated {
    text: SharedString,
}

/// `text`, cut with "…" to the width it's given.
pub fn truncated(text: impl Into<SharedString>) -> Truncated {
    Truncated { text: text.into() }
}

impl IntoElement for Truncated {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

/// The text style in effect where the element was laid out.
pub struct Measured {
    style: TextStyle,
    font_size: Pixels,
    line_height: Pixels,
    full_width: Pixels,
}

impl Element for Truncated {
    type RequestLayoutState = Measured;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, Measured) {
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = style.line_height.to_pixels(font_size.into(), window.rem_size());
        let full_width = window.text_system().shape_line(self.text.clone(), font_size, &[style.to_run(self.text.len())], None).width;
        let full = full_width.ceil();
        let mut layout = Style::default();
        // Shrinkable to nothing, like `min-width: 0` on a flex item; never grows.
        layout.min_size.width = px(0.).into();
        layout.flex_shrink = 1.;
        let id = window.request_measured_layout(layout, move |known, _, _, _| Size {
            width: known.width.unwrap_or(full),
            height: known.height.unwrap_or(line_height),
        });
        (id, Measured { style, font_size, line_height, full_width })
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Measured,
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        m: &mut Measured,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut runs = vec![m.style.to_run(self.text.len())];
        // Layout snaps boxes to device pixels, so a text that fits can get a box a fraction of a
        // pixel narrower than its measured width; only cut when it's really too long.
        let text = if m.full_width > bounds.size.width + px(1.) {
            cx.text_system().line_wrapper(m.style.font(), m.font_size).truncate_line(
                self.text.clone(),
                bounds.size.width,
                ELLIPSIS,
                &mut runs,
            )
        } else {
            self.text.clone()
        };
        let line = window.text_system().shape_line(text, m.font_size, &runs, None);
        // A block parent stretches this element across its width, so alignment happens here.
        let slack = (bounds.size.width - line.width).max(px(0.));
        let x = bounds.origin.x
            + match m.style.text_align {
                gpui::TextAlign::Left => px(0.),
                gpui::TextAlign::Center => slack / 2.,
                gpui::TextAlign::Right => slack,
            };
        let y = bounds.origin.y + (bounds.size.height - m.line_height) / 2.;
        let _ = line.paint(point(x, y), m.line_height, window, cx);
    }
}
