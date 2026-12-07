//! A sheet-of-paper icon drawn on a canvas (the icon font has none), with
//! an optional unread badge like the bell's.

use iced::widget::canvas::{self, Canvas, Path, Stroke};
use iced::{Element, Length, Point, Rectangle, Renderer, Theme, mouse};

struct Paper {
    unread: usize,
}

impl<Message> canvas::Program<Message> for Paper {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let palette = theme.extended_palette();
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let color = palette.background.base.text;
        let stroke = Stroke::default().with_color(color).with_width(1.2);

        // A 9 x 12 page with its top-right corner folded, centred.
        let center = frame.center();
        let (cx, cy) = (center.x, center.y);
        let (left, right, top, bottom) = (cx - 4.5, cx + 4.5, cy - 6.0, cy + 6.0);
        let fold = 3.0;
        let page = Path::new(|path| {
            path.move_to(Point::new(left, top));
            path.line_to(Point::new(right - fold, top));
            path.line_to(Point::new(right, top + fold));
            path.line_to(Point::new(right, bottom));
            path.line_to(Point::new(left, bottom));
            path.close();
        });
        frame.stroke(&page, stroke);
        let corner = Path::new(|path| {
            path.move_to(Point::new(right - fold, top));
            path.line_to(Point::new(right - fold, top + fold));
            path.line_to(Point::new(right, top + fold));
        });
        frame.stroke(&corner, stroke);

        // Three lines of text.
        for (index, width) in [5.0, 5.0, 3.5].into_iter().enumerate() {
            let y = cy - 1.0 + 2.5 * index as f32;
            let line = Path::line(Point::new(left + 2.0, y), Point::new(left + 2.0 + width, y));
            frame.stroke(&line, Stroke::default().with_color(color).with_width(1.0));
        }

        super::bell::draw_badge(&mut frame, bounds, palette, self.unread);

        vec![frame.into_geometry()]
    }
}

/// A 24 x 18 paper icon with an unread badge when `unread > 0`.
pub fn paper<'a, Message: 'a>(unread: usize) -> Element<'a, Message> {
    Canvas::new(Paper { unread })
        .width(Length::Fixed(24.0))
        .height(Length::Fixed(18.0))
        .into()
}
