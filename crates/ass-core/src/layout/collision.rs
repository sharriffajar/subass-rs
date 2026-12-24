//! `Collisions: Normal` deterministic vertical stacking locked at each event's `start_ms`.

/// Bounding box snapshot of one non-`\pos`/non-`\move` event for collision stacking.
#[derive(Debug, Clone)]
pub struct CollisionBox {
    pub out_slot: usize,
    pub layer: i32,
    pub align_group: u8, // 0 = Bottom (1..=3), 1 = Middle (4..=6), 2 = Top (7..=9)
    pub start_ms: i64,
    pub end_ms: i64,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub margin_v: f32,
}

/// Compute vertical offset `dy` for each event slot, locking positions at each event's `start_ms`.
/// When `reverse` is true (`Collisions: Reverse`), newer events take priority near the margin.
pub fn resolve_collisions(
    items: &[CollisionBox],
    total_slots: usize,
    frame_h: f32,
    reverse: bool,
) -> Vec<f32> {
    let mut shifts = vec![0.0f32; total_slots];
    let mut order: Vec<usize> = (0..items.len()).collect();
    if reverse {
        order.sort_by_key(|&i| {
            (
                items[i].layer,
                items[i].align_group,
                std::cmp::Reverse(items[i].start_ms),
                std::cmp::Reverse(items[i].out_slot),
            )
        });
    } else {
        order.sort_by_key(|&i| {
            (
                items[i].layer,
                items[i].align_group,
                items[i].start_ms,
                items[i].out_slot,
            )
        });
    }

    struct PlacedBox {
        layer: i32,
        align_group: u8,
        start_ms: i64,
        end_ms: i64,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
    }
    let mut placed: Vec<PlacedBox> = Vec::with_capacity(items.len());

    for idx in order {
        let it = &items[idx];
        let mut y0 = it.y0;
        let mut y1 = it.y1;
        let h = (y1 - y0).max(0.0);
        let shift_down = it.align_group == 2; // Top shifts down; Bottom and Middle shift up.

        // Iterate until free of overlap with any higher-priority event active during this slot.
        let mut guard = 0usize;
        while guard < placed.len() + 1 {
            guard += 1;
            let mut moved = false;
            for pl in &placed {
                if pl.layer != it.layer || pl.align_group != it.align_group {
                    continue;
                }
                // Half-open active interval [start_ms, end_ms).
                let time_overlap = if reverse {
                    it.start_ms < pl.end_ms && it.end_ms > pl.start_ms
                } else {
                    it.start_ms < pl.end_ms
                };
                if !time_overlap {
                    continue;
                }
                let x_overlap = it.x0 < pl.x1 && it.x1 > pl.x0;
                let y_overlap = y0 < pl.y1 && y1 > pl.y0;
                if x_overlap && y_overlap {
                    if shift_down {
                        y0 = pl.y1;
                        y1 = y0 + h;
                    } else {
                        y1 = pl.y0;
                        y0 = y1 - h;
                    }
                    moved = true;
                }
            }
            if !moved {
                break;
            }
        }

        if shift_down {
            let max_y1 = (frame_h - it.margin_v).max(h);
            if y1 > max_y1 {
                y1 = max_y1;
                y0 = y1 - h;
            }
        } else if y0 < it.margin_v {
            y0 = it.margin_v;
            y1 = y0 + h;
        }

        shifts[it.out_slot] = y0 - it.y0;
        placed.push(PlacedBox {
            layer: it.layer,
            align_group: it.align_group,
            start_ms: it.start_ms,
            end_ms: it.end_ms,
            x0: it.x0,
            y0,
            x1: it.x1,
            y1,
        });
    }
    shifts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stacks_bottom_up_and_top_down() {
        let items = vec![
            CollisionBox {
                out_slot: 0,
                layer: 0,
                align_group: 0,
                start_ms: 0,
                end_ms: 3000,
                x0: 100.0,
                y0: 600.0,
                x1: 500.0,
                y1: 650.0,
                margin_v: 20.0,
            },
            CollisionBox {
                out_slot: 1,
                layer: 0,
                align_group: 0,
                start_ms: 500,
                end_ms: 3000,
                x0: 100.0,
                y0: 600.0,
                x1: 500.0,
                y1: 650.0,
                margin_v: 20.0,
            },
            CollisionBox {
                out_slot: 2,
                layer: 0,
                align_group: 2,
                start_ms: 0,
                end_ms: 3000,
                x0: 100.0,
                y0: 20.0,
                x1: 500.0,
                y1: 70.0,
                margin_v: 20.0,
            },
            CollisionBox {
                out_slot: 3,
                layer: 0,
                align_group: 2,
                start_ms: 500,
                end_ms: 3000,
                x0: 100.0,
                y0: 20.0,
                x1: 500.0,
                y1: 70.0,
                margin_v: 20.0,
            },
        ];
        let dy = resolve_collisions(&items, 4, 720.0, false);
        assert_eq!(dy[0], 0.0);
        assert_eq!(dy[1], -50.0);
        assert_eq!(dy[2], 0.0);
        assert_eq!(dy[3], 50.0);

        let dy_rev = resolve_collisions(&items, 4, 720.0, true);
        assert_eq!(dy_rev[0], -50.0);
        assert_eq!(dy_rev[1], 0.0);
        assert_eq!(dy_rev[2], 50.0);
        assert_eq!(dy_rev[3], 0.0);
    }
}
