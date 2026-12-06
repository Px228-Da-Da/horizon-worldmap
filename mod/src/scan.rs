//! The column scan, on the mod API. The original took it from the game's minimap
//! (`horizon-client-render/src/minimap.rs`: `scan_tile`, `Palette`, `brightness`, `packed_rgba`,
//! `ring_offsets`), which reads the chunk's sections directly. Here the same `MapItem.update`
//! rules run over what the API reads: each column's top from `client_surface_heights`, the
//! blocks below it from `level_block_state`, their map colour from `block_state_map_color`
//! and the light from `level_brightness`.
//!
//! The rules themselves (what a column shows, the water's depth, the shading) are the
//! minimap's, unchanged; only where the blocks come from differs.
use std::time::Instant;

/// Marks a column the map cuts through (a wall at the player's height).
pub const WALL: u8 = 0x80;
/// Water's and lava's map colours (`MapColor.WATER`, `FIRE`).
pub const WATER: u8 = 12;
pub const LAVA: u8 = 4;

/// `MapColor.col` by id (the game's `horizon-items` table, vanilla's colours).
pub const MAP_COLORS: [u32; 62] = [
    0, 8368696, 16247203, 13092807, 16711680, 10526975, 10987431, 31744, 16777215, 10791096,
    9923917, 7368816, 4210943, 9402184, 16776437, 14188339, 11685080, 6724056, 15066419, 8375321,
    15892389, 5000268, 10066329, 5013401, 8339378, 3361970, 6704179, 6717235, 10040115, 1644825,
    16445005, 6085589, 4882687, 55610, 8476209, 7340544, 13742497, 10441252, 9787244, 7367818,
    12223780, 6780213, 10505550, 3746083, 8874850, 5725276, 8014168, 4996700, 4993571, 5001770,
    9321518, 2430480, 12398641, 9715553, 6035741, 1474182, 3837580, 5647422, 1356933, 6579300,
    14200723, 8365974,
];

/// What the map shows of each column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    /// The top block, as map items show it.
    Surface,
    /// Underground, in the Nether or under a roof: the floor below this
    /// height (the player's head), and walls cut at it.
    Below(i32),
}

/// A block as the scan sees it: its map colour id (0 for none) and its flags.
pub const FLUID: u8 = 3;
pub const STURDY_TOP: u8 = 8;

/// Where the scan reads the world: the glue gives one over the mod API, the tests a fake.
pub trait Source {
    /// The lowest block `y` of the level.
    fn min_y(&self) -> i32;
    /// Whether the client holds chunk (`cx`, `cz`).
    fn loaded(&mut self, cx: i32, cz: i32) -> bool;
    /// One above the highest block of each column of chunk (`cx`, `cz`) (`z * 16 + x`), None
    /// when the chunk is not held.
    fn tops(&mut self, cx: i32, cz: i32) -> Option<[i32; 256]>;
    /// The block at a place: (map colour, flags: 1 water, 2 lava, `STURDY_TOP`).
    fn block(&mut self, x: i32, y: i32, z: i32) -> (u8, u8);
    /// The block light at a place, 0 to 15.
    fn light(&mut self, x: i32, y: i32, z: i32) -> u8;
    /// Counts up when the world may have changed (the map scans the chunks near the player
    /// again when it moves on).
    fn revision(&self) -> u64;
}

#[derive(Clone)]
pub struct Tile {
    /// Map colour id per column (`z * 16 + x`), `| WALL` for cut walls.
    pub color: [u8; 256],
    pub height: [i16; 256],
    /// Water depth below the surface, for the map's water shading.
    pub depth: [u8; 256],
    pub revision: u64,
    pub scanned: Instant,
}

/// `MapItem.update` for one column: the first block with a map colour going down, the fluid's
/// colour over a fluid unless the block is sturdy on top (`getCorrectStateForFluidBlock`), and
/// the fluid's depth.
fn scan_column(src: &mut dyn Source, x: i32, z: i32, top: i32, layer: Layer) -> (u8, i16, u8) {
    let mut y = top;
    if let Layer::Below(head) = layer {
        let (color, flags) = src.block(x, head, z);
        if color != 0 && flags & FLUID == 0 {
            return (color | WALL, head as i16, 0);
        }
        y = y.min(head);
    }
    let bottom = src.min_y();
    while y > bottom {
        let (mut color, flags) = src.block(x, y, z);
        if color == 0 {
            y -= 1;
            continue;
        }
        let mut depth = 0u8;
        let fluid = flags & FLUID;
        if fluid != 0 {
            let mut below = y - 1;
            // The map item stops counting where it would not see a difference.
            while below > bottom && depth < 64 && src.block(x, below, z).1 & FLUID != 0 {
                depth = depth.saturating_add(1);
                below -= 1;
            }
            depth = depth.saturating_add(1);
            if flags & STURDY_TOP == 0 {
                color = if fluid == 2 { LAVA } else { WATER };
            }
        }
        return (color, y as i16, depth);
    }
    (0, bottom as i16, 0)
}

/// The columns of chunk (`cx`, `cz`) in `layer`, or None when it is not held.
pub fn scan_tile(src: &mut dyn Source, cx: i32, cz: i32, layer: Layer) -> Option<Tile> {
    let tops = src.tops(cx, cz)?;
    let bottom = src.min_y();
    let mut tile = Tile {
        color: [0; 256],
        height: [bottom as i16; 256],
        depth: [0; 256],
        revision: src.revision(),
        scanned: Instant::now(),
    };
    for z in 0..16 {
        for x in 0..16 {
            let i = (z * 16 + x) as usize;
            // The heightmap is one above the top block.
            let top = tops[i] - 1;
            let (c, h, d) = scan_column(src, cx * 16 + x, cz * 16 + z, top, layer);
            tile.color[i] = c;
            tile.height[i] = h;
            tile.depth[i] = d;
        }
    }
    Some(tile)
}

