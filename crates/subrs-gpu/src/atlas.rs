//! Shelf-packing of layer alpha masks into one or more atlas pages.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PagePlan {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Placement {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub page: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AtlasPlan {
    pub pages: Vec<PagePlan>,
    pub placements: Vec<Placement>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PackError {
    LayerTooLarge {
        index: usize,
        width: u32,
        height: u32,
        max_dimension: u32,
    },
}

struct PageBuilder {
    width: u32,
    used_height: u32,
    shelf_y: u32,
    shelf_h: u32,
    x: u32,
}

impl PageBuilder {
    fn new(width: u32) -> Self {
        Self {
            width,
            used_height: 0,
            shelf_y: 0,
            shelf_h: 0,
            x: 0,
        }
    }

    fn try_place(&mut self, w: u32, h: u32, max_height: u32) -> Option<(u32, u32)> {
        if self.shelf_h > 0 {
            if h <= self.shelf_h
                && self
                    .x
                    .checked_add(w)
                    .is_some_and(|end_x| end_x <= self.width)
            {
                let pos = (self.x, self.shelf_y);
                self.x += w;
                return Some(pos);
            }

            let new_y = self.shelf_y.checked_add(self.shelf_h)?;
            if new_y
                .checked_add(h)
                .is_some_and(|end_y| end_y <= max_height)
            {
                self.shelf_y = new_y;
                self.shelf_h = h;
                self.x = w;
                self.used_height = self.used_height.max(new_y + h);
                return Some((0, new_y));
            }
            return None;
        }

        if h <= max_height && w <= self.width {
            self.shelf_y = 0;
            self.shelf_h = h;
            self.x = w;
            self.used_height = h;
            return Some((0, 0));
        }
        None
    }
}

/// Pack zero-or-more positive-sized layer rectangles, preserving input order.
///
/// Pages are filled sequentially, so every page owns a contiguous run of layers.
/// This lets the renderer preserve global layer ordering with one draw per page.
pub(crate) fn pack_layers(
    sizes: &[(u32, u32)],
    max_dimension: u32,
) -> Result<AtlasPlan, PackError> {
    let mut pages = Vec::new();
    let mut placements = Vec::with_capacity(sizes.len());
    if sizes.is_empty() {
        return Ok(AtlasPlan { pages, placements });
    }

    let mut max_width = 0u32;
    for (index, &(w, h)) in sizes.iter().enumerate() {
        if w == 0 || h == 0 || w > max_dimension || h > max_dimension {
            return Err(PackError::LayerTooLarge {
                index,
                width: w,
                height: h,
                max_dimension,
            });
        }
        max_width = max_width.max(w);
    }

    let mut builder: Option<PageBuilder> = None;
    for (index, &(w, h)) in sizes.iter().enumerate() {
        loop {
            if builder.is_none() {
                builder = Some(PageBuilder::new(max_width));
            }
            let current = builder.as_mut().expect("builder initialized above");
            if let Some((x, y)) = current.try_place(w, h, max_dimension) {
                placements.push(Placement {
                    x,
                    y,
                    w,
                    h,
                    page: pages.len(),
                });
                break;
            }

            let full = builder.take().expect("builder initialized above");
            pages.push(PagePlan {
                width: full.width,
                height: full.used_height.max(1),
            });
            if pages.len() > sizes.len() {
                return Err(PackError::LayerTooLarge {
                    index,
                    width: w,
                    height: h,
                    max_dimension,
                });
            }
        }
    }

    if let Some(full) = builder {
        pages.push(PagePlan {
            width: full.width,
            height: full.used_height.max(1),
        });
    }

    Ok(AtlasPlan { pages, placements })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn assert_valid_plan(sizes: &[(u32, u32)], plan: &AtlasPlan) {
        assert_eq!(plan.placements.len(), sizes.len());
        let mut pages = vec![Vec::new(); plan.pages.len()];
        for (i, (&(w, h), p)) in sizes.iter().zip(&plan.placements).enumerate() {
            assert_eq!((p.w, p.h), (w, h), "size mismatch at {i}");
            let page = &plan.pages[p.page];
            assert!(p.x.checked_add(w).is_some_and(|x1| x1 <= page.width));
            assert!(p.y.checked_add(h).is_some_and(|y1| y1 <= page.height));
            pages[p.page].push(*p);
        }
        for rects in pages {
            for i in 0..rects.len() {
                for j in (i + 1)..rects.len() {
                    let a = rects[i];
                    let b = rects[j];
                    let overlap =
                        a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
                    assert!(!overlap, "overlap between {a:?} and {b:?}");
                }
            }
        }
    }

    #[test]
    fn empty_plan() {
        let plan = pack_layers(&[], 16).unwrap();
        assert!(plan.pages.is_empty());
        assert!(plan.placements.is_empty());
    }

    #[test]
    fn packs_into_one_page_without_overlap() {
        let sizes = [(8, 4), (4, 4), (6, 3), (5, 5), (9, 2)];
        let plan = pack_layers(&sizes, 32).unwrap();
        assert_eq!(plan.pages.len(), 1);
        assert_valid_plan(&sizes, &plan);
    }

    #[test]
    fn spills_to_multiple_pages_and_preserves_order() {
        let sizes = [(4, 3), (4, 2), (3, 4), (4, 4)];
        let plan = pack_layers(&sizes, 4).unwrap();
        assert!(plan.pages.len() >= 2);
        assert_valid_plan(&sizes, &plan);
        let page_ids: Vec<usize> = plan.placements.iter().map(|p| p.page).collect();
        assert!(page_ids.windows(2).all(|w| w[0] <= w[1]));
    }

    #[test]
    fn rejects_larger_than_limit_and_zero() {
        assert!(matches!(
            pack_layers(&[(4, 4), (5, 1)], 4),
            Err(PackError::LayerTooLarge { index: 1, .. })
        ));
        assert!(matches!(
            pack_layers(&[(0, 4)], 4),
            Err(PackError::LayerTooLarge { index: 0, .. })
        ));
        assert!(matches!(
            pack_layers(&[(4, 0)], 4),
            Err(PackError::LayerTooLarge { index: 0, .. })
        ));
    }

    #[test]
    fn pages_are_distinct_batches() {
        let sizes = [(4, 3), (4, 3), (4, 3)];
        let plan = pack_layers(&sizes, 4).unwrap();
        assert_eq!(plan.pages.len(), 3);
        let unique_pages: HashSet<_> = plan.placements.iter().map(|p| p.page).collect();
        assert_eq!(unique_pages.len(), 3);
    }
}
