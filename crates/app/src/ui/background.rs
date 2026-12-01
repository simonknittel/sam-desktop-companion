//! The background of the pages of SAM (`background-primary` in
//! `apps/app/src/styles/globals.css` of SAM) for the root of each window:
//!
//! - A radial gradient from the dark red of SAM to black: a circle with its
//!   center at the bottom center of the window, to the side that is farthest
//!   from the center (`circle farthest-side at bottom center`).
//! - A grid of dots: one dot in the center of each cell of 15 × 15 pixels,
//!   in white at 3 %, with a radius of 1 pixel.
//!
//! GPUI has only linear gradients with two stops. Thus the program creates
//! an image of the radial gradient once, and draws it with the size of the
//! circle of the window. A canvas draws the dots. The sizes are logical
//! pixels, like the pixels of CSS.
//!
//! The surfaces of the UI have the semi-transparent colors of SAM (see
//! `crate::theme`), thus the background shows through them.

use std::sync::{Arc, LazyLock, Once};

use gpui_kit::{
    Bounds, ContentMask, Corners, IntoElement, Pixels, Point, RenderImage, Rgba, Styled as _,
    canvas, fill, point, px, size,
};
use image::{Frame, RgbaImage};

use crate::theme::SamColors;

/// The radius of the circle in pixels of the image. The image contains the
/// top half of the circle, thus it has 512 × 256 pixels. GPUI scales it with
/// a linear filter, thus the gradient stays smooth in each size of the
/// window.
const GRADIENT_IMAGE_RADIUS: u32 = 256;

/// The size of a cell of the grid of dots (`background-size` of SAM)
const DOT_CELL_SIZE: f32 = 15.;
const DOT_RADIUS: f32 = 1.;

/// None when the image could not be created. Then the window shows the
/// background color of the theme and the dots.
static GRADIENT_IMAGE: LazyLock<Option<Arc<RenderImage>>> = LazyLock::new(create_gradient_image);

/// A failed draw of the image writes only one warning, not one for each
/// frame
static GRADIENT_DRAW_FAILURE: Once = Once::new();