/// `MapColor.getColorFromPackedId` as RGBA.
pub fn packed_rgba(id: u8, brightness: u8) -> [u8; 4] {
    let id = usize::from(id);
    if id == 0 || id >= MAP_COLORS.len() {
        return [0; 4];
    }
    let modifier = [180u32, 220, 255, 135][usize::from(brightness & 3)];
    let col = MAP_COLORS[id];
    let ch = |s: u32| ((col >> s & 255) * modifier / 255) as u8;
    [ch(16), ch(8), ch(0), 255]
}

/// The map item's shading at scale 1: brighter facing a lower north neighbour, darker facing a
/// higher one, dithered; water by depth.
pub fn brightness(color: u8, height: i16, north: Option<i16>, depth: u8, parity: i32) -> u8 {
    if color & WALL != 0 {
        return 3;
    }
    let parity = f64::from(parity & 1);
    if color == WATER {
        let diff = f64::from(depth) * 0.1 + parity * 0.2;
        return if diff < 0.5 {
            2
        } else if diff > 0.9 {
            0
        } else {
            1
        };
    }
    let north = north.unwrap_or(height);
    let diff = f64::from(height - north) * 4.0 / 5.0 + (parity - 0.5) * 0.4;
    if diff > 0.6 {
        2
    } else if diff < -0.6 {
        0
    } else {
        1
    }
}

/// The chunk offsets of a square ring round the centre, `ring` chunks out.
pub fn ring_offsets(ring: i32) -> impl Iterator<Item = (i32, i32)> {
    (-ring..=ring).flat_map(move |dz| {
        (-ring..=ring)
            .filter(move |&dx| dx.abs() == ring || dz.abs() == ring)
            .map(move |dx| (dx, dz))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One chunk of columns, each a list of (y, colour, flags) from the bottom.
    struct Fake {
        columns: Vec<Vec<(i32, u8, u8)>>,
    }
    impl Source for Fake {
        fn min_y(&self) -> i32 {
            -64
        }
        fn loaded(&mut self, cx: i32, cz: i32) -> bool {
            cx == 0 && cz == 0
        }
        fn tops(&mut self, cx: i32, cz: i32) -> Option<[i32; 256]> {
            if !self.loaded(cx, cz) {
                return None;
            }
            let mut out = [-64; 256];
            for (i, c) in self.columns.iter().enumerate() {
                out[i] = c.iter().map(|b| b.0 + 1).max().unwrap_or(-64);
            }
            Some(out)
        }
        fn block(&mut self, x: i32, y: i32, z: i32) -> (u8, u8) {
            let i = (z * 16 + x) as usize;
            self.columns
                .get(i)
                .and_then(|c| c.iter().find(|b| b.0 == y))
                .map_or((0, 0), |b| (b.1, b.2))
        }
        fn light(&mut self, _: i32, _: i32, _: i32) -> u8 {
            0
        }
        fn revision(&self) -> u64 {
            1
        }
    }

    fn fake(column: Vec<(i32, u8, u8)>) -> Fake {
        Fake { columns: vec![column; 256] }
    }

    #[test]
    fn grass_is_its_colour_at_its_height() {
        let mut f = fake(vec![(60, 11, STURDY_TOP), (61, 1, STURDY_TOP)]);
        let t = scan_tile(&mut f, 0, 0, Layer::Surface).unwrap();
        assert_eq!((t.color[0], t.height[0], t.depth[0]), (1, 61, 0));
    }

    #[test]
    fn water_shows_as_water_with_its_depth() {
        let mut f = fake(vec![(58, 11, STURDY_TOP), (59, WATER, 1), (60, WATER, 1), (61, WATER, 1)]);
        let t = scan_tile(&mut f, 0, 0, Layer::Surface).unwrap();
        assert_eq!((t.color[5], t.height[5], t.depth[5]), (WATER, 61, 3));
    }

    #[test]
    fn a_waterlogged_block_not_sturdy_on_top_is_water() {
        let mut f = fake(vec![(60, 11, STURDY_TOP), (61, 11, 1)]);
        let t = scan_tile(&mut f, 0, 0, Layer::Surface).unwrap();
        assert_eq!(t.color[0], WATER);
    }

    #[test]
    fn under_a_roof_the_floor_and_the_walls() {
        // Stone at 60, air 61-63, a roof at 70.
        let mut f = fake(vec![(60, 11, STURDY_TOP), (70, 11, STURDY_TOP)]);
        let t = scan_tile(&mut f, 0, 0, Layer::Below(62)).unwrap();
        assert_eq!((t.color[0], t.height[0]), (11, 60));
        let t = scan_tile(&mut f, 0, 0, Layer::Below(70)).unwrap();
        assert_eq!((t.color[0], t.height[0]), (11 | WALL, 70));
    }

    #[test]
    fn a_chunk_not_held_is_not_scanned() {
        let mut f = fake(vec![(60, 11, STURDY_TOP)]);
        assert!(scan_tile(&mut f, 1, 0, Layer::Surface).is_none());
    }

    #[test]
    fn rings_go_round() {
        assert_eq!(ring_offsets(0).count(), 1);
        assert_eq!(ring_offsets(1).count(), 8);
        assert_eq!(ring_offsets(2).count(), 16);
    }
}
