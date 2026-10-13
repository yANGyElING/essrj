//! Decode identity only from the immutable scene passed to the renderer.
use gpui::{Bounds, Corners, Edges, ScaledPixels, Scene, point, rgb, size, solid_background};
#[cfg(test)]
use gpui::{ContentMask, Hsla, Quad};
use serde_json::{Value, json};

pub(super) fn decode(scene: &Scene, scale: f32) -> Option<(u64, Value)> {
    if !scale.is_finite() || scale <= 0. {
        return None;
    }
    let cell = 8. * scale;
    let white = solid_background(rgb(0xffffff));
    let black = solid_background(rgb(0));
    let mut cells = Vec::new();
    for bit in 0..26 {
        let matches = scene
            .quads
            .iter()
            .enumerate()
            .filter(|(_, q)| {
                q.bounds.origin.x.0 == bit as f32 * cell
                    && q.bounds.origin.y.0 == 0.
                    && q.bounds.size.width.0 == cell
                    && q.bounds.size.height.0 == cell
            })
            .collect::<Vec<_>>();
        if matches.len() != 1 {
            return None;
        }
        let (index, q) = matches[0];
        if q.background != white && q.background != black
            || q.bounds.intersect(&q.content_mask.bounds) != q.bounds
            || q.corner_radii != Corners::default()
            || q.border_widths != Edges::default()
            || bit == 0 && q.background != white
            || bit == 1 && q.background != black
        {
            return None;
        }
        cells.push((index, q));
    }
    // Quads in the same layer use vector order; later overlapping content is
    // ambiguous even if it happens to have the same color.
    for (index, cell_quad) in &cells {
        if scene.quads.iter().enumerate().any(|(other_index, other)| {
            !cells.iter().any(|(i, _)| *i == other_index)
                && (other.order > cell_quad.order
                    || other.order == cell_quad.order && other_index > *index)
                && !other
                    .bounds
                    .intersect(&other.content_mask.bounds)
                    .intersect(&cell_quad.bounds)
                    .is_empty()
        }) {
            return None;
        }
    }
    let strip = Bounds::new(
        point(ScaledPixels(0.), ScaledPixels(0.)),
        size(ScaledPixels(26. * cell), ScaledPixels(cell)),
    );
    macro_rules! reject_overlap {
        ($primitives:expr) => {
            if $primitives.iter().any(|p| {
                p.order >= cells[0].1.order
                    && !p
                        .bounds
                        .intersect(&p.content_mask.bounds)
                        .intersect(&strip)
                        .is_empty()
            }) {
                return None;
            }
        };
    }
    reject_overlap!(scene.shadows);
    reject_overlap!(scene.paths);
    reject_overlap!(scene.underlines);
    reject_overlap!(scene.monochrome_sprites);
    reject_overlap!(scene.subpixel_sprites);
    reject_overlap!(scene.polychrome_sprites);
    reject_overlap!(scene.surfaces);
    if cells
        .windows(2)
        .any(|pair| pair[0].1.order > pair[1].1.order)
    {
        return None;
    }
    let id = cells
        .iter()
        .skip(2)
        .enumerate()
        .fold(0u64, |id, (bit, (_, q))| {
            id | ((q.background == white) as u64) << bit
        });
    if id == 0 {
        return None;
    }
    Some((
        id,
        json!({"source":"exact_scene_quads","scale_factor":scale,"origin_physical":{"x":0,"y":0},"cell_physical":cell,"cells":cells.iter().map(|(index,q)|json!({"quad_index":index,"order":q.order,"white":q.background==white})).collect::<Vec<_>>()}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scene(id: u64, scale: f32) -> Scene {
        let mut scene = Scene::default();
        for bit in 0..26 {
            let bounds = Bounds::new(
                point(ScaledPixels(bit as f32 * 8. * scale), ScaledPixels(0.)),
                size(ScaledPixels(8. * scale), ScaledPixels(8. * scale)),
            );
            scene.quads.push(Quad {
                bounds,
                content_mask: ContentMask { bounds },
                order: bit as u32,
                background: solid_background(rgb(
                    if bit == 0 || bit >= 2 && id & (1 << (bit - 2)) != 0 {
                        0xffffff
                    } else {
                        0
                    },
                )),
                ..Default::default()
            });
        }
        scene
    }
    #[test]
    fn exact_bits_and_dpi_not_latest_frame() {
        for id in [1, 17, (1 << 24) - 1] {
            assert_eq!(decode(&scene(id, 2.), 2.).unwrap().0, id);
        }
        assert!(decode(&scene(1, 2.), 1.).is_none());
        assert!(decode(&scene(0, 2.), 2.).is_none());
    }
    #[test]
    fn missing_duplicate_mask_and_transparency_fail_closed() {
        let mut missing = scene(17, 2.);
        missing.quads.pop();
        assert!(decode(&missing, 2.).is_none());
        let mut duplicate = scene(17, 2.);
        duplicate.quads.push(duplicate.quads[3]);
        assert!(decode(&duplicate, 2.).is_none());
        let mut mask = scene(17, 2.);
        mask.quads[2].content_mask.bounds.size.width = ScaledPixels(1.);
        assert!(decode(&mask, 2.).is_none());
        let mut transparent = scene(17, 2.);
        transparent.quads[0].background = solid_background(Hsla {
            a: 0.5,
            ..rgb(0xffffff).into()
        });
        assert!(decode(&transparent, 2.).is_none());
    }
    #[test]
    fn later_overlap_and_invalid_order_fail_closed() {
        let mut overlap = scene(17, 2.);
        let mut quad = overlap.quads[0];
        quad.bounds.size.width = ScaledPixels(2.);
        quad.order = 99;
        overlap.quads.push(quad);
        assert!(decode(&overlap, 2.).is_none());
        let mut order = scene(17, 2.);
        order.quads[3].order = 99;
        assert!(decode(&order, 2.).is_none());
    }
}