/// The background of SAM over the full area of the parent. Put it as the
/// first child of the root of a window: the next children are on top of it.
pub fn sam_background() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        |bounds, (), window, _| {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                if let Some(image) = GRADIENT_IMAGE.as_ref()
                    && let Err(error) = window.paint_image(
                        bounds,
                        gradient_bounds(bounds),
                        Corners::default(),
                        image.clone(),
                        0,
                        false,
                    )
                {
                    GRADIENT_DRAW_FAILURE.call_once(|| {
                        tracing::warn!(%error, "the gradient of the background did not draw");
                    });
                }
                let dot_size = size(px(DOT_RADIUS * 2.), px(DOT_RADIUS * 2.));
                for center in dot_centers(bounds) {
                    window.paint_quad(
                        fill(
                            Bounds::centered_at(center, dot_size),
                            SamColors::background_dot(),
                        )
                        .corner_radii(px(DOT_RADIUS)),
                    );
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

fn create_gradient_image() -> Option<Arc<RenderImage>> {
    let pixels = gradient_pixels(
        GRADIENT_IMAGE_RADIUS,
        SamColors::background_gradient_center().into(),
        SamColors::background_gradient_edge().into(),
    );
    let Some(buffer) =
        RgbaImage::from_raw(GRADIENT_IMAGE_RADIUS * 2, GRADIENT_IMAGE_RADIUS, pixels)
    else {
        tracing::warn!("the image of the gradient of the background is not valid");
        return None;
    };
    Some(Arc::new(RenderImage::new([Frame::new(buffer)])))
}

/// The pixels of the top half of the circle, `radius` × 2 wide and `radius`
/// high, with 4 bytes for each pixel in the order of `RenderImage` (blue,
/// green, red, alpha). The color changes along a straight line from `center`
/// (the bottom center of the image) to `edge` (at the radius), like a
/// gradient of CSS between two opaque colors. Outside the circle, the color
/// is `edge`.
fn gradient_pixels(radius: u32, center: Rgba, edge: Rgba) -> Vec<u8> {
    let width = radius * 2;
    let radius_length = radius as f32;
    let mut pixels = Vec::with_capacity(width as usize * radius as usize * 4);
    for row in 0..radius {
        for column in 0..width {
            // From the center of the pixel to the center of the circle
            let horizontal_distance = column as f32 + 0.5 - radius_length;
            let vertical_distance = row as f32 + 0.5 - radius_length;
            let position = (horizontal_distance.hypot(vertical_distance) / radius_length).min(1.);
            let channel =
                |from: f32, to: f32| ((from + (to - from) * position) * 255.).round() as u8;
            pixels.extend_from_slice(&[
                channel(center.b, edge.b),
                channel(center.g, edge.g),
                channel(center.r, edge.r),
                u8::MAX,
            ]);
        }
    }
    pixels
}

/// The bounds of the image of the gradient for the bounds of a window: the
/// top half of the circle, with the center at the bottom center of the
/// window. The radius is the distance to the side that is farthest from the
/// center: the larger of the height and half the width. Thus the image
/// always covers the window.
fn gradient_bounds(bounds: Bounds<Pixels>) -> Bounds<Pixels> {
    let radius = bounds.size.height.max(bounds.size.width * 0.5);
    let center = point(bounds.center().x, bounds.bottom());
    Bounds {
        origin: point(center.x - radius, center.y - radius),
        size: size(radius * 2., radius),
    }
}

/// The center of each cell of the grid that starts at the top left corner
/// of `bounds`, also of a cell that the right or the bottom edge cuts
fn dot_centers(bounds: Bounds<Pixels>) -> impl Iterator<Item = Point<Pixels>> {
    let columns = (f32::from(bounds.size.width) / DOT_CELL_SIZE).ceil() as u32;
    let rows = (f32::from(bounds.size.height) / DOT_CELL_SIZE).ceil() as u32;
    let cell_center = |index: u32| px((index as f32 + 0.5) * DOT_CELL_SIZE);
    (0..rows).flat_map(move |row| {
        (0..columns).map(move |column| {
            point(
                bounds.origin.x + cell_center(column),
                bounds.origin.y + cell_center(row),
            )
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window_bounds(width: f32, height: f32) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(width), px(height)),
        }
    }

    fn pixel(pixels: &[u8], radius: u32, column: u32, row: u32) -> [u8; 4] {
        let start = ((row * radius * 2 + column) * 4) as usize;
        [
            pixels[start],
            pixels[start + 1],
            pixels[start + 2],
            pixels[start + 3],
        ]
    }

    #[test]
    fn the_radius_of_the_gradient_is_the_height_of_a_high_window() {
        let bounds = gradient_bounds(window_bounds(672., 760.));
        assert_eq!(bounds.origin, point(px(336. - 760.), px(0.)));
        assert_eq!(bounds.size, size(px(1520.), px(760.)));
    }

    #[test]
    fn the_radius_of_the_gradient_is_half_the_width_of_a_wide_window() {
        let bounds = gradient_bounds(window_bounds(1000., 200.));
        assert_eq!(bounds.origin, point(px(0.), px(200. - 500.)));
        assert_eq!(bounds.size, size(px(1000.), px(500.)));
    }

    #[test]
    fn the_gradient_goes_from_the_bottom_center_to_the_edge() {
        let center = Rgba {
            r: 1.,
            g: 0.5,
            b: 0.,
            a: 1.,
        };
        let edge = Rgba {
            r: 0.,
            g: 0.,
            b: 0.,
            a: 1.,
        };
        let radius = 8;
        let pixels = gradient_pixels(radius, center, edge);
        assert_eq!(pixels.len(), 16 * 8 * 4);

        // Next to the center: nearly the color of the center, as blue,
        // green, red, alpha
        let [blue, green, red, alpha] = pixel(&pixels, radius, 8, 7);
        assert_eq!((blue, alpha), (0, 255));
        assert!(red > 230 && green > 110, "{red} {green}");

        // Above the center: hypot(0.5, 4.5) / 8 = 0.566 of the way to the
        // edge
        let [_, _, red, _] = pixel(&pixels, radius, 8, 3);
        assert_eq!(red, 111);

        // A corner is outside the circle
        assert_eq!(pixel(&pixels, radius, 0, 0), [0, 0, 0, 255]);
        assert_eq!(pixel(&pixels, radius, 15, 0), [0, 0, 0, 255]);
    }

    #[test]
    fn the_gradient_of_sam_starts_at_its_dark_red() {
        let pixels = gradient_pixels(
            GRADIENT_IMAGE_RADIUS,
            SamColors::background_gradient_center().into(),
            SamColors::background_gradient_edge().into(),
        );
        // hsl(0 69% 10%) is rgb(43 8 8)
        let [blue, green, red, _] = pixel(
            &pixels,
            GRADIENT_IMAGE_RADIUS,
            GRADIENT_IMAGE_RADIUS,
            GRADIENT_IMAGE_RADIUS - 1,
        );
        assert_eq!((red, green, blue), (43, 8, 8));
    }

    #[test]
    fn a_dot_is_in_the_center_of_each_cell() {
        let centers: Vec<_> = dot_centers(window_bounds(31., 15.)).collect();
        assert_eq!(
            centers,
            vec![
                point(px(7.5), px(7.5)),
                point(px(22.5), px(7.5)),
                point(px(37.5), px(7.5)),
            ]
        );
    }
}
